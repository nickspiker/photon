# Sourced, not executed. Host-native desktop build → Ed25519-sign → install to ~/.local/bin. Run on whatever desktop OS you're on; it builds for that host. (Cross-target builds + the real version-bumping ship live in deploy.sh, not here.)
#
# Profiles: `dev`     = --features development (debug profile, debug-info).
#           `release` = --release (PHOTON_ALLOW_RELEASE gate).

build_sign_install() {
    local profile="$1"
    local prof_dir

    # CMake ≥4 removed compatibility with the <3.5 minimums that vendored deps (opus via audiopus_sys) still declare — a fresh configure (exactly what cmake-scrub forces) then hard-fails on any machine with a current CMake while older installs sail thru (field 2026-08-31: Mac CMake 4 vs leviathan's older one). This floor is read by CMake itself and ignored by versions that don't need it.
    export CMAKE_POLICY_VERSION_MINIMUM=3.5

    # All the cheap source-level ratchets (vsf raw-parse, expired-migration, wrapped-comment, no-python, cpu-feature) in ONE list, run before the build — see scripts/lib/preflight.sh. The same set every publish runs via manifest_begin_dev_publish, so a slip fails identically here and there.
    source "$(dirname "${BASH_SOURCE[0]}")/preflight.sh"
    preflight_gates

    # Divergent-CMake-cache guard (see cmake-scrub.sh): host builds check compiler existence only — the danger case is a vendored dep's cache pointing at a toolchain that moved (field 2026-08-31, the /usr/local install-prefix reset).
    source "$(dirname "${BASH_SOURCE[0]}")/cmake-scrub.sh"
    scrub_divergent_cmake_caches "target/debug"
    scrub_divergent_cmake_caches "target/release"

    # Source freeze: reflink-snapshot photon + its path-dep closure THIS instant and build from the frozen copy — edits made while the build runs can't tear it. Off-btrfs (or any snapshot failure) builds the live tree exactly as before. Target stays the real ./target (see snapbuild.sh for why that's cache-coherent), so sign + install below are untouched.
    source "$(dirname "${BASH_SOURCE[0]}")/snapbuild.sh"
    local build_dir="."
    if snapbuild_take; then
        build_dir="$SNAPBUILD_ROOT/photon"
        export CARGO_TARGET_DIR="$(pwd)/target"
        echo "Source frozen (reflink snapshot) — edit away, this build won't see it"
    fi

    if [ "$profile" = "release" ]; then
        prof_dir="release"
        export PHOTON_ALLOW_RELEASE=1
        echo "Building release binary..."
        (cd "$build_dir" && cargo build --release)
    else
        prof_dir="debug"
        echo "Building dev binary..."
        (cd "$build_dir" && cargo build --features development)
    fi

    sign_binary "$prof_dir"

    # Install to ~/.local/bin so `photon-messenger` runs the build you just made — same destination as the user installer, no download. Stage-then-rename (atomic on one filesystem): a running instance holds the old inode open, so a plain cp fails "Text file busy", but swapping the directory entry leaves the live process alone and the NEXT launch picks up the new binary.
    local dir="$HOME/.local/bin"
    mkdir -p "$dir"
    install -m755 "target/$prof_dir/photon-messenger" "$dir/photon-messenger.new"
    mv -f "$dir/photon-messenger.new" "$dir/photon-messenger"
    echo "Installed to $dir/photon-messenger"
    # photon-cli beside it (owner 2026-12-30, CLI stage 0): the command line a person or their agent drives the running Photon with; it holds no keys and no state. It is the app's own binary under another name (src/cli.rs dispatch), linked here exactly as the installers link it.
    ln -sfn photon-messenger "$dir/photon-cli"
    echo "Linked $dir/photon-cli to the app's binary"

    # Resilient-launch layout (docs/resilient-launch.md): a SECOND independent copy under a different XDG root (a different mount on a multi-disk box) + the verify-and-fallback shim, so a nuked or corrupt ~/.local/bin still launches. Both copies are the SAME signed binary (sign_binary ran above). Stage-then-rename each, same running-inode reason as above.
    # ~/.local/lib/photon, NOT ~/.local/share/photon: that is photon_data_dir, whose storage census keeps only the vault and the log and deleted copy B on every launch (Nick 2026-11-01: "your call").
    local dirB="$HOME/.local/lib/photon"
    mkdir -p "$dirB"
    install -m755 "target/$prof_dir/photon-messenger" "$dirB/photon-messenger.new"
    mv -f "$dirB/photon-messenger.new" "$dirB/photon-messenger"
    # The launcher is the command people type: `photon` (Nick 2026-10-29). The old `photon-launch` name goes.
    install -m755 "installers/photon.sh" "$dir/photon.new"
    mv -f "$dir/photon.new" "$dir/photon"
    rm -f "$dir/photon-launch"
    echo "Installed copy B to $dirB/photon-messenger + launcher to $dir/photon"

    # CHAMELEON (the Calibrate plugin, docs/beams.md §5d; Nick 2026-10-31, desktop cameras too: "that should work for all platforms"): VERICHROME's scanner is closed source, so photon never links it — it ships as its own library beside each installed binary, where src/platform/chameleon_plugin.rs looks. Built only where the private sibling checkout exists, as the Android build does; anywhere else there is no Calibrate button. Never a stale copy: no checkout, no library.
    local cham_so="libchameleon.so"
    [ "$(uname -s)" = "Darwin" ] && cham_so="libchameleon.dylib"
    # Beside the main copy only (copy B moved out of the census-swept data dir to ~/.local/lib/photon on 2026-11-01; chameleon could join it there).
    local cham_dirs=("$dir")
    [ "$(uname -s)" = "Darwin" ] && [ -d "$HOME/Applications/Photon Messenger.app/Contents/MacOS" ] && cham_dirs+=("$HOME/Applications/Photon Messenger.app/Contents/MacOS")
    if [ -f "../chameleon/Cargo.toml" ]; then
        echo "Building chameleon (the Calibrate plugin)..."
        # On a Mac the linker is the system clang: chameleon's own cargo config names the osxcross wrapper for the Linux cross build, a path no Mac has (field 2027-01-01, the owner's MacBook: "linker ... aarch64-apple-darwin-clang-wrapper not found" and the dev install stopped here).
        local cham_env=()
        [ "$(uname -s)" = "Darwin" ] && cham_env=(CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER=clang CARGO_TARGET_X86_64_APPLE_DARWIN_LINKER=clang)
        (cd ../chameleon && env "${cham_env[@]}" cargo build --release --lib) || { echo "ERROR: chameleon build failed"; return 1; }
        local cham_built="${CARGO_TARGET_DIR:-../chameleon/target}/release/$cham_so"
        for d in "${cham_dirs[@]}"; do
            install -m644 "$cham_built" "$d/$cham_so.new"
            mv -f "$d/$cham_so.new" "$d/$cham_so"
        done
        echo "Installed $cham_so beside $dir/photon-messenger (Calibrate on)"
    else
        for d in "${cham_dirs[@]}"; do
            rm -f "$d/$cham_so"
        done
        echo "No chameleon checkout — no Calibrate button on this install."
    fi

    # macOS: refresh the .app bundle too, because that is what the Dock, Spotlight and Finder launch.
    # Installing only to ~/.local/bin meant a dev build was built, signed, "installed" -- and every relaunch from the Dock kept running whatever the last RELEASE install or in-app update left behind. That cost a full debugging round: two fixes were reported as still-broken by testing a binary that had neither.
    #
    # ONE fixed path, the same literal the installers use ($HOME/Applications/Photon Messenger.app) -- never a search, never /Applications. macOS keys TCC privacy grants to (code identity, bundle path), so a bundle that moves between builds re-prompts for Local Network exactly like the churning ad-hoc identifier did before sign.sh pinned org.fgtw.photon.
    #
    # The binary is already fully signed at this point (Apple codesign via rcodesign, then the Ed25519
    # append), so it is dropped in as-is: re-signing here would strip the Ed25519 tail and the binary would fail its own startup self_verify.
    #
    # Only refreshes a bundle that ALREADY exists -- building one is the installer's job (it has the
    # Info.plist and the icns). No bundle yet? Run installers/install-development.sh once.
    if [ "$(uname -s)" = "Darwin" ]; then
        local app="$HOME/Applications/Photon Messenger.app"
        if [ -d "$app/Contents/MacOS" ]; then
            # Stage-then-rename, same reason as above: a running instance holds the old inode open.
            install -m755 "target/$prof_dir/photon-messenger" "$app/Contents/MacOS/photon-messenger.new"
            mv -f "$app/Contents/MacOS/photon-messenger.new" "$app/Contents/MacOS/photon-messenger"
            echo "Installed to $app"
        else
            echo "No .app bundle at $app — run installers/install-development.sh once to create it (the Dock launches the bundle, not ~/.local/bin)."
        fi
    fi
}

