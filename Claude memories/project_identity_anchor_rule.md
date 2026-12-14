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

**Owner's priorities and further direction, 2026-12-14 (design talk after the fleet key split, [[project_fleet_key_split_2026_12_13]]):**
- "I care about two things at the most, sybill and getting our shit back. if my buddy has it, likely I'll get my shit back. The chances of me having a single device and my buddy having a single device and us both losing it is slim."
- "I also agree with any key minting, not rotation-update should notify and let them accept/reject."
- "ideally we focus on the ferros/wateo use case."
- On deriving the person key from the identity so it cannot be lost: "Hmm, I guess that makes sense", then asked about a custodian signature beside the member's and how a secret is then stored. NOT a firm decision yet; I proposed: the person key derived (a name, no secrecy claimed), authority from a member's or the custodian quorum's signature, real secrets only in device keys and the fleet key, and a key chain in the fan-out (the old fleet key sealed under the new one, one direction, so a locked-out device gains nothing; he asked that lockout be respected).
- Sole-device reset (papers destroyed, plate survives): he does not care much which rule; I proposed plate + handle re-admission shown to contacts, custodian-gated once custodians exist.
Open questions I put to him the same day are in the conversation, not here; record his answers when they come.
- Question 1 (what the buddy holds) answered by the owner 2026-12-14, correcting my "your other devices push the history": "*all other devices, friends included. not just 'Your other devices'." My reading: every conversation is held by its other party, so friends are first-class sources for getting it back; no buddy holds a secret or a copy of the fleet key. What no friend holds: settings, drafts and notes to self.
- Question 2 answered 2026-12-14: each friend's accept IS the gate for a mint ("Accept, yes. Not sure how that might work tho. Also, we need to analyze the risk cases for each combination."). I gave a mechanics sketch and a risk table in the conversation; the points it left for him: whether a live device of the identity may veto a mint (and how that is not handed to a thief holding the sole device), and how little a Widevine plate is worth against Sybil before attestation.
- Sole device stolen (the hard case), DECIDED 2026-12-14 ("I think so. I'd say we do it that way and we stub out whatever we need from the custodians part. We're close to rolling out custodians but not until we get our key shit straight."): (0) a competing mint challenges the device still in the chain to prove the handle again; without it the objection lapses and its session ends, an edge and not a timer; (1) accepting a mint also locks the plate it names as lost; (2) the first contact or two vouch by default unless the person says no (first-run steps, [[project_first_run_steps]]); (3) a contested claim shows friends "two devices claim to be this person". The custodian part is stubbed for now; keys come first.
- TRUST IS A PRICE, owner 2026-12-14: "Did you look at what we decided upon how to decide what time it is in ferros? it's in terms of fiat currency. i.e. money = human control / time in its basic sense." The method is ferros docs/TIME.md "The costs, reasoned" (2026-12-12): a weight is a price in dollars written as a power of two, the price of a source is its cheapest route (an outsider's capital; the one human who controls it; time held near the device), prices of independent sources add, one share a set of humans, devices of one person do not add, a person is 2^10. Identity trust levels (anchors, a friend's accept, a mint's acceptance) are to be priced the same way, not ranked 0 to 4. I had proposed "doublings of attacker time" before reading it; superseded.
- THE RULE FOR NOW, owner 2026-12-14: "to mint or hold an identity, it must cost actual dollars, chickens, whatever, some actual cost you have to buy a real piece of hardware and you only get to mint one per that thing. assume also that the user is honest." So: one identity per piece of real hardware, the device's stated plate taken at its word for now (no proof demanded until plates can prove themselves); the kind is recorded in the chain, the price looked up from a table in fgtw and used at the point of use; the root refuses only a mint with no anchor, a plate already another identity's, and a plate reported lost or locked (my division, which he had not objected to when he gave this rule).
