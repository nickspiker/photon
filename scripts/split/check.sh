#!/bin/bash
# Tool for the core/view split (deleted when the split is done): the checks every moved group passes before its commit. Linux build, the full test suite, and the Android, Windows and Mac cross-checks. Prints one line per check; exits nonzero at the first failure. Logs under target/sl.
cd "$(dirname "$0")/../.." || exit 1
mkdir -p target/sl
./build.sh --no-run > target/sl/chk-build.txt 2>&1 || { echo "linux build FAILED (target/sl/chk-build.txt)"; exit 1; }
echo "linux build ok"
cargo test --color never > target/sl/chk-test.txt 2>&1 || { echo "tests FAILED (target/sl/chk-test.txt)"; exit 1; }
echo "tests ok: $(grep -m1 '^test result' target/sl/chk-test.txt)"
# The Mac check re-configures the vendored Opus with another toolchain, and the Android cache it leaves behind installs to /usr/local: cleared first, every time.
rm -rf target/aarch64-linux-android/release/build/audiopus_sys-*
bash -c 'source scripts/lib/android-env.sh >/dev/null 2>&1; PHOTON_ALLOW_RELEASE=1 cargo check --release --lib --target aarch64-linux-android --color never' > target/sl/chk-android.txt 2>&1 || { echo "android FAILED (target/sl/chk-android.txt)"; exit 1; }
echo "android ok"
CARGO_TARGET_DIR=target/win-check cargo check --target x86_64-pc-windows-gnu --lib --bins --color never > target/sl/chk-win.txt 2>&1 || { echo "windows FAILED (target/sl/chk-win.txt)"; exit 1; }
echo "windows ok"
SDK="$(ls -d /mnt/Harbor/Code/osxcross/target/SDK/MacOSX*.sdk | sort -V | tail -1)"
AR_aarch64_apple_darwin=/mnt/Harbor/Code/osxcross/target/bin/aarch64-apple-darwin23.5-ar CC_aarch64_apple_darwin=/mnt/Harbor/Code/osxcross/target/bin/aarch64-apple-darwin-clang-wrapper CXX_aarch64_apple_darwin=/mnt/Harbor/Code/osxcross/target/bin/aarch64-apple-darwin-clang-wrapper COREAUDIO_SDK_PATH="$SDK" OSXCROSS_TRIPLE=aarch64-apple-darwin CMAKE_TOOLCHAIN_FILE_aarch64_apple_darwin="$(pwd)/scripts/lib/osxcross-cmake.toolchain" PHOTON_ALLOW_RELEASE=1 cargo check --release --lib --target aarch64-apple-darwin --color never > target/sl/chk-mac.txt 2>&1 || { echo "mac FAILED (target/sl/chk-mac.txt)"; exit 1; }
echo "mac ok"
for g in comment arch; do bash -c "source scripts/lib/$g-gate.sh && ${g}_gate" > target/sl/chk-gate-$g.txt 2>&1 || { echo "$g gate FAILED"; exit 1; }; done
echo "gates ok"
