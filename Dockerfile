# syntax=docker/dockerfile:1
# Builds the web app (trunk, release) and produces the `viewer` image (nginx).
#
# The web app (wasm, JS, HTML) is the same on every platform: it is built once,
# natively, on the platform of the build (`--platform=$BUILDPLATFORM`), and only
# copied into each target's nginx. A multi-platform build
# (`--platform linux/amd64,linux/arm64`) hence never compiles Rust under QEMU
# for the `viewer` image, only runs its few `apk` steps there.

FROM --platform=$BUILDPLATFORM rust:1.99-slim-bookworm AS web
ARG BUILDARCH
ARG TRUNK_VERSION=0.22.1
# Must match `[tools] wasm_opt` of crates/viewer/Trunk.toml.
ARG WASM_OPT_VERSION=version_131
# sha256 of the tarballs downloaded below (trunk, binaryen's wasm-opt, and
# wasm-bindgen in the version of Cargo.lock), per architecture: a download
# whose sum differs fails the build. When bumping TRUNK_VERSION or
# WASM_OPT_VERSION, or when Cargo.lock changes wasm-bindgen's version, refresh
# them with, for each of the two architectures,
#   curl -fsSL <URL of the tarball below> | sha256sum
# and the x86_64 ones in .github/workflows/pages.yml too.
ARG TRUNK_SHA256_X86_64=a1fe5cd6b053f5a76f66b598d296022a7f06f56def6013cc16cd6897d53f5363
ARG TRUNK_SHA256_AARCH64=8c84a939aaf48bbdac2d78195c932adb319e610fb2cbf791bae07b2660cf3e46
ARG WASM_OPT_SHA256_X86_64=b5bf1f0eaf17c63ee588ff7a5954dc8f6ce2c26989051c66f24dfe9ece3e46db
ARG WASM_OPT_SHA256_AARCH64=ba991f677edd9a21d2bc96c0144bc8ac5b112d4d98a3eb266e075e22e557df2a
ARG WASM_BINDGEN_SHA256_X86_64=9687f3bb551b9f66f37ed32a40d7913a00f7962db653054e56857bc306c3227f
ARG WASM_BINDGEN_SHA256_AARCH64=99ffc93ce80081b91632e2b539b782821a8f3439ab0fddc645287462b2f55d3d
RUN apt-get update \
    && apt-get install -y --no-install-recommends curl ca-certificates \
    && rm -rf /var/lib/apt/lists/*
RUN rustup target add wasm32-unknown-unknown
# Build tools installed in this cached layer, downloads retried, instead of
# being fetched by trunk at every build (a timed-out wasm-opt download failed
# whole builds): trunk uses them from the PATH when their versions match, and
# `--offline` below keeps it from downloading anything. wasm-bindgen must be
# the version of Cargo.lock. Static (musl) trunk: the glibc build needs a newer
# glibc than bookworm's. Each tarball is downloaded to a file and its sha256
# checked (`get <url> <sha256> <file>`) before anything is extracted.
COPY Cargo.lock /tmp/Cargo.lock
RUN set -eu; \
    case "$BUILDARCH" in \
        arm64) arch=aarch64; trunk_sha=$TRUNK_SHA256_AARCH64; wasm_opt_sha=$WASM_OPT_SHA256_AARCH64; bindgen_sha=$WASM_BINDGEN_SHA256_AARCH64 ;; \
        *) arch=x86_64; trunk_sha=$TRUNK_SHA256_X86_64; wasm_opt_sha=$WASM_OPT_SHA256_X86_64; bindgen_sha=$WASM_BINDGEN_SHA256_X86_64 ;; \
    esac; \
    get() { \
        curl -fsSL --retry 5 --retry-all-errors --connect-timeout 20 --max-time 900 -o "$3" "$1"; \
        echo "$2  $3" | sha256sum -c - \
            || { echo "sha256 mismatch for $1: refresh the *_SHA256_* build args of the Dockerfile" >&2; exit 1; }; \
    }; \
    get "https://github.com/trunk-rs/trunk/releases/download/v${TRUNK_VERSION}/trunk-${arch}-unknown-linux-musl.tar.gz" \
        "$trunk_sha" /tmp/trunk.tar.gz; \
    tar -xzf /tmp/trunk.tar.gz -C /usr/local/bin trunk; \
    get "https://github.com/WebAssembly/binaryen/releases/download/${WASM_OPT_VERSION}/binaryen-${WASM_OPT_VERSION}-${arch}-linux.tar.gz" \
        "$wasm_opt_sha" /tmp/binaryen.tar.gz; \
    tar -xzf /tmp/binaryen.tar.gz -C /tmp; \
    mv "/tmp/binaryen-${WASM_OPT_VERSION}/bin/wasm-opt" /usr/local/bin/; \
    bindgen=$(sed -n '/^name = "wasm-bindgen"$/{n;s/^version = "\(.*\)"$/\1/p;}' /tmp/Cargo.lock); \
    get "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/${bindgen}/wasm-bindgen-${bindgen}-${arch}-unknown-linux-musl.tar.gz" \
        "$bindgen_sha" /tmp/wasm-bindgen.tar.gz; \
    tar -xzf /tmp/wasm-bindgen.tar.gz -C /tmp; \
    mv "/tmp/wasm-bindgen-${bindgen}-${arch}-unknown-linux-musl/wasm-bindgen" /usr/local/bin/; \
    rm -rf /tmp/trunk.tar.gz /tmp/binaryen.tar.gz /tmp/wasm-bindgen.tar.gz /tmp/binaryen-* /tmp/wasm-bindgen-* /tmp/Cargo.lock; \
    trunk --version; wasm-opt --version; wasm-bindgen --version
WORKDIR /src
COPY . .
# Version shown in the settings dialog (`.git` is not copied): a tag or a commit id, passed with
# `--build-arg OXIDEVIEWER_VERSION=$(git describe --tags --exact-match 2>/dev/null || git rev-parse --short=10 HEAD)`.
ARG OXIDEVIEWER_VERSION=
ENV OXIDEVIEWER_VERSION=${OXIDEVIEWER_VERSION}
# Cargo caches speed up rebuilds; the results are copied out of the cached target dir.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=oxideviewer-web-target,target=/src/target \
    cd crates/viewer && trunk build --release --offline \
    && mkdir -p /out && cp -r /src/crates/viewer/dist /out/dist
# Compressed once here at the best level, served by nginx's gzip_static. Not
# config.json: it is rewritten at start-up.
RUN find /out/dist -type f \( -name '*.wasm' -o -name '*.js' -o -name '*.css' -o -name '*.html' -o -name 'dicom-codes.json' -o -name 'THIRD-PARTY-NOTICES.txt' \) \
    -exec gzip -9 -k -n {} +

# Unprivileged nginx (uid 101, port 8080). Configuration through the
# environment, see deploy/docker/40-oxideviewer-config.sh.
# OpenShift runs it under an arbitrary uid in group 0: what it writes at
# start-up belongs to group 0, as /etc/nginx in the base image.
# The slim variant: the same nginx build (same compiled-in modules, same entrypoint scripts, envsubst
# and BusyBox's wget for the HEALTHCHECK) without curl, the dynamic modules (geoip, image-filter, njs,
# xslt), which the configuration does not load, nor the libraries they pull in (X11, gd, tiff, fonts…):
# about 20 packages instead of 75, as many fewer licences to carry and vulnerabilities to patch.
FROM nginxinc/nginx-unprivileged:stable-alpine-slim AS viewer
ENV OXIDEVIEWER_DICOMWEB_UPSTREAM=http://orthanc:8042/dicom-web/ \
    OXIDEVIEWER_MAX_UPLOAD=512m
COPY --chmod=644 deploy/nginx/default.conf.template /etc/nginx/templates/default.conf.template
COPY --chmod=755 deploy/docker/15-oxideviewer-resolver.envsh /docker-entrypoint.d/15-oxideviewer-resolver.envsh
COPY --chmod=755 deploy/docker/16-oxideviewer-csp.envsh /docker-entrypoint.d/16-oxideviewer-csp.envsh
COPY --chmod=755 deploy/docker/17-oxideviewer-upstream.envsh /docker-entrypoint.d/17-oxideviewer-upstream.envsh
COPY --chmod=755 deploy/docker/40-oxideviewer-config.sh /docker-entrypoint.d/40-oxideviewer-config.sh
COPY --from=web --chown=101:0 /out/dist /usr/share/nginx/html
# Base of the config.json written at start-up (crates/viewer/public/config.json).
COPY --from=web /out/dist/config.json /etc/oxideviewer/config.json
# Licence notices of the image (/usr/share/doc/oxideviewer): OxideViewer's licences here, the base
# image's packages, their copyleft licence texts and the written offer of their source written by
# image-notices.sh below, after the last `apk add` so that it lists the image's own packages.
COPY --chmod=644 LICENSE LICENSE-COMMERCIAL.md /usr/share/doc/oxideviewer/
COPY deploy/docker/licenses /tmp/licenses
COPY --chmod=755 deploy/docker/image-notices.sh /tmp/image-notices.sh
USER root
# Security fixes of packages published since the base image was built (scripts/scan-image.sh reports
# those with a fix), so that rebuilding is enough. The base pins its nginx (`nginx=<version>` in
# /etc/apk/world), which `apk upgrade` hence never touches: it is taken again from where the base takes
# it, nginx.org's stable packages, signed by the key the base holds. That package holds an index.html:
# without the protected path it would replace the app's; the files apk sets aside instead (`.apk-new`)
# are removed. config.json is written at start-up by the unprivileged user, with jq.
# What the package repositories hold is unknown to the layer cache (the GitHub Actions one outlives a
# failed scan): the date of the build in the step has every dated build run it again.
ARG OXIDEVIEWER_CREATED=
RUN : "packages as of ${OXIDEVIEWER_CREATED}" \
    && apk upgrade --no-cache \
    && mkdir -p /etc/apk/protected_paths.d \
    && echo '+usr/share/nginx/html' >/etc/apk/protected_paths.d/oxideviewer.list \
    && apk add --no-cache --upgrade --repositories-file /dev/null \
        -X "https://nginx.org/packages/alpine/v$(cut -d. -f1,2 /etc/alpine-release)/main" nginx \
    && find /etc /usr/share/nginx/html -name '*.apk-new' -delete \
    && apk add --no-cache jq \
    && /tmp/image-notices.sh /tmp/licenses /usr/share/doc/oxideviewer \
    && rm -rf /tmp/licenses /tmp/image-notices.sh \
    && chmod 755 /usr/share/doc /usr/share/doc/oxideviewer \
    && chown 101:0 /usr/share/nginx/html && chmod g+w /usr/share/nginx/html \
    # Some BuildKit versions give the directory that `COPY --chmod=644` creates
    # the file's mode (to its parents too: the slim base has no /usr/share/doc): without x, nginx could
    # not read its template, nor anyone the notices.
    && chmod 755 /etc/nginx/templates \
    && rm -f /etc/nginx/conf.d/default.conf
USER 101
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=3s CMD wget -q -O /dev/null http://127.0.0.1:8080/healthz || exit 1
# OCI labels (https://specs.opencontainers.org/image-spec/annotations/). Version, revision and date passed by the build:
# `--build-arg OXIDEVIEWER_VERSION=… --build-arg OXIDEVIEWER_REVISION=$(git rev-parse HEAD)
#  --build-arg OXIDEVIEWER_CREATED=$(date -u +%Y-%m-%dT%H:%M:%SZ)`; the date is declared above, for the packages.
ARG OXIDEVIEWER_VERSION=
ARG OXIDEVIEWER_REVISION=
LABEL org.opencontainers.image.title="OxideViewer" \
      org.opencontainers.image.description="DICOM viewer in Rust and WebAssembly over DICOMweb: unprivileged nginx serving the web app and proxying /dicom-web/ to the PACS" \
      org.opencontainers.image.vendor="Alambec Inc." \
      org.opencontainers.image.authors="contact@alambec.com" \
      org.opencontainers.image.licenses="AGPL-3.0-only OR LicenseRef-OxideViewer-Commercial" \
      org.opencontainers.image.url="https://github.com/alambec/OxideViewer" \
      org.opencontainers.image.source="https://github.com/alambec/OxideViewer" \
      org.opencontainers.image.documentation="https://github.com/alambec/OxideViewer#readme" \
      org.opencontainers.image.base.name="docker.io/nginxinc/nginx-unprivileged:stable-alpine-slim" \
      org.opencontainers.image.version="${OXIDEVIEWER_VERSION}" \
      org.opencontainers.image.revision="${OXIDEVIEWER_REVISION}" \
      org.opencontainers.image.created="${OXIDEVIEWER_CREATED}"
