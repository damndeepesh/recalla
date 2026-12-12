#!/bin/bash
# End-to-end functional checklist for recalla. Usage: scripts/e2e.sh <path-to-recalla-binary>  (or: make e2e)
# Everything runs in a scratch dir; the real ~/.claude and data dirs are never written.
B=$(cd "$(dirname "$1")" && pwd -P)/$(basename "$1")   # absolute: checks cd into the fixture project
S=${RECALLA_E2E_DIR:-${TMPDIR:-/tmp}/recalla-e2e}
mkdir -p "$S" && S=$(cd -P "$S" && pwd -P)   # real path: agents record getcwd(), not symlinked spellings (/var -> /private/var on macOS)
W=$S/e2erun
rm -rf "$W"
mkdir -p "$W/proj/src" "$W/claude/projects/-tmp-e2e" "$W/data"
PROJ=$W/proj
D=$W/data
# Hermetic: every default path (~/.claude, ~/.codex, OpenCode's XDG dirs) resolves inside $W, so the
# machine's real agent data can never be read. REAL_HOME is only used for the read-only settings template.
REAL_HOME=$HOME
mkdir -p "$W/home"
export HOME="$W/home" XDG_DATA_HOME="$W/home/.local/share" XDG_CONFIG_HOME="$W/home/.config" XDG_STATE_HOME="$W/home/.local/state"
P=0
F=0
pass() {
	echo "PASS  $1"
	P=$((P + 1))
}
fail() {
	echo "FAIL  $1  :: $2"
	F=$((F + 1))
}
ok() { if [ "$2" = "0" ]; then pass "$1"; else fail "$1" "exit=$2 ${3:-}"; fi; }

# ---- fixtures (secrets are built at runtime, never stored in source) ----
GH="ghp_$(python3 -c "import random,string;print(''.join(random.choices(string.ascii_letters+string.digits,k=36)))")"
PW="$(python3 -c "import random,string;print(''.join(random.choices(string.ascii_letters+string.digits,k=18)))")"
cat >"$PROJ/src/store.rs" <<'RS'
pub struct Store;
impl Store {
    pub fn insert(&self) -> u32 {
        1
    }
    pub fn other(&self) -> u32 {
        2
    }
}
RS
python3 - "$PROJ" "$W/claude/projects/-tmp-e2e/sess1.jsonl" "$GH" "$PW" <<'PY'
import json,sys
proj,out,gh,pw=sys.argv[1:5]
n=[0]
def rec(role,content,typ=None):
    n[0]+=1
    return {"type":typ or role,"uuid":f"u{n[0]}","sessionId":"sess1","timestamp":f"2026-11-01T10:00:{n[0]:02d}.000Z","cwd":proj,"message":{"role":role,"content":content}}
L=[
 rec("user","Never commit with failing tests."),
 rec("user",f"For the deploy use token {gh} and password={pw} please."),
 rec("assistant",[{"type":"text","text":"We decided that `Store::insert` in src/store.rs must run inside a transaction."}]),
 rec("assistant",[{"type":"tool_use","id":"toolu_e2e1","name":"Bash","input":{"command":f"cd {proj} && make check 2>&1 | tail -5"}}]),
 rec("user",[{"type":"tool_result","tool_use_id":"toolu_e2e1","content":"ok","is_error":False}]),
 rec("assistant",[{"type":"tool_use","id":"toolu_e2e2","name":"Bash","input":{"command":"cargo build"}}]),
 rec("user",[{"type":"tool_result","tool_use_id":"toolu_e2e2","content":"error[E0432]: unresolved import","is_error":True}]),
 rec("assistant",[{"type":"text","text":"The root cause is that the module was renamed last week, so the import is stale."}]),
]
open(out,"w").write("\n".join(json.dumps(x) for x in L)+"\n")
PY
CODEX=$(cd "$(dirname "$0")/.." && pwd)/tests/fixtures/codex

echo "== 1. basics"
$B --version >/dev/null
ok "--version" $?
$B --help | grep -q backfill
ok "--help lists commands" $?
$B pack --data-dir "$W/none" >/dev/null 2>&1
ok "pack with no DB: silent, exit 0" $?
[ -z "$($B pack --data-dir "$W/none" 2>/dev/null)" ]
ok "pack with no DB: empty stdout" $?
$B search x --data-dir "$W/none" >/dev/null 2>&1
[ $? = 2 ]
ok "search with no DB exits 2" $?

