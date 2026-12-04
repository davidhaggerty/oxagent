#!/usr/bin/env bash
# Runs inside the container image's `smoke` stage: proves the musl artifact is
# statically linked, carries no D-Bus dependency, and completes a real
# headless `oxagent run` against a local fake provider — the hermetic-run
# contract end to end (explicit workspace, ephemeral state, env-keyed
# provider, no operator config).
set -euo pipefail

BIN=/build/target/x86_64-unknown-linux-musl/release/oxagent

echo "== static linkage =="
file "$BIN"
# ldd dialects for a static(-pie) binary: glibc >= 2.36 prints "statically
# linked"; older toolchains print "not a dynamic executable". Accept either.
if ! ldd "$BIN" 2>&1 | grep -qiE "not a dynamic executable|statically linked"; then
  echo "FAIL: binary is dynamically linked"
  ldd "$BIN" || true
  exit 1
fi

echo "== headless run against the fake provider =="
python3 /opt/smoke/fake-provider.py & PROVIDER_PID=$!
trap 'kill "$PROVIDER_PID" 2>/dev/null || true' EXIT
for _ in $(seq 1 50); do
  if curl -sf http://127.0.0.1:12440/v1/models > /dev/null; then break; fi
  sleep 0.2
done

WS=/tmp/smoke-workspace
mkdir -p "$WS"
"$BIN" run \
  --message "Reply with exactly: smoke-ok" \
  --workspace "$WS" \
  --base-url http://127.0.0.1:12440/v1 \
  --model smoke \
  --output /tmp/envelope.json > /tmp/stdout.json

python3 - <<'PY'
import json

with open("/tmp/stdout.json") as handle:
    stdout = json.load(handle)
assert stdout["schema"] == "oxagent.run.v1", stdout
assert stdout["status"] == "completed", stdout
assert stdout["final_response"], stdout
assert stdout["error"] is None, stdout
assert stdout["trajectory"], stdout
assert stdout["usage"]["total_tokens"] > 0, stdout
assert stdout["workspace"] == "/tmp/smoke-workspace", stdout

with open("/tmp/envelope.json") as handle:
    envelope = json.load(handle)
assert envelope == stdout, "output file must match stdout"

print("smoke: envelope OK — completed run, tokens", stdout["usage"]["total_tokens"])
PY

echo "smoke: all checks passed"
