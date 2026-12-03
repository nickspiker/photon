# Sourced, not executed. The cheap SOURCE-LEVEL ratchets — pure text/scan checks plus the tiny arch probe, all sub-second, NO build required. Run these FIRST at every build/publish entry point, before the version bump and before the multi-minute cross-compile, so a wrapped comment / raw-parse site / expired-migration / python-shellout / risky-instruction fails instantly instead of after Android and macOS have already cross-built and published (the 2026-08-19 waste: two full publishes completed before the desktop step's gate ever read a comment).
#
# Each gate `return 1`s on failure, so `|| exit 1` is what actually aborts the caller.
preflight_gates() {
    local d
    d="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
    source "$d/comment-gate.sh"
    comment_gate || exit 1
    no_python_gate || exit 1
    source "$d/vsf-gate.sh"
    vsf_gate || exit 1
    source "$d/migration-gate.sh"
    migration_gate || exit 1
    source "$d/text-hash-gate.sh"
    text_hash_gate || exit 1
    source "$d/arch-gate.sh"
    arch_gate || exit 1
    source "$d/artifact-gate.sh"
    artifact_gate || exit 1
    source "$d/trailer-gate.sh"
    trailer_gate || exit 1
    source "$d/running-from-tree-gate.sh"
    running_from_tree_gate || exit 1
    source "$d/sibling-push-gate.sh"
    # Strict ONLY when the caller says so (deploy.sh exports SEAM_STRICT=1). preflight_gates runs at EVERY build entry point including dev.sh's — and a strict seam there blocked leviathan's dev rebuilds entirely on 2026-08-30 (14 unpushed sibling commits, refused in a loop, "why is the remote not deploying"). Dev builds warn; only a PUBLISH refuses.
    if [ "${SEAM_STRICT:-0}" = "1" ]; then
        sibling_push_check --strict || exit 1
        # The dependency advisory gate rides the publish only: it fetches the advisory database, and a dev build must build on a train.
        source "$d/advisory-gate.sh"
        advisory_gate || exit 1
    else
        sibling_push_check
    fi
}
