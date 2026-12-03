# Sourced, not executed. The dependency advisory gate: `cargo audit` over Cargo.lock, and a release does not ship with a known vulnerability nobody has looked at.
#
# Why this exists (security audit UPW-012, 2026-11-01: "no cargo-deny/cargo-audit gate"; first pass run by hand 2026-12-02): the lockfile pins ~900 crates, and an advisory against one of them is otherwise learned from the news.
# What it fails on: a vulnerability in the lockfile that is not on the list below. Unmaintained and yanked notices are printed, never fatal (bincode, chrono, paste, pin-utils and the PQClean crates stand on them today).
# The list below is every advisory a human has read and set aside, each with its date and reason; a new one is read before it is added, never added to make a deploy pass.
# Without cargo-audit installed the gate refuses: a release machine without the tool has not audited anything (`cargo install cargo-audit`).

advisory_gate() {
    local root
    root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd) || return 1
    if [ ! -f "$root/Cargo.lock" ]; then
        echo "ADVISORY GATE: cannot locate Cargo.lock from ${BASH_SOURCE[0]} — refusing to pass silently." >&2
        return 1
    fi
    if ! cargo audit --version > /dev/null 2>&1; then
        echo "ADVISORY GATE: cargo-audit is not installed (cargo install cargo-audit) — a release is not built unaudited." >&2
        return 1
    fi
    # Read and set aside (id, date, reason):
    # RUSTSEC-2026-0585 2026-12-02 pqcrypto-mlkem leaves out the FIPS 203 input checks; no fixed release exists; photon performs the modulus and hash checks itself before every encapsulation and decapsulation (src/crypto/clutch.rs).
    # RUSTSEC-2026-0620 2026-12-02 curve25519-dalek 4.x AVX-512 IFMA backend scalar bug; that backend is a nightly-gated build our stable x86_64 builds never select, and the worst case is a false signature reject, never a forgery; the 5.1 move is an ed25519/x25519-dalek 3.0 bump across photon, fgtw and vsf (TICKETS.md, security audit).
    local ignored="RUSTSEC-2026-0585 RUSTSEC-2026-0620"
    local args=()
    local id
    for id in $ignored; do
        args+=(--ignore "$id")
    done
    local out
    out=$(cd "$root" && cargo audit --color never "${args[@]}" 2>&1)
    local rc=$?
    # The one-line tally for the deploy log: what was scanned, what stands, what was set aside.
    echo "$out" | grep -E "^\s*(Scanning|error: [0-9]+ vulnerabilit|warning: [0-9]+ allowed warning)" | sed 's/^/ADVISORY GATE: /'
    if [ $rc -ne 0 ]; then
        echo "$out" | grep -E "^(Crate|Version|Title|ID|Solution):" | sed 's/^/ADVISORY GATE: /' >&2
        echo "ADVISORY GATE: a vulnerability stands in Cargo.lock that nobody has read — fix it (cargo update -p <crate>), or read it and set it aside above with its date and reason." >&2
        return 1
    fi
    return 0
}
