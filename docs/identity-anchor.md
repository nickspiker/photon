# Identity anchors, the derived person key, and mints

Status: DESIGN, 2026-12-14. Nothing here is built. Decisions are the owner's, each dated; where a line is a proposal it says so.
Readers: whoever builds this in fgtw, the worker (fgtw-bootstrap), Photon and the ferros identity service. All four must build the same rules, and it lands as one flag day.

## Why

Two things went wrong at once in December 2026.

- The owner's fleet rotated its fleet key and the person key was left sealed under a key no device kept. Photon on ferros, which runs on the alias alone, has had no identity since (`Claude memories/project_fleet_key_split_2026_12_13.md`).
- Sybil resistance rested on plates that nothing required and that ferros did not state at all.

The owner's two priorities, 2026-12-14: "sybill and getting our shit back".

## The rules

### 0. One identity per piece of real hardware

Owner, 2026-12-14: "to mint or hold an identity, it must cost actual dollars, chickens, whatever, some actual cost you have to buy a real piece of hardware and you only get to mint one per that thing. assume also that the user is honest."

- **An anchor** is a device bound to hardware such that reinstalling or resetting the software cannot produce a fresh one.
- **To mint**, the founding device must be an anchor.
- **To hold**, an identity keeps at least one anchor among its members: a removal or departure that would leave none is refused.
- **To join**, any device may, anchor or not.
- **One anchor, one identity**: an anchor that has minted or joined one identity is refused by another (the worker's existing plate gate).
- **Existing identities with no anchor are grandfathered** (owner, 2026-12-14): they keep working and are not minted again.
- **The device's word is taken for now.** No proof of the plate is demanded; a proven plate is a later kind with a higher price, not a gate.

### 1. What anchors, by platform

| Platform | Anchors? | What it states |
|---|---|---|
| ferros | yes | a variant of its own with no plate bytes: its kernel-held key is both plate and papers (owner: "the ferros device would be the only one exempted from plate and papers since it has neither. No public plate and no forgetfulness.") |
| Android | yes | Widevine plate, as today |
| PC with a TPM | yes | TPM endorsement key plate, as today |
| Mac | yes | a plate from the hardware UUID (`IOPlatformUUID`) and the signing certificate; today it states none (owner corrected this 2026-12-14: "macs do have an actual plate") |
| PC without a TPM | no | joins only: `machine-id` and `MachineGuid` reset with a reinstall, and the firmware UUID needs root on Linux |

In Rust the device's anchor is a typed choice, not an optional plate beside a kind number (owner: "the Rust variants, not user settings"): a plated device with its plate and source, a ferros device, or none.
The variant rides Genesis, Add and Declare, as plate and kind do today ("coverage is prolly fine").

### 2. Trust is a price

Owner, 2026-12-14: trust is quantified as the ferros clock quantifies its sources (ferros `docs/TIME.md`, "The costs, reasoned"): "money = human control / time".

- A weight is a price in dollars written as a power of two; the price of a thing is its cheapest route.
- The chain records the **kind**. The **price** is looked up from one table in fgtw, each entry with its reason, corrected when someone brings a figure.
- For Sybil the price that counts is **one more anchor**, which is the retail price of the cheapest device that carries that kind, not the cost of breaking one.
- The root refuses on facts only (no anchor at a mint, an anchor already another identity's, a plate reported lost or locked). Price is shown and used at the point of use: a friend's accept prompt, reputation, anything handing out a scarce resource, a person's own floor for strangers.
- An identity's price: its best anchor once (a person's devices do not add), plus each independent friend who accepted it.

The table itself is not written yet. The time table's figure for one person (2^10) and for taking a person's own device (2^16) carry over.

### 3. The person key is derived

Owner, 2026-12-14: "Yes on the deriving person key form identity."

- The person key becomes a derivation of the identity seed. It cannot be lost, and a device that attests recomputes it. It restores "the identity never dies".
- It is therefore **not a secret**: whoever knows the handle can compute it, and from it every alias's private key. The alias becomes a stable name for the person in one app.
- **Consequence 0:** nothing an alias signs is trusted on the alias's signature alone. The alias's device list must also carry a current fleet member's signature, checked against the chain (the binding already does). Custodians co-sign where no member is left; that part is stubbed for now (owner: "we stub out whatever we need from the custodians part").
- **Consequence 1:** nothing is sealed under an alias-derived key. Real secrets live in device keys and in the fleet key.

Audit of Photon, 2026-12-14, by reading:
- Frames between alias siblings (chain sync, history pages, the address book) already seal under the pair secret their sibling ceremony made. Unaffected.
- **Fleet state to an alias sibling seals under `alias_state_key`**, hashed from the alias (devices.rs, the seal; status.rs, the open). This must move to the pair secret.
- `sibling_root` is mixed into an alias sibling's ceremony and pong seal. Member siblings mix the identity seed there today, which is as derivable, so this is no worse than the member case; the ceremony's own secrets do not depend on it.
- `messenger_root` from the alias is used only on ferros, for addresses in a vault the kernel already seals. Unaffected.
- The contacts backup is keyed by the identity seed and the fleet key together. Unaffected.

### 4. The fleet key carries its past

Proposed 2026-12-14; the owner asked only that a lockout be respected.

Each fan-out carries the fleet key it replaced, sealed under the new one. A device holding the current key can then open anything sealed under an older one, and nothing depends on a device remembering old keys.
It runs one way: a locked-out device never gets the new key, so it reads nothing forward; it keeps only the old key it already had.
With the person key derived this is no longer what protects the alias, but it is what keeps fleet state and the identity space readable across a rotation.

### 5. Mints, and who accepts them

Owner, 2026-12-14: "any key minting, not rotation-update should notify and let them accept/reject", and a friend's accept is the gate.

- **A mint** is a claim to an identity that no live device of that identity signed: founding it, a sole device returning under a new key, a custodian supersession.
- **An update** is silent: a member adding a device, a device re-keyed while a sibling is alive to re-add it, a fleet key rotation.
- Each friend's device checks a mint against what it has pinned and prompts, with the evidence: the same hardware or different, the anchor's kind and price, whether custodians co-signed, whether an old device objects.
- Until a friend accepts, nothing changes for that friend. On accept the friend re-pins, the two re-key, and the friend hands back the shared history.
- **Getting it back** (owner: "all other devices, friends included"): every conversation is held by its other party, so friends are sources for history and the contact list. No friend holds a secret or a copy of the fleet key. Settings, drafts and notes to self are held by nobody else.

### 6. A sole device, stolen

Owner, 2026-12-14, to the combination below: "I'd say we do it that way."

- **Challenge on claim.** A competing mint makes the device still in the chain prove the handle again. Without it its objection lapses and its session ends. An edge, not a timer.
- **Lock on accept.** A mint names the plate it replaces as lost; a friend who accepts stops answering that device, and the worker marks the plate locked.
- **A voucher by default.** The first contact or two vouch for the person unless they say no (the first-run steps). Stubbed with the custodians, and gating nothing: see "Vouches" below.
- **A contested claim says so**: friends see that two devices claim the person.
- What remains: a thief with the only device and the handle, whom only people can tell from the owner.

### 7. A sole device stays with its identity

Owner, 2026-12-22: "a sole device cannot be unbound from an identity. That's a rule."

- A chain never folds to no members, and hardware is freed at fgtw.org only by a surviving member of the fleet that lists it. Both were already so; this names the consequence as intended.
- To hand on an only device, the person first adds another device, then removes this one from it. Until then the hardware is theirs and a new handle cannot be founded on it.
- A sole device lost is the mint claim's case (above), never an unbind.

## Migration

The alias changes once for everyone, since the person key changes. No contact has been told an alias: the rotation has a reader and no sender.

- The worker holds each person's alias device list under the old alias and refuses another. It needs a member-signed way to move to the derived one.
- Photon on ferros keys its vault from the alias: each ferros Photon refills from its person's devices.
- Other ferros kists that were handed an alias: whether any keyed data by it is the ferros session's to say.
- Person facts in every kept identity space are retired; both Photon and the ferros identity service must stop reading them and must never mint one.
- Android's papers (a StrongBox key) are not part of this: Android stays on its present key (owner's focus is ferros and Wāteo).

