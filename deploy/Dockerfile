# The kernel image ghcr.io/i3cm-org/i3cm-kernel: i3cm-server, the agent program i3cm, the catalog,
# typecat and the bundled modules. One build gives linux/amd64 and linux/arm64:
#   docker buildx build -f deploy/Dockerfile --platform linux/amd64,linux/arm64 .
# The Rust code is compiled on the build machine for the target platform (no emulation); only the
# few commands of the final stage run on the target platform.
# No VOLUME: the modules directory and the file store are mounted by whoever runs the image (see
# docs/operator/README.md), so that no anonymous volumes are left behind.
# Base images are pinned by digest (the tag beside it says which line it follows): the same
# source gives the same layers; to update, resolve the tag's current digest and change both.

# Build the catalog from the TypeScript type definitions (the same on every platform)
FROM --platform=$BUILDPLATFORM node:22-bookworm-slim@sha256:be979e5523c76fa4d5ca4ebd3099078f220aa47ec39c48ad5b5df9314debd6eb AS catalog
WORKDIR /src
COPY tools/typecat/package.json tools/typecat/package-lock.json tools/typecat/
RUN cd tools/typecat && npm ci --no-audit --no-fund
COPY tools/typecat tools/typecat
COPY types types
RUN node tools/typecat/typecat.mjs types --out /catalog.json

# Bundle the modules of the image: those kept in the repository (deploy/modules) and the published
# packages deploy/modules.lock.json names, each checked against its SHA-256 there and its signature
# by the key of i3cm-org (deploy/keys/i3cm-org.pub)
FROM --platform=$BUILDPLATFORM node:22-bookworm-slim@sha256:be979e5523c76fa4d5ca4ebd3099078f220aa47ec39c48ad5b5df9314debd6eb AS modules
WORKDIR /src
COPY tools/typecat/bundle.mjs tools/typecat/deps.mjs tools/typecat/
COPY deploy/modules.lock.json deploy/
COPY deploy/keys/i3cm-org.pub deploy/keys/
COPY deploy/modules /bundled
RUN rm -f /bundled/README.md /bundled/SOURCES && node tools/typecat/bundle.mjs deploy/modules.lock.json --out /bundled

# node of the target platform, for source checks in development tenants (POST /v1/catalog/check)
FROM node:22-bookworm-slim@sha256:be979e5523c76fa4d5ca4ebd3099078f220aa47ec39c48ad5b5df9314debd6eb AS node

# Build the server for the target platform
FROM --platform=$BUILDPLATFORM rust:1-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85 AS build
ARG TARGETARCH
ARG BUILDARCH
# build stamp: docker build --build-arg I3CM_REV=$(git rev-parse --short=12 HEAD)
ARG I3CM_REV=unknown
ENV I3CM_REV=$I3CM_REV
# the Rust target and, when it differs from the build machine, the cross toolchain and the
# target's OpenSSL (native-tls) from Debian's multiarch packages. Every setting names the target
# (`<VAR>_<triple>`): build scripts are compiled for the build machine and must keep finding its
# own libraries.
RUN set -eu; \
    case "$TARGETARCH" in \
      amd64) triple=x86_64-unknown-linux-gnu; gnu=x86-64-linux-gnu; prefix=x86_64-linux-gnu ;; \
      arm64) triple=aarch64-unknown-linux-gnu; gnu=aarch64-linux-gnu; prefix=aarch64-linux-gnu ;; \
      *) echo "unsupported platform: $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    echo "$triple" > /target-triple; \
    if [ "$TARGETARCH" != "$BUILDARCH" ]; then \
      dpkg --add-architecture "$TARGETARCH"; \
      apt-get update; \
      apt-get install -y --no-install-recommends "gcc-$gnu" "g++-$gnu" "libc6-dev-$TARGETARCH-cross" "libssl-dev:$TARGETARCH"; \
      rm -rf /var/lib/apt/lists/*; \
      rustup target add "$triple"; \
      t=$(echo "$triple" | tr 'a-z-' 'A-Z_'); u=$(echo "$triple" | tr '-' '_'); \
      { echo "export CARGO_TARGET_${t}_LINKER=$prefix-gcc"; \
        echo "export CC_${u}=$prefix-gcc CXX_${u}=$prefix-g++ AR_${u}=$prefix-ar"; \
        echo "export PKG_CONFIG_ALLOW_CROSS_${u}=1 PKG_CONFIG_PATH_${u}=/usr/lib/$prefix/pkgconfig PKG_CONFIG_LIBDIR_${u}=/usr/lib/$prefix/pkgconfig"; \
      } > /cross-env; \
    else \
      : > /cross-env; \
    fi
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY wit wit
COPY deploy/keys deploy/keys
# the office offers are compiled into the server (`i3cm-server offers`)
COPY deploy/offers deploy/offers
RUN set -eu; . /cross-env; triple=$(cat /target-triple); \
    cargo build --locked --release --target "$triple" -p i3cm-server -p i3cm-cli; \
    mkdir -p /out && cp "target/$triple/release/i3cm-server" "target/$triple/release/i3cm" /out/

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates openssl && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 10001 i3cm && useradd --system --uid 10001 --gid i3cm --home-dir /var/lib/i3cm --shell /usr/sbin/nologin i3cm \
 && mkdir -p /var/lib/i3cm/modules /var/lib/i3cm/data && chown -R i3cm:i3cm /var/lib/i3cm
