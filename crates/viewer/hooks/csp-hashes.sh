#!/bin/sh
# Trunk post_build hook: writes the Content-Security-Policy sources of the
# inline <script> elements of index.html ('sha256-<base64>' of each body:
# trunk injects an inline module script that starts the wasm) into
# <meta name="oxideviewer-csp-script-hashes">. The nginx image reads that tag
# at start-up (deploy/docker/16-oxideviewer-csp.envsh) to build the script-src
# of the header it sends. Last of the hooks: the hashes do not depend on the
# other <meta> tags, but every hook rewrites index.html.
# Needs perl (Debian's perl-base is enough: no Digest::SHA), sha256sum (or
# shasum) and base64.
set -eu
dir=${TRUNK_STAGING_DIR:?run by trunk}
index=$dir/index.html
export CSP_HASHES_TMP="$dir/index.html.csp-hashes.tmp"
if command -v sha256sum > /dev/null 2>&1; then
    sum=sha256sum
else
    sum="shasum -a 256"
fi
# The body of each inline script (the exact bytes between the tags; a
# <script src=…> is not inline) goes to $CSP_HASHES_TMP.<n>; prints their number.
count=$(perl -0777 -ne '
    my $n = 0;
    while (/<script\b([^>]*)>(.*?)<\/script>/gs) {
        my ($attrs, $body) = ($1, $2);
        next if $attrs =~ /\bsrc\s*=/;
        $n++;
        open(my $f, ">", "$ENV{CSP_HASHES_TMP}.$n") or die "csp-hashes.sh: $!";
        binmode $f;
        print $f $body;
        close $f;
    }
    print $n;
' "$index")
hashes=
i=1
while [ "$i" -le "$count" ]; do
    hex=$($sum "$CSP_HASHES_TMP.$i" | cut -d' ' -f1)
    b64=$(perl -e 'print pack("H*", $ARGV[0])' "$hex" | base64 | tr -d '\n')
    hashes="$hashes${hashes:+ }'sha256-$b64'"
    rm -f "$CSP_HASHES_TMP.$i"
    i=$((i + 1))
done
sed "s|name=\"oxideviewer-csp-script-hashes\" content=\"[^\"]*\"|name=\"oxideviewer-csp-script-hashes\" content=\"$hashes\"|" \
    "$index" > "$CSP_HASHES_TMP"
mv "$CSP_HASHES_TMP" "$index"
grep -q "name=\"oxideviewer-csp-script-hashes\" content=\"$hashes\"" "$index" || {
    echo "csp-hashes.sh: no <meta name=\"oxideviewer-csp-script-hashes\"> in index.html" >&2
    exit 1
}
echo "csp-hashes.sh: $count inline script(s) in index.html: ${hashes:-none}"
