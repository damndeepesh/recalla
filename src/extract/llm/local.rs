//! A model server on this machine that speaks the `OpenAI` chat API: Ollama,
//! llama.cpp `llama-server`, LM Studio, vLLM. Loopback only, plain HTTP, so
//! session text never leaves the host and no key is ever needed.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::backend::{Backend, BackendError, Completion};
use super::prompt::SCHEMA;

/// Largest response we read. An extraction answer is a few KiB.
const MAX_RESPONSE: usize = 4 * 1024 * 1024;
const SYSTEM: &str =
    "You answer with one JSON object that matches the given schema and nothing else.";

/// An OpenAI-compatible endpoint on a loopback address.
#[derive(Debug, Clone)]
pub struct LocalEndpoint {
    addr: SocketAddr,
    /// `host[:port]` as given, for the `Host` header and messages.
    authority: String,
    /// Path prefix before `/chat/completions`, e.g. `/v1`.
    base: String,
    pub model: String,
    pub timeout: Duration,
}

impl LocalEndpoint {
    /// Parses `http://host[:port][/path]`. The host must be `localhost` or a
    /// loopback IP; `localhost` is dialed as 127.0.0.1 without DNS.
    ///
    /// # Errors
    /// A message naming what is wrong with `url` or `model`.
    pub fn new(url: &str, model: &str) -> Result<Self, String> {
        let model = model.trim();
        if model.is_empty() || model.chars().any(char::is_control) {
            return Err("--model needs a model name, e.g. qwen2.5:7b".to_owned());
        }
        let rest = url
            .strip_prefix("http://")
            .ok_or_else(|| format!("{url}: only http:// on this machine is supported"))?;
        let (authority, path) = rest.find('/').map_or((rest, ""), |i| rest.split_at(i));
        let (host, port) = split_host_port(authority)
            .ok_or_else(|| format!("{url}: expected http://host:port"))?;
        let ip = if host.eq_ignore_ascii_case("localhost") {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        } else {
            host.parse::<IpAddr>()
                .map_err(|_| format!("{url}: use localhost or a loopback IP"))?
        };
        if !ip.is_loopback() {
            return Err(format!(
                "{url}: not a loopback address; recalla only sends session text to a model on this machine"
            ));
        }
        let base = path.trim_end_matches('/');
        if base
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '?' || c == '#')
        {
            return Err(format!("{url}: bad path"));
        }
        Ok(Self {
            addr: SocketAddr::new(ip, port),
            authority: authority.to_owned(),
            base: if base.is_empty() {
                "/v1".to_owned()
            } else {
                base.to_owned()
            },
            model: model.to_owned(),
            timeout: Duration::from_secs(300),
        })
    }

    fn request_body(&self, prompt: &str) -> Vec<u8> {
        let schema: Value = serde_json::from_str(SCHEMA).unwrap_or(Value::Null);
        json!({
            "model": self.model,
            "stream": false,
            "temperature": 0,
            "messages": [
                {"role": "system", "content": SYSTEM},
                {"role": "user", "content": prompt},
            ],
            "response_format": {
                "type": "json_schema",
                "json_schema": {"name": "memories", "strict": true, "schema": schema},
            },
        })
        .to_string()
        .into_bytes()
    }

    fn exchange(&self, body: &[u8]) -> Result<Vec<u8>, BackendError> {
        let deadline = Instant::now() + self.timeout;
        let mut stream =
            TcpStream::connect_timeout(&self.addr, self.timeout.min(Duration::from_secs(5)))
                .map_err(|e| {
                    BackendError::Unavailable(format!(
                        "nothing answered at {} ({e}); start your model server",
                        self.authority
                    ))
                })?;
        let head = format!(
            "POST {}/chat/completions HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\n\
             Accept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.base,
            self.authority,
            body.len()
        );
        stream
            .set_write_timeout(Some(self.timeout))
            .and_then(|()| stream.write_all(head.as_bytes()))
            .and_then(|()| stream.write_all(body))
            .map_err(|e| io_error(&e))?;
        let mut out = Vec::new();
        let mut buf = [0u8; 16 * 1024];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(BackendError::Timeout);
            }
            stream
                .set_read_timeout(Some(left))
                .map_err(|e| io_error(&e))?;
            match stream.read(&mut buf) {
                Ok(0) => return Ok(out),
                Ok(n) if out.len() + n > MAX_RESPONSE => {
                    return Err(BackendError::BadOutput("response too large".to_owned()));
                }
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(io_error(&e)),
            }
        }
    }
}

