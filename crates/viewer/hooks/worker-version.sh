#!/bin/sh
# Trunk post_build hook: writes a hash of each worker's files into index.html
# (<meta name="decode-worker-version">, <meta name="pdf-worker-version">,
# <meta name="media-cell-version">, <meta name="preferences-ui-version">). The
# page appends it to the worker URLs (?v=…), which nginx then lets browsers
# cache for good.
set -eu
dir=${TRUNK_STAGING_DIR:?run by trunk}
if command -v sha256sum > /dev/null 2>&1; then
    sum=sha256sum
else
    sum="shasum -a 256"
fi
# The media cells' glue (a page module built as a worker, loaded by a
# <script> element): its init function, a top-level `let` of the glue, given
# to the window for src/media_host.rs. Before the hash, which covers it.
glue="$dir/media_cell.js"
grep -q "oxideviewerMediaCellInit" "$glue" ||
    printf '\nself.oxideviewerMediaCellInit = wasm_bindgen;\n' >> "$glue"
# The same for the preferences' interface (src/preferences_host.rs).
glue="$dir/preferences_ui.js"
grep -q "oxideviewerPreferencesUiInit" "$glue" ||
    printf '\nself.oxideviewerPreferencesUiInit = wasm_bindgen;\n' >> "$glue"
# <file stem> <meta name>
for worker in "decode_worker decode-worker-version" "pdf_worker pdf-worker-version" \
    "media_cell media-cell-version" "preferences_ui preferences-ui-version"; do
    stem=${worker% *}
    meta=${worker#* }
    version=$(cat "$dir/$stem.js" "$dir/${stem}_bg.wasm" | $sum | cut -c1-16)
    sed "s/name=\"$meta\" content=\"[^\"]*\"/name=\"$meta\" content=\"$version\"/" \
        "$dir/index.html" > "$dir/index.html.worker-version.tmp"
    mv "$dir/index.html.worker-version.tmp" "$dir/index.html"
    grep -q "name=\"$meta\" content=\"$version\"" "$dir/index.html" || {
        echo "worker-version.sh: no <meta name=\"$meta\"> in index.html" >&2
        exit 1
    }
done
