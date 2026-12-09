#!/bin/sh
# Live check of the office offers (needs Docker with Compose): the overlays exactly as
# `i3cm-server offers enable` generates them, started with Compose from compose.ui.yaml, the
# pinned office images, the UI image built from this checkout (deploy/ui/Dockerfile: nginx without
# root, read-only, as operators run it) and the kernel (the given binary in a plain image, instead
# of the kernel image). Checks:
#   - the allowlist: what the editor needs passes, a sample of everything else answers 403;
#   - the WOPISrc guard: encoded, bracketed or repeated parameter names and every value that is
#     not exactly a file of this instance;
#   - the WebSocket upgrade, the kernel's discovery port (9981) and the host the office sees;
#   - access log without tokens, the proxy's fixed address and the dynamic range;
#   - switching between the offers, and an office network of an earlier version;
#   - end to end: the kernel (this binary, with the database of compose.ui.yaml) reads the
#     discovery and reports the office configured (GET /v1/office) with its actions.
#   sh tools/office-proxy-check.sh <path of the server binary>   (after `make catalog`)
set -eu
BIN=$(cd "$(dirname "${1:?usage: office-proxy-check.sh <path of the server binary>}")" && pwd)/$(basename "$1")
ROOT=$(cd "$(dirname "$0")/.." && pwd)
WORK=$(mktemp -d)
D=$WORK/deploy
PROJ=i3cm-officecheck-$$
NET=10.250.$(( $$ % 200 + 20 ))
ID=0b9f3c2e-5a41-4c7e-9d2a-7f1e8b6c4d30
UP=$(echo "$ID" | tr a-f A-F)
OK_RAW="http://web/wopi/files/$ID"
OK_ENC="http%3A%2F%2Fweb%2Fwopi%2Ffiles%2F$ID"
FAIL=0
mkdir -p "$D"
cp "$ROOT/deploy/compose.ui.yaml" "$D/"
[ -f "$ROOT/catalog.json" ] || { echo "catalog.json missing: run make catalog first"; rm -rf "$WORK"; exit 2; }
# the proxy: the UI image of this checkout, exactly as shipped (port 8080, user 101, read-only)
UI_IMAGE=$PROJ-ui:check
docker build -q -f "$ROOT/deploy/ui/Dockerfile" -t "$UI_IMAGE" "$ROOT" >/dev/null || { echo "FAIL UI image build"; rm -rf "$WORK"; exit 1; }
# the kernel: this binary in a plain image (no image build), with the database of compose.ui.yaml
cat > "$D/check.yaml" <<EOF
services:
  server:
    build: !reset null
    image: debian:trixie-slim
    volumes: !override
      - $BIN:/usr/local/bin/i3cm-server:ro
      - $ROOT/catalog.json:/etc/i3cm/catalog.json:ro
    entrypoint: ["/usr/local/bin/i3cm-server"]
    command: ["serve"]
    environment:
      I3CM_CATALOG: /etc/i3cm/catalog.json
      I3CM_LISTEN: 0.0.0.0:8480
      I3CM_DATA_DIR: /tmp/i3cm-data
    healthcheck:
      test: ["CMD", "/usr/local/bin/i3cm-server", "health"]
      interval: 2s
      retries: 60
  # the proxy: the UI image built above, with the settings of compose.ui.yaml
  web:
    build: !reset null
    image: $UI_IMAGE
EOF
OFFER=onlyoffice
dc() {
  docker compose -p "$PROJ" --project-directory "$D" -f "$D/compose.ui.yaml" -f "$D/offers/office/$OFFER.yaml" -f "$D/offers/office.local.yaml" -f "$D/check.yaml" \
    --env-file "$D/offers/office.env" --env-file "$D/offers/office.local.env" "$@" </dev/null
}
cleanup() { docker rm -f "$PROJ-curl" >/dev/null 2>&1 || true; dc down -v --remove-orphans >/dev/null 2>&1 || true; docker network rm "${PROJ}_office" >/dev/null 2>&1 || true; docker rmi "$UI_IMAGE" >/dev/null 2>&1 || true; rm -rf "$WORK"; }
trap cleanup EXIT

