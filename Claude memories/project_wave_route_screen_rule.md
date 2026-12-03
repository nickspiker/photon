---
name: project_wave_route_screen_rule
description: DECIDED 2026-12-03 — Android/ferros wave route = wired > Bluetooth > (screen on → loudspeaker, screen off → earpiece), at every start and every screen edge; no proximity override; the pill holds until the next edge; Android BUILT, ferros OPEN
metadata:
  type: project
---

**Rule (Nick 2026-12-03):** wired first, Bluetooth next, else the screen decides: on → loudspeaker, off → earpiece. Re-evaluated at every wave start and at every screen edge mid-wave (ACTION_SCREEN_ON/OFF). No remembered pick across waves (the old "user's pick first" start is gone); the route pill's pick holds only until the next screen edge. A beam has the screen on, so it takes the loudspeaker without a rule of its own (this folds the earlier "beam swaps the last two"). Nick explicitly skipped a proximity (near/far) override for this round.

**Why:** the screen never times out in a wave (FLAG_KEEP_SCREEN_ON), so a dark screen means the power button or the sensor at the ear, both "private"; a lit screen is a phone being looked at, not one at the ear. Jeff's S25 Ultra kept opening waves on last week's loudspeaker pick (2026-12-03 echo round).

**How to apply:** Android BUILT (PhotonConnectionService `routeWaveAudio` + `screenReceiver`, 2026-12-03, unshipped). ferros: the same rule belongs in ferros's Photon audio route (the ferros session; Photon never edits ferros). Known surprise to watch: lowering the phone from the ear lights the screen (the proximity lock releases) and the sound jumps to the loudspeaker; blanking a speaker call with the button moves it to the earpiece. Related: [[project_audio_picker_levels]], [[project_jeff_undelivered_relay_only]].
