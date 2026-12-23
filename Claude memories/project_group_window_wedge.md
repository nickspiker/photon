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

**2026-12-23 (Josh's filed log, device f07d449d on v0.163.50, and the desktop log):** Josh left the group at 19:59:35 UTC (leave ACKed, root zeroized; we minted era 19). The owner re-invited him at 20:00:52; the offer rides the bond and is re-sent every few seconds by the desktop (469e79b8) and a sibling (fe46a74b), and his device drops every one: "frame tagged era 286282345 ... ours e60d3fac, retired none, pending none — dropped (stale/unknown era, not fork evidence)". The pair chat between the two still ACKs both ways. So the bond era split is the whole cause of "waiting, never got the invite"; nothing to do with the lattice move. Still not fixed.
**Where the bond split sticks (read 2026-12-23, not yet convicted):** Josh's device is the HIGHER party and logs "7ff3835f's bond advertises era#286282345, one ours never held — the lower party re-keys it; waiting". We are the lower party, so the re-key is ours (`bonds.rs heal_era_mismatch`), but a device with live siblings only pulls from the fleet and re-keys on `FleetAllMissed` (`era.rs conclude_era_pull`: every live sibling answered a miss). The desktop log since 19:22 UTC shows no heal line for his bond at all; the observation fires on a change only, so the log at a desktop Photon start is what convicts which gate holds it. A fix on OUR side alone may heal it without Josh updating.
