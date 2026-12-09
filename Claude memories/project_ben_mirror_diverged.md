---
name: project-ben-mirror-diverged
description: 2026-12-08 Ben's Android (v0.162.0) showed "storage degraded": kete healed a WHOLE-vault mirror divergence at open, twice in 100 s, on the UI thread (15 s and 10 s freezes); cause of the divergence and of the repeat NOT convicted
metadata:
  type: project
---

Ben's log (pulled 2026-12-08, device afaaba7e, Android, v0.162.0 commit 55107d596327; the filed copy is consumed, my pull was target/sl/ben/pull.txt, scratch).

Established from the log:
- The banner is kete `degraded()` = `healed_at_open`: "mirrors diverged at open — replicated 256 spine + 90356 tract blocks" (every spine slot, about 353 MB of 4 KB blocks). No value lost, no persist failure, contacts and conversations loaded, messages flowed after.
- It happened at two opens 100 s apart (03:49:36 and 03:51:19 log time) with IDENTICAL counts, so the first heal did not hold or was undone. Not explained.
- The phone had rebooted abruptly about 20:33 the evening before: the log stops mid-traffic at 20:32:37 and the next start reports the matching uptime. The 03:49 open was the first vault open after it.
- No "mirror degraded — secondary dropped" event in the session before the reboot.
- Both heals ran inside the Launch screen's render on the UI thread: "PERF: render took 15291ms on Launch" and 10545 ms. The app was gone after the first (a new process 90 s later). This breaks [[feedback_render_never_touches_vault]].
- Shadow mirror is on external storage (/storage/emulated/0/Android/data/...), where O_DIRECT is likely refused, so write verification there reads the page cache.

Open: why the whole vault differed; why the heal ran in full twice; which mirror lost (kete does not log the direction).
Next: Ben's log from his NEXT launch (a third full heal means the shadow copy is not keeping writes); kete to log the heal's direction and each side's generation; the device vault's open moved off the Launch render.

LANDED 2026-12-08 (unverified on a device): the device vault's first open runs on a "vault-open" worker from `install_device_secret`, the launch screen and the auto-attest box draw from cached facts (`storage::launch_bound`, `launch_unattended`), and kete logs the heal's direction, each side's generation, size and direct-I/O state.
Correction to the above: 90356 is the count of blocks that DIFFERED, not proven to be the whole vault. The log began mid-session (no start banner before 04:04), so a second copy dropped earlier in that long session would have missed a day of writes with its "mirror degraded" line outside the log.
Latent bug fixed on the way: the Android census did not keep `<ring>.shadow.vsf`, the mirror's name when a phone has no external files dir; there it would delete the second copy after every open. Ben's phone has an external dir, so this is not his case.
Flake seen once: `peer_store::tests::at_the_cap_friends_come_first` failed in one full run and passed in the next; it reads the process clock, which other tests move.