# one request on the Compose network, as a browser's reaches the proxy (curl keeps the path and
# the query exactly as written): "<status> <denied|passed>"; "denied" is the proxy's own refusal
# (X-I3cm-Proxy: denied), anything else came from the office
CURL=curlimages/curl:8.11.1
req() { # path [extra curl options...]
  path=$1; shift
  out=$(docker exec "$PROJ-curl" curl -s --path-as-is -g --max-time 5 -D - -o /dev/null "$@" "http://web:9980$path" 2>&1 || true)
  st=$(printf '%s\n' "$out" | grep -o 'HTTP/1\.[01] [0-9][0-9][0-9]' | tail -1 | cut -d' ' -f2)
  case "$out" in *"X-I3cm-Proxy: denied"*|*"x-i3cm-proxy: denied"*) echo "${st:-000} denied";; *) echo "${st:-000} passed";; esac
}
expect() { # want(denied|passed) label path [wget options...]
  want=$1; label=$2; shift 2
  got=$(req "$@")
  case "$got" in
    *" $want") echo "ok   $label: $got  $1";;
    *) echo "FAIL $label: $got (want $want)  $1"; FAIL=1;;
  esac
}
ws() { echo -H Upgrade:websocket -H Connection:Upgrade -H Sec-WebSocket-Version:13 -H Sec-WebSocket-Key:dGhlIHNhbXBsZSBub25jZQ==; }

bypasses() { # path prefix of a page that takes a WOPISrc
  p=$1
  expect passed "own file" "$p?WOPISrc=$OK_ENC"
  expect passed "own file, plain" "$p?WOPISrc=$OK_RAW"
  expect denied "encoded parameter name" "$p?WOPISr%63=http%3A%2F%2Fevil%2Fwopi%2Ffiles%2F$ID"
  expect denied "two wopisrc (own first)" "$p?wopisrc=$OK_ENC&WOPISrc=http%3A%2F%2Fevil%2Fwopi%2Ffiles%2F$ID"
  expect denied "two wopisrc (own last)" "$p?WOPISrc=http%3A%2F%2Fevil%2Fwopi%2Ffiles%2F$ID&wopisrc=$OK_ENC"
  expect denied "bracketed name" "$p?wopisrc[]=http%3A%2F%2Fevil%2Fwopi%2Ffiles%2F$ID"
  expect denied "bracketed name, encoded" "$p?wopisrc%5B%5D=http%3A%2F%2Fevil%2Fwopi%2Ffiles%2F$ID"
  expect denied "plus in the name" "$p?WOPISrc+=http%3A%2F%2Fevil%2Fwopi%2Ffiles%2F$ID"
  expect denied "%2e%2e" "$p?WOPISrc=http://web/wopi/files/%2e%2e/%2e%2e/v1/me"
  expect denied "../ encoded" "$p?WOPISrc=http%3A%2F%2Fweb%2Fwopi%2Ffiles%2F..%2F..%2Fv1%2Fme"
  expect denied "%2F after the id" "$p?WOPISrc=http%3A%2F%2Fweb%2Fwopi%2Ffiles%2F$ID%2F..%2F..%2Fv1"
  expect denied "double slash" "$p?WOPISrc=http://web//wopi/files/$ID"
  expect denied "upper-case id" "$p?WOPISrc=http://web/wopi/files/$UP"
  expect denied "upper-case URL" "$p?WOPISrc=HTTP://WEB/WOPI/FILES/$ID"
  expect denied "lower-case escapes" "$p?WOPISrc=http%3a%2f%2fweb%2fwopi%2ffiles%2f$ID"
  expect denied "foreign host" "$p?WOPISrc=http://web.evil.example/wopi/files/$ID"
}

start() { # offer
  OFFER=$1
  "$BIN" offers enable "$OFFER" --public-url http://web --office-url "${OFFICE_URL:-http://web:9980}" --dir "$D" >/dev/null
  # the check's own settings (the operator's file): no published ports, and an office subnet of
  # its own, so a running instance or another check on this host does not collide
  printf 'I3CM_OFFICE_BIND=127.0.0.1:0\nI3CM_UI_PORT=127.0.0.1:0\nI3CM_OFFICE_SUBNET=%s.0/24\nI3CM_OFFICE_DYNAMIC_RANGE=%s.128/25\nI3CM_OFFICE_PROXY_IP=%s.2\n' "$NET" "$NET" "$NET" >> "$D/offers/office.local.env"
  # recreated: the kernel reads the discovery of this offer, not the one it read before
  dc up -d --no-build --force-recreate server web office >/dev/null 2>&1 || { echo "FAIL compose up ($OFFER):"; dc up -d --no-build server web office 2>&1 | tail -5; dc logs --tail 25 server 2>&1; FAIL=1; return 1; }
  docker rm -f "$PROJ-curl" >/dev/null 2>&1 || true
  docker run -d --name "$PROJ-curl" --network "${PROJ}_default" --entrypoint sleep $CURL infinity >/dev/null
  i=0
  until docker exec "$PROJ-curl" curl -sf --max-time 5 -o /dev/null http://web:9981/hosting/discovery 2>/dev/null; do
    i=$((i + 1)); [ $i -gt 120 ] && { echo "FAIL $OFFER: no discovery after 4 minutes"; FAIL=1; return 1; }
    sleep 2
  done
  echo "== $OFFER ($(dc images office --format json 2>/dev/null | grep -o '"Tag":"[^"]*"' | head -1))"
}

# end to end: the kernel reads the discovery through the proxy's port and reports the office
# configured, with the actions of the office's origin
kernel_office() {
  want=${1:-http://web:9980}
  token=$(dc exec -T server /usr/local/bin/i3cm-server init-tenant "check-$OFFER-$(date +%s)" 2>/dev/null | sed -n 's/.*"token": *"\([^"]*\)".*/\1/p' | head -1)
  [ -n "$token" ] || { echo "FAIL no tenant token from the kernel"; FAIL=1; return; }
  i=0
  while :; do
    office=$(docker exec "$PROJ-curl" curl -s --max-time 5 -H "Authorization: Bearer $token" http://server:8480/v1/office 2>/dev/null || true)
    case "$office" in *'"configured":true'*) break;; esac
    i=$((i + 1)); [ $i -gt 120 ] && break
    sleep 5
  done
  case "$office" in
    *'"configured":true'*"\"origin\":\"$want\""*|*"\"origin\":\"$want\""*'"configured":true'*)
      echo "ok   the kernel reports the office configured: $(printf '%s' "$office" | grep -o '"[a-z]*":\["[^]]*' | wc -l) extensions, origin $want";;
    *) echo "FAIL the kernel does not report the office configured: $(printf '%s' "$office" | head -c 300)"; FAIL=1;;
  esac
}

