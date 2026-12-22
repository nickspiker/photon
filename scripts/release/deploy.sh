#!/bin/bash
# The release: bump the version, build and sign every platform, publish, tag. It needs the release signing keys and the hosting credentials, so it is the maintainer's, not a contributor's (contributors run ./build.sh).
set -e
# Anchor to the repo root like dev.sh does — every source/sub-script below is repo-relative, and the bridge runs commands from wherever its shell happens to sit (field 2026-08-26: invoked from /, died at the first source).
cd "$(dirname "$0")/../.."
source scripts/lib/wrangler-auth.sh

source scripts/lib/github.sh
source scripts/lib/manifest.sh
# ALL sources live up here, before the bump: `source` is a POSIX special builtin, so its failure aborts the shell WITHOUT running the ERR trap — a mid-script source that dies post-bump strands the release commit with no rollback banner (field 2026-08-27, the stranded v67).
source scripts/lib/snapbuild.sh
# The release git flow (provenance-by-tag preflight/tag/advance) — a plain `git push` of an hour-old bump commit is rejected the instant another device pushed to main during the build (field 2026-08-28, five dead deploys). See the lib header; proven by scripts/test/release-git-test.sh.
source scripts/lib/release-git.sh
# Photon for ferros devices (the kist capsule): its toolchain check, freeze, build and signing, from the ferros repo beside this one (see the lib header).
source scripts/lib/ferros-kist.sh
# The Apple code signature and its read-back (never ad-hoc; see the lib header).
source scripts/lib/apple-sign.sh

# Source-level gates FIRST — before the lock, the release bump, or any of the cross-compiles below — so a comment/parse/migration slip fails in under a second, not after the whole platform matrix has built.
source scripts/lib/preflight.sh
SEAM_STRICT=1 preflight_gates

# The commit of every sibling path-dep crate, read HERE, the moment the strict seam gate has proved each one pushed and clean and before the snapshot freezes them (security audit UPW-012): a sibling that moves during the build must not change what the tag records. The tag message and the notes footer are written from these below.
SIBLING_LINES=""
SIBLING_SHORT=""
# The whole path-dep closure (snapbuild_crates), not photon's own Cargo.toml alone: a sibling's sibling is built from just as much (fgtw's fn-dsa-spirix, 2026-12-22).
for sib in $(snapbuild_crates | tr ' ' '\n' | grep -v '^photon$' | sort -u); do
    [ -d "../$sib/.git" ] || continue
    git -C "../$sib" remote | grep -q . || continue
    h="$(git -C "../$sib" rev-parse HEAD)"
    SIBLING_LINES="${SIBLING_LINES}sibling $sib $h"$'\n'
    SIBLING_SHORT="${SIBLING_SHORT} · $sib ${h:0:8}"
done

# Divergent-CMake-cache guard across the whole platform matrix (see cmake-scrub.sh): a vendored dep's cache configured under an older toolchain vintage re-configures mid-build with the install prefix reset to /usr/local (field 2026-08-31). Existence-check every triple here; the Android-specific NDK match runs again inside android-env.sh.
source scripts/lib/cmake-scrub.sh
for t in target/release target/debug target/*-*/release target/*-*/debug; do
    scrub_divergent_cmake_caches "$t"
done

# The ferros toolchain (ferros beside photon, its forks inside it, nightly, the aarch64 binutils) is checked NOW, in a second: Photon for ferros is a required target like Windows ARM64, so a missing piece refuses the deploy here instead of an hour in, after every other platform built.
ferros_kist_preflight || exit 1

# Version scheme (2026-07-16): major.minor.patch. THIS SCRIPT does the release increment: whatever the tree holds (X.Y.0 fresh, or X.Y.P after dev publishes), the release ships X.(Y+1).0 — minor bumped, patch zeroed (patch 0 is RESERVED for releases; dev publishes bump the patch ≥1 and reach clients via the dev manifest).
# Ordering discipline (same as the dev publishes): refuse a dirty tree, bump, COMMIT THE BUMP FIRST — so every built binary embeds the actual release commit (no "+dirty") and the signed manifest stamps the same HEAD. A failure anywhere rolls that one commit back (trap below), leaving the tree exactly as it started.
# The publish lock keeps a dev-*.sh from bumping the version mid-deploy (and vice versa) — the same race that mis-stamped a dev manifest row on 2026-07-16.
manifest_take_publish_lock
if [ -n "$(git status --porcelain)" ]; then
    # A diff confined to Cargo.lock is DETERMINISTIC BOOKKEEPING, not dirt: sibling path-dep crates bump their own versions and every cargo run lazily re-locks the next one (kete→manifestus→spirix in one evening, each blocking a deploy). Absorb it as its own commit so HEAD still matches the built tree exactly; anything else stays a hard refusal.
    if [ -z "$(git status --porcelain | grep -vE '^.M Cargo\.lock$')" ]; then
        git add Cargo.lock
        git commit -q -m "lock: sibling path-dep re-lock (deploy preflight auto-absorb)"
        git push -q origin main || { echo "ERROR: could not push the lock re-lock commit — reconcile main first."; exit 1; }
        echo "Cargo.lock-only drift absorbed (sibling path-dep versions moved) — committed + pushed."
    else
        echo "ERROR: working tree is dirty — a release stamps HEAD into every binary + the signed manifest."
        echo "       Commit (or stash) first."
        git status --short | head -20
        exit 1
    fi
fi
# Make local main identical to origin BEFORE bumping — a release commit built on a stale base can never fast-forward, and the tag/advance flow below assumes the bump sits on the shared tip. Behind → fast-forwards; diverged (un-pushed local work) → refuses. This is the gate whose absence let five deploys build for an hour and then die at the push (2026-08-28).
release_git_preflight main
# TAG-AUTHORITY VERSIONING (2026-08-30): the shipped set IS the vN tags, so the next number derives from them — never from the mutable Cargo.toml counter, which leaked v67/v68/v70 when a deploy died between bump and publish. No bump commit exists at all now: the version is injected into the BUILD TREE only (the frozen snapshot, below), and the number is EARNED when release_publish_tag lands after R2 is live. A deploy that dies anywhere leaves ZERO git residue — the failure state IS the clean state, so no rollback has to work (the old EXIT-trap rollback failed twice in different ways; SIGKILL beat it by design).
CURRENT_VERSION=$(grep -m1 '^version' Cargo.toml | sed -E 's/.*"([0-9]+\.[0-9]+\.[0-9]+)".*/\1/')
MAJOR=$(echo "$CURRENT_VERSION" | cut -d. -f1)
SHIP_VERSION=$(release_next_minor)
FULL_VERSION="${MAJOR}.${SHIP_VERSION}.0"
# The provenance tip: the commit every binary embeds (PHOTON_STAMP_COMMIT overrides build.rs's probe, so the snapshot's injected version can't read "+dirty") and the commit the tag will pin. HEAD never moves during the deploy now.
TIP_COMMIT="$(git rev-parse HEAD)"
export PHOTON_STAMP_COMMIT="$(git rev-parse --short=12 HEAD)"
DEPLOY_SHIPPED=0
trap 'rc=$?; if [ "$DEPLOY_SHIPPED" != "1" ]; then echo ""; echo "DEPLOY DID NOT SHIP (exit $rc, last: ${BASH_COMMAND}) — no git residue to undo (tag-authority: the number was never allocated)."; fi' EXIT
# Named-line diagnostics stay on ERR (the EXIT trap knows the last command, ERR knows the LINE); signals convert to an exit so the EXIT trap runs.
trap 'echo ""; echo "DEPLOY FAILED at line $LINENO: ${BASH_COMMAND}"' ERR
trap 'exit 130' INT TERM HUP
echo "Deploying version: $FULL_VERSION (tag-derived; tree was $CURRENT_VERSION) from tip ${PHOTON_STAMP_COMMIT}"


