use std::process::ExitCode;

/// Stack for the thread that runs the CLI. Debug builds need more than the
/// 1 MB Windows gives the main thread (D-046); release builds need far less.
const STACK_BYTES: usize = 8 * 1024 * 1024;

fn main() -> ExitCode {
    let worker = std::thread::Builder::new()
        .name("recalla".to_owned())
        .stack_size(STACK_BYTES)
        .spawn(|| {
            recalla::cli::run(
                std::env::args_os(),
                &mut std::io::stdout().lock(),
                &mut std::io::stderr().lock(),
            )
        });
    match worker.map(std::thread::JoinHandle::join) {
        Ok(Ok(code)) => ExitCode::from(code),
        Ok(Err(panic)) => std::panic::resume_unwind(panic),
        Err(e) => {
            eprintln!("recalla: cannot start: {e}");
            ExitCode::FAILURE
        }
    }
}