# Swap the live process for the build that just landed: TERM the running instance (quit is a flush edge since b58312b, so state lands), a bounded wait, then launch the fresh install. macOS launches the .app (the bundle is the stable TCC/notification identity — ~/.local/bin would be a different face); elsewhere the installed binary, skipped when no display is reachable (a headless/SSH build has nowhere to paint).
#
# BRIDGE SUICIDE (field 2026-08-25): when dev.sh is driven over the bridge, the shell running it is a DESCENDANT of the very photon it kills (the bridge PTY is served by photon). The instant photon exits, its PTY hangs up and SIGHUPs dev.sh — so the build + the kill land (they run BEFORE photon dies) but the relaunch never fires: "nuked it, never came back". The comment that used to sit here CLAIMED "bash outlives its dead parent"; it doesn't. So on Linux the whole kill→wait→relaunch runs in a DETACHED systemd --user unit (below): a child of the user manager with zero tie to the bridge PTY, immune to photon's death. dev.sh only QUEUES it (systemd-run returns instantly, while photon is still up) and exits clean; the unit does the swap on its own. Its output goes to the journal, not the terminal.
#
# COMM TRUNCATION (field 2026-08-23, the stacked-instances incident): Linux clips process names to 15 chars and "photon-messenger" is 16, so an exact-name pgrep/pkill silently matches NOTHING there — the reload killed nobody, stacked a fresh instance beside the old one, and the old one kept the relay pipe (answering the bridge with code deleted hours earlier). macOS keeps full names, which is why the Mac test lied that this worked. Match BOTH spellings; each no-ops on the other platform.
photon_alive() {
    pgrep -x photon-messenger >/dev/null 2>&1 || pgrep -x photon-messenge >/dev/null 2>&1
}
photon_signal() {
    pkill "$1" -x photon-messenger 2>/dev/null || true
    pkill "$1" -x photon-messenge 2>/dev/null || true
}

