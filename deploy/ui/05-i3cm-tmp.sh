#!/bin/sh
# Runs before the image's template step (20-envsubst-on-templates.sh): the directory it writes the
# server block to lies on /tmp, the only place the container writes.
set -eu
mkdir -p /tmp/nginx
