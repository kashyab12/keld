# Sable: run iOS simulator apps on Linux, unprivileged, arm64 or x86_64.
#
# The image holds only Sable's own MIT code: the engine, sabled, the original
# UI-profile providers and the SDK-free FirstFrame example. It contains no Apple
# files. To use Apple's real iOS runtime, mount it or import it at first start
# (see docs/deploy.md); never bake an imported runtime into an image you share.
#
#   docker build -t sable https://github.com/kashyab12/keld.git
#   docker run -d --name sable -p 127.0.0.1:7480:7480 sable
#   docker exec sable sable demo
ARG RUST_VERSION=1.93.1
FROM rust:${RUST_VERSION}-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock AGENTS.md llms.txt ./
COPY modules ./modules
COPY docs ./docs
RUN cargo build --release --locked -p sable \
 && mkdir -p /out/bin /out/share/sable/profile /out/share/sable/examples/FirstFrame.app \
 && cp target/release/sable target/release/sabled /out/bin/ \
 && cp modules/sable/fixtures/bin/firstframe/UIKit.dylib modules/sable/fixtures/bin/firstframe/Foundation.dylib \
       modules/sable/fixtures/bin/firstframe/libobjc.dylib modules/sable/fixtures/bin/firstframe/libSystem.dylib \
       /out/share/sable/profile/ \
 && cp modules/sable/fixtures/apps/FirstFrame/Info.bplist /out/share/sable/examples/FirstFrame.app/Info.plist \
 && cp modules/sable/fixtures/bin/firstframe/FirstFrame-Os-llvm /out/share/sable/examples/FirstFrame.app/FirstFrame \
 && mkdir -p /out/share/sable/docs/docs && cp AGENTS.md llms.txt /out/share/sable/docs/ && cp docs/*.md /out/share/sable/docs/docs/

FROM debian:bookworm-slim
# xz is the one tool a .xip import needs (Sable reads xar, pbzx and cpio itself).
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends xz-utils \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /out/bin/ /usr/local/bin/
COPY --from=build /out/share/ /usr/local/share/
RUN useradd --uid 10001 --create-home --home-dir /home/sable sable \
 && mkdir -p /data && chown sable:sable /data
USER 10001:10001
ENV SABLE_HOME=/data \
    SABLE_ADDR=127.0.0.1:7480 \
    SABLE_PROFILE_DIR=/usr/local/share/sable/profile
VOLUME /data
EXPOSE 7480
# Beyond loopback sabled refuses to start without a bearer token. By default it
# generates one into /data/token (`docker exec sable cat /data/token`); the CLI
# inside the container reads it from there. Set SABLE_TOKEN to choose your own.
CMD ["sabled", "--listen", "0.0.0.0:7480", "--token", "generate"]
