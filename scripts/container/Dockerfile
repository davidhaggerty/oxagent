# Static Linux build + smoke for the headless runner (`oxagent run`).
#
# The artifact is a statically linked x86_64-unknown-linux-musl `oxagent`
# with no D-Bus dependency: the Linux secret-service keyring backend is
# optional (`llm-providers/linux-keyring`) and the musl build does not enable
# it, so the binary runs in a bare benchmark container without libdbus.
#
# Build + smoke (runs the smoke stage at image build time):
#   scripts/container/smoke.sh
# Export the static binary:
#   EXPORT=1 scripts/container/smoke.sh   # -> dist/oxagent-linux-x86_64

# linux/amd64 is load-bearing: the artifact targets x86_64-unknown-linux-musl,
# and the musl-gcc wrapper from musl-tools is the *host* architecture's — an
# arm64 build host gets an arm64 musl-gcc that cannot compile the x86_64 C
# shards (ring) and Rust code. Pin the stage so every host builds the same
# amd64 toolchain under emulation. (ARG indirection keeps the platform flag
# non-constant, which the Dockerfile linter requires.)
ARG BUILD_PLATFORM=linux/amd64
FROM --platform=$BUILD_PLATFORM rust:1-bookworm AS build
RUN apt-get update \
    && apt-get install -y --no-install-recommends musl-tools \
    && rm -rf /var/lib/apt/lists
RUN rustup target add x86_64-unknown-linux-musl
WORKDIR /build
COPY . .
RUN cargo build --release --target x86_64-unknown-linux-musl -p oxagent

# Smoke stage: static-linkage proof + a completed headless run inside this
# container against the fake provider. Fails the image build when broken.
FROM build AS smoke
COPY scripts/container/fake-provider.py /opt/smoke/fake-provider.py
COPY scripts/container/smoke-inner.sh /opt/smoke/smoke-inner.sh
RUN bash /opt/smoke/smoke-inner.sh

# Artifact stage: the bare static binary, exportable to a local dir.
FROM scratch AS artifact
COPY --from=build /build/target/x86_64-unknown-linux-musl/release/oxagent /oxagent
