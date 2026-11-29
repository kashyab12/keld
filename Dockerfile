# Sable: run iOS simulator apps on Linux, unprivileged, arm64 or x86_64.
#
# The image holds only Sable's own MIT code: the engine, sabled, the original
# UI-profile providers and the SDK-free FirstFrame example. It contains no Apple
# files. To use Apple's real iOS runtime, mount it or import it at first start
# (see docs/deploy.md); never bake an imported runtime into an image you share.
#
#   docker build -t sable .
#   docker run --rm -p 127.0.0.1:7480:7480 -e SABLE_TOKEN=dev sable
#   docker exec <ctr> sable run /usr/local/share/sable/examples/FirstFrame.app
ARG RUST_VERSION=1.93.1
FROM rust:${RUST_VERSION}-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY modules ./modules
RUN cargo build --release --locked -p sable \
 && mkdir -p /out/bin /out/share/sable/profile /out/share/sable/examples/FirstFrame.app \
 && cp target/release/sable target/release/sabled /out/bin/ \
 && cp modules/sable/fixtures/bin/firstframe/UIKit.dylib modules/sable/fixtures/bin/firstframe/Foundation.dylib \
       modules/sable/fixtures/bin/firstframe/libobjc.dylib modules/sable/fixtures/bin/firstframe/libSystem.dylib \
       /out/share/sable/profile/ \
 && cp modules/sable/fixtures/apps/FirstFrame/Info.bplist /out/share/sable/examples/FirstFrame.app/Info.plist \
 && cp modules/sable/fixtures/bin/firstframe/FirstFrame-Os-llvm /out/share/sable/examples/FirstFrame.app/FirstFrame

FROM debian:bookworm-slim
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
# Beyond loopback sabled requires a bearer token: set SABLE_TOKEN, or read the
# generated one from /data/token.
CMD ["sabled", "--listen", "0.0.0.0:7480"]