# node and typecat for source checks in development tenants (POST /v1/catalog/check)
COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=catalog /src/tools/typecat /opt/i3cm/typecat
COPY --from=catalog /src/types /opt/i3cm/types
COPY --from=build /out/i3cm-server /usr/local/bin/i3cm-server
# the agent program (tools, i3cm-init; FUSE needs /dev/fuse on the host)
COPY --from=build /out/i3cm /usr/local/bin/i3cm
# the cross-compiled server starts on the target platform (dynamic loader, OpenSSL of this stage)
RUN ["/usr/local/bin/i3cm-server", "--version"]
COPY --from=catalog /catalog.json /etc/i3cm/catalog.json
# the bundled modules (stage modules above); copied at start into the modules directory, which is
# state and belongs on a mounted volume (installed modules go there too)
COPY --from=modules /bundled /opt/i3cm/bundled-modules
ENV I3CM_CATALOG=/etc/i3cm/catalog.json I3CM_MODULES_DIR=/var/lib/i3cm/modules I3CM_BUNDLED_MODULES=/opt/i3cm/bundled-modules \
    I3CM_DATA_DIR=/var/lib/i3cm/data \
    I3CM_LISTEN=0.0.0.0:8480 I3CM_TYPECAT=/opt/i3cm/typecat/typecat.mjs I3CM_TYPES_DIR=/opt/i3cm/types
# Labels of the image; the release adds version, revision and source. The features are those
# GET /v1/version names (a test of i3cm-api keeps the two lists equal).
LABEL org.opencontainers.image.title="i3cm-kernel" \
      org.opencontainers.image.description="i3cm kernel: i3cm-server, the i3cm agent program, catalog and bundled modules" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.i3cm.role="kernel" \
      org.i3cm.kernel.features="agent-invitations,agent-panes,agents-keep-running,assignment-move,audit-token,blockers,cli-audit,cli-json,cli-out,clone,db-url-file,events,failures,folder-supertype,folders,get-with,hook-report,host-objects,host-room-protection,host-trust-audit,install-dry-run,install-objects,invitation-peek,keys-by-prefix,keys-reload,link-replace,list-search,module-agents,module-list,module-transactions,object-protected-by,open-work,operator-tenant,pane-typed,personal-tool-tokens,query-room,redact,room-kind-later,room-kinds,room-protect,seat-adopt,seat-requester,seats,solo-http,tenant-time,ui-pages,weak-references,writable-filter"
USER 10001:10001
EXPOSE 8480
HEALTHCHECK --interval=10s --timeout=5s --start-period=30s --retries=3 CMD ["i3cm-server", "health"]
ENTRYPOINT ["i3cm-server"]
CMD ["serve"]
