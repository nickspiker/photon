---
name: project-launch-speed
description: "Desktop launch 5.8 s to under 1 s (2026-12-27); what the vault's index walk costs, the warm read path, and the UI-thread vault calls that still stall a cold launch"
metadata:
  node_type: memory
  type: project
  originSessionId: 17b90e8e-8b1a-448e-8ac7-22b057e9a0d7
  modified: 2026-12-27T23:27:16.201Z
---

Owner, 2026-12-27: with the handle in memory a launch should be "imperceptibly instant": settings and contacts (KB) read, window drawn, then avatars, then the rest; "names and avatars in under a second".

Measured on the desktop (2 GiB vault, SATA SSD, btrfs): 5.8 s before, 0.96 s process start to the first frame with names and avatars, rows of 47 conversations in by 1.7 s, on a launch whose index is in the host's page cache.

**Facts that cost hours to find:**
- No vault write lands until the open's index walk ends (11.8k blocks, about 7,400 separate runs across the file, 4.3 s under O_DIRECT; reads in flight together gain nothing on this stack).
- The page cache holds the index only until something evicts it: a cargo build does, a reboot does. A plain reload keeps it.
- The UI thread still calls the vault in many places (`save_contact` in advance_protocol, `load_alias_list`, `core_edges`, `ckpt_tick`, the avatar probe, `refresh_reboot_capsule` reads). Each waits behind the turn in flight, and a write waits for the whole walk. On a cold launch that is seconds of a still window. This is [[feedback_render_never_touches_vault]] unmet, and [[project_core_view_split]] is its real fix.
- A dev build is stripped: to see who waits, set `strip = "none"` in `[profile.dev]` for one build and log `Backtrace::force_capture()` from kete's `post` / `post_write` when the thread is `main`. Put it back.
- `PERF: a tick took N ms (UI thread)` names the sections of any tick over 256 ms.

**Front page (2026-12-27, owner: "Yup, rewrite upon change!"):** `storage/front.rs` + `photon_app/front.rs`. Two vault values, `front` (window pos/size/zoom + the list's rows as drawn) and `faces` (listed avatars with pins), copies rewritten by `front_keep` on the tick whenever they would draw differently, read in one batch on the vault worker before the contacts. Measured on the desktop: page + 6 faces decoded in 45-63 ms, list and faces drawn 0.75 s after process start (the load lands at ~0.9 s behind it); the first render itself is ~250 ms and the vault open ~165 ms, which is now most of what is left. Display only (no taps) until the load lands. Not on it: invitations, a group's own picture, our own avatar. Desktop ahead-worker path only (not Android, ferros, macOS). The owner's wider point was Photon's storage layout: few grouped reads at launch, not hundreds; row pages (packing message rows) and splitting launch fields out of the contact `state` value are the next pieces, not started.

**Puts before the walk (2026-12-28, owner chose the ferros session's "third way"):** manifestus 88dcdc5 + 4d94639 (`Vault::puts_early`, the head's entry records its held runs) and kete: a batch of puts alone lands before the open's walk, a removal still finishes it, reclaim waits for it. Works from the second launch of a vault (the first commit by the new engine writes the field). Measured on the desktop with the vault's pages dropped: first launch walked first, first commit 4.6 s after the open; second launch 7 commits landed before the walk ended at 6.4 s (a removal forced its last 2 s), longest UI tick 737 ms against 1542 ms. A reflink snapshot of both vault folders from before the first run is at ~/photon-vault-before-88dcdc5 (the owner's to delete). The warm walk was removed from kete the same day (owner, relayed by the ferros session: "I'd nix the warm walk"): every host walk reads the media again, about 4 s in the background; a relaunch after that measured Ready in 563 ms, longest UI tick 471 ms, the walk ended 4.2 s after the open behind a write that needed it. Notes above that speak of the warm walk are history.

**Open:** the cold launch (first after boot) needs either the index kept together on disk or the allocation state saved at commit, both manifestus design; ferros launch unmeasured; macOS has no `launch_ahead` path.

**How to apply:** before touching launch order, pull `target/sl/local.log` and read the `PERF:` and `kete: vault walk finished` lines of the last launch; compare a reload with no build (warm) against one after a build (cold).

**Launch order doctrine (owner, 2026-08-16, folded from the shipped window-geometry memory):** binary hash self-check → vault → window specifics + contacts → render → avatars and heavy work. Window placement goes thru fluor `apply_window_rect` only and is consumed before the first render; the settled gesture (`on_window_rect_changed`) is the save edge.
