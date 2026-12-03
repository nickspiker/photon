---
name: feedback_delete_takes_its_attributes
description: TRAP 2026-12-03 — deleting a `pub mod`/`pub use` line by text match leaves its `#[cfg]` attribute on the NEXT item; the Linux build passes and Android/ferros lose the module
metadata:
  type: feedback
---

Deleting `pub mod peer_updates;` and its `pub use` by a perl match (5f666e66, 2026-12-02 night) left the `#[cfg(not(any(target_os = "android", target_os = "ferros")))]` lines above them in place, so they attached to `pub mod pt;` and `pub use pt::PTManager;`: the Linux build and tests stayed green, and the Android library stopped compiling (`could not find pt in network`), caught only by a cross-check the next day (fixed on main before any deploy).

**Why:** attributes belong to the item below them and a line-match delete never sees them; a desktop build never exercises a cfg that excludes desktops.

**How to apply:** when deleting a declaration, read the line ABOVE it and take any `#[cfg]`/`#[allow]` with it; after touching a `mod.rs` or any cfg-gated declaration, cross-check the targets the cfg names (`cargo check --target aarch64-linux-android --release --lib` under scripts/lib/android-env.sh with PHOTON_ALLOW_RELEASE=1, and the Windows gnu check) before committing. Related: [[feedback_perl_pipe_delimiter]], [[feedback_sed_address_guard]].
