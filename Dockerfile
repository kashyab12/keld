# Sable: run iOS simulator apps on Linux, unprivileged, arm64 or x86_64.
#
# The image holds only Sable's own MIT code: the engine, sabled, the original
# UI-profile providers and the SDK-free FirstFrame example. It contains no Apple
# files. To use Apple's real iOS runtime, mount it or import it at first start
# (see docs/deploy.md); never bake an imported runtime into an image you share.
#
# Remote clients reach it through a TLS front (Caddy) on :7480: TLS 1.3 with
# the hybrid post-quantum X25519MLKEM768 key exchange only. sabled itself
# serves plain HTTP on 127.0.0.1:7481 inside the container.
#
#   docker build -t sable https://github.com/kashyab12/keld.git
#   docker run -d --name sable -p 7480:7480 -e SABLE_TLS_NAMES=sable.example.com sable
#   docker logs sable                 # the certificate fingerprints to pin
#   docker exec sable sable demo
ARG RUST_VERSION=1.93.1
ARG CADDY_VERSION=2.11.9

# The TLS front: Caddy's release binary, pinned by version and SHA-512 (from
# caddy_${CADDY_VERSION}_checksums.txt). Built with Go 1.27, whose crypto/tls
# does the ML-KEM half of the key exchange. Sable's own code stays free of TLS.
FROM debian:bookworm-slim AS caddy
ARG CADDY_VERSION
ARG CADDY_SHA512_amd64=0e85544340290a16ce4bfb76fe7d65e9de1bf3a6e67f5ccfff30b30d27ea4c73e078077b7bf3e58ae60b6b12e44327705287059c775bca5782e8ee85ea7edd75
ARG CADDY_SHA512_arm64=9e5e76d7888542924de2c25353ae87c5f77e2a22c5b1198633cae13688922282e05383d142599205c88d8d80eee5e967d291214d7abce4835329a191b20dd6e0
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends ca-certificates curl \
 && arch=$(dpkg --print-architecture) \
 && case "$arch" in amd64) sum=$CADDY_SHA512_amd64 ;; arm64) sum=$CADDY_SHA512_arm64 ;; *) echo "no Caddy for $arch"; exit 1 ;; esac \
 && curl -fsSL -o /tmp/caddy.tar.gz "https://github.com/caddyserver/caddy/releases/download/v${CADDY_VERSION}/caddy_${CADDY_VERSION}_linux_${arch}.tar.gz" \
 && echo "$sum  /tmp/caddy.tar.gz" | sha512sum -c - \
 && tar -xzf /tmp/caddy.tar.gz -C /usr/local/bin caddy \
 && /usr/local/bin/caddy version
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
# openssl makes the front's P-384 certificate at first start and checks yours.
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends xz-utils openssl \
 && rm -rf /var/lib/apt/lists/*
COPY --from=caddy /usr/local/bin/caddy /usr/local/bin/caddy
COPY --from=build /out/bin/ /usr/local/bin/
COPY --from=build /out/share/ /usr/local/share/
COPY docker/sable-start /usr/local/bin/sable-start
COPY docker/Caddyfile /usr/local/share/sable/Caddyfile
RUN useradd --uid 10001 --create-home --home-dir /home/sable sable \
 && mkdir -p /data && chown sable:sable /data
USER 10001:10001
ENV SABLE_HOME=/data \
    SABLE_ADDR=127.0.0.1:7481 \
    SABLE_PROFILE_DIR=/usr/local/share/sable/profile
VOLUME /data
EXPOSE 7480
# sable-start runs sabled on 127.0.0.1:7481 (SABLE_ADDR, which the CLI inside
# the container uses too) with a bearer token generated into /data/token
# (`docker exec sable cat /data/token`; set SABLE_TOKEN to choose your own),
# and Caddy on :7480 in front of it. Mount your own certificate and key at
# /etc/sable/tls/cert.pem and key.pem, or let it make a P-384 one (names from
# SABLE_TLS_NAMES) and print the fingerprints to pin.
CMD ["sable-start"]
