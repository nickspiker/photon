---
name: project-woven-vault-migration
description: "Photon's vaults stay mirrored until the owner has tested woven fully on ferros; the passive migration to manifestus's woven profile is sketched, not started"
metadata:
  node_type: memory
  type: project
  originSessionId: 17b90e8e-8b1a-448e-8ac7-22b057e9a0d7
  modified: 2026-12-29T02:21:27.402Z
---

Owner, 2026-12-28: "We'll keep Photon all the mirrored kind until I've tested a full go on ferros." kete must not open or create a woven vault (manifestus `Vault::open_woven`, added c6accea: one copy of the tract with row and column parity) until the owner says so in a Photon session.

**Why:** woven has never held a real vault and its fill rate is unmeasured; the ferros session wants real commit sizes (blocks appended per commit) from a Photon session first.

**How to apply:** when the owner does give the word, the migration is passive and not in place (manifestus refuses a mirrored vault opened as woven): a new woven vault beside the mirrored pair, entries carried with kete's `rehome_into` in the background and resumable, the mirrored vault live until the woven copy is complete and verified, then the switch and a dated pin on the old reader. Needs: its own file name known to Photon's census ([[feedback_census_deletes_parked_files]]), a free-space floor (three copies during the carry), a rule for writes made during the carry, and a run on a copy of the owner's vault first. The vault's profile is said by its own spine entries, so the ordinary open tells which kind it got. Related: [[project_launch_speed]], [[project_vault_roadmap]].
