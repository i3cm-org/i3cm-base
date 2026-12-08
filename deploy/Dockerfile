# Build the catalog from the TypeScript type definitions
FROM node:22-bookworm-slim AS catalog
WORKDIR /src
COPY tools/typecat/package.json tools/typecat/package-lock.json tools/typecat/
RUN cd tools/typecat && npm ci --no-audit --no-fund
COPY tools/typecat tools/typecat
COPY types types
RUN node tools/typecat/typecat.mjs types --out /catalog.json

# Bundle the modules of the image: those kept in the repository (deploy/modules) and the published
# packages deploy/modules.lock.json names, each checked against its SHA-256 there
FROM node:22-bookworm-slim AS modules
WORKDIR /src
COPY tools/typecat/bundle.mjs tools/typecat/deps.mjs tools/typecat/
COPY deploy/modules.lock.json deploy/
COPY deploy/modules /bundled
RUN rm -f /bundled/README.md /bundled/SOURCES && node tools/typecat/bundle.mjs deploy/modules.lock.json --out /bundled

# Build the server
FROM rust:1-bookworm AS build
# build stamp: docker build --build-arg I3CM_REV=$(git rev-parse --short=12 HEAD)
ARG I3CM_REV=unknown
ENV I3CM_REV=$I3CM_REV
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY wit wit
COPY deploy/keys deploy/keys
# the office offers are compiled into the server (`i3cm-server offers`)
COPY deploy/offers deploy/offers
RUN cargo build --release -p i3cm-server -p i3cm-cli

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates openssl && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 10001 i3cm && useradd --system --uid 10001 --gid i3cm --home-dir /var/lib/i3cm --shell /usr/sbin/nologin i3cm \
 && mkdir -p /var/lib/i3cm/modules /var/lib/i3cm/data && chown -R i3cm:i3cm /var/lib/i3cm
# node and typecat for source checks in development tenants (POST /v1/catalog/check)
COPY --from=catalog /usr/local/bin/node /usr/local/bin/node
COPY --from=catalog /src/tools/typecat /opt/i3cm/typecat
COPY --from=catalog /src/types /opt/i3cm/types
COPY --from=build /src/target/release/i3cm-server /usr/local/bin/i3cm-server
# the agent program (tools, i3cm-init; FUSE needs /dev/fuse on the host)
COPY --from=build /src/target/release/i3cm /usr/local/bin/i3cm
COPY --from=catalog /catalog.json /etc/i3cm/catalog.json
# the bundled modules (stage modules above); copied at start into the modules directory, which is
# state and belongs on a volume (installed modules go there too)
COPY --from=modules /bundled /opt/i3cm/bundled-modules
ENV I3CM_CATALOG=/etc/i3cm/catalog.json I3CM_MODULES_DIR=/var/lib/i3cm/modules I3CM_BUNDLED_MODULES=/opt/i3cm/bundled-modules \
    I3CM_DATA_DIR=/var/lib/i3cm/data \
    I3CM_LISTEN=0.0.0.0:8480 I3CM_TYPECAT=/opt/i3cm/typecat/typecat.mjs I3CM_TYPES_DIR=/opt/i3cm/types
VOLUME /var/lib/i3cm/modules /var/lib/i3cm/data
USER 10001:10001
EXPOSE 8480
HEALTHCHECK --interval=10s --timeout=5s --start-period=30s --retries=3 CMD ["i3cm-server", "health"]
ENTRYPOINT ["i3cm-server"]
CMD ["serve"]
