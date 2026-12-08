#!/bin/sh
# Writes the app's config.json at container start: a base configuration with
# the OXIDEVIEWER_* variables applied on top of it.
#
# Base: OXIDEVIEWER_CONFIG_JSON (the whole file), else OXIDEVIEWER_CONFIG_FILE,
# by default /etc/oxideviewer/config.json: crates/viewer/public/config.json as
# built into the image (mount your own there).
#
# Each variable replaces one part of the base; everything else is kept:
#   OXIDEVIEWER_DATASOURCE_NAME, OXIDEVIEWER_DICOMWEB_ROOT: dataSources, one
#     source (name: the base's first source, else "PACS"; root: "/dicom-web",
#     i.e. the nginx proxy);
#   OXIDEVIEWER_INSTITUTION: institutionName;
#   OXIDEVIEWER_OIDC_AUTHORITY + OXIDEVIEWER_OIDC_CLIENT_ID
#     [+ OXIDEVIEWER_OIDC_SCOPE, default "openid profile"]: oidc;
#   OXIDEVIEWER_QUESTIONNAIRE_FILE: characteristicOptionsList, a JSON array
#     (see oxideviewer_core::questionnaire), replacing the base's
#     questionnaires (segmentationWorkflows too); "none" removes them all;
#   OXIDEVIEWER_LAUNCH_CONFIG_URL [+ OXIDEVIEWER_LAUNCH_PORTAL_URL]: launch
#     (one portal, ?launchToken=…, see crates/viewer/src/launch.rs);
#   OXIDEVIEWER_TRUSTED_ISSUERS: trustedIssuers, portals allowed to launch with
#     ?iss=…&launchToken=…, separated by spaces or commas;
#   OXIDEVIEWER_CONCURRENT_FRAME_REQUESTS: concurrentFrameRequests, frame
#     requests kept in flight towards the server, all series together (a
#     positive integer, at most 96 used);
#   OXIDEVIEWER_ALLOW_DOWNLOAD: allowDownload, the button saving the
#     segmentation (SEG) and its report (SR) as files: true/1/yes/on or
#     false/0/no/off (hidden by default);
#   OXIDEVIEWER_DRAFTS: drafts, the reading draft kept in the browser
#     (IndexedDB) and offered back after a reload: true/1/yes/on or
#     false/0/no/off (kept by default; false on shared workstations);
#   OXIDEVIEWER_MEMORY_PROFILE: memoryProfile, the budgets of caches, textures
#     and volumes: workstation or tablet (chosen by the screen by default: a
#     tablet under the iPad app or on a touch-first screen);
#   OXIDEVIEWER_PRIORS: priors, the « Examens antérieurs » panel searching the
#     patient's other studies by Patient ID: true/1/yes/on or false/0/no/off
#     (shown by default);
#   OXIDEVIEWER_LAUNCH_PRIORS: launch.priors, the same panel in launch mode
#     (a portal's token may see more than its collection): true/... or
#     false/... (off by default; applied after OXIDEVIEWER_LAUNCH_CONFIG_URL);
#   OXIDEVIEWER_UID_PREFIX: uidPrefix, root of the UIDs of the SEG, SR and
#     ANN the viewer writes (OxideViewer's 1.3.6.1.4.1.64398.1.1.2.1 by default,
#     2.25 for UUID-derived UIDs); the viewer checks it (digits
#     and dots, at most 40 characters) and, if it is invalid, shows why in a
#     banner and writes nothing.
#
# A config.json mounted over /usr/share/nginx/html/config.json is served as
# is, without the variables.
set -eu
target=/usr/share/nginx/html/config.json
base=${OXIDEVIEWER_CONFIG_FILE:-/etc/oxideviewer/config.json}

if grep -q " $target " /proc/self/mountinfo 2>/dev/null; then
    echo "oxideviewer: config.json mounted on $target, served as is (mount it on $base to apply the OXIDEVIEWER_* variables)"
    exit 0
fi

work=$target.tmp
# Applies a jq filter to the configuration being built.
apply() {
    jq "$@" "$work" > "$work.next"
    mv "$work.next" "$work"
}

if [ -n "${OXIDEVIEWER_CONFIG_JSON:-}" ]; then
    printf '%s' "$OXIDEVIEWER_CONFIG_JSON" | jq . > "$work"
    source="OXIDEVIEWER_CONFIG_JSON"
else
    jq . "$base" > "$work"
    source=$base
fi

if [ -n "${OXIDEVIEWER_DATASOURCE_NAME:-}${OXIDEVIEWER_DICOMWEB_ROOT:-}" ]; then
    apply --arg name "${OXIDEVIEWER_DATASOURCE_NAME:-}" --arg root "${OXIDEVIEWER_DICOMWEB_ROOT:-/dicom-web}" \
        '.dataSources = [{
            name: (if $name != "" then $name else (.dataSources[0].name // "PACS") end),
            qidoRoot: $root, wadoRoot: $root, stowRoot: $root
        }]'
fi
if [ -n "${OXIDEVIEWER_INSTITUTION:-}" ]; then
    apply --arg v "$OXIDEVIEWER_INSTITUTION" '.institutionName = $v'
