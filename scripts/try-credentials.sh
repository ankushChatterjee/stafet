#!/usr/bin/env bash
# The credential store end to end on a throwaway board: a server that runs
# OpenBao, a sandboxed runner with no credential in its config, and a local
# HTTPS stand-in for an API that says which value it was sent. Needs `bao`
# (OpenBao 2.7+) on PATH, Postgres in STAFET_DATABASE_URL, and the
# sandbox (macOS or Linux). Every value is fake.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${STAFET_DATABASE_URL:?set it to a Postgres that may make databases}"
command -v bao >/dev/null || { echo "bao is not on PATH: github.com/openbao/openbao/releases" >&2; exit 1; }
cargo build -q -p stafet
export PATH=$PWD/target/debug:$PATH
W=$(mktemp -d); export STAFET_HOME=$W/home; mkdir "$STAFET_HOME"
admin=$STAFET_DATABASE_URL db=stafet_credentials_$$
psql "$admin" -qc "create database $db"
pids=()
cleanup() {
  for p in ${pids[@]+"${pids[@]}"}; do kill -INT "$p" 2>/dev/null || true; done
  sleep 3
  for p in ${pids[@]+"${pids[@]}"}; do kill "$p" 2>/dev/null || true; done
  psql "$admin" -qc "drop database if exists $db with (force)" 2>/dev/null || true
  rm -rf "$W"
}
trap cleanup EXIT
cd "$W"
{ openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -subj /CN=testca -days 2
  openssl req -newkey rsa:2048 -nodes -keyout leaf.key -out leaf.csr -subj /CN=api.github.com
  echo 'subjectAltName=DNS:api.github.com' > ext
  openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out leaf.pem -days 2 -extfile ext; } 2>ssl.err || { cat ssl.err >&2; exit 1; }
cat > api.py <<'P'
import http.server, ssl
KNOWN = {'Bearer fake-value-one': 'value-one', 'Bearer fake-value-two': 'value-two'}
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(s):
        b = KNOWN.get(s.headers.get('authorization', ''), 'UNKNOWN').encode()
        s.send_response(200); s.send_header('content-length', str(len(b))); s.end_headers(); s.wfile.write(b)
    def log_message(s, *a): pass
h = http.server.ThreadingHTTPServer(('127.0.0.1', 7299), H)
c = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); c.load_cert_chain('leaf.pem', 'leaf.key')
h.socket = c.wrap_socket(h.socket, server_side=True); h.serve_forever()
P
python3 api.py & pids+=($!)
stafet keys new master.key >/dev/null
export STAFET_DATABASE_URL=${admin%/*}/$db STAFET_MASTER_KEY_FILE=$W/master.key
export STAFET_LISTEN=127.0.0.1:7181 STAFET_VAULT_URL=http://127.0.0.1:7183
export STAFET_BOOTSTRAP_ADMIN=user:ada STAFET_BOOTSTRAP_FILE=$W/invite STAFET_FILES=$W/files
stafet serve >s.out 2>s.err & pids+=($!)
for _ in $(seq 200); do grep -q 'credential store is ready' s.err && break; sleep .1; done
grep -q 'credential store is ready' s.err || { tail -5 s.err >&2; exit 1; }
stafet login --url http://127.0.0.1:7181 --invite invite >/dev/null
mkdir agent; cat > agent/agent.yaml <<'Y'
name: agent:web/caller
card: { description: Calls the API. }
run:
  command: [sh, -c, 'curl -sS "$STAFET_PROXY_GITHUB_TOKEN/api.github.com/user"']
  secrets: [GITHUB_TOKEN]
Y
stafet agent apply agent
echo fake-value-one | stafet credentials set GITHUB_TOKEN --host api.github.com
stafet runner init box --agent agent:web/caller --isolation sandbox >/dev/null
printf 'proxy:\n  ca_files: [%s]\n  resolve: { api.github.com: "127.0.0.1:7299" }\n' "$W/ca.pem" >> "$STAFET_HOME/runners/box/runner.yaml"
stafet runner start box >r.log 2>&1 & pids+=($!)
expect() {
  id=$(stafet task new web "which value" --for agent:web/caller | awk '{print $2}')
  got=$(stafet task wait "$id" --timeout 30s | awk '/^outcome/{print $2}')
  [ "$got" = "$1" ] || { echo "expected $1, got $got" >&2; tail -5 r.log >&2; exit 1; }
  echo "ok  the agent's request carried $1"
}
expect value-one
echo fake-value-two | stafet credentials set GITHUB_TOKEN
expect value-two
kill -9 "$(pgrep -P "${pids[1]}" bao)"
echo "killed OpenBao; the next task waits for it"
expect value-two
if grep -rqE 'fake-value-(one|two)' "$W" --exclude=api.py; then echo "a value was written to a file" >&2; exit 1; fi
echo "ok  no value in any file"
