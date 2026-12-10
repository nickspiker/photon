#!/bin/bash
# Publish a macOS Apple Silicon dev build (cross-compiled from Linux via osxcross, logging on) to the R2 dev channel: build -> sign -> upload binary.
# The osxcross clang-wrapper env mirrors deploy.sh's release recipe for the aarch64-apple-darwin target.
# Binary-only, like the other dev-* scripts; dev-linux.sh publishes the arch-agnostic install-development.sh.
set -e
cd "$(dirname "$0")/../../.."
source scripts/lib/sign.sh
source scripts/lib/publish.sh
source scripts/lib/github.sh
source scripts/lib/manifest.sh

# Refuse-dirty + patch-bump + commit BEFORE the build, so the binary embeds a clean HEAD whose commit is exactly what the signed manifest claims (docs/updates.md).
manifest_begin_dev_publish "macos-arm64"

echo "Building macOS ARM64 development binary..."
# ON a Mac this target is NATIVE — no osxcross, no wrappers. .cargo/config.toml already defaults the linker to plain `clang` for exactly this case, so build with the env CLEAN; pointing at /mnt/Harbor paths that don't exist here is what breaks it.
# From Linux it stays the cross-build: the osxcross clang-wrapper env below mirrors deploy.sh's release recipe.
if [ "$(uname -s)" = "Darwin" ]; then
    cargo build --features development --target aarch64-apple-darwin
else
    # CMAKE_TOOLCHAIN_FILE_* forces osxcross's cctools ar/ranlib for the vendored-libopus (audiopus_sys)
    # cmake build — without it CMake picks the host GNU ar and ld64 can't read the archive. See the toolchain file's header for the full story. Native Mac builds (the branch above) need none of this.
    # The macOS SDK for crates whose build scripts ask `xcrun` where it is (coreaudio-sys behind cpal): no xcrun on Linux, so the osxcross SDK is named outright — the same line deploy.sh carries (2026-09-17: the dev publish failed on 'AudioUnit/AudioUnit.h' not found without it).
    MACOS_SDK="$(ls -d /mnt/Harbor/Code/osxcross/target/SDK/MacOSX*.sdk | sort -V | tail -1)"
    [ -d "$MACOS_SDK" ] || { echo "ERROR: no macOS SDK under osxcross/target/SDK"; exit 1; }
    AR_aarch64_apple_darwin=/mnt/Harbor/Code/osxcross/target/bin/aarch64-apple-darwin23.5-ar CC_aarch64_apple_darwin=/mnt/Harbor/Code/osxcross/target/bin/aarch64-apple-darwin-clang-wrapper \
    COREAUDIO_SDK_PATH="$MACOS_SDK" \
    CXX_aarch64_apple_darwin=/mnt/Harbor/Code/osxcross/target/bin/aarch64-apple-darwin-clang-wrapper \
    CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER=/mnt/Harbor/Code/osxcross/target/bin/aarch64-apple-darwin-clang-wrapper \
    OSXCROSS_TRIPLE=aarch64-apple-darwin \
    CMAKE_TOOLCHAIN_FILE_aarch64_apple_darwin="$(pwd)/scripts/lib/osxcross-cmake.toolchain" \
        cargo build --features development --target aarch64-apple-darwin
fi
sign_binary debug aarch64-apple-darwin

echo "Uploading to R2 (primary)..."
publish_r2 "photon-messenger-macos-arm64-development" target/aarch64-apple-darwin/debug/photon-messenger

echo "Publishing dev manifest row..."
manifest_publish_dev_row "macOS" "arm64" "photon-messenger-macos-arm64-development" target/aarch64-apple-darwin/debug/photon-messenger

echo "Mirroring to GitHub Releases (dev)..."
publish_github_dev "photon-messenger-macos-arm64-development" target/aarch64-apple-darwin/debug/photon-messenger

echo ""
echo "macOS ARM64 dev published:"
echo "  $R2_BASE_URL/photon-messenger-macos-arm64-development"
echo "  Install: curl -sSfL $R2_BASE_URL/install-development.sh | sh"

# Publish landed — bump the patch + commit, opening the next dev line (publish-current-then-bump).
manifest_end_dev_publish
