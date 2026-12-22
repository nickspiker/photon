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

**Scope and chain rule DECIDED 2026-12-22 (owner, by choice in this session):** (0) old chain ops KEEP VERIFYING under Falcon; each device declares a Spirix key at first launch of the release, after which its Falcon eggs are refused; a device that never updates stays on Falcon in the record. (1) ALL FOUR key kinds move: device, alias, developer (kist signing), Photon's release key; fgtw ends with no IEEE Falcon signer, only a verifier. The flag-day Photon release itself still carries a Falcon egg so current builds take the update; releases after it are Spirix only.

**Stage 1 BUILT in fgtw 5a85acf (2026-12-22), nothing moves yet:** `scheme::families` / `covers_family` / `MASK_LATTICE`, `MASK_KNOWN` holds scheme 3, fold floor+tally+Add+Declare by family, one lattice key per bundle, Declare Falcon→Spirix allowed and never back; `SigningBundle::on_spirix()` (None for a bundle unsealed from the old form), `lattice_scheme()`, sealed form with scheme byte 3 after the seed; domains `PHOTON_DEVICE_FN_DSA_512_SPIRIX_v1`, `PHOTON_RELEASE_…`, `{name}_FN_DSA_512_SPIRIX_v1` (= ferros tools/flash/src/eggs.rs), nonce `PHOTON_FN_DSA_512_SPIRIX_SIGN_NONCE_v1`. New sibling path dep `../fn-dsa-spirix/fn-dsa` (branch flr-spirix is origin's default) under the `sign` feature; build.sh finds it, deploy.sh's sibling pin list (direct deps only) does NOT.
**Stage 2 BUILT 2026-12-22 (Photon device key, switch OFF):** `fgtw::pq::LATTICE_MOVE` (false) is the one switch for every embedding; `scheme::settled` keeps a Falcon-holding signer from declaring back against a chain that moved. Photon `DeviceSigner::Live(falcon, spirix)` (network/fgtw/fleet.rs): chain ops get the egg of the scheme the chain's mask names, envelopes and bundle follow `lattice_now()` = the chain's word (`LATTICE`, read in the held set's `hold` by `lattice_word`, in memory only) else the switch; `declare_device` declares the Spirix bundle when the switch is on. The fleet chain put carries no envelope (the chain is self-verifying), so the moving Declare always lands; the DEPLOYED worker's fold refuses scheme 3 until its flag-day deploy.
**Known and accepted:** a moved device whose Declare has not reached the seed (seed down) has its enveloped worker calls refused until the chain mirror lands; a peer holding a stale copy of a moved device's chain reads its phonebook records as unverified until the new head reaches it (heads are pushed to siblings and contacts' devices).
**FOUND, owner not yet asked:** `open_frame` checks only the Ed25519 anchor, so the ~700 byte lattice egg on every signed frame (ping 919 B) is carried and never verified: verify it against the sender's declared bundle where the receiver holds one, or drop it from frames.
**OPEN, in order:** (a) how the owner wants the switch thrown (a const flipped in the release commit is what is built). (b) `fgtw::profile::identity_bundle` (`FGTW_IDENTITY`) is a FIFTH key kind with a Falcon half that contacts pin: not in the owner's four, ask. (c) epoch_bundle derives thru SigningBundle::derive: the fan-out header's epoch public bundle changes when it moves, check what a member does with a header made by the other side (fleet key split 2026-12-13 is still open, go carefully). (d) alias keys + bindings re-signed, ferros sealed alias bundles re-derived. (e) developer keys: ferros's pinned kist bundles and every published kist (ferros session's side). (f) release key: RELEASE_MASK, the pinned author bundle, flag-day release with a Falcon egg. (g) worker deploy with the new fold. (h) rustdesk and ferros build machines need the fn-dsa-spirix checkout. (i) remove the Falcon signer after the move with a dated pin.
