---
name: project_fgtw_bridge
description: 2026-12-07 the bridge moves to FGTW — fgtw BRIDGE.md + src/bridge.rs (feature `bridge`) BUILT: one verb list, a two-message session (device + epoch eggs), 256-bit requests that exist or do not; carrier, host, Photon's move and the CLI rework OPEN
metadata:
  type: project
---

**Owner 2026-12-07:** "the bridge is a FGTW thing, currently it's a Photon thing. ferros needs to be able to control another ferros device without Photon installed"; "each request will be a 256 bit command that either exists or does not"; "No ad-hoc, I like nice organized lists that have a single source." The CLI is an extension of the bridge: local CLI is the person while Photon is attested (owner-only socket + peer credentials), every verb refuses unattested, permanent acts (mint a handle, release, shred, unbind) stay on the glass, verbs are typed and never the shell.

**BUILT (fgtw 1345682, `--features bridge`, no_std ok, 12 tests):** `bridge::VERBS` (offers, log, restart, update, stow, shell.run, shell.signal, shell.reset, land; identity = BLAKE3-derive of domain ‖ name ‖ takes ‖ answers; an app adds its own list under its own domain). Session: `hello(signer, fleet_key, chain, host)` → `welcome(signer, chain, epoch_pub, hello)` → `Opening::finish(chain, welcome)`; keys from X25519 of two fresh keys bound to both digests. Request: `Operator::ask` → 256 bits = keyed(ask key, count ‖ verb id ‖ argument name) in a VSF doc; `Host::take(table, doc)` compares each offered row at the expected count: `Hit` or the one `Nothing` answer; a miss uses no count; one request in flight. Blobs: XChaCha20-Poly1305 under the blob key, nonce = way ‖ count, name = keyed hash. The ferros session was told (FLEET-SESSION.md step 0 is this).

**OPEN, in order:** (1) carrier binding over PT, paths in priority order; (2) a host: device-local switches per verb, each verb's doing; (3) streams (shell output while it runs); (4) Photon's bridge moved off conversation rows (dated pin or flag day) and Photon's own messenger verbs as a `photon` domain list = the stage 2 command boundary of [[project_core_view_split]]; (5) the CLI reworked onto it (today's headless_api socket is unauthenticated: do not ship login/confirm/send on it); (6) RustDesk's handshake replaced by this one. Related: [[reference_rustdesk_fleet_auth]], [[project_bridge]], [[feedback_fgtw_out_of_photon]].
