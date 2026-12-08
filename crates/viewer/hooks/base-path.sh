#!/bin/sh
# Trunk post_build hook: writes trunk's public URL (`--public-url`, `/` by
# default) into index.html (<meta name="oxideviewer-base">). The app serves its
# routes, links, config.json and decode worker under it (src/base_path.rs),
# e.g. /OxideViewer/ for the GitHub Pages demo.
set -eu
dir=${TRUNK_STAGING_DIR:?run by trunk}
url=${TRUNK_PUBLIC_URL:-/}
case $url in
    *[!A-Za-z0-9/._~:-]*)
        echo "base-path.sh: unexpected characters in the public URL: $url" >&2
        exit 1
        ;;
esac
sed "s|name=\"oxideviewer-base\" content=\"[^\"]*\"|name=\"oxideviewer-base\" content=\"$url\"|" \
    "$dir/index.html" > "$dir/index.html.base-path.tmp"
mv "$dir/index.html.base-path.tmp" "$dir/index.html"
grep -q "name=\"oxideviewer-base\" content=\"$url\"" "$dir/index.html" || {
    echo "base-path.sh: no <meta name=\"oxideviewer-base\"> in index.html" >&2
    exit 1
}
