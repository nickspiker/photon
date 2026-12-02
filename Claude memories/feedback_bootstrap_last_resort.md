---
name: feedback_bootstrap_last_resort
description: "HARD: everything comes from peers (FGTW the network); fgtw.org only when no LAN broadcast is heard AND the WAN reaches nobody, or a brand-new device attests"
metadata:
  node_type: memory
  type: feedback
  originSessionId: 17b90e8e-8b1a-448e-8ac7-22b057e9a0d7
  modified: 2026-11-19T01:21:19.125Z
---

Owner, 2026-11-18, "for likely the fifth time now": "ideally we get EVERYTHING without the bootstrap. If I don't see anyone on the LAN with a broadcast and my WAN is not hitting anything, then we should probably use the bootstrap, otherwise? FGTW baby!!!"
Earlier the same day: "the bootstrap is literally supposed to be a fallback so since I can obviously pull the phonebook from my other devices I shouldn't even need the bootstrap." And 2026-11-10 (the phonebook-web plan): fgtw.org is contacted only to attest a brand-new device, when every peer is offline, or when every peer's address changed and nobody answers.
**Why:** FGTW is the Fractal Gradient Trust Web; the peers are the network, fgtw.org only seeds it. Every design that reaches for fgtw.org first makes Photon depend on one server.
**How to apply:**
- Any new data path (addresses, phonebook, chains, avatars, settings, rosters, history, attachments) asks peers first: own siblings, then friends, then any peer that holds it; fgtw.org is the last rung, taken only on the edge "no LAN broadcast heard and no WAN peer answers", or for a first attest.
- Never propose fgtw.org (or a TCP/HTTP path to it) as the fix for "a device can't find X"; the fix is a peer handing X over. A path to fgtw.org is still worth having as the fallback, but say it is the fallback.
- When reviewing or briefing agents, check this explicitly.
Related: [[project_peers_are_fgtw]], the plan at ~/.claude/plans/purrfect-cooking-moth.md (phonebook web), [[edges-not-timers]].
**Releases too (owner, 2026-11-19):** "I don't want to host this, I want nodes to share the new version among themselves, that's long vision but short vision is use the communications network we built to communicate, not cloudflare, that should literally be a list of IP's and devices, that's why I call it a phonebook." Short term: a device that learns of a signed release tells its fleet and friends over the Photon network; each verifies the release signature itself. Long term: peers hand each other the signed binaries; R2/fgtw.org only as the fallback.

**2026-11-29 BUILT (owner: "half the shit won't work if the bootstrap goes down. Cute. Yes plz, fix away!"):** an audit found ~40 fgtw.org paths; the real dependencies are now peers first: `network_reachable` (fgtw.org OR a peer heard) gates the orb, the update poll and the clock check (09fa4594); the Fleet page reads retired rows from the held chain, never on the UI thread; `SEED_UP` (the /status edge) + `with_seed!`/`OfflineTransport` make every held::fetch/publish fail fast with the seed down; the fleet key syncs, mints, grows and recovers from the held fan-out, siblings asked first and every fan-out pushed to them (15828799, fgtw ac48c946); declare, lock/unlock, the consented remove and the checkpoint land on the held chain and go out as CHAIN_PUSH_OWED (a95c2c11, fgtw f3d84799); the fleet-state pull, our avatar sync, a friend's avatar and the post-move re-announce ask peers first (fd4c464a); the alias device list (`alias_list` frame) and the identity space (`space_push`) travel among siblings, a sole-member fleet mints its person key offline (58e5cf6c, fgtw a8b4ced2). A new device's look-up asks its link before fgtw.org (45cf2f58).
**Still fgtw.org by nature or unfixed (TICKETS "Bootstrap residue"):** the first attest, a handle search, the worker lock, the brand release, the inbox, the doorbell, log submit, Ideas, Octopus; the epoch custody slot, the successor record, `leave_list`'s publish, the always-open relay pipe, fresh TLS per relay send.

**2026-12-02 (Jeff, fresh Windows install stuck at "fgtw.org is not reachable (peers only)"):** the SEED_UP flag was one GET /status at launch re-run only on a network edge, so a first probe that ran before the network was up made every seed op fail for good. Fix in fleet.rs OfflineTransport: while the flag says down, the first seed op inside each 32 s tries fgtw.org for real; success raises the flag and wakes the connectivity check (`wfd::wake_connectivity_check`), failure fails fast for the rest of the window. A first attest is the allowed seed case and must never be held by a stale flag.
