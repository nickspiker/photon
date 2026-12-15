---
name: project-fleet-where-verb
description: 2026-12-14: a fleet "where" verb (a sibling's signed address record + Photon's proven path) on the control socket for RustDesk, then RustDesk riding Photon's proven path via pt; not built; after the identity-anchor work
metadata:
  type: project
---

Asked by the rustdesk session on 2026-12-14 after the owner's Mac could not RustDesk into the desktop on a guest Wi-Fi that mangled fgtw.org, while Photon connected (it holds sibling addresses locally).

The shape I proposed, which the rustdesk session relayed the owner took ("go with your shape, both pieces wanted"; relayed, not said to me directly, so confirm with him before building):
- A fleet verb in fgtw's bridge list (src/bridge.rs `VERBS`), e.g. `fleet("where", Takes::Blob, Answers::Blob)`, the blob a device key; Photon answers it on the control socket (ui/photon_app/headless_api.rs), a ferros host later.
- The answer: the sibling's own signed phonebook record as Photon holds it (so RustDesk verifies it without trusting Photon), plus an unsigned hint, the address Photon has a proven path to now. Typed fields, a complete VSF document.
- Gate: attested only, like status, not behind Device remote control. Siblings in the held chain only.
- Photon's addresses are for its own ports (4383/4384); the IPs pair with RustDesk's port on a LAN and over IPv6 only. Behind IPv4 NAT the real fix is RustDesk riding Photon's proven path thru the pt crate, relayed as also wanted ("Both need to happen"), after the verb.

When it lands: tell the rustdesk session the verb number and the reply's section and field names; it wires ask-Photon-first, its remembered roster next, fgtw.org last.
Related: [[project_fgtw_bridge]], [[project_pt_crate]], [[reference_rustdesk_fleet_auth]], [[feedback_bootstrap_last_resort]].