# The reload BODY that must outlive the photon it kills. Runs as a detached systemd --user unit (or a setsid fallback), NEVER inline in dev.sh — see BRIDGE SUICIDE above. Re-sourced by that unit, so it may only lean on this file's own helpers (photon_alive / photon_signal), never on dev.sh's sourced libs.
_reload_detached_body() {
    local name="photon-messenger"
    if photon_alive; then
        photon_signal -TERM
        # WAIT for the graceful exit — up to 60s, checked frequently, and NEVER a SIGKILL: quit flushes the vault, and a KILL landing mid-flush is exactly the mass-uncommitted-writes state that births the manifestus fence wedge (three specimens in four days once the old 3s TERM→KILL escalation started running nightly — Mac plow 422745 and 1110637, Linux 307312). A photon that won't exit in 60s is news the operator must see (in the journal now), not a process to shoot.
        local i
        for i in $(seq 1 200); do
            photon_alive || break
            sleep 0.3
        done
        if photon_alive; then
            echo "Reload: ABORTED — $name is still running 60s after TERM (mid-flush or wedged). Not killing it (a KILL mid-flush wedges the vault). Investigate, stop it yourself, then relaunch."
            return 1
        fi
    fi
    # Launch the fresh install as ITS OWN user unit, a SECOND systemd-run — NOT a plain child of this reload unit, whose cgroup teardown (KillMode=control-group) would take photon down the moment this body returns. The nested run re-parents photon straight to the manager. Fallback (systemd-less box) keeps the old setsid dance with fds 8/9 closed so photon can't inherit the snapshot flock (the 2026-08-24 "5-minute hang").
    # Prefer the resilient-launch shim (verify + fall back to copy B) when installed, else the binary directly — so every dev reload dogfoods the exact path a user's .desktop takes. The shim execs into photon-messenger, so photon_alive/pgrep still match the final process.
    local launch="$HOME/.local/bin/$name"
    [ -x "$HOME/.local/bin/photon" ] && launch="$HOME/.local/bin/photon"
    if command -v systemd-run >/dev/null 2>&1 && systemd-run --user --collect --quiet --working-directory="$HOME" "$launch" 2>/dev/null; then
        echo "Reload: relaunched via $(basename "$launch")"
    else
        (cd "$HOME" && setsid "$launch" >/dev/null 2>&1 </dev/null 8>&- 9>&- &)
        echo "Reload: relaunched via $(basename "$launch") (setsid fallback)"
    fi
}

