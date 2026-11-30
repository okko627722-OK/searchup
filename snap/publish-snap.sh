#!/bin/sh
set -eu

project=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$project"

REPO="okko627722-OK/searchup"
SNAP_NAME="searchup"
SNAP_FILE=$(ls -1 dist/searchup_*_amd64.snap 2>/dev/null | tail -n 1 || true)

if ! command -v snapcraft >/dev/null 2>&1; then
    printf '%s\n' "snapcraft is not installed yet. Install it first with:" >&2
    printf '%s\n\n' "  sudo snap install snapcraft --classic" >&2
    exit 1
fi

if [ -z "$SNAP_FILE" ] || [ ! -f "$SNAP_FILE" ]; then
    printf '%s\n' "No built .snap found in dist/. Download the latest CI artifact first with:" >&2
    printf '%s\n' "  gh run download -R $REPO -n searchup-snap-amd64 -D dist" >&2
    exit 1
fi

printf '%s\n' "==> Checking Snapcraft login..."
if ! snapcraft whoami >/dev/null 2>&1; then
    snapcraft login
fi
snapcraft whoami

printf '\n%s\n' "==> Registering '$SNAP_NAME' on the Snap Store (safe if already registered to you)..."
snapcraft register "$SNAP_NAME" || true

if command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
    printf '\n%s\n' "==> Exporting Snap Store CI credentials to GitHub Secret SNAPCRAFT_STORE_CREDENTIALS..."
    creds=$(mktemp)
    chmod 600 "$creds"
    trap 'rm -f -- "$creds"' EXIT HUP INT TERM
    if snapcraft export-login --snaps="$SNAP_NAME" \
        --acls package_access,package_push,package_update,package_release \
        "$creds"; then
        gh secret set SNAPCRAFT_STORE_CREDENTIALS -R "$REPO" < "$creds"
        printf '%s\n' "Saved SNAPCRAFT_STORE_CREDENTIALS to $REPO."
    fi
    rm -f -- "$creds"
fi

printf '\n%s\n' "==> Uploading $SNAP_FILE to the Snap Store (edge channel)..."
snapcraft upload "$SNAP_FILE" --release=edge || true

printf '\n%s\n' "=================================================================="
printf '%s\n' "Next: Submit your one-time Classic Confinement request at:"
printf '%s\n' "  https://forum.snapcraft.io/c/store-requests/19"
printf '%s\n' "Title: Classic confinement request for searchup"
printf '%s\n' "Body:  Copy & paste from snap/STORE_REQUEST.md"
printf '%s\n' "=================================================================="
