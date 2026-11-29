#!/bin/bash
# Publish a Photon for ferros dev build to the kists development channel: build -> sign (marked development in its signed declaration) -> upload the capsule and its entry -> list it.
# Only a ferros device whose kist management follows development builds for Photon is offered it (ferros, 2026-11-28); every other device keeps the release.
# The capsule is built from the live tree like every dev-*.sh (the bump commit pins what it embeds), on ferros's toolchain from the ferros repo beside this one (scripts/lib/ferros-kist.sh).
set -e
cd "$(dirname "$0")/../../.."
source scripts/lib/manifest.sh
source scripts/lib/ferros-kist.sh

# Refuse-dirty + the pinned version before the build, as every dev publish.
manifest_begin_dev_publish "ferros"
ferros_kist_preflight
FULL_VERSION="$MANIFEST_PUBLISH_VERSION"
ferros_kist_freeze ""
echo "Photon for ferros dev v$FULL_VERSION, from:"
echo "$FERROS_KIST_FROM"

echo "Building Photon for ferros (the kist capsule)..."
ferros_kist_build

echo "Signing the capsule as a development build (release key, Photon's option)..."
[ -x target/debug/photon-manifest ] || cargo build --bin photon-manifest
ferros_kist_sign ./target/debug/photon-manifest development

KISTS_BUCKET="kists"
KISTS_URL="http://kists.fgtw.org"
FERROS_B3="$(b3sum "$FERROS_KIST_CAPSULE" | cut -d' ' -f1)"
FERROS_KIST_KEY="capsules/$FERROS_B3.vsf"

echo "Uploading the capsule and its entry to the kists bucket..."
wrangler r2 object put "$KISTS_BUCKET/$FERROS_KIST_KEY" --file "$FERROS_KIST_CAPSULE" --content-type application/octet-stream --remote
wrangler r2 object put "$KISTS_BUCKET/capsules/$FERROS_B3.entry.vsf" --file "$FERROS_KIST_ENTRY" --content-type application/vnd.vsf --cache-control 'public, max-age=31536000, immutable' --remote

echo "Listing it in the kists directory (the channel comes from the signed declaration)..."
ferros_kist_publish

echo ""
echo "Photon for ferros dev v$FULL_VERSION published: $KISTS_URL/$FERROS_KIST_KEY (blake3 $FERROS_B3)"

# Publish landed: bump the patch and commit, opening the next dev line.
manifest_end_dev_publish
