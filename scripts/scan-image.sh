#!/usr/bin/env bash
# Scan of a Docker image for known vulnerabilities with Trivy: its base image's packages (Alpine apk
# for the `viewer` target) and any binary carrying dependency metadata.
#
#   scripts/scan-image.sh <image>   e.g. oxideviewer-viewer:latest (local), ghcr.io/alambec/oxideviewer:latest
#
# Fails on a HIGH or CRITICAL vulnerability that has a fixed version (`--ignore-unfixed`): the base
# images go by floating tags, and the Dockerfile runs `apk upgrade`: rebuilding the
# image is enough. Uses `trivy` from PATH, else downloads
# the pinned release below, checked by its sha256 (refresh both when bumping:
# `trivy_<version>_checksums.txt` of the release). A private registry
# needs TRIVY_USERNAME and TRIVY_PASSWORD (or a `docker login`).
set -euo pipefail

TRIVY_VERSION=0.76.2
TRIVY_SHA256=bc0fc726e017b8927a62b2d3531d7a84ee01769daf5c99ed866dced54089fdbf

image=${1:?usage: scripts/scan-image.sh <image>}

trivy=$(command -v trivy || true)
if [[ -z "$trivy" ]]; then
    if [[ "$(uname -sm)" != "Linux x86_64" ]]; then
        echo "trivy is missing (https://trivy.dev); only Linux x86_64 is downloaded here" >&2
        exit 1
    fi
    dir=$(mktemp -d)
    trap 'rm -rf "$dir"' EXIT
    archive="$dir/trivy.tar.gz"
    # Retried as the Dockerfile's downloads: a timed-out download (curl exit 28) failed a release.
    curl -fsSL --retry 5 --retry-all-errors --connect-timeout 20 --max-time 300 -o "$archive" \
        "https://github.com/aquasecurity/trivy/releases/download/v${TRIVY_VERSION}/trivy_${TRIVY_VERSION}_Linux-64bit.tar.gz"
    echo "${TRIVY_SHA256}  $archive" | sha256sum -c --quiet -
    tar -xzf "$archive" -C "$dir" trivy
    trivy="$dir/trivy"
fi

"$trivy" image --no-progress --scanners vuln --severity HIGH,CRITICAL --ignore-unfixed --exit-code 1 "$image"
