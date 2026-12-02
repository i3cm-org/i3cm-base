#!/bin/sh
# Live check of the office offers (needs Docker with Compose): the overlays exactly as
# `i3cm-server offers enable` generates them, started with Compose from compose.ui.yaml, the
# pinned office images and the web proxy image; only the kernel is replaced by a stub. Checks:
#   - the allowlist: what the editor needs passes, a sample of everything else answers 403;
#   - the WOPISrc guard: encoded, bracketed or repeated parameter names and every value that is
#     not exactly a file of this instance;
#   - the WebSocket upgrade, the kernel's discovery port (9981) and the host the office sees;
#   - access log without tokens, the proxy's fixed address and the dynamic range;
#   - switching between the offers, and an office network of an earlier version.
#   sh tools/office-proxy-check.sh <path of the server binary>
set -eu
BIN=$(cd "$(dirname "${1:?usage: office-proxy-check.sh <path of the server binary>}")" && pwd)/$(basename "$1")
ROOT=$(cd "$(dirname "$0")/.." && pwd)
WORK=$(mktemp -d)
D=$WORK/deploy
PROJ=i3cm-officecheck-$$
ID=0b9f3c2e-5a41-4c7e-9d2a-7f1e8b6c4d30
UP=$(echo "$ID" | tr a-f A-F)
OK_RAW="http://web/wopi/files/$ID"
OK_ENC="http%3A%2F%2Fweb%2Fwopi%2Ffiles%2F$ID"
FAIL=0
mkdir -p "$D" "$WORK/ui"
cp "$ROOT/deploy/compose.ui.yaml" "$D/"
cp -r "$ROOT/deploy/ui" "$D/ui"
# the kernel replaced by a stub answering on its port (the web proxy needs it to start)
cat > "$D/check.yaml" <<'EOF'
services:
  server:
    build: !reset null
    image: nginx:1.27-alpine
    volumes: !reset []
    depends_on: !reset {}
    command: ["sh", "-c", "printf 'server { listen 8480; location / { return 200 stub; } }\n' > /etc/nginx/conf.d/default.conf && exec nginx -g 'daemon off;'"]
    healthcheck:
      test: ["CMD", "wget", "-q", "-O", "/dev/null", "http://127.0.0.1:8480/"]
      interval: 1s
      retries: 30
EOF
OFFER=onlyoffice
dc() {
  docker compose -p "$PROJ" --project-directory "$D" -f "$D/compose.ui.yaml" -f "$D/offers/office/$OFFER.yaml" -f "$D/offers/office.local.yaml" -f "$D/check.yaml" \
    --env-file "$D/offers/office.env" --env-file "$D/offers/office.local.env" "$@" </dev/null
}
cleanup() { docker rm -f "$PROJ-curl" >/dev/null 2>&1 || true; dc down -v --remove-orphans >/dev/null 2>&1 || true; docker network rm "${PROJ}_office" >/dev/null 2>&1 || true; rm -rf "$WORK"; }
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
  "$BIN" offers enable "$OFFER" --public-url http://web --office-url http://web:9980 --dir "$D" >/dev/null
  # the check's own settings: no published ports
  printf 'I3CM_OFFICE_BIND=127.0.0.1:0\nI3CM_UI_PORT=127.0.0.1:0\n' >> "$D/offers/office.local.env"
  dc up -d --no-build server web office >/dev/null 2>&1 || { echo "FAIL compose up ($OFFER):"; dc up -d --no-build server web office 2>&1 | tail -5; FAIL=1; return 1; }
  docker rm -f "$PROJ-curl" >/dev/null 2>&1 || true
  docker run -d --name "$PROJ-curl" --network "${PROJ}_default" --entrypoint sleep $CURL infinity >/dev/null
  i=0
  until dc exec -T server wget -q -O /dev/null http://web:9981/hosting/discovery 2>/dev/null; do
    i=$((i + 1)); [ $i -gt 120 ] && { echo "FAIL $OFFER: no discovery after 4 minutes"; FAIL=1; return 1; }
    sleep 2
  done
  echo "== $OFFER ($(dc images office --format json 2>/dev/null | grep -o '"Tag":"[^"]*"' | head -1))"
}

