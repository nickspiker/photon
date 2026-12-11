---
name: project-first-run-steps
description: IDEA 2026-12-08: a fresh identity in Photon gets a few first steps (avatar, preferred name, the privacy promise, permissions); design not started
metadata:
  type: project
---

Owner, 2026-12-08, in passing while the CLI was being cleaned up: "we need some basic steps upon setting up a fresh identity in Photon, adding an avatar, if you want, setting your perferred name, instructing how nobody sees any other information of yours unless your explicitly share it with them, permissions". On permissions: "When requesting screenshare for example (future) they probably want that permission granted. Same with beam/wave/pigeon, etc. They can approve all at once or as it comes in Android. Not sure we want the same for ferros."

So far only an idea: nothing designed, nothing built.
Open questions the owner left: whether ferros gets the same permission step; all-at-once versus as-needed is the user's choice on Android.
My reading, not the owner's: this belongs with [[project_one_identity]] (About/Attached/Discover) and [[project_identity_profile]], and the name and avatar steps are identity-level, so by [[feedback_fgtw_out_of_photon]] their flow and wording would live in fgtw with Photon adding only its own permissions.

**DECIDED 2026-12-11 (owner, on my proposal: "Cool. sounds good."):**
- Permissions are asked AT USE, never as a list at first launch; the one asked up front, with a sentence of why, is notifications (Android forces it at first launch and Photon's service waits on its answer).
- Nothing is a hard gate: Photon runs with everything denied (About, settings, the vault's contents); a denied permission disables only its own feature, whose button says why and offers to ask again.
- Two groups in the wording, without the word "required": what Photon needs to ring you (notifications), and what it asks for when first used (microphone at the first wave, camera at the first beam or avatar photo, files at the first attachment, Bluetooth/nearby at a device add, the battery exemption when it first matters, screen capture at the first screenshare).
- The first-run steps may state that list as a declaration without prompting.
- **No limit on asking again** (owner: "requesting permissions repeatedly, no limit"): each use of a denied feature may ask. Android stops showing its own dialog after two denials, so from then on Photon's ask is its own prompt that opens the system settings page.
- **A setting that turns the asking off** (owner: "an option in to disable permission requests ... so they can manually go in and tell it to stop"): with it off, a denied feature only says it is unavailable and never prompts.
- ferros: a kist's wants are declared in its capsule and answered at stow, changed on the kist's card; whether it gets any step of its own is still open.
Nothing built.