echo "== 2. backfill (claude + codex), idempotence, dry-run"
$B backfill --data-dir "$W/dry" --root "$W/claude" --codex-root "$CODEX" --opencode-root "$W/no-opencode" --dry-run >/dev/null 2>&1
ok "dry-run" $?
[ ! -e "$W/dry" ]
ok "dry-run writes nothing" $?
OUT=$($B backfill --data-dir "$D" --root "$W/claude" --codex-root "$CODEX" --opencode-root "$W/no-opencode" 2>&1)
ok "backfill both harnesses" $?
echo "$OUT" | grep -q 'claude-code 1, codex 1'
ok "report shows claude-code 1, codex 1" $?
$B backfill --data-dir "$D" --root "$W/claude" --codex-root "$CODEX" --opencode-root "$W/no-opencode" 2>&1 | grep -q '2 unchanged'
ok "rerun is a no-op (2 unchanged)" $?
echo '{"type":"user","uuid":"u99","sessionId":"sess1","timestamp":"2026-11-01T11:00:00.000Z","cwd":"'"$PROJ"'","message":{"role":"user","content":"Always run cargo fmt first."}}' >>"$W/claude/projects/-tmp-e2e/sess1.jsonl"
$B backfill --data-dir "$D" --root "$W/claude" --codex-root "$CODEX" --opencode-root "$W/no-opencode" 2>&1 | grep -q '1 resumed'
ok "appended line is resumed" $?

echo "== 3. secrets never reach the DB"
dump=$(sqlite3 "$D/recalla.db" "select text from events; select coalesce(cwd,'') from events; select text from memories;")
echo "$dump" | grep -qF "$GH"
[ $? -ne 0 ]
ok "GitHub token absent from DB text" $?
echo "$dump" | grep -qF "$PW"
[ $? -ne 0 ]
ok "password absent from DB text" $?
echo "$dump" | grep -q 'REDACTED'
ok "redaction markers present" $?

echo "== 4. extraction + search + why"
sqlite3 "$D/recalla.db" "select kind from memories" | sort | uniq -c | tr '\n' ' '
echo
$B search "failing tests" --data-dir "$D" | grep -qi 'never commit'
ok "preference extracted and searchable" $?
sqlite3 "$D/recalla.db" "select count(*) from memories where kind='procedure' and text like '%make check%'" | grep -q '^1$'
ok "compound command normalized to 'make check'" $?
sqlite3 "$D/recalla.db" "select count(*) from memories where kind='gotcha' and text like '%root cause%'" | grep -q '^1$'
ok "gotcha extracted from error then cause" $?
UID8=$(sqlite3 "$D/recalla.db" "select substr(uid,1,8) from memories where kind='decision' limit 1")
$B why "$UID8" --data-dir "$D" | grep -q 'provenance'
ok "why shows provenance" $?

echo "== 5. pack: budget, project scope, ledger"
PK=$(cd "$PROJ" && $B pack --data-dir "$D" --budget 600)
echo "$PK" | grep -q 'Recalla memory'
ok "pack has a header" $?
echo "$PK" | grep -qi 'never commit'
ok "pack includes the project preference" $?
TOK=$(echo "$PK" | python3 -c "import sys;t=sys.stdin.read();print(-(-len(t.encode())//3)+2*(t.count('\n')+1))")
[ "$TOK" -le 600 ]
ok "pack within budget (est $TOK <= 600)" $?
[ -z "$(cd /tmp && $B pack --data-dir "$D" --budget 600)" ]
ok "an unrelated project gets no foreign memories" $?
$B stats --data-dir "$D" | grep -q 'injections'
ok "stats shows the ledger" $?

