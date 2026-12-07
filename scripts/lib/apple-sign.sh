# Sourced, not executed. The Apple code signature on a macOS binary, with the one stable identity (the self-signed certificate `photon-macos-codesign`, identifier org.fgtw.photon), and PROOF that it took.
#
# Why this exists (the owner's MacBook, 2026-12-07: `codesign -dvvv` on the installed v162 said `Signature=adhoc`): the key file is a SEC1 PEM (`BEGIN EC PRIVATE KEY`), rcodesign reads only PKCS#8 (`BEGIN PRIVATE KEY`), and it said so in one line nobody read ("unhandled PEM tag EC PRIVATE KEY; ignoring") before signing AD-HOC with exit 0.
# An ad-hoc signature has no certificate, so macOS keys every privacy grant (microphone, camera, local network) to the build's own hash, and every update asked for all of them again. Every release since the certificate was made (2026-07-26) shipped that way.
# So: the key is converted to PKCS#8 for the signer in a private file that lives for this one call (the runtime dir, 0600, removed on every exit), and the signed binary is READ BACK: an ad-hoc flag or no certificate in it fails the caller.
# No timestamp server: the signature is ours alone, and a release does not wait on, or tell, Apple.

# apple_codesign <cert base path, without .crt/.key> <binary>
apple_codesign() {
    local cert="$1" bin="$2"
    [ -f "$cert.crt" ] && [ -f "$cert.key" ] || { echo "APPLE SIGN: no certificate at $cert.crt/.key" >&2; return 1; }
    command -v rcodesign >/dev/null || { echo "APPLE SIGN: rcodesign is not installed (cargo install apple-codesign)" >&2; return 1; }
    command -v openssl >/dev/null || { echo "APPLE SIGN: openssl is not installed (it converts the key for the signer)" >&2; return 1; }
    local dir="${XDG_RUNTIME_DIR:-${TMPDIR:-/tmp}}" key rc
    key=$(umask 077 && mktemp "$dir/photon-codesign.XXXXXX") || { echo "APPLE SIGN: no private file for the converted key" >&2; return 1; }
    if ! openssl pkcs8 -topk8 -nocrypt -in "$cert.key" -out "$key" 2>/dev/null; then
        rm -f "$key"
        echo "APPLE SIGN: the key at $cert.key would not convert to PKCS#8" >&2
        return 1
    fi
    rcodesign sign --pem-file "$cert.crt" --pem-file "$key" --binary-identifier org.fgtw.photon --timestamp-url none "$bin"
    rc=$?
    rm -f "$key"
    [ $rc -eq 0 ] || { echo "APPLE SIGN: rcodesign failed on $bin" >&2; return 1; }
    # Read it back: the flag and the certificate, from the binary itself.
    local info
    info=$(rcodesign print-signature-info "$bin" 2>&1)
    if echo "$info" | grep -q "ADHOC" || ! echo "$info" | grep -q "subject: CN=FGTW Photon"; then
        echo "APPLE SIGN: $bin came out AD-HOC or without the FGTW Photon certificate — macOS would re-ask every permission at every update; refusing" >&2
        return 1
    fi
    echo "APPLE SIGN: $bin carries the FGTW Photon certificate (identifier org.fgtw.photon, not ad-hoc)"
}
