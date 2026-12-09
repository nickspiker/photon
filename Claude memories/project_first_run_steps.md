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
