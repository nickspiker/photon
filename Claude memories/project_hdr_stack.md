---
name: project_hdr_stack
description: HDR stack — OWNED by the photon session since 2026-10-20 (handover from the vsf session); g2t buffer + final table landed, platform HDR surfaces open
metadata:
  type: project
---

State at handover (2026-10-20, all pushed):
- fluor 5487994: framebuffer = VSF RGB g2t 8-bit, darkness-inverted, Rec.2020 primaries (VSF RGB on macOS's ICC-tagged surface). White = code 194 (VSF truncation rule), 255 = 9.7× white.
- fluor::theme::vsf() const, integer Q16: authored g2t → working primaries → g2t buffer code, light above white kept.
- finalize = darkness flip + display map in ONE table per channel (theme::DARK_TO_SDR / to_sdr_visible; every finalize kernel, overlay pass, FPS strip). Today SDR: g2t → γ2 display code, above white clipped.
- γ2 sources enter via GAMMA2_TO_G2T / from_gamma2 / darkness_from_gamma2 (emoji, icon, photon 789dc60d: avatars, previews, viewer, beam video, wave field, vsf_rgb_to_stored, ANSI, orb ring, tints). photon theme.rs palette re-authored g2t in 3fafc971.
- Blending unchanged, on codes (Nick's choice). Matrices colorimetric (vsf 02076e6), greys stay Illuminant E.

Nick's constraints: keep the 8-bit g2t buffer, blending as-is, a final table; any matrix integer multiply-and-shift unless floats are proven necessary AND faster.

Open, in order:
1. ANDROID (Nick's Pixel 8 Pro first): RGBA_F16 extended-range linear surface (1.0 = SDR white) + ASurfaceTransaction_setExtendedRangeBrightness; probably an ASurfaceControl child + CPU-lockable AHardwareBuffer (check AHardwareBuffer_isSupported; ANativeWindow_lock lists 8-bit only). Window COLOR_MODE_HDR + desiredHdrHeadroom ≈ 1.5. Headroom: Display.getHdrSdrRatio + listener (API 34, verify). Final table → g2t → half-float linear via vsf::colour::display::display_light(l, headroom, content_peak); rebuilt on headroom change. Open tests: CPU F16 writes on this phone; does extended range take BT.2020 primaries (else scRGB → integer 3×3 per damaged pixel). Never PQ for UI (absolute nits, ignores the slider). PhotonActivity.kt:506 says DISPLAY_P3 while the surface tag is BT.2020 γ2.2.
2. DARKNESS-0 AUDIT — DONE 2026-10-20 (fluor 1bed892, photon e3d679a8): fluor::theme::WHITE + white_at(α); hint, slider, orb glow, blinkey floor, photon watermarks + logo glow. Rule: white light = WHITE, never darkness 0.
3. macOS: CAMetalLayer wantsExtendedDynamicRangeContent + Rgba16Float wgpu surface (renderer_wgpu.rs is Bgra8Unorm) + NSScreen maximumExtendedDynamicRangeColorComponentValue.
4. Windows: UpdateLayeredWindow is 8-bit; HDR needs a DXGI FP16 scRGB swapchain presenter.
5. Linux: Wayland color-management where supported; X11 stays SDR.
6. fluor::theme::set_display_color_space (JNI) is set but read by nothing.

Refs: vsf idt/output.md "Peak brightness depends on how much is lit", colour.md "Display Mapping"; vsf colour::display (display_light, display_lut_u8, g2t_peak, abl_*), colour::transfer (pq_light, hlg_light). The vsf session answers colour-side questions.

**Why:** Nick 2026-10-20: UI colours are VSF RGB g2t, the start of an HDR stack; he then handed the whole stack to the photon session.
**How to apply:** fluor is a photon dep (in scope). Device tests need Nick's phone; Android builds via scripts/android/dev-adb.sh. See [[project_colour_pipeline]], [[feedback_direct_pixel_no_floaters]].

REQUESTED HEADROOM (Nick 2026-10-20: "make sure we get our requested headroom right. I forget where 255 lands"): g2t code → light: 194 = 1×, 215 = 1.5×, 227 = 2×, 246 = 4×, 255 = 9.72× (bucket bottoms, fluor G2T_LIGHT_Q16). The request must follow the brightest light the frame USES, capped at the display's offer — never a fixed constant, never 9.7× just because the buffer can encode it.

FIELD FACTS, Pixel 8 Pro (husky, Android 16 / SDK 36), probed 2026-10-20:
- OPEN TEST 1 ANSWERED YES: AHardwareBuffer R16G16B16A16_FLOAT 1080×2400 with CPU_WRITE_OFTEN + COMPOSER_OVERLAY (+GPU_SAMPLED) — isSupported 1, allocate 0, lock 0, CPU write ok, stride 1088. (Same for 1010102 and 8888.) Probe: a tiny NDK C program run over adb (NDK 25 tops at android33-clang), not in the repo.
- Display: hdrCapabilities types [2,3,4] (HDR10, HLG, HDR10+), maxLuminance 1000, maxAverageLuminance 120, minLuminance 0.0005; supportedColorModes [0,7,9]; hdrSdrRatio 1.0 while nothing HDR is shown.
- OPEN TEST 2 ANSWERED YES (dev probe fluor host/android/hdr_probe.rs, ASurfaceControl_createFromWindow children of the SurfaceView): SurfaceFlinger keeps dataspace 0x18460000 (BT2020|LINEAR|EXTENDED) and V0_SCRGB_LINEAR, currentHdrSdrRatio=2 desiredHdrSdrRatio=2. Both probes composite CLIENT (GPU) — a full-screen F16 surface may cost GPU composition every frame; recheck at full size.
- NO BOOST until the user setting allows it: secure `hdr_brightness_enabled=0` (Settings > Display > HDR brightness) ⇒ display mHdrBoostDisabled=true, hdrSdrRatio pinned 1.0, even with mMaxDesiredHdrRatio=2.0 received and a 256×256 HDR layer seen (16 px was seen too). Battery saver also disables it (allowInLowPowerMode false). Headroom = panel peak ÷ current SDR white: at the adaptive cap (brightness 0.377 ≈ 605 nits at ≤1000 lux) little room; at 40 % slider SDR white was 50 nits. Photon must degrade to headroom 1 cleanly whenever the boost is off.
- Window: COLOR_MODE_HDR + Window.setDesiredHdrHeadroom (API 35) set in the probe build (PhotonActivity.kt, uncommitted experiment).
- BOOST CONFIRMED 2026-10-20 (HDR brightness on, slider 40 %, SDR white 50 nits): display hdrSdrRatio 1.9999, mode HBM_HDR, SurfaceFlinger dimmingRatio 0.5 on every SDR layer — the request (2.0) is honoured exactly. Both probe layers still CLIENT (GPU) composed. The probe runs once per process: backgrounding drops its children with the surface; force-stop + relaunch to rerun.

STAGING — DONE 2026-10-21: merged (fluor d573024, photon 771a00b1), worktrees removed. Was: the Android F16 surface built on branch `hdr-f16` in git worktrees at /mnt/Harbor/Code/hdr-wt/{fluor,photon} (siblings symlinked there so ../fluor resolves to the branch). fluor main stays clean for the publish; merge both branches after it, then `git worktree remove`. Design: our own ASurfaceControl child of the SurfaceView + 3 CPU-written F16 AHardwareBuffers; one transaction per frame = buffer + BT2020|LINEAR|EXTENDED + setExtendedRangeBrightness(granted, frame peak); finalize → 512-byte half table (+ Q16 twin for partial α, integer half pack); headroom from Display.registerHdrSdrRatioChangedListener; old 8-bit ANativeWindow path is the fallback.

WHY NOT F16 (2026-10-20, proven: Pixel dump + AOSP source):
- HWC rejects RGBA_FP16 on the Pixel DPU (`MPPUnspported`) → GPU composition into the client target LegacyFramebufferSurface = RGBA_8888, BT709 sRGB; Output.cpp targetLuminanceNits = clientTargetBrightness × displayBrightnessNits (display-referred), so while boosted SDR lands in the bottom codes (8× → sRGB code 99, 9.7× → 90): ~1.5 bits lost.
- libs/ui/include_types/ui/HdrRenderTypeUtils.h: FP16 + BT2020_LINEAR_EXT/scRGB = GENERIC_HDR (tone-mapped like video); ANY format with RANGE_EXTENDED and ratio > 1.01 = DISPLAY_HDR ("self-promote"). OutputLayer.cpp: DISPLAY_HDR layerBrightnessNits = sdrWhitePointNits × currentHdrSdrRatio; dimmingRatio = clamp(that / displayBrightnessNits) — declaring past the grant dims the whole layer, white too.
- So the surface is RGBA_1010102 + BT2020|GAMMA2_2|EXTENDED (DPU-supported), 1023 = SDR white × declared; declared = min(frame peak light, granted); desired = frame peak light. Table fluor::theme::Hdr10Table; kernel paint::finalize_into_1010102 (premultiply on codes). F16 table/kernel kept in fluor as tested code.
- Above-white sources seen: avatar photo pixels after VSF RGB→Rec.2020 (a warm pixel's R = 2.27×, at x 392 y 357 of the Ready screen); first launch requested 9.72 (unidentified). Nick: precision is the reason requests follow the real peak; the "what counts as peak" metric (channel / luminance / area) is still open.

ROLL-OFF DIRECTION (Nick 2026-10-21): on SDR screens keep the PER-CHANNEL mapping (highlights drift toward neutral, like a panel clipping each channel) — "I'd lean no [on hue-preserving luminance roll-off] and always lean panel dominant"; saturated lights left open. Facts as built: buffer content above white clips per channel in G2T_TO_SDR (codes 195+ → 255); images are mapped before the buffer by vsf display_light(l, 1.0, image_peak) per channel — knee 0.75, diffuse white lands ≈0.875–0.88 when the image peaks above white, near-neutral highlights stay near-neutral, never clip.