## Order of work

0. fgtw: the anchor variants, the derived person key, the member co-signature on the alias's device list, the fan-out's carried key, the mint claim and its accept, the price table.
1. The worker: the anchor rules at the root, the alias list's move, the kinds recorded.
2. Photon: fleet state to an alias sibling under the pair secret, the Mac's plate, the prompts (wording in fgtw's text, sixteen languages).
3. The ferros identity service: the same rules, built by the ferros session against step 0.
4. One release if the code allows (owner: "ideally one release"); readers first if it does not.

Nothing is added to the owner's chain before the fleet key split is healed, which the derived person key does.

## Open

- The price table's entries. Not shown anywhere for now (owner, 2026-12-17: "I wouldn't show the price yet. I'll figure out a good spot for those kind of metrics"); the Widevine plate taken at its word is fine.
- The custodian stub's shape follows "Custodians" below: the claim carries the blinded knocks and the custodian approval slots, and nothing fills them yet. It carries no vouch slots ("Vouches").
- Whether a ferros kist other than Photon keyed data by its alias.
- How the worker's alias list moves: one signed record, or a re-put that the derived alias makes valid by construction.


## Settled with the ferros session, 2026-12-14

- No kist but Photon keys stored data by its alias, so the one-time alias change touches Photon alone.
- The derivation takes the identity seed and a context and nothing else, so the ferros kernel can derive the person key itself at unlock; the hand-in from the identity service, and every wait on it, goes.
- The fan-out re-carries the whole past (one key a rotation, each sealed under the new one), not just the key it replaced: one object, no walk back thru older fan-outs, and the worker keeps only the latest as now.

