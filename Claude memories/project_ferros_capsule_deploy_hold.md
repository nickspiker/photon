---
name: project_ferros_capsule_deploy_hold
description: "HOLD (2026-11-26) mostly lifted: the Pro runs ferros d93d7901 (>= 374cb1ba, clear); the 8a is still on 820e9a8c and cannot launch a capsule that wants the mic. Owner 2026-11-28 chose to ship v159 with the capsule anyway (8a to be reflashed)"
metadata:
  node_type: memory
  type: project
  originSessionId: 17b90e8e-8b1a-448e-8ac7-22b057e9a0d7
  modified: 2026-11-27T00:38:24.361Z
---

Photon 35244165 moved to the new slots (MIC_SLOT 10, AUDIO_SLOT 13 -> 14) and ferros 374cb1ba added `--want mic` to tools/photon-capsule.sh.
A ferros kernel from before 91c9386f refuses the whole launch of a capsule that wants a right outside its vocabulary (ferros process.rs, "a right outside the vocabulary"), so a Photon capsule built now does not start on a phone still on the old image.
Deploy order (ferros KISTS.md "Deploy order"): (a) the device's kernel, init, map and audio capsule from >= 374cb1ba, done by the ferros session when a phone is on USB; (b) only then the Photon capsule with the mic want.

**Why:** scripts/release/deploy.sh builds and publishes the ferros kist from ../ferros every time; published before (a), it reaches the phones and Photon on ferros stops launching.
**How to apply:** before any deploy.sh (or ferros kist publish), ask the ferros session whether (a) is on both phones (the 8a and the Pro). If not, tell Nick that the deploy would ship a capsule the phones cannot launch, and hold it or ship without the ferros capsule. Desktop and Android are unaffected. Delete this memory once ferros confirms (a). Related: [[project_ferros_media_latency]], [[feedback_deploy_detached]].
**2026-11-28:** ferros: Pro clear (d93d7901), 8a not (820e9a8c, the owner testing the installer on it from Windows). The owner chose "ship it all" for the v159 deploy. Delete this memory once the 8a is reflashed from >= 374cb1ba.
