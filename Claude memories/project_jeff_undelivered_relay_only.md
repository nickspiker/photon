---
name: project_jeff_undelivered_relay_only
description: "2026-11-30 photon to Jeff undelivered, Jeff relay-only: his phone re-keyed (old device 7e43f101 ghost, pipe closed; e365c7e0 answers its pings via relay), his device never ACKs or applies our rows; desktop looped 107 lane rotations + 5 history re-walks every 2 min. Loops FIXED our side; Jeff's log needed"
metadata:
  node_type: memory
  type: project
  originSessionId: 17b90e8e-8b1a-448e-8ac7-22b057e9a0d7
  modified: 2026-11-30T23:35:28.137Z
---

**Owner report 2026-11-30:** a photon to Jeff sent from the desktop (469e79b8) that morning stays undelivered; Jeff shows reachable thru relay only. The submitted log was not in the mailbox (0 filed); read the desktop's local tmpfs log instead (19:02–23:26 UTC).

**What the log shows:**
- Jeff's contact row still names device 7e43f101 (his key from 2026-10-01). Its relay pipe is closed, pinged every cycle (335×); device e365c7e0 answers every ping and probe for it ("pong answered by e365c7e0 but we pinged 7e43f101", "credited to the answerer"), at CGNAT reflexive 174.217.76.209:64535, and its pongs arrive thru OUR relay pipe. The 2026-11-04 Widevine reinstall trap on Jeff's phone is the likely re-key.
- The photon (tok 3c6c47aa, 106 chars) went 628× direct to that reflexive and 230× via relay ("RELAY: delivered for e365c7e0"); no ACK ever; "GAVE UP (undelivered)" then re-committed every ~2.5 min.
- Jeff's device's sync records show our lane at tip 0 → the wedge heal rotated our lane 107 times in 4.4 h (one per MAX_SEND_ATTEMPTS). No "ERA … advertises" line for this friendship: era tags agree; his device simply never applies or ACKs a row. Best reading: his live device lacks this friendship's chain keys (reinstall; the ceremony owner 7e43f101 is dead), so our frames are unreadable to it. Only Jeff's log can confirm.
- Separate loop: HISTORY digest mismatch with five contacts (ours < theirs) re-kicked a "full resync walk" every 120 s for hours, each walk merging 0 new rows (5452 pages).

**Landed (unverified):** FriendshipChains.rotation_unheard — after a rotation, no further rotation until a row or ACK from the friend arrives, one log line "holding the lane"; Contact.digest_kick_testimony — a resync kick re-arms only when the peer's (count, digest) testimony changes.

**Open:** Jeff's log; whether Jeff's fleet still lists 7e43f101 (ghost member, he should remove it on his Fleet page) and whether e365c7e0 holds the chains (if not, the answer is a re-clutch, [[re-clutch-never-store]]). Our contact's primary device never moves off a ghost while the fold keeps it. Related: [[project_brittany_late_delivery]], [[project_emma_bond_era_split]], [[lane-rotation-wedge-heal]].

**2026-12-02 night — likely root cause found in the desktop log, not Jeff's:** every small frame arriving thru the relay pipe carries `RELAY_ADDR` (0.0.0.0:0) as its source, and all 41 small-frame arms sent their PT packet ACK by UDP to that source: the ACK died with EINVAL (`UDP send to [::ffff:0.0.0.0]:0 failed`, 256 times in five hours) and the relay-only sender's stop-and-wait head never cleared. Jeff is relay-only from here, so our rows reached him but no ACK came back, and his rows to us the same. Fixed 36e418f0 (`packet_ack` → `relay_reply`, the ACK rides the relay back; the sender takes a relayed packet ACK by hash). Also the stuck-tip ladder bypassed the lane hold (139e4cf5). Both unshipped on main; verify with the first photon to Jeff after the next release. Related: [[project_traversal_relay_gap]].

**2026-12-03 — Jeff's S25 Ultra log (e365c7e0, v162) in hand:** (1) echo on his loudspeaker: the sweep measured 0.30 of the chirp left by Samsung's voice processing at 7 percent volume; Photon's vendor-path rule stood the duck + receive loss down anyway; the vendor AGC held his wire at ~2000 so the far voice came back at plan level whenever he was silent (loop gain > 1, growing at any volume, vendor NLP chop on top). FIXED on main (audio.rs set_duck_coupling: a sweep above the duck threshold under vendor processing applies the duck + loss). (2) lock screen black on a ring: `fullScreenIntent=DENIED - shade only` (Android 14+ special access off) — BUILT: the Service remembers the denial, the screen opens ACTION_MANAGE_APP_USE_FULL_SCREEN_INTENT once per run. (3) 4,056 relay POSTs for history asks to his Windows sibling in 28 min (2,167 in one minute), all timing out on cellular — ticket, UNBUILT. (4) both ends' live coupling k sat at the 0.0039 floor all wave (min statistic), so the leak detector never fires — residue.