## The ferros anchor (owner, 2026-12-14)

The ferros session pointed out that with no plate bytes the worker could only hold the device's public key, which ferros's destroy renews, so a reset ferros device would be a fresh anchor.
Owner: "However you want to do it and whatever you want to call it. Point is, in ferros since it's not printed where everyone and their dog can read it, we assume it's legitimately private, like the papers but it also does not change, thus needs to be a distinct Rust type."

So the ferros variant carries one value: the public half of a key the kernel derives from the ira (the die's own secret) under a fixed context. It is private in origin as papers are, and unchanging as a plate is; a reset does not move it. Being a key, it can later answer a challenge, which is how the variant becomes proven when PIPE lands.

## Proposed shapes (mine, 2026-12-14; to be agreed with the ferros session before landing)

```rust
/// What binds a device to its hardware, as the device states it.
pub enum Anchor {
    /// Nothing a reinstall cannot renew: a PC with no TPM, or an op from before anchors.
    None,
    /// A public name the hardware carries: Widevine, a TPM's endorsement key, a Mac's hardware UUID.
    Plate { plate: [u8; 32], source: PlateSource },
    /// A ferros device: the public half of the key its kernel derives from the die's secret.
    Ferros { key: [u8; 32] },
}
```

- On the wire the two carrying variants are told apart by their VSF type marker, never by position: a plate stays `hb` with its source beside it, the ferros key is a key type.
- A new op version carries it on Genesis, Add and Declare, and the binding request carries it under both signatures as the plate is today; older builds read such an op as malformed, which is the flag day.
- **Recorded at every modify (owner, 2026-12-23), built as chain op v5.** A remove, a lock, an unlock and a checkpoint carry the plate and its kind too, both optional. There they are the SIGNING device's own, never the device the op names: a device speaks for its own hardware and no other, so a lock cannot pin a plate on the device it locks. The fold keeps the newest statement per device as it does a declare's. The signer gives it thru fgtw `FleetSigner::hardware` (Photon: `our_plate`), and nothing is stated until the move's switch is thrown, since no build from before the flag day parses a v5 op.
- The person key: `blake3::derive_key(<one dated context string>, identity_seed)`, taking nothing else, so the ferros kernel derives it at unlock.

## From the ferros session, 2026-12-14

- The kernel can derive the anchor key on both boards (`ira.rs` `derive(context)`); its context by the kernel's habit: "ferros 2026-12-14 anchor key v0", not final until in code.
- Handing the public half to the identity service is a new kernel op, and signing a challenge with it a second; both small, not built.
- **"Does not change" has one exception.** The ira is an interim today, per board and versioned, and a change to a board's source set re-keys everything derived from it; PIPE will be such a change. So a ferros anchor survives every reset and reinstall but not a change of the ira itself. Without a way for an anchor to name its successor, every ferros device becomes a new anchor the day PIPE lands, and the one-anchor rule refuses its own identity.
- Proposed (the ferros session's, and I agree): an op in which the old anchor key signs the anchor that replaces it, made at the moment the device holds both. It goes in the op set now even if nothing sends it yet. The owner's to confirm.
- **Not built, by the owner's word (2026-12-14):** "Every ferros device? Well, pretty sure they don't exist yet and when they do, they won't already be provisioned... PIPE is a ways out". A PIPE device is new hardware provisioned as itself; today's ferros devices are the owner's development boards. No successor op goes in the op set now. If a board's ira source changes before PIPE, that board is a new anchor and is re-added by its person's other devices.

## Custodians (owner, 2026-12-17 and 2026-12-18)

Talked thru with the owner over two days; each line is his decision unless it says proposal. Nothing here is built.
It replaces "Total-loss recovery" in device-trust-and-recovery.md where the two differ: custodians are still a quorum and never a secret share, but the set is no longer readable from the chain.

### What a person sets

- **How many, and how many must agree.** The default is more than half ("I think more than half works!"): 2 of 3, 3 of 5, 4 of 7. Fewer than three custodians is refused: with two, both are needed and losing either strands the person; with one, that person alone moves the identity.
- **Unlock and approve are two numbers.** Approve is how many must co-sign a claim. Unlock is how many correct handles (and approvals) it takes before the rest of the list is revealed to the claiming device. Unlock defaults to approve and is adjustable; lower is easier to remember and easier to guess.
- Nobody has custodians today, so the defaults bind no one yet.

### Not in the plain

The owner: "I think not in the plain. I'd want to type in each handle exactly and then they'd get a notification."

- The chain holds one fingerprint over the custodian set and nothing else of it. Nothing public can be guessed against.
- Each custodian's device holds a **sealed blob** for the person, and cannot tell whose it is. The owner: a blob "they don't know who it is unless they enumerated other contacts on my custodian list and my handle".
- The blob is filed under opaque **tags**. A tag is a memory-hard derivation over the person's handle, that custodian's handle and the handles of (unlock − 1) other custodians, under a domain of its own. With five custodians and unlock at three, each blob carries six tags; with seven and four, twenty.
- The blob's contents (that custodian's share of the list, and the opening that proves the custodian is under the chain's fingerprint) are sealed under a key from the same derivation, which the custodian's device never has.
- So a curious custodian must guess the person and (unlock − 1) of the other custodians from among people whose handles they know, at about a second a guess, to place one blob.

### Who a device takes a blob from

- A person **opts in** to being a custodian. Only then does their device take custodian blobs.
- **The intake key** (owner, 2026-12-18, to "intake vs ring": "Deal"): the opted-in device makes one key and hands it to each of its friends over their conversation. A blob stamped with it is from one of that person's friends, and says no more than that.
- The proof's kind is a typed field of the blob, so a ring signature can take the intake key's place later with nothing else changed.
- **BLOB STUFFING IS POSSIBLE, and accepted for now.** A friend can pass the intake key to anyone, and the device cannot count blobs per sender because it does not know the sender. Its only defence is a cap on how many blobs it holds in all. What an attacker gains is a custodian's storage filled with junk, and room denied to real blobs once the cap is reached; no identity is exposed or moved by it. Unfriending someone means a new key handed out again.
- **The ring signature, if stuffing turns out to be a nuisance:** a linkable ring signature over throwaway keys each friend registers with the custodian. It cannot be passed on and allows one blob per friend without naming the friend. Its costs: a new primitive on the curve, an enrolment step per friend, a size that grows with the friend count, and no post-quantum half (a forgery there is junk blobs again, not exposure).
- **Delivery.** The owner: "Obviously it would come from one of my devices but once we get the web part of the fgtW working we can bounce it." Until blobs can be bounced, one sent over the person's own conversation with that friend arrives with its source plain; an honest Photon stores it without recording where it came from, and a modified one need not.

### Recovery, the sole device in the ocean

0. On a device bound to nobody (an anchored one: a claim costs real hardware), the person types their handle. The device finds the chain, is not a member, and **knocks on the fleet first** (owner: "Might be good to ping my fleet"). A device with someone at it adds the new one the ordinary way and no custodian hears of it. A device that answers by itself is evidence shown to the custodians, never a veto.
1. The person types the custodian handles they remember. The claim fixes its knocks up front, blinded, and a device gets one claim.
2. Each knock goes to whoever owns that handle. A custodian's device finds the tag among its blobs, learns from the claim whose blob it was, and shows the prompt. Any other device ignores the knock and says nothing; a handle nobody owns goes nowhere.
3. **A typo locks you out and nothing tells you** (owner: "Type-o should lock you out and not tell you"). The claiming device says the same thing whatever happened: the custodians have been asked. Fewer correct handles than the unlock number make no valid tag at all.
4. The custodian sees who claims, that the hardware differs, when the old device was last seen and whether it answered, and what the other custodians have done. Then **a live beam** before the buttons (owner: they "see my face thru Photon and have an approve/reject option"); an avatar proves nothing. The beam rides a session keyed to the claim and reads as an unverified device claiming to be the person.
5. Approve and reject are both signed and both shown to the other custodians. Enough rejects that the approve number can no longer be reached end the claim.
6. **No timer** (owner: "I like your minute correction and the wait for sigs"). The window is however long the custodians take. The old device proving its handle before the last signature contests the claim; after it, the chain has moved.
7. At the unlock number the shares open the list and the custodians not typed are asked too. At the approve number the chain moves, the lost plate is locked, and each friend checks the signers against the chain's fingerprint; the custodians who did not sign are never shown.

### A device that was separated, not dead

- Found before the last signature: proving the handle on it withdraws the claim.
- Found after: it holds a superseded chain and a locked plate. Owner, 2026-12-18: the new chain may unlock that plate and add the device back as an ordinary one, which also returns the settings, drafts and notes to self the loss took.
- What it wrote while apart was signed under the old chain: held on the device and offered again after it rejoins, never delivered as it is.

### Vouches (owner, 2026-12-18)

- **Founding needs no vouch.** Anyone mints an identity freely, whatever the number of members.
- **Nothing depends on reputation yet.** Owner: "When we start dealing with currency, title transfers and other high value transactions then we'll need it. until then, messaging and my map settings don't really depend on reputation or sybill yet."
- When it does, the gate is a threshold per operation and never a gate on existing: an identity under the threshold still messages, and adds people to vouch for it to pass.
- **Two different things.** A custodian's approval is a signature anyone can check, because it moves the chain. A vouch is private to whoever is asking (below), so the two are not one record, and the claim carries custodian slots and no vouch slots.
- **No global reputation number exists.** The unit is one anchored identity, one vote, shown with the voucher's anchor kind and price. One person, one vote cannot be checked: nothing tells a person from an identity.
- **Weight is the viewer's distance to the voucher**, counted as independent paths thru the viewer's own contacts ("3 of your friends vouch for them"), never as a shortest path. One fooled friend buys a farm one path, however many fakes sit behind it.
- **Vouches are presented by their subject, never published**, so no social graph leaves anyone's device.

#### How a vouch stays private (design, not built)

- Every pair of friends derives one stable value from their shared secret for this purpose alone, so it does not move when the conversation ratchets.
- **Vouching:** the voucher's device makes one 32-byte tag per friend it has, a keyed hash of that friendship's value over the subject's identity, and hands the subject the pile padded to a power of two.
- **Presenting:** the subject shows the viewer every tag it holds, from every voucher, shuffled.
- **Checking:** the viewer's device computes the tag each of its own contacts would have made for this subject and counts the matches.
- The viewer learns which of its own friends vouch and a padded total, and no voucher it does not already know. The subject learns a padded friend count per voucher. The voucher learns nothing at check time. fgtw.org never sees a tag.
- No probing: a viewer cannot test a voucher who is not its friend, and a directory of every identity does not help. No forging: the subject cannot make a tag, and a tag made for another subject does not verify. Deniable: a tag proves the voucher's word to that one viewer and to nobody they show it to.
- A friend made after the vouch has no tag until the voucher's device issues the pile again: an edge, not a timer.
- Degree 3 (a friend's friend vouches) means handing the tags to the viewer's friends for a count, which tells each of them the viewer is checking someone. Stop at degree 2 until there is a reason.
- With a small network a padded count still narrows things down, whatever the cryptography does.

### Still to settle

- Settled, owner 2026-12-18: with no custodians at all fgtw.org keeps both chains, shows both and never picks. Each friend decides on their own device.
- Settled, owner 2026-12-18: a friend's accept is not published. It stays on that friend's device.
- Settled, owner 2026-12-18: designation waits for bouncing thru the fgtw web. It is not built over the conversation.
- Changing custodians: a new fingerprint replaces the old in the chain and old blobs stay on the old custodians' devices, where they verify against nothing.

## The mint claim, built in fgtw 2026-12-18 (`fgtw::mint`, 96914a4)

- **A document beside the two chains, never an op in either.** Neither chain's hashes move, and a build that has never heard of a claim folds both as before.
- **What the founder signs:** the handle proof, the older chain's genesis and the head it last saw, the newer chain's genesis, its own device key, the anchor it says is lost (none when the same box returns under a new key), the time, and the blinded custodian knocks. Every egg the newer chain declares for it.
- **`weigh` refuses on facts only:** a chain that does not fold, another handle, other chains than the two named, a signer that is not the newer chain's founder, a founder with no anchor, a founder on a plate the older chain locked, a lost anchor that is the founder's own or that no current device of the older chain holds.
- **What it returns is evidence, never a verdict:** the founder's anchor (its kind is its price), whether that is hardware the older chain already knew, whether the older chain moved after the claim, and how many custodians it knocks at.
- **The objection:** a current, unlocked device of the older chain signs the claim's identity. The device has the person prove the handle first; that step is the embedding's.
- The knocks are a stub: carried under the signature, filled and read by nothing.
- Not built: the worker keeping a claim beside the chain, the friend's prompt and private accept, the lock on accept, the challenge that leads to an objection, taking a found device back.

### The friend's check stays inside Photon (owner, 2026-12-22)

Owner: "Someone contacting me outside Photon after they typed my handle in to do a recovery is very scammey", and "Green check is ferros only. And yes, the only thing a green check promises is that I'm seeing a feed from a real device and not a fake aside from the fact it could be pointed at a screen."

- **The claim's card lives in the conversation with that person**, and carries a wave and a beam to the claiming device. That channel is keyed to the claim's founder key, is no contact and is never in the contact list, so a claimant cannot pose as the person anywhere else in Photon.
- **The green check is ferros only and means one thing:** the feed is live from a real device's own camera and microphone, not a fake fed in. It does not promise the camera is not pointed at a screen; asking something only the person would know is what a live beam is for.
- Until PIPE it is ferros's own statement (the ferros anchor, one level under a TPM), never a proof.
- **What the card says the friend has seen,** strongest first: tapped devices in person; saw them live here, with the green check; saw them here, camera not verified (any other platform, plain text and no mark); has not seen or heard them here.
- **Accept asks "sure?" only when the friend has not seen or heard them here.** It never blocks: the friend may be standing next to them.
- **The card warns once, in fixed words:** anyone asking for an accept by text, email or a call outside Photon is not them.
- **The claimant's screen** says to wave or beam friends from there, and never suggests reaching them another way.
- Custodians get the same check before they approve or reject.
- Owner, 2026-12-22: "Not them" says nothing to the claimant's device, and the claim line on the attest screen is always shown under the join offer, never after a wait.
- **A friend's device learns of a claim from the claimant's device, peer to peer** (owner, 2026-12-22: fgtw.org "possibly ... for a backstop but ideally we do it without since fgtw.org should literally be a phonebook"). The claimant cannot tell its friends, since the contact list went with the lost device, so the friend's device finds it: in its ordinary lookup of that person's devices it meets one outside the chain it pinned, asks that device for its chain, and the answer carries the claim, weighed against the chain the friend already holds. fgtw.org is asked only when no peer path reaches that device.
- That needs a device to hold two chains for one handle (it holds one today) and the chain answer between devices to carry a claim beside the chain.
- An attacker's device may announce under a handle and hand over a claim the same way: it is the claim it could have filed at fgtw.org, it gets the same card with the same evidence, and it still needs real anchored hardware.
- Not built.

### fgtw.org keeping claims (owner, 2026-12-22; worker source fgtw-bootstrap, NOT deployed; fgtw 6836ae2)

- **Approved:** two new prefixes in the bucket, `claim/<handle proof>/<new genesis hash>` for a claim and `claim_obj/<handle proof>/<claim id>/<device>` for each objection to it.
- **Approved:** keeping a claim records the founder's plate as owned by this handle, so one piece of hardware backs one claim across all handles.
- A write comes from the claim's founder alone and is weighed by `fgtw::mint::weigh` against the stored older chain. The older chain at `fleet/v1/…` is never replaced, and no claim leaves for its age.
- **Decided, owner 2026-12-22 ("A"): the newer chain lives at its own address**, `fgtw::mint::address(handle proof, its genesis)`. Every slot keyed by an identity (fan-out, fleet state, the space, bells, phonebook rows, bind requests) is gated on the chain stored at the key it is asked for, so at that address they all work for the newer chain unchanged. The person on a claim is a full citizen from the first minute.
- The device and plate owner indices stay keyed to the handle: both chains are one identity's, so one piece of hardware backs one identity whichever chain lists it. A claim that says "same hardware" therefore cannot take a plate away from the older chain.
- The claim carries the newer chain as its founder held it, so a friend weighs it with the older chain they pinned and nothing else. Later ops go to the address by the ordinary chain write, which finds the kept claim and stores there.
- Requests: `mint_claim`, `mint_claims_get`, `mint_claim_get`, `mint_objection`, `mint_objections_get`, `mint_objection_get`, `mint_withdrawal`. A founder may take its claim back; that removes the claim, its objections and the chain at the address, and frees what only the newer chain listed.
- **No client says where its chain lives.** A signed request names its identity by the handle proof, as every signed document does (phonebook records, bind requests and fan-out sealing all carry the name under a signature, so the name cannot become an address on the client). The worker finds the chain that lists the signing device, the handle's own first and then each kept claim's, and keys every slot by where that chain is stored. Lock, unlock, release and the announce-time lock check compare owners by the handle as before, so they work for either chain.
- **A read that is not signed** (a chain, a fan-out, fleet state, the space, a succession record, and a joiner's bind request) may carry `gen`, the genesis it wants. A friend who accepted a claim sends the genesis they pinned; with none, the handle's own chain answers as it always has.
- Not done in the worker: no inbox event on a kept claim (no client reads the inbox yet, so an older device learns by asking for its own handle's claims), and the inbox stays the older chain's; the phonebook's count and pointer rows are keyed by the name inside each signed record, so the two chains of one handle share those rows and a reader's own chain check is what tells them apart; a handle purge removes its claims but not the slots at their addresses; a claimed chain adds one to the public identity count.
- Not done in the clients: nothing sends or reads a claim yet, no read sends `gen`, and a device holds one chain a handle, so a chain swapped device to device for a handle with a claim is told apart only by the genesis pin.

## Built, 2026-12-15

- **The anchor type and the two new kinds** (fgtw d046cf8): `fleet::Anchor` (`None`, `Plate { plate, source }`, `Ferros { key }`) read from a chain's plate and kind by `Anchor::of`; `plate::MAC` = 6 and `plate::FERROS` = 7; `plate::anchors(kind)`; `MembershipBlob::anchor_of`, `holds_anchor`, `holds_anchor_without`. A ferros anchor rides ops and binding requests as `ke`, a plate as `hb`; a marker that disagrees with its kind is malformed.
- **How a device states one**, unchanged builders: `genesis_v2_plated(.., Some(bytes), kind)`, `bind_request_plated(.., Some(bytes), kind)`, `declare_plated(.., Some(bytes), kind)`; for ferros the bytes are the anchor key and the kind `plate::FERROS`.
- **The Mac's plate** (tohu 045e3d5, photon 922c5036): a derivation of the hardware UUID, stated as `plate::MAC`. Cross-compiled only.
- **The worker** (fgtw-bootstrap bb91056, deployed) carries a ferros anchor in binding requests and knows both kinds. Its one-anchor-one-identity gate already holds the 32 bytes whichever they are.
- **NOT switched on:** the root's refusal of a mint with no anchor and of a removal that leaves none. They go in with the release, when every platform can state its anchor; landing them on the worker's main earlier would ship them with whoever next deploys it.
- Earlier the same week: the derived person key, the member's word on the alias's device list, fleet state under the pair secret (above).

The fan-out carries its past (2026-12-15, fgtw `fanout::PastKey`): every fleet key a rotation replaced rides the fan-out as a trailer after the wraps, each sealed under the current key and named by its fingerprint.
A mint opens the fan-out before it with the key it replaces and seals that past, the replaced key and every older key the minter holds under the new key; a grow keeps the past and adds what the grower holds.
The version did not move: a build from before reads the wraps and stops, so there is no flag day, and a grow by such a build drops the trailer until a current build publishes again.
Photon takes the carried keys into its kept priors at every settle and space merge, and no longer lets the kept keys go once fgtw.org's copy is under the current key.
The ferros identity service re-serialises the fan-out it holds without the trailer and mints with no key named, so it drops the past until it holds the raw blob and calls the `_known` forms.

Gone, 2026-12-17: fgtw's `person::mint` and `person::settle` (the minted person key's only maker), once the ferros session confirmed it has no caller either. What is left of the fact is its shape, for the dated version 0 space conversion, and a seal and open that exist for that conversion's tests alone.

Still to build: the mint claim, the accept prompt and the challenge on a competing claim; the price table; the root's two refusals at the release.
