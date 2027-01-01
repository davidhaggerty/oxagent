#!/usr/bin/env bash
# Run the real gate in a disposable workspace. Shell functions inject failures
# into this child only, without changing PATH or the checkout's manifests.
set -euo pipefail
fixture=$(mktemp -d)
trap 'rm -rf "$fixture"' EXIT
mkdir -p "$fixture/scripts" "$fixture/crates/gateway" "$fixture/crates/cli"
cp scripts/check-architecture.sh "$fixture/scripts/"

cargo() {
  cat metadata.json
}

jq() {
  case $scenario in
    missing) return 127 ;;
    partial)
      if [[ $2 == --arg ]]; then
        printf 'shared\t/shared\n'
        return 5
      fi ;;
  esac
  command jq "$@"
}

failures=0
check() {
  local scenario=$1 expected=$2 message=$3 code=0
  scenario="$scenario" bash -c "$(declare -f cargo jq)
    source \"\$1\" --enforce all" fixture "$fixture/scripts/check-architecture.sh" \
    >"$fixture/result" 2>&1 || code=$?
  if [[ $code != "$expected" ]] || ! grep -Fq "$message" "$fixture/result"; then
    printf '%s: expected %s (%s), got %s\n' "$scenario" "$expected" "$message" "$code" >&2
    cat "$fixture/result" >&2
    failures=$((failures + 1))
  fi
}

metadata() {
  printf '{"packages":[{"name":"gateway","dependencies":%s},{"name":"oxagent","dependencies":%s},{"name":"shared","dependencies":[]},{"name":"forbidden","dependencies":[]}]}' "$1" "$2" >"$fixture/metadata.json"
}
metadata '[]' '[]'
check empty 0 'no violations'
check missing 2 'check-architecture:'
check partial 2 'check-architecture:'
printf '{' >"$fixture/metadata.json"
check malformed 2 'check-architecture:'
printf '{"packages":[{"name":"shared","dependencies":[]}]}' >"$fixture/metadata.json"
check absent 2 "check-architecture:"
metadata '[{"name":"shared","path":"/shared"}]' '[]'
check allowed 0 'no violations'
bad='[{"name":"forbidden","path":"/forbidden"}]'
metadata "$bad" '[]'
check forbidden 1 'FAIL [dep-gateway]'
metadata '[]' "$bad"
check cli 1 'FAIL [dep-cli]'
exit "$failures"
