---
name: project-ferros-rights-asking
description: "How a kist's rights are asked on ferros (built 2026-12-22): asked-at-launch marks in the capsule, claim::ask at a tap, and the rights' bell that decides live grant vs relaunch"
metadata:
  node_type: memory
  type: project
  originSessionId: 17b90e8e-8b1a-448e-8ac7-22b057e9a0d7
  modified: 2027-01-01T20:05:45.789Z
---

ferros docs/KISTS.md "Asking at use (owner, 2026-12-22)" is the current design and is BUILT; the older "Not built: the path that asks at the person's action" paragraph above it is superseded (I read that one on 2027-01-01 and told the owner ferros could not ask, which was wrong).

- A kist runs with zero asked rights; nothing is asked at stow or first start unless a want carries the **asked at launch** mark in the signed capsule (`--asked-at-launch <right>` after its `--want` in ferros tools/photon-capsule.sh).
- Photon's marks for `udp` and `be_you` were added by the ferros session in forge c81fdf74 (2027-01-01). v166's capsule has none, so komodo sat on "waiting for your identity" with both rights unanswered. A kist stowed before a marked capsule keeps no marks until stowed again.
- A running kist asks with `ferros_sys::claim::ask(right)` from a tap of the person's (no tap = refused). std/lumis is the working example.
- **The rights' bell decides what a yes does:** a kist that registered BELL_RIGHTS (21) gets the right filled live and must pick up every right at the ring; a kist that did not (Photon today) is killed and relaunched on a yes, so every right is read fresh at start. One bell word per process: if Photon registers, the word lives in Photon's tree and std/photon's waiter waits on the same word.

**Why:** the ferros session's recommendation, which I agreed with: ship the marks alone first, see the first-start screen on komodo (its first real run on a device), and take the bell later as one change across both trees when mic and camera asks are wired.
**How to apply:** do not wire the bell into ferros_net alone; registering changes the deal for every right at once. Before saying what ferros can or cannot do, read the newest dated section of its doc or ask the ferros session.
Related: [[project_ferros_kist_warrant]], [[project_first_run_steps]].