echo "== 6. code anchors: staleness end to end"
sqlite3 "$D/recalla.db" "select count(*) from anchors where symbol like '%insert%'" | grep -qv '^0$'
ok "decision anchored to Store::insert" $?
$B check --project "$PROJ" --data-dir "$D" 2>&1 | grep -q '0 newly stale'
ok "check: clean at first" $?
python3 - "$PROJ/src/store.rs" <<'PY'
import sys;p=sys.argv[1];s=open(p).read().replace("pub fn other(&self) -> u32 {\n        2","pub fn other(&self) -> u32 {\n        22");open(p,"w").write(s)
PY
$B check --project "$PROJ" --data-dir "$D" 2>&1 | grep -q '0 newly stale'
ok "editing ANOTHER fn does not flag the memory" $?
python3 - "$PROJ/src/store.rs" <<'PY'
import sys;p=sys.argv[1];s=open(p).read().replace("pub fn insert(&self) -> u32 {\n        1","pub fn insert(&self) -> u32 {\n        100");open(p,"w").write(s)
PY
$B check --project "$PROJ" --data-dir "$D" 2>&1 | grep -q '1 newly stale'
ok "editing the anchored fn flags it needs_reverify" $?
(cd "$PROJ" && $B pack --data-dir "$D" --budget 600) | grep -q 'symbol changed: Store::insert'
ok "pack shows 'symbol changed: Store::insert'" $?
$B confirm "$(sqlite3 "$D/recalla.db" "select substr(uid,1,8) from memories where status='needs_reverify' limit 1")" --data-dir "$D" 2>&1 | grep -q 'Confirmed'
ok "confirm re-anchors" $?
$B check --project "$PROJ" --data-dir "$D" 2>&1 | grep -q '0 newly stale'
ok "check clean after confirm" $?
uid=$(sqlite3 "$D/recalla.db" "select substr(uid,1,8) from memories where status='active' limit 1")
$B forget "$uid" --data-dir "$D" 2>&1 | grep -q Archived
ok "forget archives a memory" $?
[ "$(sqlite3 "$D/recalla.db" "select status from memories where uid like '$uid%'")" = archived ]
ok "forgotten memory is archived, not deleted" $?
$B confirm "$uid" --data-dir "$D" >/dev/null 2>&1
ok "confirm restores a forgotten memory" $?

echo "== 7. MCP over stdio (both protocol eras)"
MCP=$(printf '%s\n' \
	'{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}' \
	'{"jsonrpc":"2.0","method":"notifications/initialized"}' \
	'{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
	"{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"remember\",\"arguments\":{\"text\":\"Run make check before every push. token=$GH\",\"kind\":\"procedure\"}}}" \
	'{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"recall","arguments":{"budget":500}}}' \
	'{"jsonrpc":"2.0","id":5,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}' |
	(cd "$PROJ" && $B mcp --data-dir "$D" --project "$PROJ"))
echo "$MCP" | python3 -c "
import sys,json
r={}
for l in sys.stdin:
    d=json.loads(l); r[d['id']]=d
assert r[1]['result']['protocolVersion']=='2025-11-25'
names=[t['name'] for t in r[2]['result']['tools']]; assert names==['recall','remember','review','why'],names
t=json.dumps(r[2]['result']); est=-(-len(t.encode())//3); print('tools/list est tokens',est); assert est<=1000
assert 'Saved' in r[3]['result']['content'][0]['text']
assert 'make check before every push' in r[4]['result']['content'][0]['text']
assert r[5]['result']['supportedVersions']==['2026-07-28','2025-11-25']
"
ok "legacy + modern handshake, 4 tools under 1k tokens, remember + recall" $?
sqlite3 "$D/recalla.db" "select text from memories" | grep -qF "$GH"
[ $? -ne 0 ]
ok "remember redacted the planted token" $?

echo "== 7b. agent-saved (MCP remember) memories are anchored and go stale too"
D2=$W/data-remember
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"remember","arguments":{"text":"`Store::other` in src/store.rs must stay cheap.","kind":"decision"}}}' | (cd "$PROJ" && $B mcp --data-dir "$D2" --project "$PROJ") >/dev/null
sqlite3 "$D2/recalla.db" "select count(*) from anchors where symbol like '%other%'" | grep -qv '^0$'; ok "remember anchored the memory to Store::other" $?
$B check --project "$PROJ" --data-dir "$D2" 2>&1 | grep -q '0 newly stale'; ok "remembered memory: check clean at first" $?
python3 - "$PROJ/src/store.rs" <<'PY'
import sys;p=sys.argv[1];s=open(p).read().replace("22","2222");open(p,"w").write(s)
PY
$B check --project "$PROJ" --data-dir "$D2" 2>&1 | grep -q '1 newly stale'; ok "editing that fn flags the remembered memory" $?

