#!/usr/bin/env bash
# Build + smoke the static musl headless runner (program WS-K).
#
#   scripts/container/smoke.sh            # build image, run the smoke stage
#   EXPORT=1 scripts/container/smoke.sh   # also export dist/oxagent-linux-x86_64
#
# The smoke stage proves, inside the container: the binary is statically
# linked with no D-Bus dependency, and a real `oxagent run` completes against
# a local fake provider with a well-formed `oxagent.run.v1` envelope on stdout
# and an identical --output file.
set -euo pipefail
cd "$(dirname "$0")/../.."

docker build -f scripts/container/Dockerfile --target smoke -t oxagent-headless-smoke.

if [[ "${EXPORT:-0}" == "1" ]]; then
  mkdir -p dist
  docker build -f scripts/container/Dockerfile --target artifact --output type=local,dest=dist.
  mv dist/oxagent dist/oxagent-linux-x86_64
  echo "artifact: dist/oxagent-linux-x86_64"
fi