common() {
  # the kernel's port: the discovery, with the configured office host in its pages
  disc=$(dc exec -T server wget -q -O - http://web:9981/hosting/discovery 2>/dev/null || true)
  case "$disc" in *"http://web:9980/"*) echo "ok   discovery on 9981 names the office host";; *) echo "FAIL discovery on 9981: $(printf '%s' "$disc" | head -c 200)"; FAIL=1;; esac
  expect denied "discovery from outside" /hosting/discovery
  expect denied "capabilities" /hosting/capabilities
  expect denied "WOPI access check" "/hosting/wopiAccessCheck?url=http://evil/"
  expect denied "root" /
  # addresses: the proxy fixed, the office from the dynamic range
  web_ip=$(docker inspect -f '{{with index .NetworkSettings.Networks "'"${PROJ}_office"'"}}{{.IPAddress}}{{end}}' "$(dc ps -q web)")
  off_ip=$(docker inspect -f '{{with index .NetworkSettings.Networks "'"${PROJ}_office"'"}}{{.IPAddress}}{{end}}' "$(dc ps -q office)")
  [ "$web_ip" = 172.31.250.2 ] && echo "ok   proxy address $web_ip" || { echo "FAIL proxy address $web_ip"; FAIL=1; }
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
  expect passed "clipboard of an own document" "/cool/clipboard?WOPISrc=$OK_ENC"
  expect denied "WebSocket of a foreign document" "/cool/http%3A%2F%2Fevil%2Fwopi%2Ffiles%2F$ID/ws?WOPISrc=$OK_ENC" $(ws)
  expect denied "clipboard without WOPISrc" /cool/clipboard
  for p in /cool/convert-to /cool/convert-to/pdf /lool/convert-to /cool/get-thumbnail /cool/render-search-result /cool/extract-link-targets /cool/extract-document-structure /cool/transform-document-structure /cool/admin /cool/adminws /browser/dist/admin/admin.html /cool/config /cool/getMetrics /cool/ /cool/../cool/convert-to /COOL/Convert-To "/cool/$OK_ENC/../../convert-to"; do expect denied "closed" "$p"; done
  expect denied "closed (POST)" /cool/convert-to/pdf --data x
  bypasses /browser/dist/cool.html
  common
  # the proof key: readable for the office's user (uid 1001) through the bind mount
  case "$(dc exec -T server wget -q -O - http://web:9981/hosting/discovery 2>/dev/null)" in *"<proof-key"*) echo "ok   proof key announced (key mode $(stat -c %a "$D/offers/office/keys/proof_key"))";; *) echo "FAIL no proof key in the discovery"; FAIL=1;; esac
  chmod 600 "$D/offers/office/keys/proof_key"
  dc restart office >/dev/null 2>&1; sleep 15
  case "$(dc exec -T server wget -q -O - http://web:9981/hosting/discovery 2>/dev/null)" in *"<proof-key"*) echo "note proof key with 0600 (owner uid $(id -u)): announced";; *) echo "note proof key with 0600 (owner uid $(id -u)): not readable for the office (no proof key in the discovery)";; esac
}

# an office network of an earlier version (no subnet): Compose must refuse, never go on silently
dc down -v --remove-orphans >/dev/null 2>&1 || true
docker network create --label com.docker.compose.project="$PROJ" --label com.docker.compose.network=office "${PROJ}_office" >/dev/null
if dc up -d --no-build server web office >"$WORK/old-net.log" 2>&1; then
  echo "FAIL started on an old office network without the subnet"; FAIL=1
else
  echo "ok   an old office network is refused: $(grep -iE 'error|address|subnet' "$WORK/old-net.log" | tail -1 | cut -c1-200)"
fi

[ "$FAIL" = 0 ] && echo "office proxies: all checks passed" || { echo "office proxies: checks failed"; exit 1; }