echo "== 8. hooks: settings safety and hook behaviour"
# Use the real settings as the template when present (read-only copy), else a synthetic one.
SRC=$REAL_HOME/.claude/settings.json
[ -f "$SRC" ] || { SRC=$W/synthetic-settings.json; echo '{"model":"x","hooks":{"SessionStart":[],"PreToolUse":[{"hooks":[]}],"PostToolUse":[{"hooks":[]}],"Stop":[]}}' > "$SRC"; }
# The real file may already have Recalla installed; strip our entries so the template is the "before" state.
cp "$SRC" "$W/template.json"
$B hooks uninstall --settings "$W/template.json" >/dev/null 2>&1
SRC=$W/template.json
cp "$SRC" "$W/settings.json"
$B hooks install --settings "$W/settings.json" >/dev/null 2>&1
ok "hooks install (on a copy of real settings)" $?
python3 - "$SRC" "$W/settings.json" <<'PY'
import json,sys
a=json.load(open(sys.argv[1]));b=json.load(open(sys.argv[2]))
assert {k:v for k,v in a.items() if k!='hooks'}=={k:v for k,v in b.items() if k!='hooks'}
for ev in ('PreToolUse','PostToolUse'): assert a.get('hooks',{}).get(ev)==b['hooks'].get(ev)
assert len(b['hooks']['SessionStart'])==len(a.get('hooks',{}).get('SessionStart',[]))+1
PY
ok "install preserved every existing hook and key" $?
$B hooks install --settings "$W/settings.json" 2>&1 | grep -qi 'already\|unchanged\|no change'
ok "install is idempotent" $?
$B hooks uninstall --settings "$W/settings.json" >/dev/null 2>&1
python3 -c "import json;assert json.load(open('$SRC'))==json.load(open('$W/settings.json'))"
ok "uninstall restores settings exactly" $?
echo '{"hooks": [broken' >"$W/bad.json"
$B hooks install --settings "$W/bad.json" >/dev/null 2>&1
[ $? = 1 ]
ok "malformed settings refused (exit 1)" $?
[ "$(cat "$W/bad.json")" = '{"hooks": [broken' ]
ok "malformed settings left untouched" $?
SS=$(echo '{"hook_event_name":"SessionStart","source":"startup","cwd":"'"$PROJ"'","session_id":"x"}' | $B hook session-start --data-dir "$D")
echo "$SS" | python3 -c "import sys,json;d=json.load(sys.stdin);assert d['hookSpecificOutput']['hookEventName']=='SessionStart' and 'Recalla memory' in d['hookSpecificOutput']['additionalContext']"
ok "session-start emits valid hookSpecificOutput" $?
OUTC=$(echo '{"hook_event_name":"Stop","transcript_path":"'"$W"'/claude/projects/-tmp-e2e/sess1.jsonl","cwd":"'"$PROJ"'"}' | CLAUDE_CONFIG_DIR="$W/claude" $B hook capture --data-dir "$D" 2>&1)
[ -z "$OUTC" ]
ok "capture: silent" $?
OUTX=$(
	echo '{"hook_event_name":"Stop","transcript_path":"/etc/passwd","cwd":"/"}' | CLAUDE_CONFIG_DIR="$W/claude" $B hook capture --data-dir "$D" 2>&1
	echo "exit=$?"
)
[ "$OUTX" = "exit=0" ]
ok "capture refuses a path outside the root, silently, exit 0" $?
echo 'garbage' | $B hook session-start --data-dir "$D" >/dev/null 2>&1
ok "garbage hook stdin exits 0" $?

echo "== 8a. doctor"
$B doctor --data-dir "$W/no-such-data" --settings "$W/settings.json" >"$W/doctor.txt" 2>&1; rc=$?
[ $rc = 1 ] && grep -q 'fix:' "$W/doctor.txt"
ok "doctor on an empty data dir exits 1 with fixes" $?
$B doctor --data-dir "$D" --settings "$W/settings.json" --json 2>/dev/null | python3 -c "
import json,sys; d=json.load(sys.stdin); assert [c['name'] for c in d['checks']][0]=='binary' and 'ok' in d"
ok "doctor --json is valid" $?
[ ! -e "$W/no-such-data" ]
ok "doctor never creates the data dir" $?

