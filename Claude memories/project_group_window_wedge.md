---
name: project_group_window_wedge
description: "2026-12-16 Kaitiakitanga stuck rows — a member left behind on an older group era never ACKs, four such pendings fill the lane's in-flight window and every new row parks; diagnosed, not fixed"
metadata:
  node_type: memory
  type: project
  originSessionId: 17b90e8e-8b1a-448e-8ac7-22b057e9a0d7
  modified: 2026-12-17T04:27:43.416Z
---

Diagnosed 2026-12-16 from the desktop log and Jeff's filed log (group token a89e58ef, our era index 18 tag 6d466b1b).

- Five rows (four about 41 days old, 9979 B and 24486 B batches) retransmit forever to three members: Jon, Josh, Brittany. Jeff and Daniel have ACKed.
- Transfers to Jon and Josh complete at PT, yet no MOLECULE ACK ever comes back; the loop is give-up, then "re-armed 5 given-up pending msg(s) past peer lane tip 0", 7 times in 73 minutes.
- Josh's device advertises the group at era index 17 while we hold 18, and his bond with us is on an era we do not hold ("asking our own devices, not re-keying"). An era delivery rides the bond, so he cannot be caught up; his device holds our frames as catching-up and asks history over and over (37-row page served about 60 times).
- `messaging.rs` refuses any non-control send while `pending_messages.len() >= IN_FLIGHT_WINDOW` (4), counted per lane, not per member: one silent member parks every new row for the whole group. That is the "stuck photons and pigeons".
- No heal fires: `deliver_era_to_straggler` runs only on a FRAME from a retired era, never on an advert; `heal_group_era_fork` returns when we know the tag or are not the lowest standing party; the pair's lane-wedge rotation is off for molecules (`lane_testimony`).

Jon's cause is NOT established (no era mismatch logged for him); Brittany was offline. Their logs are needed.

**Why:** the owner asked why the group has stuck photons and pigeons.
**How to apply:** fixes proposed to the owner, none built: window counted per owed member, era delivery on a behind member's advert, and the bond split with Josh. Related [[project_emma_brittany_group_fork]], [[project_brittany_late_delivery]], [[project_jeff_undelivered_relay_only]].
