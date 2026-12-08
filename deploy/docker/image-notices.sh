#!/bin/sh
# Licence notices of the `viewer` image, written at build time by the Dockerfile's viewer stage
# (as root, after its last `apk add`, so that the list is the image's own) into
# /usr/share/doc/oxideviewer:
#   IMAGE-NOTICES.txt  every installed package of the base image (version, origin, licence),
#                      where its source is, and Alambec Inc.'s written offer of that source
#   licenses/          the texts of the copyleft licences found among them (deploy/docker/licenses,
#                      from SPDX license-list-data v3.29.0)
# OxideViewer's own licences (LICENSE, LICENSE-COMMERCIAL.md) are copied beside it by the Dockerfile;
# the web app's third-party notices are /usr/share/nginx/html/THIRD-PARTY-NOTICES.txt.
# Fails when the package list is empty or a package carries a copyleft licence whose text is missing
# (or not known here: AGPL, EPL, CDDL…).
#
# Usage: image-notices.sh <licence texts dir> <output dir>
# Environment (tests): OXIDEVIEWER_ALPINE_RELEASE_FILE (default /etc/alpine-release).
set -eu
texts=$1
out=$2
release_file=${OXIDEVIEWER_ALPINE_RELEASE_FILE:-/etc/alpine-release}

alpine=$(cat "$release_file")
branch=$(echo "$alpine" | cut -d. -f1,2)
# `name-version arch {origin} (licence) [installed]` → `name-version|origin|licence`.
packages=$(apk list -I 2>/dev/null \
    | sed -n 's/^\([^ ]*\) [^ ]* {\([^}]*\)} (\(.*\)) \[installed\]$/\1|\2|\3/p' | sort)
[ -n "$packages" ] || { echo "image-notices.sh: no installed package listed by apk" >&2; exit 1; }

# Copyleft licences the image may carry, with the text each one needs.
needs_text() {
    case $1 in
        GPL-2.0*) echo GPL-2.0-only ;;
        GPL-3.0*) echo GPL-3.0-only ;;
        LGPL-2.1*) echo LGPL-2.1-only ;;
        # The LGPL v3 is a set of additional permissions on the GPL v3: both texts go with it.
        LGPL-3.0*) echo LGPL-3.0-only GPL-3.0-only ;;
        MPL-2.0*) echo MPL-2.0 ;;
        # Other copyleft licences: no text here yet, add it to deploy/docker/licenses and above.
        GPL-1.0* | LGPL-2.0* | AGPL-* | EPL-* | CDDL-* | EUPL-* | OSL-* | CPL-* | MS-RL | SSPL-* | CECILL-*)
            echo "image-notices.sh: copyleft licence $1 without a text in deploy/docker/licenses" >&2
            echo "-" ;;
    esac
}
mkdir -p "$out/licenses"
copyleft=""
for id in $(echo "$packages" | cut -d'|' -f3 | tr -c 'A-Za-z0-9.+-' '\n' | sort -u); do
    texts_needed=$(needs_text "$id")
    [ "$texts_needed" != "-" ] || exit 1
    for text in $texts_needed; do
        [ -f "$texts/$text.txt" ] || { echo "image-notices.sh: $id is used but $texts/$text.txt is missing" >&2; exit 1; }
        cp "$texts/$text.txt" "$out/licenses/$text.txt"
        case " $copyleft " in *" $text "*) ;; *) copyleft="$copyleft $text" ;; esac
    done
done

{
    cat <<EOF
OxideViewer image — licence notices
===================================

This image holds OxideViewer's web application, served by nginx on the base image
nginxinc/nginx-unprivileged:stable-alpine-slim (Alpine Linux $alpine).

- OxideViewer itself: AGPL-3.0-only OR LicenseRef-OxideViewer-Commercial, see LICENSE and
  LICENSE-COMMERCIAL.md in this directory.
- Third-party components of the web application: /usr/share/nginx/html/THIRD-PARTY-NOTICES.txt
  (also served by the image at /THIRD-PARTY-NOTICES.txt).
- Packages of the base image: listed below, each under its own licence. Every package's licence
  text and copyright notices are in its source, located below; the texts of the copyleft licences
  among them are also in licenses/:
  $(echo "$copyleft" | tr ' ' '\n' | sed '/^$/d' | sort | tr '\n' ' ' | sed 's/ $//; s/ /, /g').

Installed packages (package-version, source package, licence)
--------------------------------------------------------------
EOF
    echo "$packages" | while IFS='|' read -r package origin licence; do
        printf '  %-44s %-26s %s\n' "$package" "$origin" "$licence"
    done
    cat <<EOF

Source code
-----------
- Alpine Linux packages: the build recipe of each source package is in
  https://gitlab.alpinelinux.org/alpine/aports (branch $branch-stable, directory main/<source package>
  or community/<source package>), with the upstream sources it names, mirrored at
  https://distfiles.alpinelinux.org/distfiles/v$branch/.
- nginx and its nginx-module-* packages (from the nginx.org package repository):
  https://nginx.org/download/ and https://github.com/nginx/pkg-oss.

Written offer
-------------
For at least three years after it last distributes this image, and for as long as it offers
support for it, Alambec Inc. will give any third party who asks, for a charge no more than its cost
of physically performing source distribution, a complete machine-readable copy of the
Corresponding Source of every package above that is licensed under the GNU GPL, the GNU LGPL or
the Mozilla Public License, in the versions listed. Ask at contact@alambec.com, naming the image
and its version.
EOF
} > "$out/IMAGE-NOTICES.txt"