fi
if [ -n "${OXIDEVIEWER_OIDC_AUTHORITY:-}" ]; then
    if [ -z "${OXIDEVIEWER_OIDC_CLIENT_ID:-}" ]; then
        echo "oxideviewer: OXIDEVIEWER_OIDC_CLIENT_ID is required with OXIDEVIEWER_OIDC_AUTHORITY" >&2
        rm -f "$work"
        exit 1
    fi
    apply --arg authority "$OXIDEVIEWER_OIDC_AUTHORITY" --arg client "$OXIDEVIEWER_OIDC_CLIENT_ID" \
        --arg scope "${OXIDEVIEWER_OIDC_SCOPE:-openid profile}" \
        '.oidc = {authority: $authority, clientId: $client, scope: $scope}'
fi
case "${OXIDEVIEWER_QUESTIONNAIRE_FILE:-}" in
    "") ;;
    none) apply 'del(.characteristicOptionsList, .segmentationWorkflows)' ;;
    *) apply --slurpfile q "$OXIDEVIEWER_QUESTIONNAIRE_FILE" \
        '.characteristicOptionsList = $q[0] | del(.segmentationWorkflows)' ;;
esac
if [ -n "${OXIDEVIEWER_LAUNCH_CONFIG_URL:-}" ]; then
    apply --arg url "$OXIDEVIEWER_LAUNCH_CONFIG_URL" --arg portal "${OXIDEVIEWER_LAUNCH_PORTAL_URL:-}" \
        '.launch = {configUrl: $url} + (if $portal != "" then {portalUrl: $portal} else {} end)'
fi
if [ -n "${OXIDEVIEWER_TRUSTED_ISSUERS:-}" ]; then
    apply --arg v "$OXIDEVIEWER_TRUSTED_ISSUERS" \
        '.trustedIssuers = [$v | splits("[ ,]+") | select(. != "")]'
fi

if [ -n "${OXIDEVIEWER_CONCURRENT_FRAME_REQUESTS:-}" ]; then
    case "$OXIDEVIEWER_CONCURRENT_FRAME_REQUESTS" in
        *[!0-9]* | 0*)
            echo "oxideviewer: OXIDEVIEWER_CONCURRENT_FRAME_REQUESTS must be a positive integer" >&2
            rm -f "$work"
            exit 1
            ;;
    esac
    apply --argjson n "$OXIDEVIEWER_CONCURRENT_FRAME_REQUESTS" '.concurrentFrameRequests = $n'
fi

case "${OXIDEVIEWER_ALLOW_DOWNLOAD:-}" in
    "") ;;
    true | TRUE | True | 1 | yes | YES | on | ON) apply '.allowDownload = true' ;;
    false | FALSE | False | 0 | no | NO | off | OFF) apply '.allowDownload = false' ;;
    *)
        echo "oxideviewer: OXIDEVIEWER_ALLOW_DOWNLOAD must be true or false" >&2
        rm -f "$work"
        exit 1
        ;;
esac
case "${OXIDEVIEWER_DRAFTS:-}" in
    "") ;;
    true | TRUE | True | 1 | yes | YES | on | ON) apply '.drafts = true' ;;
    false | FALSE | False | 0 | no | NO | off | OFF) apply '.drafts = false' ;;
    *)
        echo "oxideviewer: OXIDEVIEWER_DRAFTS must be true or false" >&2
        rm -f "$work"
        exit 1
        ;;
esac
case "${OXIDEVIEWER_MEMORY_PROFILE:-}" in
    "") ;;
    workstation | Workstation | WORKSTATION) apply '.memoryProfile = "workstation"' ;;
    tablet | Tablet | TABLET) apply '.memoryProfile = "tablet"' ;;
    *)
        echo "oxideviewer: OXIDEVIEWER_MEMORY_PROFILE must be workstation or tablet" >&2
        rm -f "$work"
        exit 1
        ;;
esac
case "${OXIDEVIEWER_PRIORS:-}" in
    "") ;;
    true | TRUE | True | 1 | yes | YES | on | ON) apply '.priors = true' ;;
    false | FALSE | False | 0 | no | NO | off | OFF) apply '.priors = false' ;;
    *)
        echo "oxideviewer: OXIDEVIEWER_PRIORS must be true or false" >&2
        rm -f "$work"
        exit 1
        ;;
esac
case "${OXIDEVIEWER_LAUNCH_PRIORS:-}" in
    "") ;;
    true | TRUE | True | 1 | yes | YES | on | ON) apply '.launch = ((.launch // {}) + {priors: true})' ;;
    false | FALSE | False | 0 | no | NO | off | OFF) apply '.launch = ((.launch // {}) + {priors: false})' ;;
    *)
        echo "oxideviewer: OXIDEVIEWER_LAUNCH_PRIORS must be true or false" >&2
        rm -f "$work"
        exit 1
        ;;
esac
if [ -n "${OXIDEVIEWER_UID_PREFIX:-}" ]; then
    apply --arg v "$OXIDEVIEWER_UID_PREFIX" '.uidPrefix = $v'
fi

mv "$work" "$target"
echo "oxideviewer: config.json from $source and the environment"
