---
name: ferros-kist-warrant
description: every Photon ferros capsule published needs a ferros-key warrant before a production device installs it; the ferros session issues it
metadata:
  type: project
---

A production ferros build refuses a native kist unless the ferros key warranted that exact capsule (ferros docs/KISTS.md "Native kists warranted by the ferros key").
Photon's deploy.sh signs with the release key, uploads the capsule and its entry and lists it, and makes no warrant, so a fresh release does not install until one is published at `kists.fgtw.org/capsules/<blake3>.warrant.vsf`.

Found 2026-12-09 on v163 (capsule 3a77bcf8…): the owner reported "The new Photon kist won't load"; the ferros release session signed the warrant on the owner's word and asked to be sent the hash at each publish.

**Why:** a new build is a new BLAKE3, and the ferros key is signed with only on the owner's word in the ferros session, never from Photon.

**How to apply:** after a deploy that publishes the ferros capsule, send the capsule's BLAKE3 (the deploy log's `ferros capsule:` line) to the ferros session and tell the owner the kist waits on its warrant; check with a GET of the warrant URL (200, about 258 bytes).
Never run `kistcat warrant` from here.
Whether deploy.sh should ask for the warrant itself is the owner's call, undecided.
Related: [[project_ferros_capsule_deploy_hold]], [[project_deploy_ferros_dir_stale]].

**v165 on (2026-12-23):** the release key signs on Spirix from fgtw 3b0930e, so the capsule must be built with ferros at 84a13b20 or later (check `git -C ../ferros log` before a deploy), and a ferros device on an older stower refuses it.
komodo has the new stower; the owner's Pro does not until it is next on the bench (ferros session's report, not verified by me).
v164's capsule (ddf2a733…) was warranted on the owner's word in the ferros session and stowed on komodo (ferros session's report, 2026-12-24; not opened or seen talking to a peer).
