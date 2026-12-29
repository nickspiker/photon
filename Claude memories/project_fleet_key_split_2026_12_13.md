---
name: project-fleet-key-split-2026-12-13
description: "2026-12-13/14: the owner identity space was sealed under a fleet key no device held; HEALED on the desktop 12-14 by deriving the person key; likely cause noted 12-21 (not proven); MacBook RustDesk updated 12-22; Pro under ferros still to settle"
metadata:
  type: project
---

State on 2026-12-14 (owner's fleet, petname Nick): the published fan-out is revision 2787, key fingerprint 51796f2f, published by 91869d11 (Android Photon on the Pro's hardware, installed 2026-12-11, since flashed back to ferros). fgtw.org's copy of the identity space is sealed under f1bbedcb (fan-out revision 2779). The person fact in every kept copy opens under no key the device holds.
- Desktop (469e79b8): holds 51796f2f and one prior, dbf58aeb; person key not held. It served revision 2779 / f1bbedcb from Photon's port until its reboot at about 01:00 UTC 2026-12-14 (the Pro's logs), so it held f1bbedcb in that process and does not after the restart.
- MacBook (fe46a74b): "fgtw.org's space opens under no fleet key this device holds", "no person key held" (its log, 2026-12-14). It adopted 2779 on 2026-12-11 21:01 UTC.
- Pro under ferros (baf3dec7): on 51796f2f, keeps no prior keys, no person key in the kernel, so Photon there waits for its identity. It opened the person key (id 22415a56) on every boot up to 2026-12-11 09:41.
- Not yet checked: the Pixel 3a XL (v0.157, last seen attested 2026-12-11 19:02 UTC), the old Pixel 132bdf93 (offline).

NOT convicted: how both the desktop and the MacBook came to lack f1bbedcb as a prior after holding it. on_fanout persists an adopted key thru replace_fleet_key, which keeps the replaced key as a prior, so the simple "RAM only" theory does not hold by reading.

Fixed on the way (photon d1a91313, 2265f4d7, 7f131931): a settle no longer ends at an fgtw.org copy it cannot open when the device holds the person key and the published key; `space_want` is answered; a whole-datagram `space_push` is read; the settle logs each held key's fingerprint.

**How to apply:** never mint a person key to get past this; a new person key changes the alias every contact pins (the rotation path exists for that and is the owner's call). No op on the owner's chain until this is healed. If a device holding f1bbedcb or the 2779 fan-out document turns up, it needs a build at or after d1a91313 to re-seal and push.
Related: [[project_identity_anchor_rule]], [[project_photon_alias_migration]], [[project_fleet_key_redesign]].

**2026-12-14, HEALED ON THE DESKTOP by deriving the person key** (owner's decision, [[project_identity_anchor_rule]], docs/identity-anchor.md): fgtw f47de40 `person::derived`, photon 5caee99a + d2ae5e8d + 111aa6b9, worker fgtw-bootstrap 01a9bf6 (deployed). The desktop logged "ALIAS: settled; alias a465b50a" (was 250b7fa2), replaced fgtw.org's space (now under 51796f2f) and re-signed the alias device list under the derived alias. The lost minted person key is simply no longer needed; nothing was recovered and nothing minted.
Still to do for the Pro under ferros: the kernel derives the person key at unlock (the ferros session), then a Photon capsule from 111aa6b9 or later. The MacBook and the Android installs settle when they run a build with the derivation.
Lesson for me: d2ae5e8d was pushed NOT COMPILING because I chained commit after the check with `;` and did not read its result; use `&&` so a failed check stops the commit.

**2026-12-21, a likely cause, from the rustdesk session (not proven for the 12-13 loss):** `fgtw::client::recover_or_establish_fleet_key` read any fan-out fetch error as "no fan-out" and minted a new fleet key; RustDesk called it on every roster read, so the MacBook on flaky networks minted over the live key repeatedly. Fixed in fgtw b1f7c24 (a failed fetch never mints) and rustdesk e94f81203 (RustDesk only recovers). The MacBook can still mint until its RustDesk is updated.
Desktop state that evening (its log, from the 03:19 UTC 12-22 restart): it synced the moved key and kept the replaced one as a prior, fleet state opens, the alias is still a465b50a (the derived person key does not move with the fleet key), fan-out 2798 grown here with the key unchanged. 5 wraps for 6 members is by design: one member is chain-locked.

**2026-12-22:** the owner rebuilt RustDesk on the MacBook from rustdesk 427666f1b with fgtw 13e9573 (dev-install ran to "running the fresh build"), so the MacBook's RustDesk carries the no-mint fix. Not checked from its log afterwards. The owner: only they run passless RustDesk, so the cause reached no one else.
