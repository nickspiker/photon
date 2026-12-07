---
name: reference_rustdesk_fleet_auth
description: The RustDesk fork's fleet handshake (rustdesk/src/fgtw_auth.rs) is the working model for "the origin's attest is the consent": device eggs + EPOCH eggs over a digest binding fleet, a fresh client key and the host's key; stateless host; passless client via the tohu session
metadata:
  type: reference
---

`/mnt/Harbor/Code/rustdesk/src/fgtw_auth.rs` (read-only for a Photon session; docs/fgtw.md beside it). The pattern, already in the field:
- **Client (origin):** has a tohu session (attested in ANY app, e.g. Photon: "adopt_session", no handle typed). Signs `hs_digest = BLAKE3(domain ‖ handle_proof ‖ client's fresh per-connection box pubkey ‖ host's device key)` twice: with its DEVICE key bundle (who), and with the EPOCH bundle `pq::epoch_bundle(fleet_key)` (attested now and not locked out: only a holder of the current fleet key can). No session ⇒ cannot be a client at all.
- **Host (far device): stateless**, holds only its device key (re-derived, nothing stored), needs NO session: fetches the named fleet's chain (public cache, bounded age), requires itself a member (else ForeignFleet), the guest a member and not chain-locked, verifies device eggs at the fleet's scheme floor, then the epoch eggs against the fan-out header's epoch public bundle (`fetch_fanout_verified`). Verdicts: NotMember, ForeignFleet, LockedOut, StaleCache, BadSignature.
- Freshness comes from the fresh box key inside the digest (no timestamp, no timer); a relayed signature is useless without the box secret.

**How to apply (owner 2026-12-07):** the Photon CLI becomes an extension of the device bridge; a local CLI is trusted as the person while Photon is attested (same-user socket: owner-only + peer credentials), every verb refuses unattested, permanent acts stay on the glass, verbs are typed and never the shell. For device-to-device bridge verbs, reuse THIS handshake from fgtw (move the generic halves into the fgtw crate rather than writing a third copy; ferros's FLEET-SESSION.md proposes the same proof plus an anchor for a locked far device). Related: [[project_core_view_split]], [[project_bridge]], [[feedback_fgtw_out_of_photon]].
