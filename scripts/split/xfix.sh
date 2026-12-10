#!/bin/bash
# Tool for the core/view split (deleted when the split is done): run one cross-check in the compiler's short format and mend the call sites it names (fixcalls.pl), until it is clean or stops improving.
# Usage: xfix.sh android|windows|mac
cd "$(dirname "$0")/../.." || exit 1
run() {
    case "$1" in
        android) rm -rf target/aarch64-linux-android/release/build/audiopus_sys-*; bash -c 'source scripts/lib/android-env.sh >/dev/null 2>&1; PHOTON_ALLOW_RELEASE=1 cargo check --release --lib --target aarch64-linux-android --color never --message-format short' ;;
        windows) CARGO_TARGET_DIR=target/win-check cargo check --target x86_64-pc-windows-gnu --lib --bins --color never --message-format short ;;
        mac) SDK="$(ls -d /mnt/Harbor/Code/osxcross/target/SDK/MacOSX*.sdk | sort -V | tail -1)"; AR_aarch64_apple_darwin=/mnt/Harbor/Code/osxcross/target/bin/aarch64-apple-darwin23.5-ar CC_aarch64_apple_darwin=/mnt/Harbor/Code/osxcross/target/bin/aarch64-apple-darwin-clang-wrapper CXX_aarch64_apple_darwin=/mnt/Harbor/Code/osxcross/target/bin/aarch64-apple-darwin-clang-wrapper COREAUDIO_SDK_PATH="$SDK" OSXCROSS_TRIPLE=aarch64-apple-darwin CMAKE_TOOLCHAIN_FILE_aarch64_apple_darwin="$(pwd)/scripts/lib/osxcross-cmake.toolchain" PHOTON_ALLOW_RELEASE=1 cargo check --release --lib --target aarch64-apple-darwin --color never --message-format short ;;
    esac
}
last=-1
while :; do
    run "$1" > "target/sl/xfix-$1.txt" 2>&1
    n=$(grep -c ': error' "target/sl/xfix-$1.txt")
    echo "$1: $n error(s)"
    [ "$n" = 0 ] && exit 0
    [ "$n" = "$last" ] && exit 1
    last=$n
    perl scripts/split/fixcalls.pl "target/sl/xfix-$1.txt"
done