# Convert to dozenal names for display
dozenal_names() {
    local n=$1
    local digits=("Zil" "Zila" "Zilor" "Ter" "Tera" "Teror" "Lun" "Luna" "Lunor" "Stel" "Stela" "Stelor")
    if [ "$n" -eq 0 ]; then
        echo "Zil"
        return
    fi
    local result=""
    while [ "$n" -gt 0 ]; do
        local digit=$((n % 12))
        if [ -z "$result" ]; then
            result="${digits[$digit]}"
        else
            result="${digits[$digit]} $result"
        fi
        n=$((n / 12))
    done
    echo "$result"
}
DOZENAL_VERSION=$(dozenal_names $SHIP_VERSION)
echo "Dozenal version: $DOZENAL_VERSION"

# Allow release builds (bypasses build.rs safety check)
export PHOTON_ALLOW_RELEASE=1

R2_BUCKET="holdmyoscilloscope"
R2_PATH="photon"
R2_URL="https://brobdingnagian.holdmyoscilloscope.com/$R2_PATH"

# ════════════════════════════════════════════════════════════════════════════════════════════════════
# BUILD PHASE — produce + sign every artefact AND the signed manifest. NOTHING is public yet.
# A failure anywhere in here aborts (set -e / the ERR trap rolls back the release commit) BEFORE the first wrangler put, so a half-built release can never reach R2 (some platforms new, others stale, manifest pointing at absent binaries). The old order built the manifest tool + manifest AFTER the uploads, so a manifest-build failure stranded already-public binaries with no matching manifest — that's what this fixes.
# ════════════════════════════════════════════════════════════════════════════════════════════════════

# SOURCE FREEZE (edit-safe release): reflink-snapshot photon + its whole path-dep closure the instant the build phase starts, then build every target from the FROZEN tree — so editing the live tree while a multi-minute cross-platform deploy runs can't tear a build (the "Read theme.rs (lines 86-89)" corruption a mid-edit deploy hit).
# CARGO_TARGET_DIR stays the REAL ./target (snap + live units carry different unit hashes, so both coexist), so every `./target/release/...` signer call and every artefact path below is untouched.
# Off-btrfs / any snapshot failure → SNAP_DIR stays "." and the live tree builds exactly as before.
SNAP_DIR="."
if snapbuild_take; then
    SNAP_DIR="$SNAPBUILD_ROOT/photon"
    export CARGO_TARGET_DIR="$(pwd)/target"
    echo "Source frozen (reflink snapshot) — edit away, this deploy builds from the frozen tree"
fi
# Photon for ferros freezes in the same instant: ferros's std/photon is copied into the snapshot beside the frozen photon, so its `../../../photon` is the frozen tree (and the version injected below). The snapshot dir dies with the snapshot. No snapshot: the live std/photon, against the live tree, like everything else.
if [ "$SNAP_DIR" != "." ]; then
    ferros_kist_freeze "$SNAPBUILD_ROOT" || { echo "ERROR: could not place ferros's std/photon in the snapshot"; exit 1; }
else
    ferros_kist_freeze "" || { echo "ERROR: could not read the ferros repos' commits"; exit 1; }
fi
# VERSION INJECTION (tag-authority): the ship version lands in the BUILD TREE only — the snapshot when it took, else the live files with a guaranteed restore. No commit either way; the number is earned at the tag. Cargo.lock gets the same surgical awk as release_advance_main (network-free, deterministic).
# The release notes roll with the version: the top `## Upcoming` section becomes `## v<ship>` in the tree that builds, so the binary's compiled-in notes name the version they ship under.
roll_release_notes() {
    ( cd "$1" && sed -i "0,/^## Upcoming$/s//## v${SHIP_VERSION}/" RELEASE_NOTES.md )
}
inject_version() {
    ( cd "$1" \
        && sed -i -E "s/^version = \"[0-9]+\.[0-9]+\.[0-9]+\"/version = \"${FULL_VERSION}\"/" Cargo.toml \
        && awk -v v="$FULL_VERSION" '
            /^name = "photon-messenger"$/ { print; getline; sub(/^version = "[^"]*"/, "version = \"" v "\""); print; next }
            { print }
        ' Cargo.lock > Cargo.lock.new && mv Cargo.lock.new Cargo.lock )
}
if [ "$SNAP_DIR" != "." ]; then
    inject_version "$SNAP_DIR" || { echo "ERROR: version injection into the snapshot failed"; exit 1; }
    roll_release_notes "$SNAP_DIR" || { echo "ERROR: release-notes roll in the snapshot failed"; exit 1; }
else
    # Live-tree fallback (snapshot didn't take): patch the two files and ALWAYS restore them at exit — success included, since main's version advances only via release_advance_main after the tag.
    inject_version "." || { echo "ERROR: version injection failed"; exit 1; }
    roll_release_notes "." || { echo "ERROR: release-notes roll failed"; exit 1; }
    trap 'rc=$?; git checkout HEAD -- Cargo.toml Cargo.lock RELEASE_NOTES.md 2>/dev/null; if [ "$DEPLOY_SHIPPED" != "1" ]; then echo ""; echo "DEPLOY DID NOT SHIP (exit $rc, last: ${BASH_COMMAND}) — injected version restored; no git residue (tag-authority)."; fi' EXIT