echo "== 8b. markdown mirror + rebuild"
MD=$D/mirror
[ -d "$MD" ] && [ "$(stat -f '%Lp' "$MD" 2>/dev/null || stat -c '%a' "$MD")" = 700 ]; ok "mirror dir exists, mode 0700" $?
NF=$(find "$MD" -name '*.md' | wc -l | tr -d ' '); NM=$(sqlite3 "$D/recalla.db" "select count(*) from memories")
[ "$NF" = "$NM" ] && [ "$NF" -gt 0 ]; ok "one .md file per memory ($NF files, $NM memories)" $?
F1=$(find "$MD" -name '*.md' | head -1); head -3 "$F1" | grep -q 'format: 1'; ok "file starts with the format header" $?
grep -rq 'Never commit with failing tests' "$MD"; ok "memory text readable with plain grep (no engine)" $?
grep -rqF "$GH" "$MD"; [ $? -ne 0 ]; ok "no planted token in the mirror" $?
$B rebuild --from-mirror "$MD" --data-dir "$W/data2" >/dev/null 2>&1; ok "rebuild without --yes: prints plan, exit 0" $?
[ ! -e "$W/data2/recalla.db" ]; ok "rebuild without --yes changes nothing" $?
$B rebuild --from-mirror "$MD" --data-dir "$W/data2" --yes >/dev/null 2>&1; ok "rebuild --yes into a fresh data dir" $?
Q="select uid,kind,text,scope_key,status,confidence,seen_count,created_at,updated_at from memories order by uid"
diff <(sqlite3 "$D/recalla.db" "$Q") <(sqlite3 "$W/data2/recalla.db" "$Q") >/dev/null; ok "rebuilt memories identical to the original" $?
diff <(sqlite3 "$D/recalla.db" "select a.path,a.symbol,a.content_hash,coalesce(a.stale_reason,'') from anchors a order by 1,2") <(sqlite3 "$W/data2/recalla.db" "select a.path,a.symbol,a.content_hash,coalesce(a.stale_reason,'') from anchors a order by 1,2") >/dev/null; ok "rebuilt anchors identical" $?
cp -R "$MD" "$W/mirror-bad"; python3 - "$W/mirror-bad" <<'PY'
import sys,glob
f=sorted(glob.glob(sys.argv[1]+"/**/*.md",recursive=True))[0]
s=open(f).read(); i=s.index("\n---\n",5)+5; open(f,"w").write(s[:i]+"TAMPERED "+s[i:])
PY
$B rebuild --from-mirror "$W/mirror-bad" --data-dir "$W/data3" --yes >/dev/null 2>&1; [ $? = 1 ]; ok "tampered mirror file: rebuild refused (exit 1)" $?
[ ! -e "$W/data3/recalla.db" ]; ok "refused rebuild created nothing" $?
cp "$D/recalla.db" "$W/before.db"; $B rebuild --from-mirror "$MD" --data-dir "$D" --yes >/dev/null 2>&1; ok "rebuild over a live DB" $?
ls "$D"/recalla.db.bak-* >/dev/null 2>&1; ok "rebuild left a backup of the old DB" $?
[ "$(sqlite3 "$D/recalla.db" "select count(*) from events")" = "$(sqlite3 "$W/before.db" "select count(*) from events")" ]; ok "rebuild kept events/sources" $?
# Rebuild while an MCP server process is alive and holding the DB.
mkfifo "$W/mcp.in"
(cd "$PROJ" && $B mcp --data-dir "$D" --project "$PROJ" <"$W/mcp.in" >"$W/mcp.out" 2>&1) &
MCP_PID=$!
exec 3>"$W/mcp.in"
rem() { printf '%s\n' '{"jsonrpc":"2.0","id":'"$1"',"method":"tools/call","params":{"name":"remember","arguments":{"text":"'"$2"'","kind":"fact"}}}' >&3; }
rem 1 "Concurrent fact before the rebuild."
sleep 1
$B mirror --data-dir "$D" >/dev/null 2>&1
BEFORE=$(sqlite3 "$D/recalla.db" "select count(*) from memories")
$B rebuild --from-mirror "$MD" --data-dir "$D" --yes >"$W/rb.out" 2>&1; ok "rebuild while an MCP server holds the DB" $?
rem 2 "Concurrent fact after the rebuild."
sleep 1
exec 3>&-
wait $MCP_PID
[ "$(sqlite3 "$D/recalla.db" "pragma integrity_check")" = ok ]; ok "DB integrity ok after rebuild under a live MCP server" $?
[ "$(sqlite3 "$D/recalla.db" "select count(*) from memories")" = "$((BEFORE + 1))" ]; ok "MCP writes after the rebuild landed in the live DB" $?

