---
name: project-spirix-lattice-scheme
description: "2026-12-18 scheme 3 (FN-DSA-512 signed in Spirix): fgtw verifies it for release bundles only (238aac6); ferros signs in its own tool; the fgtw signer and a fleet-wide move wait on the owner"
metadata:
  node_type: memory
  type: project
  originSessionId: 17b90e8e-8b1a-448e-8ac7-22b057e9a0d7
  modified: 2026-12-18T17:08:46.903Z
---

Scheme 3 = `vsf::eggs::SCHEME_FN_DSA_512_SPIRIX` (vsf 0.11.4), Falcon-512's sizes and verifier, a scheme of its own because one key must never be signed with by both signers.

Built 2026-12-18, at the ferros session's request relaying the owner ("Three sigs on release builds, let's use the new spirix falcon"): fgtw 238aac6 verifies it (`verify_egg`, `sig_len`, `scheme::MASK_SPIRIX`, `KeyBundle::new_within` / `from_bytes_within`).
`KeyBundle::new` / `from_bytes` and `MASK_KNOWN` deliberately still refuse it: those are the chain's doors, and accepting a scheme 3 key there would fold an op old builds refuse.
ferros signs its release in its own tool (forge 2123ba42, tools/flash/src/eggs.rs) and verifies thru fgtw.

NOT built, waiting on the owner's word given to this session:
- A signer in fgtw's `sign` feature. It needs a path dependency on /mnt/Harbor/Code/fn-dsa-spirix, whose own commit says the sampler's distribution and constant time are not shown.
- The fleet's own lattice egg moving to scheme 3 (the owner reportedly said "a new type that we will exclusively be using"): a flag day, every device re-keys its lattice half and declares it.

**How to apply:** if the fgtw signer is asked for, make the same key and eggs ferros does; the derivation strings are in ferros tools/flash/src/eggs.rs (key under `{label}_FN_DSA_512_SPIRIX_v1`, its own domain, never the `{label}_FALCON512_v1` key). Photon's release signature is still Falcon (`RELEASE_MASK` = `MASK_ALL`).
Related: [[project_security_audit]], [[project_identity_anchor_rule]].

**Egg policy by size and importance (owner, 2026-12-22):** "For signatures on kists, pucks, OS updates and other sensitive items, three eggs, for stuff like mahere map cells since we want to keep it lean, we use the two smaller so if/when Ed25519 breaks we still have one covering it, thus letting us migrate."
My reading: the two smaller are Ed25519 and the lattice egg (the hash-based egg is the large one). He did not say in that message whether the lattice egg on devices' own keys moves to scheme 3; that part of the flag-day question is still his.
Also that day: "Units is basically base at this point. we will eventually add more details to that screen."

**DECIDED 2026-12-22 (owner, to this session):** devices' own lattice egg moves to scheme 3 in the one identity release, not later. His words on my advice to wait for the sampler's timing to be shown: "I'd not wait. We can fix timings. We can't fix different signatures." So: fgtw signer for scheme 3, the chain's doors accept it, every device re-keys its lattice half and declares it, at the flag day.