fi
# Run a cargo build from the frozen source (falls back to the live tree if the snapshot didn't take).
# Env vars set inline by the caller (cross sysroots, osxcross wrappers) pass thru the subshell unchanged.
# A bare `( subshell )` that fails at the tail of a function called under `set -e` aborts the script but does
# NOT trigger the ERR trap (bash swallows it) — that silently killed the whole deploy at the Redox build with no message and the version bump left committed (2026-08-13: forkpty missing on redox). Catch the failure explicitly, name the target that tore, and `return` non-zero so the ERR trap fires and rolls the bump back.
# Every build's stderr is TEE'd: streamed live to the terminal (nothing hidden) AND captured so warnings can be counted. Cargo only re-emits warnings for crates it recompiles, so a warm-cache deploy would otherwise look pristine while the tree carries lint (2026-08-13: 11 workspace warnings invisible across a 6-target run).
# DEPLOY_WARNINGS accumulates the count across every target for the end-of-deploy summary.
DEPLOY_WARNINGS=0
# Per-build wall-clock ledger, printed in the success banner — every snap_cargo names its target from its own args; the two script-driven builds (native Linux, Android) ride the `timed` wrapper.
DEPLOY_T0=$SECONDS
BUILD_TIMES=""
note_time() { BUILD_TIMES="${BUILD_TIMES}$(printf '  %-22s %dm%02ds' "$1" $(($2 / 60)) $(($2 % 60)))
"; }
timed() { local l="$1" t0=$SECONDS; shift; "$@"; local rc=$?; note_time "$l" $((SECONDS - t0)); return $rc; }
snap_cargo() {
    local errlog rc; errlog="$(mktemp)"
    # Name this build for the time ledger: its --target, else "tools/native".
    local label="tools/native" prev=""
    for a in "$@"; do [ "$prev" = "--target" ] && label="$a"; prev="$a"; done
    local t0=$SECONDS
    # Foreground tee — a pipeline member the shell WAITS on, so the diagnostic can never be lost. The old `2> >(tee …)` process substitution raced the exiting ERR trap and ate the ENTIRE cargo error plus the marker below (2026-08-14: the v54 orb-include failure printed nothing but a line number).
    # cargo emits diagnostics and progress on stderr and nothing meaningful on stdout, so merging the streams keeps the live scroll identical; tee's own (always-0) status would mask the failure under plain set -e, so cargo's verdict comes back via PIPESTATUS.
    # MEMORY FENCE (the 22:55 freeze, 2026-08-29): 62G RAM + zram-only swap means a full-LTO multi-target build can thrash the whole box into a silent livelock — the journal stopped mid-sentence, no OOM, no panic, hard reset required. A systemd scope caps the BUILD at 48G so the kernel kills cargo instead of the desktop; a killed deploy is now free (tag-authority: zero git residue, rerun ships the same number). Plain cargo if systemd-run is absent (macOS runners, containers).
    if command -v systemd-run >/dev/null 2>&1; then
        ( cd "$SNAP_DIR" && systemd-run --user --quiet --scope -p MemoryMax=48G -p MemorySwapMax=2G cargo "$@" ) 2>&1 | tee "$errlog" >&2
    else
        ( cd "$SNAP_DIR" && cargo "$@" ) 2>&1 | tee "$errlog" >&2
    fi
    rc=${PIPESTATUS[0]}
    if [ "$rc" -ne 0 ]; then
        # cargo's real diagnostic (the error[...] block) has already streamed to stderr above — this only names WHICH invocation tore so it isn't lost in the scroll. Read the cargo error above, not this line.
        echo "" >&2
        echo "^^^ BUILD FAILED here: cargo $* (in $SNAP_DIR) — the cargo error is ABOVE this line ^^^" >&2
        rm -f "$errlog"
        return 1
    fi
    # grep -c PRINTS "0" and returns 1 on no-match, so `|| echo 0` minted a two-line "0\n0" that blew the arithmetic below under set -e — the silent bridge-deploy death at the FIRST warning-free build (field 2026-09-03: v82 died 52s in, right after the tools built clean; v81 survived only because the tree wasn't lint-clean yet). `|| true` keeps grep's own printed count; the fallback only covers a truly absent errlog.
    local n; n="$(grep -c '^warning' "$errlog" 2>/dev/null || true)"; n="${n:-0}"
    DEPLOY_WARNINGS=$(( DEPLOY_WARNINGS + n ))
    [ "$n" -gt 0 ] && echo "  ⚠ cargo $* — $n warning(s) this build (running total: $DEPLOY_WARNINGS)" >&2
    rm -f "$errlog"
    note_time "$label" $((SECONDS - t0))
}

# Lint gate: report the TRUE warning state of the tree up front, cache or no cache. The per-build tallies below only catch what each target recompiles; a fully warm cache re-emits nothing, so this cache-fresh check is the one place the deploy always names how much lint the release is shipping. Advisory (never aborts) — surfacing the count is the point, not gating on it.
echo ""
echo "Lint check (cache-fresh warning count for the whole workspace)..."
LINT_WARNINGS="$( ( cd "$SNAP_DIR" && cargo check --workspace --message-format=short 2>&1 ) | grep -E '^warning' | grep -v 'generated .* warning' | sort | uniq)"
LINT_COUNT="$(printf '%s' "$LINT_WARNINGS" | grep -c '^warning' || true)"; LINT_COUNT="${LINT_COUNT:-0}"
if [ "$LINT_COUNT" -gt 0 ]; then
    echo "  ⚠ $LINT_COUNT distinct warning(s) in the tree — this release is NOT lint-clean:"
    printf '%s\n' "$LINT_WARNINGS" | sed 's/^/      /'
else
    echo "  ✓ workspace is lint-clean"
fi

# The two release TOOLS first — a failure to build the signer or the manifest tool must abort before any platform binary is even built, let alone uploaded.
echo ""
echo "Building release tools (signer + manifest)..."
snap_cargo build --release --bin photon-signature-signer --bin photon-manifest

# Build and sign Linux x86_64 (native). SNAP_DIR is exported so build-release.sh builds from the frozen tree too.
export SNAP_DIR
timed "linux-x86_64 (native)" ./scripts/release/build-release.sh

# Linux ARM64 is ALREADY built and signed — build-release.sh above does both targets (native + aarch64) with the working cross env: CC_aarch64_unknown_linux_gnu plus the cross-libs/aarch64 pkgconfig paths that the vendored-.so/x11.pc staging needs.
# A second build+sign lived here until 2026-09-03. It was pure waste (cargo no-op, and the signer is idempotent so the re-sign no-op'd too) AND a trap: its env was NOT equivalent — no CC_<target> at all, and unsuffixed PKG_CONFIG_* pointing at the fc42 sysroot instead of cross-libs. It only ever appeared to work because build-release.sh had already produced the artifact; had that step ever moved, this block would have silently become the real builder with the worse config.

# Build Windows (x86_64)
echo ""
echo "Building Windows x86_64 release..."
snap_cargo build --release --target x86_64-pc-windows-gnu

echo ""
echo "Signing Windows x86_64 binary..."
./target/release/photon-signature-signer target/x86_64-pc-windows-gnu/release/photon-messenger.exe

# Build Windows on ARM (aarch64) — native for Snapdragon X / Copilot+ PCs (no x86 emulation).
# Toolchain: the llvm-mingw prebuilt at $WINARM_MINGW (clang/lld/llvm-rc + a complete aarch64-w64-mingw32 ucrt sysroot). aarch64-pc-windows-gnullvm is the LLVM-MinGW target (NOT msvc — needs no MSVC/xwin). The C deps
# (ring, pqcrypto, aws-lc-sys) compile against the vendored sysroot; the wrapper is BOTH the C compiler (via the aarch64-w64-mingw32-clang name cc-rs auto-detects on PATH) AND the linker (it knows its own import libs).
# build.rs uses llvm-rc for the icon on aarch64.
# ARM64 is a REQUIRED target like every other platform: a missing toolchain aborts the release (no silent skip — a deploy either ships every platform or ships none). Install from github.com/mstorsjo/llvm-mingw.
WINARM_MINGW="/mnt/Harbor/Code/llvm-mingw"
if [ ! -x "$WINARM_MINGW/bin/aarch64-w64-mingw32-clang" ]; then
    echo "ERROR: llvm-mingw toolchain not found at $WINARM_MINGW — required for the Windows ARM64 target."
    echo "       Install from github.com/mstorsjo/llvm-mingw (ucrt build), or remove the ARM64 target from this script."
    exit 1
fi
echo ""
echo "Building Windows ARM64 release..."
PATH="$WINARM_MINGW/bin:$PATH" \
CARGO_TARGET_AARCH64_PC_WINDOWS_GNULLVM_LINKER="$WINARM_MINGW/bin/aarch64-w64-mingw32-clang" \
snap_cargo build --release --target aarch64-pc-windows-gnullvm

echo ""
echo "Signing Windows ARM64 binary..."
./target/release/photon-signature-signer target/aarch64-pc-windows-gnullvm/release/photon-messenger.exe

# Apple code signature with a STABLE identity (self-signed 10-yr cert in the keys dir, identifier org.fgtw.photon): macOS TCC keys privacy grants (Local Network etc.) on this identity, so an updated binary keeps its permissions instead of re-prompting every release (the linker's ad-hoc signature had no identity and a per-build identifier). MUST run BEFORE photon-signature-signer — rcodesign rewrites the Mach-O, which would strip an already-appended Ed25519 tail. Gatekeeper is unaffected either way: the curl installer never sets the quarantine xattr.
MACOS_CODESIGN_CERT="/mnt/Harbor/Code/keys/photon-macos-codesign"
apple_sign() {
    # A release never ships an ad-hoc Mac binary (scripts/lib/apple-sign.sh reads the signature back): the deploy stops here instead.
    apple_codesign "$MACOS_CODESIGN_CERT" "$1" || { echo "ERROR: the macOS binary $1 is not signed with the stable identity" >&2; exit 1; }
}

# The macOS SDK for crates whose build scripts ask `xcrun` where it is (coreaudio-sys behind cpal, in the tree since the song attachments of 2026-09-12): there is no xcrun on Linux, so the osxcross SDK is named outright. One SDK serves both Apple targets.
MACOS_SDK="$(ls -d /mnt/Harbor/Code/osxcross/target/SDK/MacOSX*.sdk | sort -V | tail -1)"
[ -d "$MACOS_SDK" ] || { echo "ERROR: no macOS SDK under osxcross/target/SDK"; exit 1; }

# Build macOS x86_64
echo ""
echo "Building macOS x86_64 release..."
AR_x86_64_apple_darwin=/mnt/Harbor/Code/osxcross/target/bin/x86_64-apple-darwin23.5-ar CC_x86_64_apple_darwin=/mnt/Harbor/Code/osxcross/target/bin/x86_64-apple-darwin-clang-wrapper \
CXX_x86_64_apple_darwin=/mnt/Harbor/Code/osxcross/target/bin/x86_64-apple-darwin-clang-wrapper \
COREAUDIO_SDK_PATH="$MACOS_SDK" \
OSXCROSS_TRIPLE=x86_64-apple-darwin \
CMAKE_TOOLCHAIN_FILE_x86_64_apple_darwin="$(pwd)/scripts/lib/osxcross-cmake.toolchain" \
snap_cargo build --release --target x86_64-apple-darwin

echo ""
echo "Signing macOS x86_64 binary (Apple identity, then photon Ed25519)..."
apple_sign target/x86_64-apple-darwin/release/photon-messenger
./target/release/photon-signature-signer target/x86_64-apple-darwin/release/photon-messenger

# Build macOS Apple Silicon
echo ""
echo "Building macOS ARM64 release..."
AR_aarch64_apple_darwin=/mnt/Harbor/Code/osxcross/target/bin/aarch64-apple-darwin23.5-ar CC_aarch64_apple_darwin=/mnt/Harbor/Code/osxcross/target/bin/aarch64-apple-darwin-clang-wrapper \
CXX_aarch64_apple_darwin=/mnt/Harbor/Code/osxcross/target/bin/aarch64-apple-darwin-clang-wrapper \
COREAUDIO_SDK_PATH="$MACOS_SDK" \
CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER=/mnt/Harbor/Code/osxcross/target/bin/aarch64-apple-darwin-clang-wrapper \
OSXCROSS_TRIPLE=aarch64-apple-darwin \
CMAKE_TOOLCHAIN_FILE_aarch64_apple_darwin="$(pwd)/scripts/lib/osxcross-cmake.toolchain" \
snap_cargo build --release --target aarch64-apple-darwin

echo ""
echo "Signing macOS ARM64 binary (Apple identity, then photon Ed25519)..."
apple_sign target/aarch64-apple-darwin/release/photon-messenger
./target/release/photon-signature-signer target/aarch64-apple-darwin/release/photon-messenger

# Build Android APK
echo ""
echo "Building Android release..."
timed "android-arm64" ./scripts/android/build.sh

# Build Photon for ferros devices: std/photon from the frozen tree on the ferros toolchain, the flat image signed into the kist capsule with the release key (scripts/lib/ferros-kist.sh), then checked against AUTHOR_PUBKEY and Photon's option before the manifest may name it.
echo ""
echo "Building Photon for ferros (the kist capsule)..."
timed "ferros-arm64 (kist)" ferros_kist_build
echo ""
echo "Signing the ferros capsule (release key, Photon's option)..."
ferros_kist_sign ./target/release/photon-manifest

# Every binary exists + is signed. Read the Windows hash (for the .ps1 installer) and BUILD the signed manifest now — it only reads local files + hashes them, so it belongs in the build phase. Publishing it is the last upload in the publish phase, so a running client never sees a manifest whose binaries aren't up yet.
WINDOWS_SHA256=$(cat target/x86_64-pc-windows-gnu/release/photon-messenger.exe.sha256)

# THE RELEASE'S OWN FOLDER (2026-10-22, Nick: "I'd prefer not to have half uploads"): the binaries land under v<n>/, which nothing names until the manifest and the installers do.
# A failure partway thru the uploads changes no live file — the manifest, the installers and the site switch to the new folder together, at the end.
REL_PATH="$R2_PATH/v$SHIP_VERSION"
REL_URL="$R2_URL/v$SHIP_VERSION"
RELEASE_FILES=(photon-messenger-linux-x86_64-release photon-messenger-linux-arm64-release photon-messenger-windows-release.exe photon-messenger-windows-arm64-release.exe photon-messenger-macos-x86_64-release photon-messenger-macos-arm64-release photon-messenger-android-release.apk photon-messenger-ferros-arm64-release.vsf)
# The ferros capsule lives at kists.fgtw.org, in the `kists` bucket under its blake3 (owner 2026-11-24: "Photon and possibly some other system apps will be hosted at kists.fgtw.org since Photon is not mine"; ferros docs/KIST-DISTRIBUTION.md), not beside the other platforms.
# Plain HTTP: a ferros device has no TLS, and the host answers http:// without a redirect. Nothing is trusted for the transport: the device checks the signed manifest, the capsule's blake3 against its row, and the capsule's own signature (docs/updates.md, "ferros").
KISTS_BUCKET="kists"
KISTS_URL="http://kists.fgtw.org"

echo ""
echo "Building signed release manifest..."
MANIFEST_TOOL=target/release/photon-manifest
b3() { b3sum "$1" | cut -d' ' -f1; }
# The capsule's key in the kists bucket is its blake3, as kistcat keys every capsule; the version and name live inside the signed capsule.
FERROS_B3="$(b3 "$FERROS_KIST_CAPSULE")"
FERROS_KIST_KEY="capsules/$FERROS_B3.vsf"
COMMIT="$TIP_COMMIT"
"$MANIFEST_TOOL" --channel release --out /tmp/manifest-release.vsf \
    --artefact Linux   x86_64 "$FULL_VERSION" "$COMMIT" "$REL_URL/photon-messenger-linux-x86_64-release"  "$(b3 target/release/photon-messenger)" "$(manifest_size target/release/photon-messenger)" \
    --artefact Linux   arm64  "$FULL_VERSION" "$COMMIT" "$REL_URL/photon-messenger-linux-arm64-release"   "$(b3 target/aarch64-unknown-linux-gnu/release/photon-messenger)" "$(manifest_size target/aarch64-unknown-linux-gnu/release/photon-messenger)" \
    --artefact Windows x86_64 "$FULL_VERSION" "$COMMIT" "$REL_URL/photon-messenger-windows-release.exe"   "$(b3 target/x86_64-pc-windows-gnu/release/photon-messenger.exe)" "$(manifest_size target/x86_64-pc-windows-gnu/release/photon-messenger.exe)" \
    --artefact Windows arm64  "$FULL_VERSION" "$COMMIT" "$REL_URL/photon-messenger-windows-arm64-release.exe" "$(b3 target/aarch64-pc-windows-gnullvm/release/photon-messenger.exe)" "$(manifest_size target/aarch64-pc-windows-gnullvm/release/photon-messenger.exe)" \
    --artefact macOS   x86_64 "$FULL_VERSION" "$COMMIT" "$REL_URL/photon-messenger-macos-x86_64-release"   "$(b3 target/x86_64-apple-darwin/release/photon-messenger)" "$(manifest_size target/x86_64-apple-darwin/release/photon-messenger)" \
    --artefact macOS   arm64  "$FULL_VERSION" "$COMMIT" "$REL_URL/photon-messenger-macos-arm64-release"   "$(b3 target/aarch64-apple-darwin/release/photon-messenger)" "$(manifest_size target/aarch64-apple-darwin/release/photon-messenger)" \
    --artefact Android arm64  "$FULL_VERSION" "$COMMIT" "$REL_URL/photon-messenger-android-release.apk"   "$(b3 android/app/build/outputs/apk/release/app-release.apk)" "$(manifest_size android/app/build/outputs/apk/release/app-release.apk)" \
    --artefact ferros  arm64  "$FULL_VERSION" "$COMMIT" "$KISTS_URL/$FERROS_KIST_KEY" "$FERROS_B3" "$(manifest_size "$FERROS_KIST_CAPSULE")"

# Patch the Windows installer with the correct per-arch hashes NOW (a build-phase transform, no upload).
sed "s/\$expectedHashX64 = \"[A-F0-9]*\"/\$expectedHashX64 = \"$WINDOWS_SHA256\"/" installers/install-release.ps1 > /tmp/install-release.ps1
WINARM_SHA256=$(cat target/aarch64-pc-windows-gnullvm/release/photon-messenger.exe.sha256)
sed -i "s/\$expectedHashArm64 = \"[A-F0-9]*\"/\$expectedHashArm64 = \"$WINARM_SHA256\"/" /tmp/install-release.ps1

# Both installers download from the release's own folder (see REL_PATH), patched here like the hashes above; a pattern that no longer matches fails the build now, never a half-switched publish.
sed -i "s|https://brobdingnagian.holdmyoscilloscope.com/photon/photon-messenger-windows|$REL_URL/photon-messenger-windows|g" /tmp/install-release.ps1
sed "s|^DOWNLOAD_URL=\"https://brobdingnagian.holdmyoscilloscope.com/photon/photon-messenger-|DOWNLOAD_URL=\"$REL_URL/photon-messenger-|" installers/install-release.sh > /tmp/install-release.sh
if [ "$(grep -c "$REL_URL/photon-messenger-windows" /tmp/install-release.ps1)" -ne 2 ] || ! grep -q "^DOWNLOAD_URL=\"$REL_URL/" /tmp/install-release.sh; then
    echo "ERROR: an installer's download URL did not patch to $REL_URL — the installer templates changed; fix the patterns above."
    exit 1
fi
# The unix installer carries the SHA-256 of each signed binary and of the launcher shim (security audit UPW-007): it checks the download itself before the binary runs, so the bucket alone can no longer swap one.
sha() { sha256sum "$1" | cut -d' ' -f1; }
sed -i -e "s|^SHA256_linux_x86_64=\"\"|SHA256_linux_x86_64=\"$(sha target/release/photon-messenger)\"|" \
    -e "s|^SHA256_linux_arm64=\"\"|SHA256_linux_arm64=\"$(sha target/aarch64-unknown-linux-gnu/release/photon-messenger)\"|" \
    -e "s|^SHA256_macos_x86_64=\"\"|SHA256_macos_x86_64=\"$(sha target/x86_64-apple-darwin/release/photon-messenger)\"|" \
    -e "s|^SHA256_macos_arm64=\"\"|SHA256_macos_arm64=\"$(sha target/aarch64-apple-darwin/release/photon-messenger)\"|" \
    -e "s|^SHA256_photon_sh=\"\"|SHA256_photon_sh=\"$(sha installers/photon.sh)\"|" /tmp/install-release.sh
if [ "$(grep -c '^SHA256_[a-z0-9_]*="[0-9a-f]\{64\}"$' /tmp/install-release.sh)" -ne 5 ]; then
    echo "ERROR: the unix installer did not take all five SHA-256 values — the installer template changed; fix the patterns above."
    exit 1
fi

# WHAT THIS RELEASE WAS BUILT FROM (security audit UPW-012): the sibling commits were read at the seam gate, before the snapshot froze them (SIBLING_LINES above). The lines go into the tag's message (the record `build.sh --version N` rebuilds from), and a short form into the release notes under this version.
BUILT_FROM_LINE="Built from photon ${TIP_COMMIT:0:8}${SIBLING_SHORT}"
export BUILT_FROM_LINE
# The line sits at the end of this version's section, plain (not a bullet), so the app's what's-new reader skips it and the page shows it as a footer.
add_built_from_line() {
    ( cd "$1" && awk -v line="$BUILT_FROM_LINE" -v head="## v${SHIP_VERSION}" '
        $0 == head { inside = 1; print; next }
        inside && /^## / { print line; print ""; inside = 0 }
        { print }
        END { if (inside) { print line } }
    ' RELEASE_NOTES.md > RELEASE_NOTES.md.new && mv RELEASE_NOTES.md.new RELEASE_NOTES.md )
}
add_built_from_line "${SNAP_DIR:-.}" || { echo "ERROR: could not add the Built-from line to the release notes"; exit 1; }

echo ""
echo "BUILD PHASE complete: every platform (the ferros capsule too) + signed manifest built. Nothing public yet."

# ════════════════════════════════════════════════════════════════════════════════════════════════════
# PUBLISH PHASE — everything below goes OUTWARD. Every artefact already exists locally, so the uploads are the first irreversible outward step. (The GitHub mirror / website / notice further down are best-effort once R2 is live, as noted at each.)
# ════════════════════════════════════════════════════════════════════════════════════════════════════

echo ""
echo "Uploading to R2 ($R2_BUCKET/$R2_PATH)..."
PHASE_T0=$SECONDS

# TIMEOUT + RETRY on every put (field 2026-08-28): wrangler holds a dead HTTP stream FOREVER — a deploy sat 20 minutes on install-release.ps1, a few-KB text file, after all eight binaries had uploaded fine. 10 minutes covers the biggest binary on the slowest sane uplink; three attempts covers the transient-connection class.
# AN OUTAGE IS WAITED OUT, NOT COUNTED (2026-10-22: five minutes of upstream DNS failure spent all three attempts in 40 s and threw away a fully built release): a failed put while Cloudflare is unreachable waits for it to answer again, then retries without spending an attempt.
# Only an hour with no network fails the deploy; a put that fails while the network is fine still spends its attempts and fails LOUDLY into the trap.
cf_reachable() {
    curl -s -o /dev/null --max-time 10 https://api.cloudflare.com/client/v4/
}
r2_put() {
    local attempt=1 waited
    while [ "$attempt" -le 3 ]; do
        if timeout 600 wrangler r2 object put "$@"; then
            return 0
        fi
        if ! cf_reachable; then
            echo "  ⏸ Cloudflare is unreachable — waiting for the network before retrying: $1" >&2
            waited=0
            until cf_reachable; do
                if [ "$waited" -ge 3600 ]; then
                    echo "  ✗ no network for an hour — giving up: $1" >&2
                    return 1
                fi
                sleep 15
                waited=$((waited + 15))
            done
            echo "  ▶ the network is back after ~${waited}s — retrying (an outage spends no attempt): $1" >&2
            continue
        fi
        echo "  ⚠ upload attempt $attempt failed/timed out — retrying: $1" >&2
        attempt=$((attempt + 1))
    done
    echo "  ✗ upload failed after 3 attempts: $1" >&2
    return 1
}

# The binaries go to the release's own folder first (REL_PATH): no live file changes until the manifest names them.
r2_put "$R2_BUCKET/$REL_PATH/photon-messenger-linux-x86_64-release" \
    --file target/release/photon-messenger --remote
r2_put "$R2_BUCKET/$REL_PATH/photon-messenger-linux-arm64-release" \
    --file target/aarch64-unknown-linux-gnu/release/photon-messenger --remote
r2_put "$R2_BUCKET/$REL_PATH/photon-messenger-windows-release.exe" \
    --file target/x86_64-pc-windows-gnu/release/photon-messenger.exe --remote
r2_put "$R2_BUCKET/$REL_PATH/photon-messenger-windows-arm64-release.exe" \
    --file target/aarch64-pc-windows-gnullvm/release/photon-messenger.exe --remote
r2_put "$R2_BUCKET/$REL_PATH/photon-messenger-macos-x86_64-release" \
    --file target/x86_64-apple-darwin/release/photon-messenger --remote
r2_put "$R2_BUCKET/$REL_PATH/photon-messenger-macos-arm64-release" \
    --file target/aarch64-apple-darwin/release/photon-messenger --remote
r2_put "$R2_BUCKET/$REL_PATH/photon-messenger-android-release.apk" \
    --file android/app/build/outputs/apk/release/app-release.apk \
    --content-type application/vnd.android.package-archive --remote
# The ferros capsule to kists.fgtw.org under its blake3 (the owner's hosting, 2026-11-24); its entry beside it, and the directory listing after the switch (ferros_kist_publish).
r2_put "$KISTS_BUCKET/$FERROS_KIST_KEY" \
    --file "$FERROS_KIST_CAPSULE" --content-type application/octet-stream --remote
# Its entry beside it (ferros KIST-DISTRIBUTION.md 1.0): the signed record a device restoring from the web fetches by the capsule's blake3. Content-addressed, so cached for good.
r2_put "$KISTS_BUCKET/capsules/$FERROS_B3.entry.vsf" \
    --file "$FERROS_KIST_ENTRY" --content-type application/vnd.vsf --cache-control 'public, max-age=31536000, immutable' --remote

# THE SWITCH: the installers (patched to the folder above, which is now fully up), then the manifest — a few small files, so the new release goes live together.
r2_put "$R2_BUCKET/$R2_PATH/install-release.sh" \
    --file /tmp/install-release.sh --content-type text/plain --remote
# The resilient launcher (docs/resilient-launch.md): the installer fetches this to $HOME/.local/bin/photon — the `photon` command — and points the .desktop at it.
r2_put "$R2_BUCKET/$R2_PATH/photon.sh" \
    --file installers/photon.sh --content-type text/plain --remote
r2_put "$R2_BUCKET/$R2_PATH/icon-1024.png" \
    --file assets/icon-1024.png --content-type image/png --remote
r2_put "$R2_BUCKET/$R2_PATH/app.png" \
    --file assets/icon-256.png --content-type image/png --remote
r2_put "$R2_BUCKET/$R2_PATH/install-release.ps1" \
    --file /tmp/install-release.ps1 --content-type text/plain --remote

# Manifest LAST: publish it only after every binary it references is live, so a client that polls the fresh manifest never fetches a URL that isn't up yet.
r2_put "$R2_BUCKET/$R2_PATH/manifest.release.vsf" \
    --file /tmp/manifest-release.vsf --content-type application/octet-stream --remote
# manifest-release.vsf is the path Photons before the one identity flag day read, and they refuse a manifest carrying the Spirix egg.
# It is written only while the release key still signs with the Falcon egg; after the move it stays at the flag-day release, the step an old Photon updates thru.
if [ "$("$MANIFEST_TOOL" --release-lattice)" = falcon ]; then
    r2_put "$R2_BUCKET/$R2_PATH/manifest-release.vsf" \
        --file /tmp/manifest-release.vsf --content-type application/octet-stream --remote
fi
# The ROLLED release notes ride beside the manifest (Nick 2026-09-09): the Updates page shows what's new in the release the green button offers, which a running build can't know from its own compiled-in copy.
r2_put "$R2_BUCKET/$R2_PATH/release-notes.md" \
    --file "${SNAP_DIR:-.}/RELEASE_NOTES.md" --content-type "text/markdown; charset=utf-8" --remote
# Then the kists directory lists the capsule (kistcat publish to kists.fgtw.org/append), the step that makes ferros devices offer the update; last, so it never names a capsule that is not up.
# Everything is public by now, so a refusal does not undo the release: it is said at the end, with the command that sends it again.
KIST_LISTED=1
ferros_kist_publish || KIST_LISTED=0

note_time "R2 upload (12 artefacts)" $((SECONDS - PHASE_T0))
echo ""
echo "Linux ARM64, Linux x86_64, Windows x86_64, Windows ARM64, macOS x86_64, macOS ARM64, Android binaries, the ferros capsule + manifest deployed to R2"
echo "  ferros capsule: $KISTS_URL/$FERROS_KIST_KEY (blake3 $FERROS_B3), its entry beside it; $( [ "$KIST_LISTED" = 1 ] && echo "listed in the kists directory" || echo "NOT listed in the kists directory (see above)" )"
echo "  Windows SHA256: $WINDOWS_SHA256"

# R2 is fully live — the release is public. Its provenance is the built commit $COMMIT: the hash build.rs baked into every binary (PHOTON_GIT_COMMIT) and the SHA the signed manifest stamped. Pin it with the IMMUTABLE v<n> tag and push THAT — the commit rides along with its hash intact, even tho main has moved past its parent during the ~1h build. This is NOT a branch push (a plain `git push` of the hour-old bump is rejected non-fast-forward the moment any device touched main during the build — five deploys died exactly here, 2026-08-28). main itself only ever gets the fast-forwarding dev-line bump, further down.
# Disarm the signal/error rollback traps the instant provenance is on GitHub: the release is now permanent, and every step below (mirror, website, notice, dev-line) is best-effort — a hiccup there must NEVER roll back a shipped release. (The EXIT trap stays armed but is gated by DEPLOY_SHIPPED, and every best-effort step below is `|| echo`-guarded so set -e can't fire in this zone.)
GH_TAG="v$SHIP_VERSION"
release_publish_tag "$GH_TAG" "$COMMIT" "release v${SHIP_VERSION} (${FULL_VERSION}, ${DOZENAL_VERSION}) — version injected at build (tag-authority), source tip ${PHOTON_STAMP_COMMIT}

Built from these sibling commits (build.sh --version ${SHIP_VERSION} rebuilds from them):
${SIBLING_LINES}
Photon for ferros (the kist capsule) was built on these (std/photon, ferros_rt and the target from ferros; the std fork; libc):
${FERROS_KIST_FROM}"
trap - ERR INT TERM HUP

# Mirror the identical signed artefacts to a GitHub Release `v<n>` (redundant fallback behind R2).
# Same bytes as R2 — never rebuild per-destination — so the Windows SHA256 patched above holds everywhere.
# BEST-EFFORT: by this point the release is fully live on R2, so a GitHub hiccup (uploads.github.com 502s are routine; one aborted the whole v39 deploy here, 2026-07-19 — stranding the website update, release notice, and dev-line-open behind an already-shipped release) warns loudly and moves on, never aborts.
mirror() {
    publish_github "$GH_TAG" "$1" "$2" || echo "WARNING: GitHub mirror of $1 failed — continuing (R2 is authoritative and live)"
}
echo ""
echo "Mirroring release to GitHub ($GH_TAG)..."
PHASE_T0=$SECONDS
# The tag already exists on origin (pushed above at $COMMIT), so ensure_release just attaches a Release to it — no --target.
if ensure_release "$GH_TAG" false; then
    mirror "photon-messenger-linux-x86_64-release"  target/release/photon-messenger
    mirror "photon-messenger-linux-arm64-release"   target/aarch64-unknown-linux-gnu/release/photon-messenger
    mirror "photon-messenger-windows-release.exe"   target/x86_64-pc-windows-gnu/release/photon-messenger.exe
    mirror "photon-messenger-windows-arm64-release.exe" target/aarch64-pc-windows-gnullvm/release/photon-messenger.exe
    mirror "photon-messenger-macos-x86_64-release"   target/x86_64-apple-darwin/release/photon-messenger
    mirror "photon-messenger-macos-arm64-release"   target/aarch64-apple-darwin/release/photon-messenger
    mirror "photon-messenger-android-release.apk"   android/app/build/outputs/apk/release/app-release.apk
    mirror "photon-messenger-ferros-arm64-release.vsf" "$FERROS_KIST_CAPSULE"
else
    echo "WARNING: GitHub release creation failed — skipping the mirror entirely (R2 is authoritative and live)"
fi
note_time "GitHub mirror" $((SECONDS - PHASE_T0))
# Binaries only — no installer scripts on GitHub. The README carries the GitHub-fallback install commands (they fetch these assets by name from the latest release), so the scripts aren't needed here.

# Update website version and date
WEBSITE_DIR="/mnt/Chiton/MEGA/holdmyoscilloscope/photon"
DEPLOY_DATE=$(date +%Y-%m-%d)
sed_i "s/Version: [^·]*· Updated: [^<]*/Version: $DOZENAL_VERSION · Updated: $DEPLOY_DATE/" "$WEBSITE_DIR/index.html"
echo "Updated website: Version $DOZENAL_VERSION, Date $DEPLOY_DATE"
# The download links follow the release into its own folder (REL_PATH); a link already pointing at an older v<n>/ moves too, and the development APK's link is left alone.
sed_i -E "s#(holdmyoscilloscope\.com/photon/)(v[0-9]+/)?(photon-messenger-[a-z0-9_-]+-release(\.exe|\.apk)?)\"#\1v$SHIP_VERSION/\3\"#g" "$WEBSITE_DIR/index.html"
echo "Updated website: download links → v$SHIP_VERSION/"
# Keep the newest three release folders: the one three back goes now (best-effort, after the release is live — a miss only leaves an unreferenced folder).
for name in "${RELEASE_FILES[@]}"; do
    timeout 120 wrangler r2 object delete "$R2_BUCKET/$R2_PATH/v$((SHIP_VERSION - 3))/$name" --remote >/dev/null 2>&1 || true
done
# WHAT'S NEW on the page (Nick 2026-09-09): the newest three shipped sections of RELEASE_NOTES.md rendered between the RELEASE-NOTES markers — from the SNAPSHOT tree, where Upcoming already reads v${SHIP_VERSION}.
# Headings read as dozenal names (v108 → Stel Zil), the same words as the page's Version line; RELEASE_NOTES.md keeps `## vN` because the app and this parser match on it.
render_release_notes_html() {
    awk -v max=3 '
        function dozenal(n,    d, r) {
            split("Zil Zila Zilor Ter Tera Teror Lun Luna Lunor Stel Stela Stelor", d, " ")
            if (n == 0) return "Zil"
            r = ""
            while (n > 0) { r = (r == "" ? d[n % 12 + 1] : d[n % 12 + 1] " " r); n = int(n / 12) }
            return r
        }
        /^## Upcoming$/ { skip=1; next }
        /^## v[0-9]+$/ { if (open) print "</ul>"; open=0; n++; if (n>max) { exit } skip=0; open=1; sub(/^## v/, ""); print "<h3 class=\"notes-version\">" dozenal($0 + 0) "</h3>"; print "<ul class=\"notes-list\">"; next }
        /^- / { if (!skip && open) { sub(/^- /, ""); gsub(/&/, "\\&amp;"); gsub(/</, "\\&lt;"); while (match($0, /\*\*[^*]+\*\*/)) { $0 = substr($0, 1, RSTART-1) "<strong>" substr($0, RSTART+2, RLENGTH-4) "</strong>" substr($0, RSTART+RLENGTH) } print "<li>" $0 "</li>" } }
        END { if (open) print "</ul>" }
    ' "$SNAP_DIR/RELEASE_NOTES.md"
}
NOTES_HTML="$(render_release_notes_html)"
awk -v notes="$NOTES_HTML" '
    /<!-- RELEASE-NOTES-START -->/ { print; print notes; skip=1; next }
    /<!-- RELEASE-NOTES-END -->/ { skip=0 }
    !skip { print }
' "$WEBSITE_DIR/index.html" > "$WEBSITE_DIR/index.html.new" && mv "$WEBSITE_DIR/index.html.new" "$WEBSITE_DIR/index.html"
echo "Updated website: release notes for the newest 3 versions"

# Deploy website to Cloudflare Pages
echo ""
echo "Deploying website..."
# Guarded: past the provenance tag the release is permanent, so a website hiccup must not abort into the EXIT trap.
PHASE_T0=$SECONDS
# Pages needs its own credential — the R2 token this deploy exports for the puts cannot touch it (see wrangler-auth.sh). Say exactly what to create when there is none, rather than letting wrangler's "Authentication error [code: 10000]" stand as the whole explanation.
if wrangler_pages_available; then
    (wrangler_pages_auth && cd /mnt/Chiton/MEGA/holdmyoscilloscope && ./deploy.sh) || echo "WARNING: website deploy failed (non-fatal — the release is live; re-deploy the site when convenient)."
    # passless.org/photon (Nick 2026-11-04): its download button streams R2 thru the site's function at /photon/dl/<v>/<name>, so the page names this release's folder exactly as the holdmyoscilloscope page does.
    # Until this step existed the button named the bare root file, which stopped being written when releases moved into v<n>/ on 2026-10-22, and a "clean install from the website" got an October build.
    PASSLESS_DIR="/mnt/Chiton/MEGA/passless"
    if [ -f "$PASSLESS_DIR/photon/index.html" ]; then
        sed_i -E "s#(passless\.org/photon/dl/)(v[0-9]+/)?(photon-messenger-[a-z0-9_-]+-release(\.exe|\.apk)?)\"#\1v$SHIP_VERSION/\3\"#g" "$PASSLESS_DIR/photon/index.html"
        if grep -q "passless.org/photon/dl/v$SHIP_VERSION/" "$PASSLESS_DIR/photon/index.html"; then
            (wrangler_pages_auth && cd "$PASSLESS_DIR" && bash ./deploy.sh) || echo "WARNING: passless.org deploy failed (non-fatal — the release is live; re-deploy that site when convenient)."
        else
            echo "WARNING: passless.org's Photon page names no download to point at v$SHIP_VERSION — the page changed; its links were left as they are."
        fi
    fi
else
    echo "WARNING: website NOT deployed — no credential can reach Cloudflare Pages (the R2 token cannot, and the browser login is absent or expired)."
    echo "         Fix once: mint a token at https://dash.cloudflare.com/profile/api-tokens with 'Cloudflare Pages: Edit' and save its value as ONE line in ${TOKEN_KEYS_DIR:-/mnt/Harbor/Code/keys}/cloudflare-pages-token"
    echo "         (or one token carrying both that and 'Workers R2 Storage: Edit', saved as cloudflare-api-token, which serves the R2 puts too). The release itself is live; re-run the site deploy after."
fi
note_time "website deploy" $((SECONDS - PHASE_T0))

# Rollback traps were already disarmed right after R2 went live (above), where the release became permanent.

# Ring the release notice: the worker broadcasts "release" over the WS hub (every RUNNING client polls the signed manifest now instead of at its 6-8h cadence) and fires the FCM `updates` topic
# (wakes dozed Android subscribers). Advisory only — what installs is still gated by the manifest signature + stamp window — so best-effort: a failed curl just leaves everyone on the slow cadence.
echo ""
echo "Sending release notice (hub + FCM topic)..."
# The notice is one VSF document signed by the release key (photon-manifest --release-notice); fgtw.org checks the signer against the release key's public half, so no secret sits on the server or rides the request (2026-11-10, replacing the admin token).
NOTICE_FILE=$(mktemp)
if "$MANIFEST_TOOL" --release-notice --out "$NOTICE_FILE"; then
    if curl -s --data-binary "@$NOTICE_FILE" -H "Content-Type: application/octet-stream" "https://fgtw.org/" | grep -qa "release_notice_ack"; then
        echo "release notice sent"
    else
        echo "release notice refused or unanswered (non-fatal)"
    fi
else
    echo "release notice not signed (non-fatal)"
fi
rm -f "$NOTICE_FILE"

# OPEN THE DEV LINE (2026-07-17): main must never rest at X.Y.0 — patch 0 IS the release marker, so a dev build compiled from a .0 tree masquerades as the release ("already on latest release" on a dev build, observed live). With provenance-by-tag, main never even HOLDS the .0 commit (that lives only as the tag); it advances straight to the .1 dev line. advance_main crafts that Cargo.toml-only bump on the FRESHEST origin tip inside a throwaway worktree, so it fast-forwards no matter what moved on main during the build, and never touches the live working tree. Best-effort: the release already shipped via the tag.
DEV_OPEN="${MAJOR}.${SHIP_VERSION}.1"
release_advance_main main "$DEV_OPEN" "dev line open: v${DEV_OPEN} (release v${SHIP_VERSION} shipped at .0, tag ${GH_TAG})" "$SHIP_VERSION" \
    || echo "WARNING: dev-line-open failed — main still at its pre-release tip; bump it manually. The release itself is LIVE (tag ${GH_TAG})."
# The built .0 commit was LOCAL-ONLY (its provenance is the tag). Bring local onto the new origin tip so the next release's preflight sees no divergence — preserving any edits made during the build.
release_sync_to_origin main || echo "WARNING: could not sync local to origin/main — run 'git fetch && git checkout -B main origin/main' when convenient."

echo ""
echo "Install with:"
echo "  curl -sSfL https://brobdingnagian.holdmyoscilloscope.com/$R2_PATH/install-release.sh | sh"
echo "  powershell -ExecutionPolicy Bypass -c \"irm https://brobdingnagian.holdmyoscilloscope.com/$R2_PATH/install-release.ps1 | iex\""

# The ONLY success banner. If a deploy exits before printing this, it did NOT ship — no matter how clean the last line looked (a silent Redox abort read as green all the way to "call your mum", 2026-08-13).
# Never vouch for a release you didn't watch print this line.
DEPLOY_SHIPPED=1
echo ""
echo "════════════════════════════════════════════════════════════"
echo "  ✓ DEPLOY COMPLETE — v${SHIP_VERSION} (${FULL_VERSION}) is PUBLIC"
if [ "${LINT_COUNT:-0}" -gt 0 ]; then
    echo "  ⚠ shipped with ${LINT_COUNT} outstanding warning(s) — see the lint check at the top"
else
    echo "  ✓ lint-clean"
fi
if [ "${KIST_LISTED:-1}" != 1 ]; then
    echo "  ⚠ the kists directory did not take the ferros entry: ferros devices are not offered v${SHIP_VERSION} until it is sent again (the command is above)"
fi
echo "  phase times:"
printf '%s' "$BUILD_TIMES"
DEPLOY_ELAPSED=$((SECONDS - DEPLOY_T0))
printf '  %-22s %dm%02ds\n' "TOTAL deploy" $((DEPLOY_ELAPSED / 60)) $((DEPLOY_ELAPSED % 60))
echo "════════════════════════════════════════════════════════════"
echo "completed $(date '+%F %T')"