impl Backend for LocalEndpoint {
    fn complete(&self, prompt: &str) -> Result<Completion, BackendError> {
        let raw = self.exchange(&self.request_body(prompt))?;
        let (status, body) = parse_response(&raw)?;
        if status != 200 {
            let msg = clip(&String::from_utf8_lossy(&body));
            return Err(if status == 404 {
                BackendError::Unavailable(format!(
                    "HTTP 404 from {}{}/chat/completions (wrong path or model?): {msg}",
                    self.authority, self.base
                ))
            } else {
                BackendError::Failed(format!("HTTP {status}: {msg}"))
            });
        }
        parse_chat(&body)
    }

    fn describe(&self) -> String {
        format!(
            "Uses the model `{}` at http://{}{} on this machine. Only redacted text is sent, \
             and nothing leaves this machine.",
            self.model, self.authority, self.base
        )
    }
}

fn io_error(e: &std::io::Error) -> BackendError {
    match e.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => BackendError::Timeout,
        _ => BackendError::Failed(e.to_string()),
    }
}

/// `host[:port]`, IPv6 in brackets. Port defaults to 80.
fn split_host_port(authority: &str) -> Option<(&str, u16)> {
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (host, rest) = v6.split_once(']')?;
        (host, rest.strip_prefix(':'))
    } else {
        match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        }
    };
    if host.is_empty() {
        return None;
    }
    let port = match port {
        Some(p) => p.parse().ok().filter(|p| *p > 0)?,
        None => 80,
    };
    Some((host, port))
}

/// Status and body of a raw HTTP/1.1 response (`Content-Length`, chunked or
/// read-to-close).
fn parse_response(raw: &[u8]) -> Result<(u16, Vec<u8>), BackendError> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut resp = httparse::Response::new(&mut headers);
    let Ok(httparse::Status::Complete(start)) = resp.parse(raw) else {
        return Err(BackendError::BadOutput("not an HTTP response".to_owned()));
    };
    let status = resp.code.unwrap_or(0);
    let header = |name: &str| {
        resp.headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .and_then(|h| std::str::from_utf8(h.value).ok())
            .map(str::trim)
    };
    let payload = &raw[start..];
    let body = if header("transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        dechunk(payload)?
    } else if let Some(len) = header("content-length") {
        let len: usize = len
            .parse()
            .map_err(|_| BackendError::BadOutput("bad Content-Length".to_owned()))?;
        payload
            .get(..len)
            .ok_or_else(|| BackendError::BadOutput("response cut short".to_owned()))?
            .to_vec()
    } else {
        payload.to_vec()
    };
    Ok((status, body))
}

fn dechunk(mut rest: &[u8]) -> Result<Vec<u8>, BackendError> {
    let bad = || BackendError::BadOutput("bad chunked body".to_owned());
    let mut out = Vec::new();
    loop {
        let Ok(httparse::Status::Complete((skip, size))) = httparse::parse_chunk_size(rest) else {
            return Err(bad());
        };
        let size = usize::try_from(size).map_err(|_| bad())?;
        rest = &rest[skip..];
        if size == 0 {
            return Ok(out);
        }
        let chunk = rest.get(..size).ok_or_else(bad)?;
        out.extend_from_slice(chunk);
        rest = rest
            .get(size..)
            .and_then(|r| r.strip_prefix(b"\r\n"))
            .ok_or_else(bad)?;
    }
}

/// The schema'd object from an `OpenAI` chat completion. Some servers ignore
/// `response_format` and wrap the JSON in a code fence; that is accepted.
fn parse_chat(body: &[u8]) -> Result<Completion, BackendError> {
    let v: Value =
        serde_json::from_slice(body).map_err(|_| BackendError::BadOutput("not JSON".to_owned()))?;
    if let Some(msg) = v.pointer("/error/message").and_then(Value::as_str) {
        return Err(BackendError::Failed(clip(msg)));
    }
    let content = v
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .ok_or_else(|| BackendError::BadOutput("no choices[0].message.content".to_owned()))?;
    let text = content.trim();
    let text = text
        .strip_prefix("```json")
        .or_else(|| text.strip_prefix("```"))
        .and_then(|t| t.strip_suffix("```"))
        .unwrap_or(text);
    let answer = serde_json::from_str::<Value>(text.trim())
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| BackendError::BadOutput("message is not a JSON object".to_owned()))?;
    Ok(Completion {
        answer,
        cost_usd: 0.0,
    })
}

