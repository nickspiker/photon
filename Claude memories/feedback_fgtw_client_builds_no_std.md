---
name: feedback-fgtw-client-builds-no-std
description: "fgtw's client.rs is compiled without std by ferros's identity service; check that shape before pushing a client change"
metadata:
  node_type: memory
  type: feedback
  originSessionId: 17b90e8e-8b1a-448e-8ac7-22b057e9a0d7
  modified: 2026-12-22T18:16:17.923Z
---

fgtw `src/client.rs` is under the `protocol` feature, not `std`: ferros's identity service (payloads/fgtw) builds it `no_std` + alloc.
On 2026-12-22 I pushed fgtw 05b9822 with a `std::sync::Mutex` static in client.rs; `cargo test --all-features` and `cargo check --no-default-features` both passed, and ferros could not rebuild its identity service until 85bd657.

**Why:** neither of my usual checks compiles client.rs without std. `--all-features` has std on, and `--no-default-features` leaves `protocol` off so the module is not built at all.

**How to apply:** after any change to fgtw's client.rs, protocol.rs or anything else behind `protocol`, run `cargo check --no-default-features --features protocol` in fgtw, or the ferros session's own check, `cargo el0 -q -p ferros-payload-fgtw` from /mnt/Harbor/Code/ferros (a build only; ferros stays read-only for me).
Process state there is a registered function pointer in an `AtomicUsize` (`set_log`, `set_entropy`, `set_generation_source`), never a std lock.