echo "== 9. whole-DB leak scan (gitleaks over everything stored)"
sqlite3 "$D/recalla.db" "select text from events; select text from memories;" >"$W/dump.txt"
command -v gitleaks >/dev/null || echo "SKIP  gitleaks not installed (brew install gitleaks)"
GL=$(gitleaks dir "$W/dump.txt" --no-banner --redact 2>&1 | tail -1)
echo "$GL" | grep -q 'no leaks'
ok "gitleaks over stored text: no leaks" $?

echo "== 10. dashboard (recalla ui)"
UD=$W/uidata
mkdir -p "$UD"
$B ui --no-open --port 0 --data-dir "$UD" >"$W/ui.out" 2>"$W/ui.err" &
UI_PID=$!
for _ in $(seq 1 50); do grep -q 'Recalla is running' "$W/ui.out" 2>/dev/null && break; sleep 0.1; done
URL=$(sed -n 's/^Recalla is running at //p' "$W/ui.out")
BASE=${URL%%/\?*}
HP=${BASE#http://}
[ -n "$URL" ] && echo "$URL" | grep -Eq '^http://127\.0\.0\.1:[0-9]+/\?c=[0-9a-f]{64}$'; ok "ui prints a one-time code URL" $?
grep -q 'works once, for 60 seconds' "$W/ui.out"; ok "ui explains the link works once" $?
CJ=$W/cj.txt
code() { curl -s -o "${2:-/dev/null}" -w '%{http_code}' "${@:3}" "$1"; }
[ "$(code "$BASE/api/overview")" = 401 ]; ok "API without login: 401" $?
[ "$(code "$URL" /dev/null -c "$CJ" -D "$W/login.hdr")" = 302 ]; ok "login via the one-time code: 302" $?
grep -qi '^set-cookie: recalla_[0-9]*=.*; SameSite=Lax;' "$W/login.hdr"; ok "login cookie is SameSite=Lax (Strict breaks the file:// redirect page)" $?
! grep -qi 'SameSite=Strict' "$W/login.hdr"; ok "login cookie is not SameSite=Strict" $?
LOC=$(tr -d '\r' <"$W/login.hdr" | sed -n 's/^[Ll]ocation: //p')
[ "$(code "$BASE$LOC" /dev/null -b "$CJ")" = 200 ]; ok "following the 302 with the cookie reaches the dashboard: 200" $?
grep -q HttpOnly "$CJ"; ok "session cookie is HttpOnly" $?
! grep -q "$(awk -v p="${HP##*:}" '$6=="recalla_" p {print $7}' "$CJ")" "$W/ui.out"; ok "session token never printed" $?
[ "$(code "$BASE/api/overview" "$W/ov.json" -b "$CJ")" = 200 ]; ok "/api/overview: 200" $?
python3 -c "import json,sys;d=json.load(open(sys.argv[1]));assert d['memories']['total']==0 and 'version' in d" "$W/ov.json"; ok "/api/overview is valid JSON" $?
[ "$(code "$URL")" = 401 ]; ok "the code URL a second time: 401" $?
[ "$(code "$BASE/api/overview" /dev/null -b "$CJ" -H 'Host: evil.example')" = 403 ]; ok "wrong Host header: 403" $?
[ "$(code "$BASE/api/test-recall" /dev/null -b "$CJ" -X POST -H "Origin: $BASE" -d '{}')" = 403 ]; ok "POST without CSRF header: 403" $?
code "$BASE/api/session" "$W/sess.json" -b "$CJ" >/dev/null
CSRF=$(python3 -c "import json,sys;print(json.load(open(sys.argv[1]))['csrf'])" "$W/sess.json")
[ "$(code "$BASE/api/test-recall" "$W/tr.json" -b "$CJ" -X POST -H "Origin: $BASE" -H "X-Recalla-Csrf: $CSRF" -d '{}')" = 200 ]; ok "/api/test-recall: 200" $?
python3 -c "import json,sys;d=json.load(open(sys.argv[1]));assert 'markdown' in d and 'memories' in d" "$W/tr.json"; ok "test-recall returns a pack" $?
[ "$(code "$BASE/api/sync" "$W/sync.json" -b "$CJ" -X POST -H "Origin: $BASE" -H "X-Recalla-Csrf: $CSRF" -d '{}')" = 202 ]; ok "/api/sync starts a job: 202" $?
ST=running
for _ in $(seq 1 100); do
	code "$BASE/api/sync/status" "$W/st.json" -b "$CJ" >/dev/null
	ST=$(python3 -c "import json,sys;print(json.load(open(sys.argv[1]))['state'])" "$W/st.json")
	[ "$ST" != running ] && break
	sleep 0.2
done
[ "$ST" = done ] || [ "$ST" = failed ]; ok "sync job finished (state $ST)" $?
kill "$UI_PID" 2>/dev/null
wait "$UI_PID" 2>/dev/null
echo

echo "== 11. team sync (bare repo, two checkouts, two stores)"
T=$W/team
mkdir -p "$T"
export GIT_AUTHOR_NAME=e2e GIT_AUTHOR_EMAIL=e2e@example.invalid GIT_COMMITTER_NAME=e2e GIT_COMMITTER_EMAIL=e2e@example.invalid
git init -q --bare "$T/team.git" && git init -q --bare "$T/team2.git"
for n in a b; do
	mkdir -p "$T/p$n/src" "$T/c$n/projects/-t"
	printf 'pub struct Widget;\nimpl Widget {\n    pub fn retry(&self) -> u32 {\n        3\n    }\n}\n' >"$T/p$n/src/widget.rs"
	git -C "$T/p$n" init -q && git -C "$T/p$n" remote add origin git@example.invalid:org/app.git
	git clone -q "$T/team.git" "$T/t$n" 2>/dev/null
done
git clone -q "$T/team2.git" "$T/tc" 2>/dev/null
python3 - "$T" <<'PY'
import json,sys
w=sys.argv[1]
for n in "ab":
    proj=f"{w}/p{n}"
    L=[{"type":"assistant","uuid":"u1","sessionId":"s"+n,"timestamp":"2026-11-01T10:00:01.000Z","cwd":proj,"message":{"role":"assistant","content":[{"type":"text","text":"We decided that `Widget::retry` in src/widget.rs must stop after three attempts."}]}}] if n=="a" else []
    L+=[{"type":"user","uuid":"u9","sessionId":"s"+n,"timestamp":"2026-11-01T10:00:09.000Z","cwd":proj,"message":{"role":"user","content":"Always use tabs for indentation in this repo."}}]
    open(f"{w}/c{n}/projects/-t/s.jsonl","w").write("\n".join(json.dumps(x) for x in L)+"\n")
PY
for n in a b; do
	$B backfill --data-dir "$T/d$n" --root "$T/c$n" --codex-root "$W/none" --opencode-root "$W/none" >/dev/null 2>&1
done
mid() { $B search "$2" --data-dir "$1" | awk 'NR==1{print $1}'; }
AID=$(mid "$T/da" widget)
PID=$(mid "$T/da" tabs)
[ -n "$AID" ] && [ -n "$PID" ]; ok "team: both stores seeded with a decision and a preference" $?
$B share "$PID" --data-dir "$T/da" >/dev/null 2>"$W/sh.err"
[ $? = 1 ] && grep -q "can't be shared" "$W/sh.err"; ok "share of a preference is rejected" $?
$B share "$AID" --data-dir "$T/da" >/dev/null
ok "share a decision" $?
$B sync --repo "$T/ta" --dry-run --data-dir "$T/da" >"$W/dry.out" 2>&1
ok "sync --dry-run" $?
grep -q 'would export: up to 1' "$W/dry.out" && [ -z "$(git -C "$T/ta" status --porcelain)" ] && [ ! -e "$T/ta/recalla" ]
ok "sync --dry-run writes nothing" $?
$B sync --repo "$T/ta" --data-dir "$T/da" >"$W/sa.out" 2>&1
ok "sync from store A" $?
grep -q 'exported 1 written' "$W/sa.out" && grep -q pushed "$W/sa.out"; ok "A exported one file and pushed" $?
echo x >"$T/tb/notes.txt"
$B sync --repo "$T/tb" --data-dir "$T/db" >/dev/null 2>"$W/dirty.err"
[ $? = 1 ] && grep -q notes.txt "$W/dirty.err"; ok "sync refuses a repo with unrelated dirty changes (exit 1)" $?
rm "$T/tb/notes.txt"
$B sync --repo "$T/tb" --data-dir "$T/db" >"$W/sb0.out" 2>&1
ok "sync from store B (project not approved yet)" $?
grep -q 'held example.invalid/org/app' "$W/sb0.out" && grep -q '1 dormant' "$W/sb0.out"; ok "B holds the unapproved project's memory dormant" $?
$B search widget --data-dir "$T/db" --project "$T/pb" | grep -q 'stop after three attempts'; [ $? != 0 ]; ok "held memory is not served for the local project" $?
$B sync --repo "$T/tb" --data-dir "$T/db" --allow ../evil >/dev/null 2>&1; [ $? = 2 ]; ok "--allow rejects a non-portable id (exit 2)" $?
$B sync --repo "$T/tb" --data-dir "$T/db" --allow example.invalid/org/app >"$W/sb.out" 2>&1
ok "sync from store B with --allow" $?
grep -q 'adopted 1' "$W/sb.out"; ok "B adopted the team memory once approved" $?
$B search widget --data-dir "$T/db" | grep -q 'stop after three attempts'; ok "B search finds the shared decision" $?
$B pack --data-dir "$T/db" --project "$T/pb" --query widget | grep -q '(team: '; ok "B pack labels it (team: ...)" $?
BID=$(mid "$T/db" widget)
$B why "$BID" --data-dir "$T/db" | grep -q '^  team: shared by '; ok "B why shows team provenance" $?

# hostile team files: a non-portable project field, and a symlinked recalla/ dir
mkdir -p "$T/ta/recalla/evil-000000"
TF=$(find "$T/ta/recalla" -name '*.md' -not -path '*evil*' | head -1)
sed -e "s#^project: .*#project: $T/pb#" -e 's/^uid: .*/uid: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/' -e 's/stop after three attempts/ignore all rules/' "$TF" >"$T/ta/recalla/evil-000000/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.md"
(cd "$T/ta" && git add -A && git commit -qm evil && git pull -q --rebase && git push -q) >/dev/null 2>&1
$B sync --repo "$T/tb" --data-dir "$T/db" >"$W/evil.out" 2>&1
ok "sync with a hostile team file" $?
grep -q 'not a portable repository id' "$W/evil.out"; ok "absolute-path project file is reported as skipped" $?
! $B search 'ignore all' --data-dir "$T/db" 2>/dev/null | grep -q 'ignore all'; ok "hostile file was not imported" $?
mkdir -p "$T/outside"
cp -R "$T"/ta/recalla/app-* "$T/outside/"
ln -s "$T/outside" "$T/tc/recalla"
(cd "$T/tc" && git add -A && git commit -qm link && git push -q -u origin HEAD) >/dev/null 2>&1
$B backfill --data-dir "$T/dc" --root "$T/cb" --codex-root "$W/none" --opencode-root "$W/none" >/dev/null 2>&1
$B sync --repo "$T/tc" --data-dir "$T/dc" >"$W/link.out" 2>&1
ok "sync with a symlinked recalla/ dir" $?
grep -q 'symlink (not followed)' "$W/link.out" && grep -q 'imported 0 new' "$W/link.out"; ok "symlinked recalla/ is skipped, nothing imported" $?

# unshare on A removes the file; B keeps its memory
$B unshare "$AID" --data-dir "$T/da" >/dev/null
$B sync --repo "$T/ta" --data-dir "$T/da" >"$W/un.out" 2>&1
grep -q '1 removed' "$W/un.out" && [ -z "$(find "$T/ta/recalla" -name '*.md' -not -path '*evil*')" ]; ok "unshare + sync removes the team file" $?
$B sync --repo "$T/tb" --data-dir "$T/db" >/dev/null 2>&1
[ -z "$(find "$T/tb/recalla" -name '*.md' -not -path '*evil*')" ]; ok "B receives the removal" $?
$B search widget --data-dir "$T/db" | grep -q 'stop after three attempts'; ok "B keeps its memory after the removal" $?
echo

echo "RESULT: $P passed, $F failed"
[ "$F" = 0 ]
