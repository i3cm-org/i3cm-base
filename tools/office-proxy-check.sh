#!/bin/sh
# Live check of the office proxies of the offers (needs Docker): the web proxy image of
# compose.ui.yaml with an office overlay's configuration, in front of a stub office. Checks that
# the unauthenticated office services answer 403 through the proxy, that only this instance's
# WOPI files pass the WOPISrc filter, the frame-ancestors policy, and that the access log keeps no
# query strings (the access token travels in them).
#   sh tools/office-proxy-check.sh <i3cm-server binary>
set -eu
BIN=${1:?usage: office-proxy-check.sh <i3cm-server binary>}
IMG=nginx:1.27-alpine
WORK=$(mktemp -d)
NET=i3cm-office-check-$$
ID=0b9f3c2e-5a41-4c7e-9d2a-7f1e8b6c4d30
FAIL=0
cleanup() { docker rm -f "$NET-office" "$NET-web" >/dev/null 2>&1 || true; docker network rm "$NET" >/dev/null 2>&1 || true; rm -rf "$WORK"; }
trap cleanup EXIT
docker network create "$NET" >/dev/null
# the stub office answers 200 on the ports both offers forward to
printf 'server { listen 80; listen 9980; location / { return 200 "office\\n"; } }\n' > "$WORK/stub.conf"
docker run -d --name "$NET-office" --network "$NET" --network-alias office -v "$WORK/stub.conf:/etc/nginx/conf.d/default.conf:ro" $IMG >/dev/null

expect() { # name want path [method]
  got=$(docker exec "$NET-web" wget -q -S -O /dev/null ${4:+--post-data=x} "http://127.0.0.1:9980$3" 2>&1 | grep -o 'HTTP/1\.[01] [0-9][0-9][0-9]' | tail -1 | cut -d' ' -f2)
  got=${got:-000}
  if [ "$got" = "$2" ]; then echo "ok   $1: $got $3"; else echo "FAIL $1: $got (want $2) $3"; FAIL=1; fi
}

for offer in onlyoffice collabora; do
  echo "== $offer"
  rm -rf "$WORK/inst"; mkdir -p "$WORK/inst"
  "$BIN" offers enable "$offer" --public-url http://web --office-url http://web:9980 --dir "$WORK/inst" >/dev/null
  # read the settings as Compose does (KEY=VALUE, no shell evaluation: the patterns hold `(`)
  while IFS= read -r line; do
    case "$line" in ''|'#'*) continue;; esac
    export "${line%%=*}=${line#*=}"
  done < "$WORK/inst/offers/office.env"
  docker rm -f "$NET-web" >/dev/null 2>&1 || true
  if [ "$offer" = onlyoffice ]; then
    MOUNT="$WORK/inst/offers/office/onlyoffice.nginx.conf:/etc/nginx/templates/office.conf.template:ro"
  else
    MOUNT="$WORK/inst/offers/office/collabora.nginx.conf:/etc/nginx/conf.d/office.conf:ro"
  fi
  docker run -d --name "$NET-web" --network "$NET" -v "$MOUNT" \
    -e I3CM_PUBLIC_URL -e I3CM_WOPI_SRC_RX -e I3CM_WOPI_SRC_RX_ENC $IMG >/dev/null
  for i in 1 2 3 4 5 6 7 8 9 10; do docker exec "$NET-web" wget -q -O /dev/null http://127.0.0.1:9980/hosting/discovery 2>/dev/null && break; sleep 1; done
  expect discovery 200 /hosting/discovery
  if [ "$offer" = onlyoffice ]; then
    for p in /ConvertService.ashx /coauthoring/CommandService.ashx /converter /command /docbuilder /info /healthcheck; do expect closed 403 "$p"; done
    expect closed-post 403 /ConvertService.ashx post
    expect own-file 200 "/hosting/wopi/word/edit?WOPISrc=http%3A%2F%2Fweb%2Fwopi%2Ffiles%2F$ID"
    expect own-file-raw 200 "/hosting/wopi/word/edit?WOPISrc=http://web/wopi/files/$ID"
    expect dotdot 403 "/hosting/wopi/word/edit?WOPISrc=http://web/wopi/files/../../v1/me"
    expect dotdot-enc 403 "/hosting/wopi/word/edit?WOPISrc=http%3A%2F%2Fweb%2Fwopi%2Ffiles%2F..%2F..%2Fv1%2Fme"
    expect dotdot-after-id 403 "/hosting/wopi/word/edit?WOPISrc=http://web/wopi/files/$ID/../../v1/me"
    expect foreign-host 403 "/hosting/wopi/word/edit?WOPISrc=http://web.evil.example/wopi/files/$ID"
    csp=$(docker exec "$NET-web" wget -q -S -O /dev/null "http://127.0.0.1:9980/hosting/discovery" 2>&1 | grep -i content-security-policy || true)
    case "$csp" in *"frame-ancestors 'self' http://web"*) echo "ok   frame-ancestors: $csp";; *) echo "FAIL frame-ancestors: $csp"; FAIL=1;; esac
  else
    for p in /cool/convert-to /cool/convert-to/pdf /lool/convert-to /cool/get-thumbnail /cool/render-search-result /cool/extract-link-targets /cool/extract-document-structure /cool/transform-document-structure /cool/../cool/convert-to /COOL/Convert-To; do expect closed 403 "$p"; done
    expect closed-post 403 /cool/convert-to/pdf post
    expect editor 200 /browser/dist/cool.html
  fi
  docker exec "$NET-web" wget -q -O /dev/null "http://127.0.0.1:9980/cool/x/ws?access_token=SECRET-TOKEN-$offer" 2>/dev/null || true
  sleep 1
  if docker logs "$NET-web" 2>&1 | grep -q "SECRET-TOKEN"; then echo "FAIL access log keeps the token"; FAIL=1; else echo "ok   access log without query"; fi
done
[ "$FAIL" = 0 ] && echo "office proxies: all checks passed" || { echo "office proxies: checks failed"; exit 1; }