reload_photon() {
    local name="photon-messenger"
    if [ "$(uname -s)" = "Darwin" ]; then
        # macOS is the on-screen dev path (no bridge), so the kill+relaunch stays inline; `open` hands the new instance to launchd, already detached.
        if photon_alive; then
            echo "Reload: stopping the running $name..."
            photon_signal -TERM
            local i
            for i in $(seq 1 200); do
                photon_alive || break
                sleep 0.3
            done
            if photon_alive; then
                echo "Reload: ABORTED — $name is still running 60s after TERM (mid-flush or wedged). Not killing it (a KILL mid-flush wedges the vault). Investigate, stop it yourself, then relaunch."
                return 1
            fi
        fi
        open "$HOME/Applications/Photon Messenger.app"
        echo "Reload: Photon Messenger.app relaunched"
    elif [ -n "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ]; then
        # Hand the ENTIRE kill→wait→relaunch to a detached user unit so photon's death can't SIGHUP the swap (BRIDGE SUICIDE above). Import the display/session env from HERE — the bridge shell carries what photon was launched with — so the relaunched photon (and the nested systemd-run inside the body) can reach the X server and the user bus. Only forward vars that are actually set, so an unset WAYLAND_DISPLAY on X11 doesn't trip --setenv.
        local lib; lib="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/desktop.sh"
        local envargs=() v
        for v in DISPLAY WAYLAND_DISPLAY XAUTHORITY XDG_RUNTIME_DIR DBUS_SESSION_BUS_ADDRESS; do
            [ -n "${!v:-}" ] && envargs+=(--setenv="$v")
        done
        if command -v systemd-run >/dev/null 2>&1 && systemd-run --user --collect --quiet \
                --unit=photon-reload "${envargs[@]}" --working-directory="$HOME" \
                bash -c 'source "$0"; _reload_detached_body' "$lib" 2>/dev/null; then
            echo "Reload: swap handed to a detached unit (survives the bridge) — follow it with: journalctl --user -u photon-reload -f"
        else
            # No systemd: best-effort detach. `trap '' HUP` + setsid so the bridge PTY hangup can't kill the swap; fds 8/9 closed so the reload (and the photon it spawns) can't inherit the snapshot flock.
            ( trap '' HUP; cd "$HOME"; setsid bash -c 'source "$0"; _reload_detached_body' "$lib" >/dev/null 2>&1 </dev/null 8>&- 9>&- & )
            echo "Reload: swap detached (setsid fallback — no systemd-run)"
        fi
    else
        echo "Reload: skipped the relaunch — no display in this environment (the swap is installed; launch from the desktop)"
    fi
}
