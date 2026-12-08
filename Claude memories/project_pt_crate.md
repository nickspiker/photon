---
name: project-pt-crate
description: Photon Transport is the shared crate pt (Photon + ferros) at Code/pt, lifted 2026-12-08; alloc-only and the ladder still to move
metadata:
  type: project
---

Owner decision 2026-12-08: Photon Transport becomes a distinct crate named **pt**, a sibling path dependency like fgtw, linked by Photon on every platform and by ferros's identity service. Not on crates.io (owner: "no crates.io"). Never a second Photon. ferros renamed its cable transport to `ferros_cable` so "pt" means only this.

**Why:** ferros's fleet session must reach a locked device (no Photon running) from anywhere; it needs alloc-only transport usable before attest. It retires ferros's hand-kept mirror crates/photon_core pt.rs + wire.rs.

**How to apply:** work IN PLACE in photon/src/network/pt first (each step lands on main with the full cross-check), lift to Code/pt last as a file move. The GitHub repo is the owner's to create; Photon on main must not depend on it before it can be cloned (build.sh clones siblings).

Landed: time handed in as `Moment` (b44543c6; `since()` saturates, WHY on it); pacing on a Spirix scalar `Packets = ScalarF5E5` with shifts, RTT estimator integer (f28f5d3d). No IEEE float left in PT.
TRAP: a Spirix scalar reads a format precision (`{:.1}`) as a number BASE and prints an error string; print thru `to_f32()` for display.

LIFTED 2026-12-08 (owner: "move the pt repo"): /mnt/Harbor/Code/pt, 57 commits of src/network/pt replayed (format-patch + am, git-subtree is not installed here) plus the crate commit. Photon re-exports it as `network::pt` and `network::rank`; `pt::log` holds the typed log values Photon's logf! uses and PT's sink is set in `log_version()`. Jitter draws from the handed-in time, hashed (my choice over a host-supplied draw; no generator in pt). The gates' sibling lists include pt.
Still std. deploy.sh skips a sibling with no remote, so a release tag records pt only once it has one.

Left: alloc-only (core::net::SocketAddr, the sink's OnceLock, rank's atomics); layer 1: the path table and ladder out of status.rs (the real work); layer 2: relay as a host-supplied carrier; then ferros retires crates/photon_core.
