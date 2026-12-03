# The sable build image: everything `sable build` runs, for linux/arm64 and
# linux/amd64. It holds no Apple files. Import an SDK at run time:
#   docker run -v /path/to/Xcode.app:/xcode:ro -v sable-home:/root/.sable IMAGE \
#     sable sdk import /xcode --accept-apple-license
# Build context: the repository root.
#   docker build -f modules/sable-build/Dockerfile -t sable-build .
FROM rust:1.93.1-bookworm AS rust
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY modules ./modules
RUN cargo build --release --bin sable && cp target/release/sable /sable

FROM swift:6.4.3-bookworm AS tools
# OpenAppleMacros (MIT): open SwiftUIMacros/PreviewsMacros/FoundationModelsMacros, plus
# SwiftDataMacros, AppIntentsMacros and FoundationMacros (swift-foundation's, built for
# Apple's Foundation) from patches/openapplemacros-modules.patch.
COPY modules/sable-build/tools/patches/openapplemacros-*.patch /patches/
RUN git clone https://github.com/xtool-org/OpenAppleMacros /oam && cd /oam && \
    git checkout b29af51df1f1d6d4168c73955ad247ca1d1866ad && \
    git apply /patches/openapplemacros-entry-optional.patch && \
    git apply /patches/openapplemacros-modules.patch && \
    git clone --depth 1 --branch swift-6.4.3-RELEASE https://github.com/swiftlang/swift-foundation /sf && \
    cp /sf/Sources/FoundationMacros/PredicateMacro.swift /sf/Sources/FoundationMacros/BundleMacro.swift Sources/FoundationMacros/ && \
    swift build -c release --product OpenAppleMacrosServer --static-swift-stdlib && \
    cp "$(swift build -c release --show-bin-path)/OpenAppleMacrosServer" /OpenAppleMacrosServer && \
    for m in $(ls -d Sources/*Macros | xargs -n1 basename); do echo $m >> /macro-modules; done
COPY modules/sable-build/tools /tools
# patches/: fixes to pinned dependencies, applied to the resolved checkouts.
RUN cd /tools && swift package resolve && \
    patch -d .build/checkouts/AssetKit -p1 < patches/assetkit-color-rendition.patch && \
    patch -d .build/checkouts/AssetKit -p1 < patches/assetkit-data-sets.patch && \
    patch -d .build/checkouts/AssetKit -p1 < patches/assetkit-parallel.patch && \
    patch -d .build/checkouts/AssetKit -p1 < patches/assetkit-symbol-sets.patch && \
    patch -d .build/checkouts/AssetKit -p1 < patches/assetkit-catalog-colors.patch && \
    patch -d .build/checkouts/AssetKit -p1 < patches/assetkit-bom-pages.patch && \
    patch -d .build/checkouts/AssetKit -p1 < patches/assetkit-symbol-layout.patch && \
    patch -d .build/checkouts/AssetKit -p1 < patches/assetkit-bitmap-scales.patch && \
    patch -d .build/checkouts/AssetKit -p1 < patches/assetkit-bitmap-layout.patch && \
    swift build -c release --product sable-actool --static-swift-stdlib && \
    cp "$(swift build -c release --show-bin-path)/sable-actool" /sable-actool

FROM swift:6.4.3-bookworm
# Upstream LLVM lld: the Swift toolchain's own lld refuses every Mach-O platform.
# apt.llvm.org's signing key, pinned: RSA 4096, created 2013-03-11, "Sylvestre Ledru -
# Debian LLVM packages", with one RSA 4096 encryption subkey. The download must hold
# exactly this one primary key, or the build stops. (The build arg exists so a wrong
# pin can be tested; don't override it otherwise.)
ARG LLVM_KEY_FINGERPRINT=6084F3CF814B57C1CF12EFD515CF4D18AF4F7421
RUN apt-get update && apt-get install -y --no-install-recommends wget gnupg ca-certificates \
        librsvg2-bin poppler-utils xz-utils cpio unzip libheif-examples && \
    wget -qO /tmp/llvm.asc https://apt.llvm.org/llvm-snapshot.gpg.key && \
    got=$(gpg --show-keys --with-colons /tmp/llvm.asc | awk -F: '$1=="pub"{p=1;next} p&&$1=="fpr"{print $10;p=0}') && \
    if [ "$got" != "$LLVM_KEY_FINGERPRINT" ]; then \
        echo "apt.llvm.org key fingerprint is '$got', pinned $LLVM_KEY_FINGERPRINT: refusing it" >&2; exit 1; fi && \
    gpg --dearmor < /tmp/llvm.asc > /usr/share/keyrings/llvm.gpg && rm /tmp/llvm.asc && \
    echo "deb [signed-by=/usr/share/keyrings/llvm.gpg] https://apt.llvm.org/bookworm/ llvm-toolchain-bookworm-21 main" \
        > /etc/apt/sources.list.d/llvm.list && \
    apt-get update && apt-get install -y --no-install-recommends lld-21 llvm-21 && \
    rm -rf /var/lib/apt/lists/*
COPY --from=tools /OpenAppleMacrosServer /opt/sable/libexec/OpenAppleMacrosServer
COPY --from=tools /sable-actool /opt/sable/libexec/sable-actool
COPY --from=tools /macro-modules /opt/sable/libexec/macro-modules
RUN mkdir -p /opt/sable/lib/plugins && \
    for m in $(cat /opt/sable/libexec/macro-modules); do : > /opt/sable/lib/plugins/lib$m.so; done && \
    ln -s /usr/lib/llvm-21/bin/ld64.lld /opt/sable/libexec/ld64.lld && \
    mkdir -p /opt/sable/libexec/darwin-bin && \
    ln -s /usr/lib/llvm-21/bin/llvm-libtool-darwin /opt/sable/libexec/darwin-bin/libtool && \
    ln -s /usr/lib/llvm-21/bin/llvm-lipo /opt/sable/libexec/darwin-bin/lipo && \
    ln -s /usr/lib/llvm-21/bin/ld64.lld /opt/sable/libexec/darwin-bin/ld64.lld && \
    ln -s /usr/lib/llvm-21/bin/dsymutil /opt/sable/libexec/darwin-bin/dsymutil
COPY --from=rust /sable /opt/sable/bin/sable
ENV PATH=/opt/sable/bin:$PATH SABLE_BUILD_TOOLS=/opt/sable
WORKDIR /work
