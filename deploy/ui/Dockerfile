# The UI image ghcr.io/i3cm-org/i3cm-ui: nginx without root (user 101) with the static files of ui/,
# listening on 8080 (I3CM_LISTEN_PORT) and passing the API to the kernel (I3CM_KERNEL_URL, default
# http://server:8480). One build gives linux/amd64 and linux/arm64:
#   docker buildx build -f deploy/ui/Dockerfile --platform linux/amd64,linux/arm64 .
# Runs with a read-only root file system: everything it writes goes to /tmp (mount a tmpfs there).
# No command of the build runs on the target platform.
# Base images are pinned by digest (the tag beside it says which line it follows): the same
# source gives the same layers; to update, resolve the tag's current digest and change both.

FROM --platform=$BUILDPLATFORM busybox:1.37@sha256:a7dbc319b1438115a207e11930dc4bb3e643dcb3ec0bdd694bb36cd8fad289ec AS files
COPY ui /ui
# the tests of the UI are not served
RUN rm -rf /ui/test

FROM nginxinc/nginx-unprivileged:1.28-alpine@sha256:7377697a821c131a924a7105fafbe7414db4e9fcc77a6f08f776f33f141ec3f8
COPY deploy/ui/nginx-main.conf /etc/nginx/nginx.conf
COPY deploy/ui/nginx.conf /etc/nginx/templates/default.conf.template
COPY deploy/ui/04-i3cm-frame.envsh /docker-entrypoint.d/04-i3cm-frame.envsh
COPY deploy/ui/05-i3cm-tmp.sh /docker-entrypoint.d/05-i3cm-tmp.sh
COPY --from=files /ui /usr/share/nginx/html
# the template becomes /tmp/nginx/default.conf at start; only variables starting with I3CM_ are
# replaced (nginx's own stay)
ENV NGINX_ENVSUBST_OUTPUT_DIR=/tmp/nginx NGINX_ENVSUBST_FILTER=^I3CM_ \
    I3CM_LISTEN_PORT=8080 I3CM_KERNEL_URL=http://server:8480 I3CM_OFFICE_ORIGIN= \
    I3CM_FRAME_ORIGINS= I3CM_FRAME_SOURCES=
LABEL org.opencontainers.image.title="i3cm-ui" \
      org.opencontainers.image.description="i3cm web interface: static files behind nginx, the API passed to the kernel" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.i3cm.role="ui"
USER 101
EXPOSE 8080
