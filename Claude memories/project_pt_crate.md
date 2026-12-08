---
name: project-pt-crate
description: Photon Transport becoming the shared crate pt (Photon + ferros); in-place steps landed, lift pending
metadata:
  type: project
---

Owner decision 2026-12-08: Photon Transport becomes a distinct crate named **pt**, a sibling path dependency like fgtw, linked by Photon on every platform and by ferros's identity service. Not on crates.io (owner: "no crates.io"). Never a second Photon. ferros renamed its cable transport to `ferros_cable` so "pt" means only this.

**Why:** ferros's fleet session must reach a locked device (no Photon running) from anywhere; it needs alloc-only transport usable before attest. It retires ferros's hand-kept mirror crates/photon_core pt.rs + wire.rs.

**How to apply:** work IN PLACE in photon/src/network/pt first (each step lands on main with the full cross-check), lift to Code/pt last as a file move. The GitHub repo is the owner's to create; Photon on main must not depend on it before it can be cloned (build.sh clones siblings).

Landed: time handed in as `Moment` (b44543c6; `since()` saturates, WHY on it); pacing on a Spirix scalar `Packets = ScalarF5E5` with shifts, RTT estimator integer (f28f5d3d). No IEEE float left in PT.
TRAP: a Spirix scalar reads a format precision (`{:.1}`) as a number BASE and prints an error string; print thru `to_f32()` for display.

Left before the lift: rank.rs + RELAY_ADDR move in; Keypair and is_bogus_addr come from fgtw; 39 log lines thru a host hook; LinearMap/LinearSet move; retry jitter's random draw handed in by the host (kohi later, owner's intent, kohi not ready to hold a key). Then layer 1: the path table and ladder out of status.rs (the real work); layer 2: relay as a host-supplied carrier.
