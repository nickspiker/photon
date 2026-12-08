---
name: project_handle_rename
description: "Handle rename (rotation) is in the TOKEN spec and WILL be needed (marriage, a regretted handle); 2026-11-03 scoped: a rename = succession + slot move, four seams, no fundamental blocker; two constraints to respect before any successor record exists in the wild"
metadata:
  node_type: memory
  type: project
  originSessionId: 17b90e8e-8b1a-448e-8ac7-22b057e9a0d7
  modified: 2026-11-03T15:00:30.367Z
---

Nick 2026-11-03: the handle is the key material (passless: identity_seed = BLAKE3(handle), handle_proof = spaghettify) but "we can also rotate it, which we'll need to allow, it's in the spec… when someone gets married or has ilike2humpalot". He only wanted to be sure the current phonebook/wire/identity formats did not make it impossible. They do not.

A rename is a signed hand-off from one identity to its successor, never a label change (passless forbids a stable identity under a mutable label). Friends never see the handle after the add (they hold handle_proof, the pinned identity key, the genesis hash, a petname), so "nobody notices" is achievable if the plumbing follows. Four seams:
1. SuccessorRecord (docs/identity-succession.md; emit side unwired, [[succession-emit-side-unwired]]) must carry the NEW handle_proof (a slot move), signed by an old-chain device; the receive path (spawn_successor_check) re-pins the genesis today and would also re-key the contact row and keep friendship/bond/history.
2. Seed indexes device→owner and plate→owner point at the old handle_proof → the new genesis would be refused `device_owned`/`plate_owned`; the worker must MIGRATE ownership on a verified successor record (never release-then-reclaim: a window for anyone holding the handle string).
3. The new slot needs a chain holding every device: a new fgtw op kind whose genesis inherits the old fold under the successor record (one op, no re-pairing).
4. The vault: identity-scope value keys and vault_key("…", &vault_seed) addresses and blob names derive from the seed → a re-home like the Android root conversion, keyed on the seed, blobs renamed.
Also: device_binding rebinds; phonebook records republish under the new proof; the new handle must be unclaimed (first-come genesis). Ships before anyone renames (an older build would see the friend vanish and a stranger appear).

CONSTRAINTS TO RESPECT NOW (cheap while no SuccessorRecord exists in the wild): (a) give SuccessorRecord a new-handle_proof field BEFORE the emit side ships (a later format change is a flag day); (b) prefer friends' rows keyed on a rename-stable identity (pinned identity key or genesis hash) with handle_proof as a field, so the rename is a field update, not a row move. This shape also answers audit CSTV-02 (seed = public function of the handle): the old handle's holder cannot impersonate the successor without an old-chain device key.

Estimate: fgtw op + record ~1 day, worker migration ~½ day, vault re-home ~1 day, friends' receive re-key ~1 day.

Related: [[project_security_audit]], [[project_android_widevine_plate]] (the root conversion is the re-home pattern), [[project_total_loss_recovery]], [[project_identity_never_dies]].

**Owner 2026-12-07: a renamed handle is TOMBSTONED and then claimable by someone else.** (I had proposed "the old handle is never freed"; the owner decided the opposite.) The reason given for renames: a handle picked at twelve is not one to hand out on a form as an adult.
This does not contradict [[never-expire-people]]: the person moved to the successor by their own signed act, nothing aged out.
Open design points this adds, none settled: (a) the tombstone is a signed record at the old slot naming the successor, and the migration still happens first (never release-then-reclaim); (b) a later claimant derives the SAME identity_seed from the same handle string, so everything the old owner had under that seed alone must already be re-homed or unreachable to them (check against the vault domain separation and the seed stretch before building); (c) a friend's device that never saw the successor record must read the new claimant as a stranger with another genesis, never as the old friend (the genesis pin); (d) whether a tombstone has a waiting period before the handle can be claimed is the owner's call and, if there is one, it is the owner choosing a timer.

**Owner's structural proposal, 2026-12-07 (tentative, "could be wrong"): the handle is only a KEY IN A LOOKUP TABLE that returns the identity pubkey; the identity pubkey never changes, ever, and is invisible to users (debug only); handles are then properly deduplicated by the table.**
Claude's read, not the owner's words: this replaces the November framing above ("a rename is a hand-off to a successor identity") with "a rename moves one table entry", and it removes the same-string-same-seed problem of a re-claimed handle, since the seed would no longer be a function of the handle text.
What it changes in code as of this date: `derive_identity_seed(handle)` (storage/contacts.rs) and friendship, bond and ceremony ids derived from participant handle hashes (types/friendship.rs) would all key on the identity key instead. Open: where a new identity's key comes from at first attest, who orders two claims of one handle (fgtw.org's first-come genesis today), and how a first device with no sibling proves it owns the entry.

**Owner's rename-auth design, 2026-12-07: a commitment published at genesis, opened to rename ("bitcoin style").** `C = spaghettify(SER("rename-handle-v0", nonce, key_material))`, nonce ≥256-bit from a real CSPRNG, held secret with the identity and never disclosed until a rename; the reveal must be ordered by the same consensus that orders claims; the owner also wants the identity itself and the time of mint inside the commitment.
Claude's review points, offered to the owner and not yet accepted: (a) make key_material a one-time hash-based signature key (Lamport/WOTS) so the opening SIGNS the rename (new handle + next commitment) and a watcher cannot front-run or redirect it; (b) every rename publishes the next commitment or only one rename is ever possible; (c) the identity pubkey inside the preimage stops a copied C being opened for someone else's identity; (d) C sits beside the handle proof, never inside it, or the proof cannot be computed from the typed handle; (e) SER is a VSF section, not hand concatenation; (f) a lost nonce means no rename, nothing worse.

**Owner 2026-12-07: renames are TIME LIMITED, because each one has a hard network cost** (the memory-hard verification). The owner chose this timer knowingly; it is an exception to [[edges-not-timers]] that the owner made, not one to generalize. Interval not chosen. Claude's suggestions, not accepted: measure it between the identity's own ordered records in Eagle time (never a node's wall clock), a `1 << N` seconds knob, and one interval serving both the rename limit and the hold before a tombstoned handle is claimable.

**Owner 2026-12-07, DECIDED: one interval for both, "a year-ish, a power of two in Eagle time, less than a year".** From the mint, a rename is allowed after the interval; after a rename, the old handle stays tombstoned for the same interval before anyone may claim it.
THE INTERVAL IS `1 << 55` EAGLE OSCILLATIONS: 25,365,107 s, about 293.6 days, 0.80 of a year (the next, `1 << 56`, is about 587 days). Eagle time counts oscillations, 1,420,407,826 a second (vsf `OSCILLATIONS_PER_SECOND`), so a power of two in Eagle time is a power of two of OSCILLATIONS; Claude first did the sum in seconds (`1 << 24` s, 194 days) and the owner sent it back to look the unit up.
Also the owner: ihi/SPAGHETTIFY.md needs work for this use, because a commitment makes it a PREIMAGE target (the three-hash XOR finalizer is where an attack would aim), where the handle proof's input is public.

**Owner 2026-12-07, HARD: the committed opening is a FIXED SIZE, "big-ish", and never changes.** (It is also what removes the long-message XOR-combiner attacks, ihi SPAGHETTIFY.md §5.4.) Size not chosen; Claude suggested `1 << 8` bytes with the space past the typed fields filled by more nonce, never zero padding, and noted that VSF's smallest-width numbers must not be allowed to vary the length.
