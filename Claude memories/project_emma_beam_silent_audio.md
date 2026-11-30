---
name: project_emma_beam_silent_audio
description: "2026-11-30 Emma↔MacBook beam 'reconnecting': Emma's desktop opened NO capture and NO render (cpal default config failed), sent 0 packets; MacBook 0 in; path flapping was the symptom. Four fixes landed, field test pending"
metadata:
  node_type: memory
  type: project
  originSessionId: 17b90e8e-8b1a-448e-8ac7-22b057e9a0d7
  modified: 2026-11-30T18:56:43.554Z
---

**Diagnosis (logs emma1 / nick4, wave 587dfabd, 2026-11-30 15:47):** Emma's engine ended "0 pkts out, 837 in"; her AUDIO lines said "no capture device" AND "no render device" (the cpal default device's `default_input_config()`/`default_output_config()` failed silently with `.ok()?`) while the list held PipeWire + the ALC255 card. The MacBook ended "1173 out, 0 in" and sat in "receive drought" the whole wave: not a path fault. Secondary: both sides aimed media at a candidate (MacBook → Emma's public 97.46.x hairpin, Emma → the sentinel) instead of the address the express signal arrived from; the MacBook's 2 s probe cycle flapped its TX among Emma's v4/v6/public, so Emma's RX saw 20-37% loss and her follow rule flipped TX every turn; Emma still climbed to plaid one clean second after 53/256 lost.

**Landed (one commit, unverified in the field):** audio.rs logs the config error and walks the device list (skipping ALSA's null "Discard all samples") when Auto fails; wave_ui aims first at `wave.express_addr` (the proven path) and leads the drought probe with it; engine follow rule holds the working path until it is quiet FOLLOW_AFTER_QUIET (1024 ms); plaid climb requires the whole 256-window loss ring clean.

**Open:** why Emma's default device failed (PipeWire session state?) is unknown until her next log shows the new "offers no capture configuration: …" line. The MacBook's phonebook still carried a stale cellular public (174.224.x) for itself. Related: [[project_audio_picker_levels]], [[project_wave_beam_transition]].
