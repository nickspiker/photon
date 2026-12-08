---
name: project_era_ratchet
description: ERA RATCHET (re-key without wiping) stages 1-4 SHIPPED 2026-09-08 — eras first-class, completion supersedes + retires, era tags on the wire, hybrid light ratchet, woven CLUTCH on shrink; NEXT stage 5 consent/banner, stage 6 timers→edges + soak
metadata:
  type: project
---

Nick's mandate 2026-09-08: a re-clutch must never wipe the live chain (Emma: "cannot send — no friendship chain", compose bar gone).
Next era = KDF(old lane_root ‖ old history_key ‖ fresh secret ‖ transcript): continuity from the old root, confidentiality ONLY from the fresh secret.
Decisions: shrink (revoke/release) → a FULL CLUTCH woven with the old roots for every friendship; a from-scratch CLUTCH on an existing conversation → consent (knock) + banner, old chain live until completion; light ratchet KEM = ML-KEM-1024 + X25519 + HQC-256; cadence every 256 peer rows (an edge, not a timer).

**Shipped (2026-09-08):**
1. Era model on FriendshipChains (`era_index`, `era_lineage`, `lane_eras`, `retired`, `pending`); completion calls `supersede_with` (old era RETIRED read-only, dropped after RETIRED_ERA_GRACE_ROWS = 64 current-era frames).
2. Chat-frame `era` tag + pong era row; `era_pull`; src/ui/photon_app/era.rs `friendship_repair` (pure, table-tested) + `repair_dispatch`.
3. src/crypto/era.rs light ratchet (EraSignal Init/Resp/Nudge hidden rows).
4. Woven full CLUTCH (`from_clutch_woven`, era-prior claim in the offer); shrink edges arm `era_weave_due`.

**Rules the field left:**
- Lanes are stamped with the era root's TAG, never its index (a fresh ceremony is index 0 again).
- A round completes ONCE (`Contact::ceremony_completion_hold`); `supersede_with` is a no-op on the same root.
- e6-stamped numerals need the explicit e6 reader — `get_value::<i64>` read 0 and two live eras refused each other forever ([[feedback_vsf_readers_width_agnostic]]).
- Ceremony ownership is claim-first now ([[project_ceremony_claim_first]]).

**NEXT:** stage 5 consent/banner/pinned_genesis, stage 6 timers→edges + soak. Field tells: "ERA: …" lines, "Init sent", "Resp sent", "cut over …", supersede index N+1. Related: [[project_braid_v2]], [[project_clutch_completion_rebroadcast]].

**2026-10-24 STRANDED-ERA DEADLOCK (Emma ↔ Nick, fixed 45bbebfa, Android dev v0.125.2):** an era step agreed with a device that never replicated it (dead Pixel) left Emma on era#1, Nick's desktop+MacBook on era#0. Behind side: StaleEraObserved → PullFleet → FleetAllMissed → LightRatchet Init from era#0. Ahead side dropped it ("peer on our RETIRED era") and Held ("its own repair moves it") → permanent mutual wait, all frames dropped as unknown era. Fix: ahead side treats an Init from its retired era as proof the peer's fleet lost the era → rekey_without_chains once per contact per session (era_reclutched). Nick asked "why old encrypt schemes floating around?" — eras are key GENERATIONS, not schemes; explain it that way.

**2026-12-07 AHEAD-BEYOND-REACH DEADLOCK (owner's desktop ↔ Brittany's phone, fixed 63139efd):** bond at era#1 on the desktop and MacBook, era#2 on her phone with no retired era kept. Desktop: PullFleet → FleetAllMissed → LightRatchet Init on era#1, which she dropped unread ("stale/unknown era"); her side held ("the peer is behind") and her heal only asked her own devices, all away. Every frame both ways dropped over a direct path. Fix: `RepairInput::peer_beyond_reach` (peer Ahead, not our pending era, no Init of ours out) → ConsentFresh for the owner. Verified live: the desktop re-keyed fresh, proof verified, chain woven, ACKs both ways, her phone accepted the conversation era. Still open: the AHEAD side with every sibling away waits for good (`conclude_era_pull` needs one answer), so a pair where the behind side is not on this build stays stuck; and how her phone reached era#2 was never found (her log began at the v162 update).

**2026-12-07 (later) — TWO MORE FAULTS behind the same Brittany stall, both FIXED on the desktop build.**
0. `deliver_own_era_whole` promised "the other party cuts over on our next frame" and nothing wrote that frame: her phone held our conversation era as pending for two hours while its own rows went out on its old era and were dropped here. Now `send_cutover_frame` (bonds.rs) sends one hidden Probe row on the conversation when nothing of ours is in flight, at the delivery and again on an accept that still names another era.
1. A SIBLING's stale advert of a friend's bond era read as "the friend is ahead, beyond reach" and the desktop ran a second full ceremony with her (the MacBook still advertised the old era#1 after the fresh era#0). `RepairInput.friend_witness`: no re-key verdict unless a device of the friend shows the disagreement.
Still open: a group fork heal re-mints the whole group's era on every desktop start while one member's device is behind (50d63ac7 went 13 → 16 in one evening); the MacBook does not take the re-keyed bond from the desktop by chain sync; the desktop hits its 1024 open-file soft limit in the first seconds after every start and loses relay sends.