common() {
  kernel_office
  # the kernel's port: the discovery, with the configured office host in its pages
  disc=$(docker exec "$PROJ-curl" curl -s --max-time 5 http://web:9981/hosting/discovery 2>/dev/null || true)
  case "$disc" in *"http://web:9980/"*) echo "ok   discovery on 9981 names the office host";; *) echo "FAIL discovery on 9981: $(printf '%s' "$disc" | head -c 200)"; FAIL=1;; esac
  expect denied "discovery from outside" /hosting/discovery
  expect denied "capabilities" /hosting/capabilities
  expect denied "WOPI access check" "/hosting/wopiAccessCheck?url=http://evil/"
  expect denied "root" /
  # addresses: the proxy fixed, the office from the dynamic range
  web_ip=$(docker inspect -f '{{with index .NetworkSettings.Networks "'"${PROJ}_office"'"}}{{.IPAddress}}{{end}}' "$(dc ps -q web)")
  off_ip=$(docker inspect -f '{{with index .NetworkSettings.Networks "'"${PROJ}_office"'"}}{{.IPAddress}}{{end}}' "$(dc ps -q office)")
  [ "$web_ip" = "$NET.2" ] && echo "ok   proxy address $web_ip" || { echo "FAIL proxy address $web_ip"; FAIL=1; }
  [ "${off_ip##*.}" -ge 128 ] && echo "ok   office address $off_ip (dynamic range)" || { echo "FAIL office address $off_ip"; FAIL=1; }
  # tokens stay out of the access log
  req "/x?access_token=SECRET-Q-$OFFER" >/dev/null
  # Collabora carries the token inside the document path
  [ "$OFFER" = collabora ] && req "/cool/http%3A%2F%2Fweb%2Fwopi%2Ffiles%2F$ID%3Faccess_token%3DSECRET-P-$OFFER/ws" >/dev/null
  sleep 1
  if dc logs web 2>&1 | grep -q "SECRET-"; then echo "FAIL access log keeps a token"; FAIL=1; else echo "ok   access log without tokens"; fi
}

start onlyoffice && {
  for p in /web-apps/apps/api/documents/api.js /sdkjs/common/AllFonts.js /fonts/ /themes.json /plugins.json; do expect passed "asset" "$p"; done
  expect passed "asset behind the version prefix" /10.0.0-1/sdkjs/word/sdk-all-min.js
  expect passed "WebSocket" "/doc/abc/c/?EIO=4&transport=websocket" $(ws)
  expect passed "editor call" /downloadas/abc
  expect denied "editor page without WOPISrc" /hosting/wopi/word/view
  for p in /welcome/ /info/info.json /10.0.0-1/info/info.json /internal/cluster/inactive /ai-proxy/x /ConvertService.ashx /coauthoring/CommandService.ashx /converter /command /docbuilder /healthcheck /10.0.0-1/healthcheck /example/ /hosting/discovery/ /web-apps/../ConvertService.ashx; do expect denied "closed" "$p"; done
  expect denied "closed (POST)" /ConvertService.ashx --data x
  bypasses /hosting/wopi/word/view
  common
}

