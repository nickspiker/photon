---
name: project-fleet-vault-service
description: "PINNED for after the flag-day release (owner 2026-12-22): one fleet-vault replication service in fgtw replacing Photon's per-kind sync; message rows stay Photon's"
metadata:
  type: project
---

Owner, 2026-12-22, after asking how conversations and atoms sync next to the big blob: "Cool. Pin it for after the release."

**The plan pinned:** one fleet-vault service in fgtw with two shapes of item.
- Immutable, content-addressed (pigeons, waves, beams, wallpaper, deck item binaries): the service owns the have-set, the single-holder pull, metered deferral and retention; an app only registers a hash and its category.
- Mergeable documents (identity space, fleet settings, roster): the service owns digest-compare, push and merge; the app supplies the merge law.
- Message rows stay Photon's: an ordered log bound to lane and braid crypto; they may ride the service's carrier, the service does not understand them.

**Why:** Photon has about six copies of "advertise, notice a difference, fetch from one holder, verify", each with its own retry, metering and retention, which is how beams went unreplicated and the device-removal have-set was built apart.

**How to apply:** do not start before the flag-day release. It lifts the attachment sweep, the have-set and the settings push out of Photon into fgtw, staged like the alias migration; the bridge in fgtw is its carrier. Related: [[project_fleet_holds_everything]], [[project_fgtw_bridge]], [[feedback_fgtw_out_of_photon]], [[project_carried_small_blob]].
