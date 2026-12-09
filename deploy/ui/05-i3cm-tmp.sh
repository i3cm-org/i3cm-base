#!/bin/sh
# Runs before the image's template step (20-envsubst-on-templates.sh): the directory it writes the
# server block to lies on /tmp, the only place the container writes. The values that go into the
# server block are checked first: a wrong one stops the start with a message instead of an nginx
# configuration that passes requests to the wrong place.
set -eu
fail() {
    echo "i3cm-ui: $*" >&2
    exit 1
}
# I3CM_KERNEL_URL: scheme, host and port, nothing after (a path would change every proxied path)
case "${I3CM_KERNEL_URL:-}" in
    http://* | https://*) ;;
    *) fail "I3CM_KERNEL_URL='${I3CM_KERNEL_URL:-}': expected http://host:port or https://host:port" ;;
esac
rest=${I3CM_KERNEL_URL#*://}
if ! printf '%s' "$rest" | grep -Eq '^([A-Za-z0-9]([A-Za-z0-9.-]*[A-Za-z0-9])?|\[[0-9A-Fa-f:.]+\]):[0-9]{1,5}$'; then
    fail "I3CM_KERNEL_URL='$I3CM_KERNEL_URL': expected scheme://host:port with an explicit port and no path, no trailing slash"
fi
# I3CM_LISTEN_PORT: a port nginx may bind without root
case "${I3CM_LISTEN_PORT:-}" in
    '' | *[!0-9]*) fail "I3CM_LISTEN_PORT='${I3CM_LISTEN_PORT:-}': expected a port number" ;;
esac
if [ "$I3CM_LISTEN_PORT" -lt 1024 ] || [ "$I3CM_LISTEN_PORT" -gt 65535 ]; then
    fail "I3CM_LISTEN_PORT=$I3CM_LISTEN_PORT: expected 1024 to 65535 (nginx runs without root)"
fi
# I3CM_OFFICE_ORIGIN: empty, or one http(s) source of the Content-Security-Policy it joins
if [ -n "${I3CM_OFFICE_ORIGIN:-}" ] && ! printf '%s' "$I3CM_OFFICE_ORIGIN" | grep -Eq '^https?://[^][:space:];,"'"'"'{}]+$'; then
    fail "I3CM_OFFICE_ORIGIN='$I3CM_OFFICE_ORIGIN': expected one address such as https://office.example.com (no spaces, quotes, ; or braces), or nothing"
fi
mkdir -p /tmp/nginx