# the other offer on the same project: the office network is declared the same way and kept
start collabora && {
  expect passed "editor page" /browser/dist/cool.html
  expect passed "WebSocket of an own document" "/cool/$OK_ENC%3Faccess_token%3Dx/ws?WOPISrc=$OK_ENC&compat=/ws" $(ws)
  # the WebSocket as Collabora 26.04 opens it: the proxy lets it through (Collabora itself refuses
  # the made-up test document, which has no WOPI session behind it)
  expect passed "WebSocket /cool/ws of an own document" "/cool/ws?WOPISrc=$OK_ENC&compat=/ws" $(ws)
  expect passed "WebSocket /cool/collab/ws of an own document" "/cool/collab/ws?WOPISrc=$OK_ENC" $(ws)
  expect denied "WebSocket /cool/ws without WOPISrc" /cool/ws $(ws)
  expect denied "WebSocket /cool/ws of a foreign document" "/cool/ws?WOPISrc=http%3A%2F%2Fevil%2Fwopi%2Ffiles%2F$ID" $(ws)
  expect denied "WebSocket /cool/collab/ws without WOPISrc" /cool/collab/ws $(ws)
  expect denied "WebSocket /cool/collab/ws of a foreign document" "/cool/collab/ws?WOPISrc=http%3A%2F%2Fevil%2Fwopi%2Ffiles%2F$ID" $(ws)
  expect passed "clipboard of an own document" "/cool/clipboard?WOPISrc=$OK_ENC"
  expect denied "WebSocket of a foreign document" "/cool/http%3A%2F%2Fevil%2Fwopi%2Ffiles%2F$ID/ws?WOPISrc=$OK_ENC" $(ws)
  expect denied "clipboard without WOPISrc" /cool/clipboard
  expect passed "media of an own document" "/cool/media?WOPISrc=$OK_ENC"
  expect passed "media of an own document (lool)" "/lool/media?WOPISrc=$OK_ENC"
  expect denied "media without WOPISrc" /cool/media
  expect denied "media of a foreign document" "/cool/media?WOPISrc=http%3A%2F%2Fevil%2Fwopi%2Ffiles%2F$ID"
  # `..` in the raw path (Collabora reads it raw; nginx would normalise it first)
  expect denied "raw .. after an own document" "/cool/$OK_ENC/%2e%2e/%2e%2e/convert-to"
  expect denied "raw %2E. after an own document" "/cool/$OK_ENC/%2E./%2E./convert-to"
  expect denied "raw .. inside the document URL" "/cool/$OK_ENC%2F..%2F..%2F..%2Fconvert-to/ws"
  expect denied "raw .. mixed case" "/lool/$OK_ENC/%2E%2e/x"
  for p in /cool/convert-to /cool/convert-to/pdf /lool/convert-to /cool/get-thumbnail /cool/render-search-result /cool/extract-link-targets /cool/extract-document-structure /cool/transform-document-structure /cool/admin /cool/adminws /browser/dist/admin/admin.html /cool/config /cool/getMetrics /cool/ /cool/../cool/convert-to /COOL/Convert-To "/cool/$OK_ENC/../../convert-to"; do expect denied "closed" "$p"; done
  expect denied "closed (POST)" /cool/convert-to/pdf --data x
  bypasses /browser/dist/cool.html
  common
  # the proof key: readable for the office's user (uid 1001) through the bind mount
  case "$(docker exec "$PROJ-curl" curl -s --max-time 5 http://web:9981/hosting/discovery 2>/dev/null)" in *"<proof-key"*) echo "ok   proof key announced (key mode $(stat -c %a "$D/offers/office/keys/proof_key"))";; *) echo "FAIL no proof key in the discovery"; FAIL=1;; esac
  chmod 600 "$D/offers/office/keys/proof_key"
  dc restart office >/dev/null 2>&1; sleep 15
  case "$(docker exec "$PROJ-curl" curl -s --max-time 5 http://web:9981/hosting/discovery 2>/dev/null)" in *"<proof-key"*) echo "note proof key with 0600 (owner uid $(id -u)): announced";; *) echo "note proof key with 0600 (owner uid $(id -u)): not readable for the office (no proof key in the discovery)";; esac
}

# end to end behind TLS: an https office URL (I3CM_OFFICE_SCHEME=https, origin without :443); the
# office is still reached over plain HTTP inside, as behind a TLS proxy in front
OFFICE_URL=https://web
start onlyoffice && kernel_office https://web
OFFICE_URL=

# an office network of an earlier version (no subnet): Compose must refuse, never go on silently
dc down -v --remove-orphans >/dev/null 2>&1 || true
docker network create --label com.docker.compose.project="$PROJ" --label com.docker.compose.network=office "${PROJ}_office" >/dev/null
if dc up -d --no-build server web office >"$WORK/old-net.log" 2>&1; then
  echo "FAIL started on an old office network without the subnet"; FAIL=1
else
  echo "ok   an old office network is refused: $(grep -iE 'error|address|subnet' "$WORK/old-net.log" | tail -1 | cut -c1-200)"
fi

[ "$FAIL" = 0 ] && echo "office proxies: all checks passed" || { echo "office proxies: checks failed"; exit 1; }
