---
name: project-identity-anchor-rule
description: DECIDED 2026-12-14: plate required to mint, an identity keeps at least one anchored member, unplated devices may join; ferros is its own kind, exempt from plate and papers; nothing built
metadata:
  type: project
---

Owner, 2026-12-14, after first saying (in the ferros session) that fgtw.org should refuse unplated founding and joining, "Sybill is first priority":
- To me, on whether that refuses every Mac: "Not sure. Maybe refuse minting and sole devices? Like your identity has to have a plate?" Then, on my reading of it (plate required to mint; an identity keeps at least one plated member; unplated devices may join): "Yeah".
- On ferros: "the ferros device would be the only one exempted from plate and papers since it has neither. No public plate and no forgetfulness. Needs to be an option, pretty sure. It's a major Rust change too."
- Earlier the same day, his model, via the ferros session: the plate links a device to the fleet; the papers are what lets the device decrypt, in secure hardware, which forgets on a reset; on ferros plate and papers are one key because ferros keeps secrets and does not forget.

My reading, not his words: a device's anchor becomes a typed choice in fgtw (a plated device with its plate and kind, or a ferros device whose kernel-held key is the whole of it), and a ferros device counts as an anchor for the rule with no plate bytes. "An option" is that type (confirmed below).

CONFIRMED 2026-12-14: "Yes, the Rust variants, not user settings"; and "Existing unachored identities get grandfathered in."

OPEN, his to answer: the assurance level a ferros kind states before PIPE (he said a flashed ferros could export the ira); whether "recorded at every modify" means a new op version for remove, lock and checkpoint.

**Why:** Sybil resistance: with the one-plate-one-identity gate already at the seed, a mint costs one piece of hardware.

**How to apply:** nothing is built. It is a flag day (a new kind is malformed to builds that do not know it), ordered with the ferros session: the kind in fgtw, every platform and the worker knowing it, ferros stating it, then the refusal. No op goes on the owner's chain while the fleet key split of 2026-12-13 stands.
Android's papers (a StrongBox key, docs/one-identity.md "Plate and papers") are designed and not built; today's Android key is BLAKE3(Widevine id ‖ certificate ‖ ANDROID_ID).
Related: [[project_android_widevine_plate]], [[project_one_identity]], [[feedback_device_root_never_salted]], [[feedback_fgtw_out_of_photon]].
