# Sable: run iOS simulator apps on Linux, unprivileged, arm64 or x86_64.
#
# The image holds only Sable's own MIT code: the engine, sabled, the original
# UI-profile providers and the SDK-free FirstFrame example. It contains no Apple
# files. To use Apple's real iOS runtime, mount it or import it at first start
# (see docs/deploy.md); never bake an imported runtime into an image you share.
#
# Remote clients reach it through a TLS front (nginx with Debian 13's OpenSSL
# 3.5) on :7480: TLS 1.3 with AES-256-GCM or ChaCha20-Poly1305, hybrid
# post-quantum key exchange only, and ML-DSA-65 certificates with a P-384
# fallback for clients without ML-DSA. sabled
# itself serves plain HTTP on 127.0.0.1:7481 inside the container.
#
#   docker build -t sable https://github.com/kashyab12/keld.git
#   docker run -d --name sable -p 7480:7480 -e SABLE_TLS_NAMES=sable.example.com sable
#   docker logs sable                 # the certificate fingerprints to pin
#   docker exec sable sable demo
ARG RUST_VERSION=1.93.1

# Trixie in both stages, so the binaries link against the glibc they run on.
FROM rust:${RUST_VERSION}-trixie AS build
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

FROM debian:trixie-slim
# xz is the one tool a .xip import needs (Sable reads xar, pbzx and cpio itself).
# nginx is the TLS front. It and the openssl tool (which makes the front's
# certificates at first start and checks yours) use Debian 13's OpenSSL 3.5,
# which does ML-KEM key exchange and ML-DSA signatures. Sable's code has no TLS.
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends xz-utils openssl nginx \
 && rm -rf /var/lib/apt/lists/* /etc/nginx/sites-enabled/* \
 && openssl version | grep -q '^OpenSSL 3\.[5-9]'
COPY --from=build /out/bin/ /usr/local/bin/
COPY --from=build /out/share/ /usr/local/share/
COPY docker/sable-start /usr/local/bin/sable-start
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
# and nginx on :7480 in front of it. Mount your own certificate and key at
# /etc/sable/tls/cert.pem and key.pem (and optionally mldsa-cert.pem and
# mldsa-key.pem), or let it make an ML-DSA-65 and a P-384 chain (names from
# SABLE_TLS_NAMES) and print the fingerprints to pin.
CMD ["sable-start"]