fn clip(s: &str) -> String {
    s.trim().chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    #[test]
    fn only_loopback_http_is_accepted() {
        for ok in [
            "http://localhost:11434",
            "http://127.0.0.1:8080/v1",
            "http://[::1]:1234/v1/",
            "http://127.0.0.2:80",
        ] {
            assert!(LocalEndpoint::new(ok, "m").is_ok(), "{ok}");
        }
        for bad in [
            "https://localhost:11434",
            "http://10.0.0.5:11434",
            "http://example.com:80",
            "http://localhost.evil.com:80",
            "http://:80",
            "http://localhost:0",
            "http://localhost:99999",
            "localhost:11434",
            "http://localhost:1/v1 x",
        ] {
            assert!(LocalEndpoint::new(bad, "m").is_err(), "{bad}");
        }
        assert!(LocalEndpoint::new("http://localhost:1", " ").is_err());
        let e = LocalEndpoint::new("http://localhost:11434", "m").unwrap();
        assert_eq!(e.base, "/v1");
    }

    #[test]
    fn reads_content_length_chunked_and_fenced_answers() {
        let msg = json!({"choices": [{"message": {"content": "{\"memories\": []}"}}]}).to_string();
        let plain = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{msg}",
            msg.len()
        );
        let (status, body) = parse_response(plain.as_bytes()).unwrap();
        assert_eq!(status, 200);
        assert_eq!(parse_chat(&body).unwrap().answer, json!({"memories": []}));

        let (a, b) = msg.split_at(10);
        let chunked = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{a}\r\n{:x}\r\n{b}\r\n0\r\n\r\n",
            a.len(),
            b.len()
        );
        let (_, body) = parse_response(chunked.as_bytes()).unwrap();
        assert_eq!(body, msg.as_bytes());

        let fenced =
            json!({"choices": [{"message": {"content": "```json\n{\"memories\": []}\n```"}}]});
        assert!(parse_chat(fenced.to_string().as_bytes()).is_ok());
    }

    #[test]
    fn bad_responses_are_errors_not_panics() {
        assert!(parse_response(b"garbage").is_err());
        assert!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nshort").is_err());
        assert!(
            parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n").is_err()
        );
        assert!(parse_chat(b"{}").is_err());
        assert!(parse_chat(br#"{"choices":[{"message":{"content":"not json"}}]}"#).is_err());
        assert!(matches!(
            parse_chat(br#"{"error":{"message":"model not found"}}"#),
            Err(BackendError::Failed(_))
        ));
    }

    /// One-shot server: records the request, answers with `response`.
    fn serve_once(response: String) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let handle = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut head = String::new();
            let mut len = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
                head.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            reader.get_mut().write_all(response.as_bytes()).unwrap();
            head + &String::from_utf8(body).unwrap()
        });
        (url, handle)
    }

    #[test]
    fn round_trip_sends_the_schema_and_reads_the_answer() {
        let answer = json!({"memories": [{"kind": "gotcha", "text": "t", "event": 0}]});
        let msg = json!({"choices": [{"message": {"content": answer.to_string()}}]}).to_string();
        let (url, server) = serve_once(format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{msg}",
            msg.len()
        ));
        let backend = LocalEndpoint::new(&url, "qwen2.5:7b").unwrap();
        let got = backend.complete("the prompt").unwrap();
        assert_eq!(got.answer, answer);
        let request = server.join().unwrap();
        assert!(request.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
        assert!(request.contains("\"model\":\"qwen2.5:7b\""));
        assert!(request.contains("\"json_schema\""));
        assert!(request.contains("the prompt"));
    }

    #[test]
    fn a_missing_server_or_model_stops_the_run() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let e = LocalEndpoint::new(&url, "m")
            .unwrap()
            .complete("p")
            .unwrap_err();
        assert!(e.is_fatal(), "{e}");

        let (url, server) =
            serve_once("HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\n\r\nno model!".to_owned());
        let e = LocalEndpoint::new(&url, "m")
            .unwrap()
            .complete("p")
            .unwrap_err();
        server.join().unwrap();
        assert!(e.is_fatal(), "{e}");
    }

    #[test]
    fn a_silent_server_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let hold = thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            thread::sleep(Duration::from_millis(600));
            drop(s);
        });
        let mut backend = LocalEndpoint::new(&url, "m").unwrap();
        backend.timeout = Duration::from_millis(200);
        assert_eq!(backend.complete("p").unwrap_err(), BackendError::Timeout);
        hold.join().unwrap();
    }
}
