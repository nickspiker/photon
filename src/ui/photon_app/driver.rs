//! The [`FluorApp`] trait impl — window lifecycle, event routing, tick cadence, IME, and cursor/hit plumbing; the frame paint body lives in `render.rs` as `render_frame`.

use super::*;

impl PhotonApp {
    /// The display half of `init`: fonts, the chrome and every widget with its hit ids, laid out for the viewport.
    /// It starts nothing (no vault, no network, no thread), so a desktop render rig can lay out the UI without the core (`core_init`).
    pub(super) fn init_display(&mut self, ctx: &mut Context) {
        // Every bundled face (the variable Oxanium with the dozenal digits, the Noto symbol/math/mono coverage, the per-script fonts) — one loader, shared with tests/glyph_fallback_probe.rs so the KAT measures the bundle the app actually ships.
        crate::ui::fonts::load_bundled(ctx.text);
        // Optical weight (fluor, with the variable faces — Nick 2026-10-14): small text a touch heavier, display text a touch lighter, so every size reads as the weight it asks for.
        ctx.text.set_optical_weight(true);

        // Chrome owns its own hit-test map sized to the viewport, allocates four hit-ids for its buttons via the threaded counter, and stamps the perimeter + button rasters in `rasterize_chrome`. The Photon orb (chromatic starburst — same brand mark as the OS-level app icon) ships as a VSF image and decodes into the chrome's app_icon slot. Decode the bundled orb (the Photon brand mark, and the app_icon slot that swaps to a peer's avatar in a conversation). A decode failure logs LOUDLY instead of silently falling back to a plain coloured disk — a stale asset against a bumped vsf format is exactly how a blank orb shipped unnoticed, so make the next one scream rather than degrade in silence.
        // DEV builds get a per-build random gradient orb so a fresh upload is visible at a glance; release ships the real brand mark.
        #[cfg(feature = "development")]
        let orb_icon = Some(dev_gradient_orb());
        #[cfg(not(feature = "development"))]
        let orb_icon = match fluor::host::icon::Icon::from_vsf_bytes(include_bytes!(
            "../../../assets/photon-orb.vsf"
        )) {
            Ok(icon) => Some(icon),
            Err(e) => {
                crate::logf!("ORB: bundled photon-orb.vsf failed to decode ({}) — orb falls back to a plain disk; the asset is likely stale against the current vsf format", format!("{:?}", e));
                None
            }
        };
        let mut chrome = DefaultChrome::with_depth(
            ctx.viewport,
            "Photon",
            orb_icon,
            None,
            &mut self.hit_counter,
        );
        // Android: full-screen surface owns the whole display, so drop the desktop window chrome — no perimeter hairline, no top-right min/max/close buttons. Keeps the orb (connectivity indicator) on the top-left. set_full_edge skips draw_window_edges_and_mask; the `DEBUG_SKIP_CONTROLS` flag (also used by the desktop `[]l` chord) gates the controls-strip rasterization, so flipping it once at startup persistently suppresses the strip on Android.
        #[cfg(target_os = "android")]
        {
            chrome.set_full_edge(true);
            fluor::paint::DEBUG_SKIP_CONTROLS.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        // Top-left orb's ring doubles as the FGTW connectivity indicator. Initialize red/offline; `try_recv_online` flips to green once the FGTW reports the device is reachable.
        chrome.set_orb_tint(orb_tint_for(false));
        // Keep a clone of the brand orb so a conversation can swap in the peer's avatar and this restores it on the way out.
        self.photon_orb = chrome.app_icon.clone();
        self.chrome = Some(chrome);

        // Launch-screen widgets: handle textbox + attest button. Constructed with placeholder geometry; real geometry lands in `update_widget_layout` (called below and on every resize). Hit IDs are allocated from the shared counter AFTER chrome's four — chrome currently takes 1..=4, launch widgets get 5..=6, contacts widgets get 7..=8.
        self.textbox = Some(Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.));
        self.attest_btn = Some(Button::with_depth(
            &mut self.hit_counter,
            0.,
            0.,
            1.,
            1.,
            12.,
            tr(Msg::Attest),
        ));
        // Contacts-page widgets — same placeholder shape; geometry set every frame via `update_widget_layout` based on ReadyLayout. The plus button label is "+" for now; the rotating-hourglass animation lands in a follow-up when we extract `ProgressButton` into fluor.
        self.contacts_textbox = Some(Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.));
        self.contacts_plus_btn = Some(Button::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12., "+"));
        // Conversation compose box — placeholder geometry; positioned each frame via `update_widget_layout`.
        self.message_textbox = Some(MultiTextbox::with_depth(
            &mut self.hit_counter,
            12.,
            "Oxanium",
        ));
        // Send button overlaid in the compose box. ASCII ">" (not "→" U+2192 — absent from the Android font, so it rendered blank there; the contacts "+" button proves ASCII renders). Geometry set each frame in `update_widget_layout`. Empty label — the glyph is a drawn 4-vertex up arrowhead (draw_up_arrowhead), not text.
        self.message_send_btn = Some(Button::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12., ""));
        // Send wears PURPLE with the green arrow drawn over it; the pigeon button wears the carrier's amber — the two compose actions stop being twins (Nick 2026-09-12).
        if let Some(b) = self.message_send_btn.as_mut() {
            b.set_fill(Some(theme::near_black(*theme::LINK_PURPLE, 0.35)));
        }
        // The link button: purple pill, chain-link glyph (colour emoji face, FE0F pins it), beside send.
        self.compose_link_btn = Some(Button::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12., "\u{1F517}\u{FE0F}"));
        if let Some(b) = self.compose_link_btn.as_mut() {
            b.set_fill(Some(*theme::LINK_PURPLE));
        }
        // The paperclip: always shown, one slot left of send (two when the link button is up).
        self.compose_attach_btn = Some(Button::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12., "\u{1F54A}\u{FE0F}"));
        if let Some(b) = self.compose_attach_btn.as_mut() {
            b.set_fill(Some(theme::near_black(*theme::SEARCH_RELAY_COLOUR, 0.35)));
        }
        // Specific subtle hover for the two overlay-in-textbox action buttons (pre-fluor per-control hover colours), instead of the generic saturated BUTTON_HOVER. Held = the SAME subtle fill: these fire on release, so a press must read as "nothing happened yet" — the default BUTTON_HELD ramp flashed a heavy fill mid-press (the "+" ticket).
        if let Some(b) = self.contacts_plus_btn.as_mut() {
            b.set_hover_fill(Some(*theme::SEND_BUTTON_HOVER));
            b.set_held_fill(Some(*theme::SEND_BUTTON_HOVER));
        }
        if let Some(b) = self.message_send_btn.as_mut() {
            b.set_hover_fill(Some(*theme::SEND_BUTTON_HOVER));
            b.set_held_fill(Some(*theme::SEND_BUTTON_HOVER));
        }
        // Reserve a hit-id for the Ready-screen avatar circle. Not a Widget — the avatar is just a paint primitive — so click dispatch is handled directly in `on_event`'s MouseInput::Pressed arm, not thru `widget::dispatch_click`. Incrementing the shared counter keeps the contiguous-id contract intact for the `[]h` debug overlay.
        reserve_hits(&mut self.hit_counter, 1);
        self.avatar_hit_id = self.hit_counter;
        // The beam's self-view inset — the same kind of plain hit rect: a tap cycles the phone's camera.
        reserve_hits(&mut self.hit_counter, 1);
        self.beam_self_hit = self.hit_counter;
        // KnownHandle fork pills (pick-another / it's-mine) — plain hit rects like the avatar circle, dispatched in the Pressed arm.
        reserve_hits(&mut self.hit_counter, 1);
        self.known_pick_hit = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 1);
        self.known_mine_hit = self.hit_counter;
        // Reserve a block of 256 hit IDs for contact rows. Row i stamps `contact_hit_base + i`.
        reserve_hits(&mut self.hit_counter, 1);
        self.contact_hit_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 255);
        // Back button on conversation screen.
        reserve_hits(&mut self.hit_counter, 1);
        self.back_btn_hit_id = self.hit_counter;

        // The settings title on ferros's title arc: its tap opens the page picker.
        reserve_hits(&mut self.hit_counter, 1);
        self.settings_title_hit = self.hit_counter;

        // "Start fresh (wipe this device)" tappable on the JOIN words screen — the only clean path for a device that was REMOVED from a fleet and so can't attest (can't reach the Security page). Two-tap confirm → clean_device_for_reuse.
        reserve_hits(&mut self.hit_counter, 1);
        self.join_startfresh_hit_id = self.hit_counter;

        // "Copy words" tappable on the JOIN words screen.
        reserve_hits(&mut self.hit_counter, 1);
        self.join_copywords_hit_id = self.hit_counter;
        // The JOIN screen's "Not in range? Show words to copy/paste or dictate".
        reserve_hits(&mut self.hit_counter, 1);
        self.join_mailbox_hit_id = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 1);
        self.join_sendlog_hit_id = self.hit_counter;
        // Yes and No under a pick on the Add-device screen.
        reserve_hits(&mut self.hit_counter, 1);
        self.add_select_hit_id = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 1);
        self.add_select_no_hit_id = self.hit_counter;

        // Tappable candidate rows on the AddDevice screen (BLE/list select): 8-id block, row i stamps base + i.
        reserve_hits(&mut self.hit_counter, 1);
        self.add_candidate_hit_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 7);

        // Settings panel (STUB) hit-id blocks + widgets. Reserve a contiguous 9-id block for the nav-rail rows and a 32-id block for the immediate-mode action pills, then construct the stateful fluor widgets (dropdown / slider / textbox) and the custom checkboxes. All get placeholder geometry; `update_widget_layout` repositions the ones on the active page each frame.
        reserve_hits(&mut self.hit_counter, 1);
        self.settings_nav_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, SettingsPage::ALL_OCTOPUS.len() as HitId); // one rail row per page, the Octopus page included
        reserve_hits(&mut self.hit_counter, 1);
        self.settings_btn_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, SETTINGS_PILL_SLOTS); // the Fleet page's slot map runs to 56 + six rows; the dispatch windows below read the SAME constant (the 2026-10-06 sweep found 39 reserved against pills stamped at 56+ — the Lock-out pill bug)
        reserve_hits(&mut self.hit_counter, 1);
        self.conv_panel_btn_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, super::conv_panel::CONV_PANEL_SLOTS); // conversation-panel pills 0..9 and 40 Bonds rows
        reserve_hits(&mut self.hit_counter, 1);
        self.conv_nav_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, crate::ui::state::ConversationPage::RAIL.len() as HitId); // conversation-panel rail rows
        reserve_hits(&mut self.hit_counter, 1);
        self.msg_hit_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, super::MSG_HIT_SPAN); // message rows 0..MSG_HIT_SPAN
        self.msg_copy_id = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 1);
        self.msg_action_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 16); // reply/edit/resend/delete/open-or-fetch/stop/wave back/export/replicate/music play/star/wave play/loft, export flavours at 14 and 15
        self.react_strip_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 10); // reaction glyph pills 0..=8 + the "+" (custom) at 9
        self.conv_filter_hit = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 1); // the conversation stream filter pill
        self.digit_strip_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 12); // the compose digit strip: the twelve dozenal glyphs, tap to insert
        self.settings_theme_dropdown = Some(Dropdown::with_depth(
            &mut self.hit_counter,
            0.,
            0.,
            1.,
            1.,
            12.,
            vec![tr(Msg::DarkChrome).into_owned(), tr(Msg::LightChrome).into_owned()],
        ));
        self.settings_zoom_slider = Some(fluor::widgets::Slider::new(
            &mut self.hit_counter,
            0.,
            0.,
            1.,
            1.,
            0.5,
        ));
        // The Vault page's limits (keep.rs): an age and a size per kind, all at their right ends (no limit) until the settings load.
        self.keep_sliders = (0..keep::KEEP_KEYS.len()).map(|_| fluor::widgets::Slider::new(&mut self.hit_counter, 0., 0., 1., 1., 1.)).collect();
        self.relabel_for_language();
        reserve_hits(&mut self.hit_counter, 1);
        self.link_consent_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 3);
        // Viewer / reader overlay: back, (unused), save, the pane itself (a swallow — taps on the picture select no row); then the block opsin's view builds its widgets on.
        self.viewer_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 8);
        self.viewer_view_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, super::viewer::VIEW_HIT_IDS);
        self.unattended_confirm_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 2); // confirm / cancel
        // The Security page's Release: Unbind under the handle box (and one spare).
        self.release_confirm_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 2);
        self.locked_retry_hit = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 1);
        // GROUPS (docs/molecules.md §10.5): Ready-list group rows (64) — appended here, never mid-run (the contiguous-id contract).
        self.molecule_hit_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 64);
        self.ready_filter_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 2); // the filter (cycles) / New atom
        self.invite_hit_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, 32); // invitation rows: Bind + Decline for 16 open invitations
        // The replayed wave screen (replay.rs): Back, Play/Pause, the bar, the area swallow, then one slot per voice tile.
        self.replay_base = self.hit_counter;
        reserve_hits(&mut self.hit_counter, super::replay::REPLAY_HIT_IDS);
        // Wave controls (docs/waves.md) — retained Buttons with placeholder geometry; real rect/label/font-size land each frame in the render overlay block (phase-dependent). Registered cross-screen in `visit_app_widgets`, so hover/press/dispatch ride the same walk as every other Button. Construction order fixes the contiguous-id contract: status / start / action / decline. "Open Sans" matches the old hand-rolled pills' face.
        self.wave_status_btn = Some(Button::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12., ""));
        self.wave_start_btn = Some(Button::with_depth(
            &mut self.hit_counter,
            0.,
            0.,
            1.,
            1.,
            12.,
            tr(Msg::WaveStart),
        ));
        self.wave_action_btn = Some(Button::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12., ""));
        self.wave_decline_btn = Some(Button::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12., ""));
        self.wave_speaker_btn = Some(Button::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12., tr(Msg::SpeakerPlain)));
        self.wave_addhandle_btn = Some(Button::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12., tr(Msg::AddHandlePlain)));
        self.wave_back_btn = Some(Button::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12., tr(Msg::BackToContact)));
        // Beam (video) — a STUB: rendered disabled beside the Wave button until video lands; constructed LAST so the status/start/action/decline contiguous-id contract holds.
        self.beam_btn = Some(Button::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12., tr(Msg::BeamStart)));
        self.beam_back_btn = Some(Button::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12., tr(Msg::BeamBack)));
        self.wave_reject_btn = Some(Button::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12., tr(Msg::Reject)));
        self.beam_cal_btn = Some(Button::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12., tr(Msg::Calibrate)));
        self.wave_mic_btn = Some(Button::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12., ""));
        self.wave_out_btn = Some(Button::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12., ""));
        self.wave_mute_btn = Some(Button::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12., ""));
        for b in [
            self.wave_status_btn.as_mut(),
            self.wave_start_btn.as_mut(),
            self.wave_action_btn.as_mut(),
            self.wave_decline_btn.as_mut(),
            self.wave_speaker_btn.as_mut(),
            self.wave_addhandle_btn.as_mut(),
            self.wave_back_btn.as_mut(),
            self.beam_btn.as_mut(),
            self.beam_back_btn.as_mut(),
            self.wave_reject_btn.as_mut(),
            self.beam_cal_btn.as_mut(),
            self.wave_mic_btn.as_mut(),
            self.wave_out_btn.as_mut(),
            self.wave_mute_btn.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            b.set_font_family("Open Sans");
        }
        self.settings_custodian_check = Some(fluor::widgets::Checkbox::new(
            &mut self.hit_counter,
            tr(Msg::CustodianCheckbox),
            0.,
            0.,
            1.,
            1.,
            12.,
            false,
        ));
        self.settings_chime_check = Some(fluor::widgets::Checkbox::new(
            &mut self.hit_counter,
            tr(Msg::ChimeNewMessage),
            0.,
            0.,
            1.,
            1.,
            12.,
            true,
        ));
        // The message-vibrate + wave-alert pair (defaults ON — a phone that neither rings nor buzzes is a missed wave). Android enforcement rides Kotlin; the settings persist fleet-wide now.
        self.settings_vibrate_msg_check = Some(fluor::widgets::Checkbox::new(
            &mut self.hit_counter,
            tr(Msg::VibrateNewMessage),
            0.,
            0.,
            1.,
            1.,
            12.,
            true,
        ));
        self.settings_ring_wave_check = Some(fluor::widgets::Checkbox::new(
            &mut self.hit_counter,
            tr(Msg::RingIncomingWave),
            0.,
            0.,
            1.,
            1.,
            12.,
            true,
        ));
        self.settings_vibrate_wave_check = Some(fluor::widgets::Checkbox::new(
            &mut self.hit_counter,
            tr(Msg::VibrateIncomingWave),
            0.,
            0.,
            1.,
            1.,
            12.,
            true,
        ));
        // DEFAULTS OFF (user mandate): "presence" is the rich self-disclosure broadcast (busy, now-playing, mood) — NOT the online indicator, which is the avatar ring and is never gated by this. Deliberate disclosure is opt-in.
        self.settings_presence_check = Some(fluor::widgets::Checkbox::new(
            &mut self.hit_counter,
            tr(Msg::PresenceCheckbox),
            0.,
            0.,
            1.,
            1.,
            12.,
            false,
        ));
        self.settings_autoupdate_check = Some(fluor::widgets::Checkbox::new(
            &mut self.hit_counter,
            // Every platform installs for itself now: desktop release builds self-apply + re-exec; Android (2026-10-06) downloads on an unmetered network and hands the APK to the installer session, silent on 12+ once photon is its own installer of record. (metered-data safety — the tap-to-install then rides the unattended session installer, silent after the one-time confirm), so the label there says "check", not "install".
            tr(Msg::AutoUpdateInstall),
            0.,
            0.,
            1.,
            1.,
            12.,
            true,
        ));
        // Hard logs default OFF: steady-state logging batches in RAM and reaches disk on edges only (wear); tick it while chasing a crash on this device — see lib.rs LOG_HARD.
        self.settings_wave_hold_check = Some(fluor::widgets::Checkbox::new(
            &mut self.hit_counter,
            tr(Msg::HoldWavesOnDevice),
            0.,
            0.,
            1.,
            1.,
            12.,
            true,
        ));
        // The ideas ticker (ideas.ticker, device-local, default OFF): the Ideas page.
        self.settings_ideas_ticker_check = Some(fluor::widgets::Checkbox::new(
            &mut self.hit_counter,
            tr(Msg::IdeasTicker),
            0.,
            0.,
            1.,
            1.,
            12.,
            false,
        ));
        // The phone's voice processing on the earpiece too (waves.voice_dsp, device-local, default OFF) — the Wave page, Android only: the loudspeaker always takes it, and no other platform has a vendor path wired.
        self.settings_voice_dsp_check = if cfg!(any(target_os = "android", target_os = "macos")) {
            Some(fluor::widgets::Checkbox::new(
                &mut self.hit_counter,
                tr(Msg::VoiceDsp),
                0.,
                0.,
                1.,
                1.,
                12.,
                cfg!(target_os = "macos"), // the Mac's default is ON (see settings.rs), the phone's OFF
            ))
        } else {
            None
        };
        // A wave is a call to Android (waves.in_call, device-local, default ON) — the Wave page, Android only: no other platform has an in-call audio mode to enter.
        self.settings_in_call_check = if cfg!(target_os = "android") {
            Some(fluor::widgets::Checkbox::new(&mut self.hit_counter, tr(Msg::InCallMode), 0., 0., 1., 1., 12., true))
        } else {
            None
        };
        // Save beam video (beam.save_video, default OFF, Nick 2026-11-01) — the Beam page, every platform that beams.
        self.settings_beam_save_check = Some(fluor::widgets::Checkbox::new(&mut self.hit_counter, tr(Msg::BeamSaveVideo), 0., 0., 1., 1., 12., false));
        self.settings_hardlogs_check = Some(fluor::widgets::Checkbox::new(
            &mut self.hit_counter,
            tr(Msg::HardLogs),
            0.,
            0.,
            1.,
            1.,
            12.,
            false,
        ));
        // Show edit history (chat.history, linked, default OFF): a selected edited bubble's meta lists every prior version.
        self.settings_history_check = Some(fluor::widgets::Checkbox::new(
            &mut self.hit_counter,
            tr(Msg::KeepEditHistory),
            0.,
            0.,
            1.,
            1.,
            12.,
            false,
        ));
        // Desktop only: Android's lifecycle is the OS's business (foreground service + FCM), so no toggle there.
        #[cfg(not(target_os = "android"))]
        {
            // "Load on startup" (Security page, beside the auto-attest arm it enables — Nick 2026-09-03): starts at login AND keeps running when closed; the render arm re-sets this label so the two stay in one place.
            self.settings_background_check = Some(fluor::widgets::Checkbox::new(
                &mut self.hit_counter,
                tr(Msg::LoadOnStartup),
                0.,
                0.,
                1.,
                1.,
                12.,
                crate::platform::autostart::background_desired(),
            ));
        // Bulletproof bridge (headless lifeline) — checked state mirrors the OS artifact (platform::lifeline), same doctrine as the login item above.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            self.settings_lifeline_check = Some(fluor::widgets::Checkbox::new(
                &mut self.hit_counter,
                tr(Msg::LifelineCheckbox),
                0.,
                0.,
                1.,
                1.,
                12.,
                crate::platform::lifeline::enabled(),
            ));
        }
        }
        // Security page: DANGEROUS auto-attest-on-reboot toggle. Off unless the operator opted a failsafe box in.
        self.settings_unattended_check = Some(fluor::widgets::Checkbox::new(
            &mut self.hit_counter,
            tr(Msg::UnattendedCheckbox),
            0.,
            0.,
            1.,
            1.,
            12.,
            crate::storage::launch_unattended().unwrap_or(false),
        ));
        self.settings_note_textbox = Some(Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.));
        self.octopus_search_textbox = Some(Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.));
        self.ideas_textbox = Some(Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.));
        self.you_add_textbox = Some(Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.));
        self.molecule_title_textbox = Some(Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.));
        // Unattended-confirm handle box: built once here so its hit_id is stable (lazy creation at open time bumped hit_counter every open, drifting the id out from under the render's stamp — the box then took no input).
        self.unattended_confirm_tb = Some(Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.));
        // Release's handle box, built once here for a stable hit id like the unattended one.
        self.release_confirm_tb = Some(Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.));
        // The per-field boxes are built lazily on first You-page open (build_you_fields) — HitId is a u16, so we allocate the ~32 field ids only when the page is actually visited.

        self.update_widget_layout(ctx);
    }
}

impl FluorApp<Px> for PhotonApp {
    /// One-shot absolute-zoom restore: the persisted per-device `display.zoom`, set when settings load; the host applies it exactly like a user zoom.
    fn take_zoom_request(&mut self) -> Option<f32> {
        let r = self.pending_zoom_restore.take();
        // ferros: the person's app scale is the device's one preference, which ferros_fluor's host applies and follows, so Photon's own saved zoom is not put back over it (owner, 2026-11-20: every kist follows the global app scale).
        let r = if cfg!(target_os = "ferros") { None } else { r };
        if let Some(v) = r {
            // Seed the persistence tracker with the restored value so launch doesn't immediately re-save what's already on disk.
            self.zoom_saved_ru = v;
        }
        self.zoom_restore_applying = r;
        r
    }

    /// One-shot window-geometry restore: a fluor `window_rect` in GLOBAL desktop units, applied by the host thru its own maximize machinery (clamped into live surfaces). Never raw winit calls — the parked 2026-08-16 version moved the fullscreen OS surface itself and the window vanished with a dead click region.
    fn take_window_geometry_request(&mut self) -> Option<(i32, i32, u32, u32)> {
        self.pending_geometry_restore.take()
    }

    type UserEvent = PhotonEvent;

    fn title(&self) -> &str {
        // OS WINDOW title only (taskbar / alt-tab / WM) — set once at window creation via winit `with_title`. The brand name lives here. The DRAWN in-app title bar is separate: it's `chrome.set_title(...)` per-frame in `render` ("← Network" on launch, live peer count on Ready). The chrome is constructed with "Photon" too but the first render overrides it before the first rasterize, so the drawn bar never flashes the brand name.
        "Photon"
    }

    fn initial_size(&self, monitor: (u32, u32)) -> (u32, u32) {
        // Portrait launch window — matches the pre-fluor Photon dimensions: height = half the SHORTER screen axis, width = half that. Yields a tall 1:2 (w:h) rectangle on any aspect ratio. Examples: 1920×1080 → 270×540; 1080×1920 → 270×540; 2560×1440 → 360×720.
        let short = monitor.0.min(monitor.1);
        let h = short >> 1;
        let w = h >> 1;
        (w, h)
    }

    fn wants_keyboard(&mut self) -> Option<bool> {
        // Return the one-shot keyboard transition set by `change_focus` and clear it so subsequent polls see `None` until focus moves again — keeps the Android Activity from calling `InputMethodManager.show/hide` every frame.
        self.pending_keyboard_request.take()
    }

    /// The system keyboard's rows from the frame's bottom, as a host that composites a keyboard over the frame tells them (ferros: fluor's ferros host, WINDOWS.md "The keyboard"; 0 when it goes).
    /// Kept here and laid out by the tick's keyboard watch, which has the viewport this call does not.
    fn on_keyboard_inset(&mut self, rows: u32) {
        self.keyboard_rows = rows;
    }

    /// The frame's safe circle as the host tells it (ferros: `EV_SAFE` at the window's first show and as its full screen turns, WINDOWS.md "Drawn under the controls"): where nothing of the system's covers Photon, so its orb, beads and text stay inside.
    /// It replaces the first frame's guess from the panel's constants (`SafeCircle::of_panel`); the next frame lays out again round it. No other host calls it, so the desktop and Android never have a safe circle.
    fn on_safe_area(&mut self, area: fluor::host::app::SafeArea) {
        let c = crate::ui::SafeCircle { cx: area.cx, cy: area.cy, r: area.r };
        self.safe_told = true;
        if crate::ui::set_safe_circle(c) {
            crate::logf!("SAFE: the display's safe circle, centre ({:.1}, {:.1}) radius {:.1} (top {:.1}), the system holding the top {} and the bottom {}", c.cx, c.cy, c.r, c.top(), area.top, area.bottom);
            self.dirty_from("the host's safe circle");
        }
    }

    /// Honest-IME read: the FOCUSED textbox's text + cursor (chars), thru the one registry — any box (compose, search, profile fields) mirrors truthfully to the Android InputConnection.
    fn ime_editor_state(&mut self) -> Option<(String, usize)> {
        let focus = self.focused?;
        // The multi-line compose box lives outside the single-line registry — its branch first.
        if let Some(tb) = self
            .message_textbox
            .as_ref()
            .filter(|t| t.hit_id() == focus)
        {
            let text: String = tb.chars.iter().collect();
            let cursor = tb.cursor.min(tb.chars.len()); // WHY/PROOF: `Textbox.cursor` and `.chars` are public fields, and this app rewrites `chars` directly (a rename prefill) without moving the cursor — the type cannot hold cursor ≤ len, so its reader must
            return Some((text, cursor));
        }
        let tb = self.textbox_by_hit_mut(focus)?;
        let text: String = tb.chars.iter().collect();
        let cursor = tb.cursor.min(tb.chars.len()); // WHY/PROOF: `Textbox.cursor` and `.chars` are public fields, and this app rewrites `chars` directly (a rename prefill) without moving the cursor — the type cannot hold cursor ≤ len, so its reader must
        Some((text, cursor))
    }

    /// Honest-IME write: TRUE range replacement on the focused textbox — how voice dictation rewrites earlier words (setComposingRegion) without the backspace-replay hack.
    fn ime_replace_chars(
        &mut self,
        start: usize,
        end: usize,
        s: &str,
        text: &mut fluor::text::TextRenderer,
    ) {
        let Some(focus) = self.focused else { return };
        if let Some(tb) = self
            .message_textbox
            .as_mut()
            .filter(|t| t.hit_id() == focus)
        {
            tb.replace_char_range(start, end, s, text);
        } else if let Some(tb) = self.textbox_by_hit_mut(focus) {
            tb.replace_char_range(start, end, s, text);
        }
        self.core.mark_dirty();
    }

    fn wants_input_reset(&mut self) -> bool {
        // One-shot: drained after a send so the Activity restarts IME input exactly once.
        std::mem::replace(&mut self.pending_input_reset, false)
    }

    fn set_event_proxy(&mut self, proxy: Arc<dyn WakeSender<Self::UserEvent>>) {
        // A permission prompt answered on a system thread wakes the app, so a wave held on it goes out at once.
        crate::platform::grants::set_wake(proxy.clone());
        // Desktop resident mode: start serving the second-launch control channel now that we can wake the UI thread. No-op if main never parked a listener (lock-holder only).
        #[cfg(not(target_os = "android"))]
        {
            crate::platform::control::spawn_accept_thread(proxy.clone());
            crate::platform::desktop_notify::set_wake(proxy.clone());
            // Resident from launch → the orb parks next to the clock now; a later toggle-on spawns it then (tray_spawned gates the once-per-process).
            if self.resident_mode && !self.tray_spawned {
                crate::platform::tray::spawn(proxy.clone());
                self.tray_spawned = true;
            }
        }
        // Calibration phase edges wake the loop thru this proxy — without it, a finished Wave measurement painted only when something else stirred the loop (the "hang on forever until you scroll" field report, 2026-09-02).
        {
            let cal_proxy = proxy.clone();
            crate::wave::calibrate::register_wake(move || {
                super::wake_ui(&cal_proxy);
            });
        }
        self.core.event_proxy = Some(proxy);
    }

    fn start_hidden(&self) -> bool {
        self.start_in_background
    }

    /// The host settled the visible `window_rect` after a user gesture (drag-move release / resize-drag end) — fires once per gesture, so the gesture IS the durability edge: persist immediately, no dirty tracking, no flush edges.
    fn on_window_rect_changed(&mut self, x: i32, y: i32, w: u32, h: u32) {
        self.core.save_window_geometry(x, y, w, h);
    }

    /// The app's folded OS focus flipped. GAIN counts as fleet-attention input (2026-08-18): alt-tab and titlebar clicks deliver no press to on_event, yet the human is demonstrably here — take the ball (which internally re-claims the open conversation and clears its away-unread). LOSS keeps the 2026-07-23 edge: retract our active-clearer role so a sibling can ding for this conversation again. No timers.
    fn on_focus_changed(&mut self, focused: bool) {
        if focused {
            // Fluor fires this BEFORE dispatching the Focused event that normally stamps the attended atomic — stamp it now (idempotent with that arm) so the re-claim inside take_fleet_attention sees attended=true.
            #[cfg(not(target_os = "android"))]
            crate::platform::desktop_notify::set_window_focused(true);
            // If the ball never left us (alt-tab away and back — no input elsewhere), take() no-ops but the blur edge below already RETRACTED our claim: re-claim explicitly, the 2026-07-23 behavior.
            if !self.take_fleet_attention()
                && self.core.active_conversation.is_some()
                && matches!(
                    self.state,
                    AppState::Conversation | AppState::ConversationPanel(_)
                )
            {
                self.core.broadcast_focus_claim(true);
                if let Some(id) = self.core.active_conversation {
                    self.core.clear_unread_of(id);
                }
            }
        } else {
            // Blur is a write edge for the open draft: a backgrounded app may never come back to write it.
            self.flush_draft();
            if self.core.active_conversation.is_some() && matches!(self.state, AppState::Conversation | AppState::ConversationPanel(_)) {
                self.core.broadcast_focus_claim(false);
            }
        }
    }

    fn on_close_requested(&mut self) -> bool {
        // Deliberate-quit overrides: Shift+Escape's one-shot flag, or shift held on the close itself (shift+✕, shift+Alt-F4). Either way the user asked for the REAL exit — decline residency this once and let the host exit.
        if self.exit_requested || self.shift_held {
            crate::log(
                "EXIT: deliberate quit (shift+close / Shift+Escape) — bypassing resident hide",
            );
            // Quit is a flush edge for DATA first: block until the message/chains writers land their queues (the 2026-09-02 vanish — a queued self row died with the process), THEN flush the log batch (field 2026-08-21: freshly-recreated hang evidence evaporated on close because only panic/background/submit flushed).
            self.flush_draft();
            self.core.drain_durable_writers();
            // A deliberate quit takes the identity out of memory, and with "Auto-attest on reboot" off it must stay out (owner 2026-12-09): the session capsule would hand it back to the next launch with no handle typed.
            // With the switch on the person chose a device that attests by itself, so the session is left for the next launch.
            // An update's restart, a reload and a crash never pass here, so they resume as before.
            if !self.unattended_on {
                tohu::clear_session();
                crate::log("EXIT: auto-attest is off, so the session is forgotten; the next launch asks for the handle");
            }
            // The lifeline's watcher goes too, or it takes the lock the moment this process lets go and Photon is running again.
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            crate::platform::lifeline::stand_down();
            crate::flush_log_buffer();
            return false;
        }
        // Resident mode: close = hide, keep running (network, timers, notifications). The host does the set_visible(false); we track "nobody's looking" for the notification gate. Non-resident closes exit as ever.
        if self.resident_mode {
            #[cfg(not(target_os = "android"))]
            crate::platform::desktop_notify::set_window_visible(false);
            crate::log("RESIDENT: window hidden on close — still running; launch photon again to surface it");
            true
        } else {
            // Same drain + flush edge as the deliberate-quit path above — non-resident close exits the process.
            self.flush_draft();
            self.core.drain_durable_writers();
            // A close that exits is a quit, and the lifeline's watcher stands down with it; a display that dies never comes thru here.
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            crate::platform::lifeline::stand_down();
            crate::flush_log_buffer();
            false
        }
    }

    /// The host un-hid the window — a ShowWindow, a Raise, or a macOS Dock click (field 2026-10-21: after close-to-hide and a Dock reopen the visible flag stayed false, so the open conversation still dinged, and the wave field and live digits stayed frozen).
    /// The one place the visible half of `window_attended` comes back; the hide half is on_close_requested.
    fn on_window_shown(&mut self) {
        #[cfg(not(target_os = "android"))]
        crate::platform::desktop_notify::set_window_visible(true);
        self.dirty_from("the host's on_window_shown");
    }

    fn on_user_event(&mut self, event: PhotonEvent, _ctx: &mut Context) -> EventResponse {
        // A full-UI instance never yields the lock — Yield from a confused second launch just surfaces us (the lifeline's exit-on-Yield lives in lifeline.rs, not here).
        // The host's ShowWindow calls on_window_shown, which restores the visible flag.
        if matches!(event, PhotonEvent::ShowWindow | PhotonEvent::Yield) {
            return EventResponse::ShowWindow;
        }
        // Every other variant is a pure wake — the loop's tick drains whatever channel the sender filled.
        EventResponse::Pass
    }

    fn init(&mut self, ctx: &mut Context) {
        self.init_display(ctx);
        // Everything below is DISPLAY-FREE — split out so the headless lifeline (docs/headless-lifeline.md) runs the identical core with no Context.
        self.core_init();
    }

    fn on_resize(&mut self, _width: u32, _height: u32, ctx: &mut Context) {
        // A restore's relayout ends it: any later zoom is a gesture again.
        self.zoom_restore_applying = None;
        if let Some(chrome) = self.chrome.as_mut() {
            // Use `ctx.viewport` directly — it carries the current `ru` (zoom factor) that fluor's host has already updated from Ctrl/Cmd +/-/0/scroll. Building a fresh `Viewport::new(w, h)` here would reset ru to 1.0 every resize/zoom event and silently strip the user's zoom state. Width/height are redundant with `ctx.viewport.{width_px, height_px}` for the same reason.
            chrome.resize(ctx.viewport);
            // Maximize toggles always change size between user-sized and screen-sized, so on_resize is the natural sync point for full_edge mode (no perimeter hairline / corner cutout / shadow when the window fills the screen). On Android the surface is always fullscreen — soft-keyboard show/hide triggers an on_resize too, and ctx.is_maximized is hard-coded false there, so without this override the perimeter + corner cutout would re-appear every time the IME opens.
            #[cfg(target_os = "android")]
            {
                chrome.set_full_edge(true);
                // The device glass radius (Nick 2026-09-16): TR/BL corners at the glass radius, TL/BR at twice it — the desktop window's 2:1 — and the perimeter hairline stays drawn for now so the corners can be lined up against the glass by eye before it comes off.
                chrome.set_glass_radius(crate::platform::jni_android::glass_radius_px());
                // The orb sits in from the corner by the status bar's height (Nick 2026-09-17) — the phone's twin of the desktop's controls-strip inset.
                chrome.set_orb_insets(crate::platform::jni_android::top_inset_px() as f32, crate::platform::jni_android::left_inset_px() as f32);
            }
            #[cfg(not(target_os = "android"))]
            chrome.set_full_edge(ctx.is_maximized);
        }
        // ferros: until the display tells the safe circle (`on_safe_area`), it is the display's own formula over this panel's measured cutout, so the first frame lays out where the told one will be.
        #[cfg(target_os = "ferros")]
        if !self.safe_told {
            crate::ui::set_safe_circle(crate::ui::SafeCircle::of_panel(ctx.viewport.width_px as usize, ctx.viewport.height_px as usize));
        }
        self.place_orb(ctx);
        self.update_widget_layout(ctx);
    }

    // Zoom about the ANCHOR (the pointer, or the window centre when no pointer is in the window), never about the pane top: the content under the pointer holds still while everything scales around it (Nick 2026-09-09 — "it locks from top"). Every pane inset is span-relative, so it scales by the same factor as the content and cancels out of the math; the anchor is measured from whichever WINDOW edge the pane hangs from. Top-hung panes (contacts block, settings rail + content): the content under the anchor sits `scroll + ay` below the top and `(scroll + ay) × f` after the zoom, so the new scroll is that minus `ay`. The conversation hangs from the BOTTOM (offset 0 = newest at the bottom, positive = older revealed above), so it measures from the bottom edge. Only the on-screen panes move — an off-screen pane has no anchor to hold. The 0 end clamps hard (a zoom-out at the top must not bounce off the rubber band); the far end is re-measured by the next render and settles like any other overshoot.
    /// The image viewer claims the zoom gesture while open, so the hosts leave the UI's `ru` alone and hand the raw factor to `on_zoom` — a pinch or Ctrl+wheel zooms the PICTURE, never the interface underneath it (the double-zoom both hosts used to apply).
    /// Only with its controls hidden (Nick 2026-10-28: "when the controls are visible, zooming and scrolling adjusts the controls, when the image alone is visible, the image gets transformed") — with them up the gesture is the UI's `ru` and the controls scale.
    fn owns_zoom_gesture(&self) -> bool {
        self.viewer.as_ref().and_then(|v| v.view.as_ref()).is_some_and(|view| view.plain())
    }

    /// A pinch that zoomed has ended (its fingers lifted; Android's onScaleEnd thru AndroidShell, ferros's host on the first finger up): the edge the zoom is kept on, the analog of the desktop's Ctrl/Cmd key-up save. No timer: the value is settled the moment the fingers lift. A viewer that owned the gesture moved its picture, not `ru`, so nothing new is saved.
    fn on_zoom_end(&mut self, ctx: &mut Context) {
        // ferros: a pinch's scale is the person's app scale, which ferros_fluor's host writes back to the device preference at this same edge, so Photon keeps no zoom of its own there.
        if cfg!(target_os = "ferros") {
            return;
        }
        if (ctx.viewport.ru - self.zoom_saved_ru).abs() > 0.001 {
            self.zoom_saved_ru = ctx.viewport.ru;
            self.core.save_zoom_setting(ctx.viewport.ru);
        }
    }

    fn on_zoom(&mut self, factor: f32, _anchor_x: Coord, anchor_y: Coord, ctx: &mut Context) {
        // The image viewer with its controls hidden owns the gesture: opsin's view zooms about the pointer (the point under it holds still). With the controls up `ru` already moved and the picture holds still; the screens behind the viewer are not drawn, so nothing scrolls either.
        if let Some(v) = self.viewer.as_mut() {
            if let Some(view) = v.view.as_mut().filter(|view| view.plain()) {
                view.zoom_around(factor, _anchor_x, anchor_y);
            }
            self.dirty_from("the host's on_zoom");
            ctx.window.request_redraw();
            return;
        }
        // The persisted zoom put back at launch (`take_zoom_request`) is no gesture: nothing on screen was under a finger, so every pane keeps its resting offset and only the relayout runs.
        if self.zoom_restore_applying.take().is_some() {
            return;
        }
        let h = ctx.viewport.height_px as f32;
        let ay = anchor_y as f32;
        let top_hung = |s: f32| ((s + ay) * factor - ay).max(0.0); // the algorithm: a hung margin is room, and a squeezed pane has none rather than negative room
        let bottom_hung = |s: f32| ((s + h - ay) * factor - (h - ay)).max(0.0); // (no negative room — see above)
        // The background noise rolls with the main pane's scroll, but a zoom's change to a scroll is no scroll: it is carried into the noise's bias so the noise stays still under the fingers (owner 2026-11-20).
        // The bias moves by the change in the scroll as the pane draws it (rounded), so the noise's offset (`noise_scroll`) comes out of a zoom exactly where it went in.
        let noise_before = self.noise_scroll();
        match self.state {
            AppState::Ready => {
                self.contacts_scroll = top_hung(self.contacts_scroll as f32).round() as isize;
            }
            AppState::Settings(_) | AppState::ConversationPanel(_) => {
                self.settings_rail_scroll = top_hung(self.settings_rail_scroll);
                self.settings_content_scroll = top_hung(self.settings_content_scroll);
            }
            AppState::Conversation => {
                if let Some(conv) = self.core.active_conv_mut() {
                    conv.scroll_offset = bottom_hung(conv.scroll_offset);
                }
            }
            _ => {}
        }
        self.noise_pin += noise_before - self.noise_scroll();
    }

    // A scale SET from outside (ferros's app scale preference, fluor's `on_zoom_set`) is no gesture, the same as the launch restore: no pane moves and the picture in the viewer keeps its own zoom.
    // The `on_resize` that follows runs the relayout, so there is nothing to do here.
    fn on_zoom_set(&mut self, _factor: f32, _ctx: &mut Context) {}

    // A clickable element was ACTIVATED — pointer went DOWN on `hit_id` and released over the SAME `hit_id`, no drag-off (press-hold-release, arbitrated by fluor's PointerArbiter). Every ACTION lives here so a mis-touch dragged off before release fires NOTHING. Press-time concerns (focus, textbox cursor, drag-select, window drag) stay in `on_event`'s Pressed arm; the raw press/release still arrive there.
    fn on_activate(
        &mut self,
        hit_id: HitId,
        x: Coord,
        y: Coord,
        mods: fluor::event::ModifiersState,
        ctx: &mut Context,
    ) -> EventResponse {
        // THE FRONT PAGE (front.rs) is for the eye alone: until the launch's load lands there is nothing behind the list to act on, so a release in that second does nothing.
        if self.front.is_some() {
            return EventResponse::Handled;
        }
        // WAVE overlay controls are now retained Buttons (wave_action/decline/start) — their activation rides `dispatch_release` + the `take_click` poll in the Released and key paths (`dispatch_wave_button_clicks`), NOT this hit-id branch. Nothing to do here.

        // The pill under the Security page's handle box (an unbind or a shred asked): the typed handle's proof runs off this thread; the Depart machine decides an unbind (release_unbind in the tick), the proof matched decides a shred (security_verify_drain).
        if self.security_box_open() && self.release_confirm_base != HIT_NONE && hit_id == self.release_confirm_base {
            self.security_box_submit();
            self.core.mark_dirty();
            ctx.window.request_redraw();
            return EventResponse::Handled;
        }

        // Unattended-confirm (Security page) ARM/DISARM/cancel — dispatched HERE, at the top of on_activate, BEFORE any state gate. (These pills previously sat inside the `AppState::Conversation` block and so never fired on the Settings page — the arm click reached on_activate but was skipped.)
        if self.unattended_confirm.is_some() {
            if self.unattended_confirm_base != HIT_NONE && hit_id == self.unattended_confirm_base {
                self.handle_gate_submit();
                self.core.mark_dirty();
                ctx.window.request_redraw();
                return EventResponse::Handled;
            }
            if self.unattended_confirm_base != HIT_NONE
                && hit_id == (self.unattended_confirm_base + 1)
            {
                self.unattended_confirm = None;
                self.unattended_confirm_failed = false;
                self.change_focus(None);
                self.core.mark_dirty();
                ctx.window.request_redraw();
                return EventResponse::Handled;
            }
        }
        // THE CAMERA CYCLE (Nick 2026-10-14: "ideally it cycles thru all when I tap on my preview"): a tap on the beam's self-view inset moves the phone to its next camera — front, then each back lens widest to longest, then front again.
        // Every platform since 2026-10-17 (Nick: "cycle thru cameras on all platforms, not just Android"): a desktop moves to its next camera and restarts the sender on it.
        if hit_id == self.beam_self_hit && self.beam_self_hit != HIT_NONE && self.beam_self_rect.is_some() {
            crate::log("BEAM: self-view tapped — next camera");
            self.cycle_beam_camera();
            ctx.window.request_redraw();
            return EventResponse::Handled;
        }
        // Avatar tap on Ready dispatches to the image picker — not a Widget, just a hit-stamp in chrome.hit_test_map. Drops focus first because the picker overlays the whole UI.
        if hit_id == self.avatar_hit_id
            && matches!(self.state, AppState::Ready)
            && self.avatar_hit_id != HIT_NONE
        {
            // Naming a new atom, the avatar is the create pill (render.rs): its tap founds the atom with the picked friends.
            if self.atom_naming {
                self.submit_new_atom();
                ctx.window.request_redraw();
                return EventResponse::Handled;
            }
            self.change_focus(None);
            // Android: a tap opens the system image picker directly (the picker IS the update mechanism — tapping the grey circle is self-evident, so no on-screen prompt). Desktop: no picker — the avatar updates by drag/drop — the tap is swallowed here.
            #[cfg(target_os = "android")]
            {
                self.avatar_pick_for = None;
                self.pending_picker_request = true;
            }
            ctx.window.request_redraw();
            return EventResponse::Handled;
        }

        // "Copy words" on the JOIN words screen: space-separated (the AddDevice entry tokenizes either form; spaces read naturally in an email/messenger paste). The words are a short-lived pairing secret for OUR OWN fleet — sharing them over a channel the user trusts is theirs to judge; the bind still requires the sponsor device to confirm.
        if hit_id == self.join_copywords_hit_id && self.join_copywords_hit_id != HIT_NONE {
            if let Some(words) = self.add_join_words.clone() {
                // camelCase → space-separated, same split the words screen renders.
                let mut spaced = String::with_capacity(words.len() + 24);
                for c in words.chars() {
                    if c.is_ascii_uppercase() && !spaced.is_empty() {
                        spaced.push(' ');
                    }
                    spaced.push(c);
                }
                if self.copy_to_clipboard(&spaced) {
                    self.join_words_copied = true;
                }
            }
            ctx.window.request_redraw();
            return EventResponse::Handled;
        }

        // Yes under a pick ("Is your new device bright green?"): the add starts in the background and the screen returns to the Fleet page.
        if hit_id == self.add_select_hit_id && self.add_select_hit_id != HIT_NONE && matches!(self.state, AppState::AddDevice) {
            self.add_step(fgtw::flow::Event::User(fgtw::flow::UserOp::Yes));
            ctx.window.request_redraw();
            return EventResponse::Handled;
        }
        // No under it: back to the list, nothing to undo (nothing was bound).
        if hit_id == self.add_select_no_hit_id && self.add_select_no_hit_id != HIT_NONE && matches!(self.state, AppState::AddDevice) {
            self.add_step(fgtw::flow::Event::User(fgtw::flow::UserOp::No));
            ctx.window.request_redraw();
            return EventResponse::Handled;
        }

        // The JOIN screen's "Not in range? Show words to copy/paste or dictate": the Join machine shows the words and gives fgtw.org's registry the request at once (the explicit edge).
        if hit_id == self.join_mailbox_hit_id && self.join_mailbox_hit_id != HIT_NONE {
            if self.join_asking() {
                self.join_step(fgtw::flow::Event::User(fgtw::flow::UserOp::ShowWords));
                ctx.window.request_redraw();
            }
            return EventResponse::Handled;
        }

        // The joiner's log, sent before it is in the fleet (admitted by its own binding request).
        if hit_id == self.join_sendlog_hit_id && self.join_sendlog_hit_id != HIT_NONE {
            if self.join_asking() && !self.log_submit_inflight {
                self.spawn_log_submit(String::new());
                ctx.window.request_redraw();
            }
            return EventResponse::Handled;
        }

        // Retry pill on the Locked dead-end: the user claims a sibling has unlocked this device, so return to the normal bound-resume entry and let the standard attest re-ask the worker. The handle is typed only on that standard screen — the dead-end itself never invites input (a locked device must not prompt for the root secret).
        if hit_id == self.locked_retry_hit
            && self.locked_retry_hit != HIT_NONE
            && matches!(self.state, AppState::Launch(LaunchState::Locked))
        {
            crate::log(
                "LOCKED: user claims an unlock — returning to the resume screen for a fresh attest",
            );
            self.enter(LaunchState::Fresh);
            self.refocus_handle_select_all();
            ctx.window.request_redraw();
            return EventResponse::Handled;
        }

        // "Start fresh (wipe this device)" on the JOIN words screen — a removed device's self-clean path. Two-tap confirm → full clean (nuke vault + clear session), leaving a blank slate ready to attest fresh or join another fleet.
        if hit_id == self.join_startfresh_hit_id && self.join_startfresh_hit_id != HIT_NONE {
            if self.join_startfresh_armed {
                self.join_startfresh_armed = false;
                self.end_add_device_flow(); // leave JOIN mode before wiping
                self.clean_device_for_reuse();
            } else {
                self.join_startfresh_armed = true;
            }
            ctx.window.request_redraw();
            return EventResponse::Handled;
        }

        // Candidate-row tap on the AddDevice screen (BLE / list select): a pick, not an add; the picked device is told and should turn green, and Yes under it adds.
        if self.add_candidate_hit_base != HIT_NONE
            && matches!(self.state, AppState::AddDevice)
            && self.add_view.as_ref().is_some_and(|v| v.selected.is_none())
            && hit_id >= self.add_candidate_hit_base
            && hit_id < (self.add_candidate_hit_base + 7)
        {
            let idx = (hit_id - self.add_candidate_hit_base) as usize;
            // Filter identically to the render: only the machine's pickable rows are tap targets (a flooded registry never populates a tappable row).
            let device = self
                .add_view
                .as_ref()
                .and_then(|v| v.rows.iter().filter(|r| r.pickable).nth(idx).map(|r| r.device));
            if let Some(device) = device {
                // A pick, not a bind (owner 2026-11-10): the device is told and should turn green; Yes under it adds.
                self.add_step(fgtw::flow::Event::User(fgtw::flow::UserOp::Touch { device }));
                ctx.window.request_redraw();
                return EventResponse::Handled;
            }
        }

        // Back button — Conversation and Add-device both return to the contact list; the conversation panel returns to its conversation (a Person page to Bonds). Navigation is a dedicated control; the orb is settings-only.
        if hit_id == self.back_btn_hit_id && self.back_btn_hit_id != HIT_NONE {
            // Leaving a screen deselects whatever textbox held focus (clears its glow + selection) — page changes never carry focus across.
            self.change_focus(None);
            if matches!(self.state, AppState::ConversationPanel(_)) {
                self.leave_conversation_panel();
                ctx.window.request_redraw();
                return EventResponse::Handled;
            }
            if matches!(self.state, AppState::Conversation) {
                self.core.broadcast_focus_claim(false);
                self.state = AppState::Ready;
                self.set_active_conversation(None);
                // Leaving the conversation stops a playing wave (Nick 2026-09-10: "when you navigate back to contacts the playback needs to stop").
                self.wave_playback = None;
                self.wave_playback_hash = None;
                ctx.window.request_redraw();
                return EventResponse::Handled;
            }
            if matches!(self.state, AppState::AddDevice) {
                // Cancel returns to the Fleet page the flow came from.
                self.end_add_device_flow();
                self.refresh_fleet_retired();
                self.state = AppState::Settings(SettingsPage::Fleet);
                ctx.window.request_redraw();
                return EventResponse::Handled;
            }
            if matches!(self.state, AppState::Settings(_)) {
                self.change_focus(None);
                // Back returns to the screen the orb opened settings FROM: Ready when attested, else the Launch/attest screen (pre-attest the orb opens About/Updates over Launch, so back must land there, not a Ready that doesn't exist yet).
                if self.core.signed_in() {
                    self.state = AppState::Ready;
                } else {
                    let phase = self.core.not_signed_in_phase();
                    self.enter(phase);
                }
                ctx.window.request_redraw();
                return EventResponse::Handled;
            }
        }

        // The conversation panel (docs/conversations.md Phase 1): the rail, the pills, and the Bonds rows — conv_panel.rs.
        if self.on_conversation_panel_hit(hit_id) {
            ctx.window.request_redraw();
            return EventResponse::Handled;
        }

        if let AppState::Settings(page) = self.state {
            if self.settings_nav_base != HIT_NONE
                && hit_id >= self.settings_nav_base
                && hit_id < (self.settings_nav_base + SettingsPage::ALL_OCTOPUS.len() as HitId)
            {
                let idx = (hit_id - self.settings_nav_base) as usize;
                if let Some(p) = self.settings_pages().get(idx).copied() { // (hit past the list — see above)
                    self.open_settings_page(p);
                    ctx.window.request_redraw();
                }
                return EventResponse::Handled;
            }
            if self.settings_btn_base != HIT_NONE
                && hit_id >= self.settings_btn_base
                // 64: the Fleet page's slot map bands: 1 Approve and 2 Deny on the pending departure request, 16+ row tap-copy, 24+ Release, 32+ Lock-out, 40+ Unlock, 56+ Rename (six rows each; 48+ is free since the per-card approve went, 2026-11-10). A pill whose id falls outside this window paints its press but never dispatches; bump the cap with every new band.
                && hit_id < (self.settings_btn_base + SETTINGS_PILL_SLOTS)
            {
                let slot = hit_id - self.settings_btn_base;
                if page == SettingsPage::Fleet {
                    if slot == 0 {
                        // "Add device" pill → the pairing-words flow.
                        self.open_add_device_flow();
                    } else if slot == 1 {
                        // The departure request's "Approve" (owner, 2026-11-10: one press, no words): countersign and publish the consented Remove. The leaver completes its side when it observes itself de-folded.
                        self.approve_pending_departure();
                    } else if slot == 2 {
                        // The departure request's "Deny": the fleet is told, and this request's salt and stamp are refused for good.
                        self.deny_pending_departure();
                    } else if slot >= 56 {
                        // "Rename" on a device card → the card's name band becomes a textbox prefilled with the current name (Enter commits fleet-linked, Esc cancels).
                        let idx = (slot - 56) as usize;
                        let devices = self.fleet_device_rows();
                        if let Some((pk, _, _, _, name, _, _, _)) = devices.get(idx).cloned() { // WHY/PROOF: the device rows are rebuilt each frame; a hit from the frame the human saw can outlive a device leaving the list
                            let mut tb = Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.);
                            tb.set_text(&name, ctx.text);
                            let id = tb.hit_id();
                            self.fleet_rename = Some((pk, tb));
                            self.change_focus(Some(id));
                        }
                    } else if slot >= 40 {
                        // Locked sibling row's "Unlock" pill (two-tap): the owner's deliberate reversal. Same handle-confirmation shape as the lock — the confirm de-attests, the unlock fires only inside the next successful attest (pending_unlock), so it is proof-of-owner, and the handle is typed only on the standard attest screen.
                        let idx = (slot - 40) as usize;
                        let devices = self.fleet_device_rows();
                        if let Some((pk, false, _, false, name, _, _, _)) = devices.get(idx).cloned() { // WHY/PROOF: the device rows are rebuilt each frame; a hit from the frame the human saw can outlive a device leaving the list
                            if self.fleet_unlock_armed == Some(pk) {
                                self.fleet_unlock_armed = None;
                                let words = tr(Msg::ConfirmReinstate(&name)).into_owned();
                                self.confirm_by_attest(pk, name, true, words);
                            } else {
                                self.fleet_unlock_armed = Some(pk);
                            }
                        }
                    } else if slot >= 32 {
                        // Live sibling row's "Lock out" pill (two-tap): treat-as-stolen. The chain is untouched — the fleet-synced locked set + key rotation do all the work.
                        let idx = (slot - 32) as usize;
                        let devices = self.fleet_device_rows();
                        if let Some((pk, false, _, false, name, _, _, _)) = devices.get(idx).cloned() { // WHY/PROOF: the device rows are rebuilt each frame; a hit from the frame the human saw can outlive a device leaving the list
                            if self.fleet_lock_armed == Some(pk) {
                                self.fleet_lock_armed = None;
                                // The confirm DE-ATTESTS this device; the lock executes only inside the next successful attest (confirm_by_attest).
                                // Locking the LAST other live device leaves this one alone holding the fleet — if it is then lost while the lock stands, no member can ever sign the unlock (custodian supersession is the only exit, and it isn't built). Say so at the confirmation.
                                let other_live = devices
                                    .iter()
                                    .filter(|(rpk, is_self, _, retired, _, _, _, _)| {
                                        !*is_self
                                            && !*retired
                                            && *rpk != pk
                                            && !self.core.is_locked_device(rpk)
                                    })
                                    .count();
                                // A Photon on the alias alone is locked out for good and never reinstates anything, so its confirm says Lock out and carries no last-unlocker warning.
                                let words = if self.core.is_alias_only_device(&pk) { tr(Msg::ConfirmLockOut(&name)) } else { tr(Msg::ConfirmRevoke { name: &name, last_unlocker: other_live == 0 }) }.into_owned();
                                self.confirm_by_attest(pk, name, false, words);
                            } else {
                                self.fleet_lock_armed = Some(pk);
                            }
                        }
                    } else if slot >= 24 {
                        // Retired row's "Release" pill (two-tap): the OWNER frees the departed device's hardware brand — the second signature of the two-signature retire (the first was that device signing itself out). On success the pubkey joins the fleet-synced `fleet.released` setting so the row drops off every device; the chain rows themselves are permanent testimony, untouched.
                        let idx = (slot - 24) as usize;
                        let devices = self.fleet_device_rows();
                        if let Some((pk, _, _, true, name, _, _, _)) = devices.get(idx).cloned() { // WHY/PROOF: the device rows are rebuilt each frame; a hit from the frame the human saw can outlive a device leaving the list
                            if self.fleet_release_armed == Some(pk) {
                                self.fleet_release_armed = None;
                                let hp = self.core.our_handle_proof();
                                if let (Some(hp), Some(kp)) = (hp, self.core.device_keypair.clone()) {
                                    match crate::network::fgtw::fleet::release_device(&kp, &hp, &pk)
                                    {
                                        Ok(()) => {
                                            crate::logf!("FLEET: released the brand on {} — hardware free for a new identity", name);
                                            // Per-key entry, same shape as the locked set: concurrent releases of different brands commute instead of racing one LWW blob.
                                            self.core.settings_set(
                                                &format!("fleet.released.{}", hex::encode(pk)),
                                                vsf::VsfType::ke(pk.to_vec()),
                                            );
                                            self.core.fleet_retired.retain(|d| d != &pk);
                                            self.core.say(tr(fgtw::text::Msg::DeviceReleased(&name)).into_owned());
                                        }
                                        Err(e) => {
                                            crate::logf!(
                                                "FLEET: release failed ({}) — brand kept",
                                                e
                                            );
                                            self.core.say(tr(Msg::ReleaseFailed).into_owned());
                                        }
                                    }
                                }
                            } else {
                                self.fleet_release_armed = Some(pk);
                            }
                        }
                    } else if slot >= 16 {
                        // Device-row tap → copy that device's name to the clipboard.
                        let idx = (slot - 16) as usize;
                        let devices = self.fleet_device_rows();
                        if let Some((_pk, _is_self, _online, _retired, name, _link, _tier, _about)) =
                            devices.get(idx)
                        {
                            let name = name.clone();
                            if self.copy_to_clipboard(&name) {
                                self.core.say(tr(Msg::CopiedName(&name)).into_owned());
                            }
                        }
                    } else if slot >= 8 {
                        // Bridge pill on an online sibling row → open a command conversation with THAT device (chat-as-shell: type `$ cmd`).
                        let idx = (slot - 8) as usize;
                        let devices = self.fleet_device_rows();
                        if let Some((pk, _, _, _, _, _, _, _)) = devices.get(idx).cloned() { // WHY/PROOF: the device rows are rebuilt each frame; a hit from the frame the human saw can outlive a device leaving the list
                            self.open_bridge_conversation(pk);
                        }
                    }
                    // (Slots 1 and 2 are the departure request's Approve and Deny; Rename moved onto each device card at band 56+i. Remove-other stays retired: sovereign records, self-signed departure only.)
                } else if page == SettingsPage::Security {
                    if slot >= super::security::SECURITY_ROW_SLOT0 {
                        // The shared rows (fgtw::security): lock, each other device's revoke or reinstate, shred, unbind this device; before attest the wipe alone.
                        self.security_tap((slot - super::security::SECURITY_ROW_SLOT0) as usize);
                    } else if slot == 4 {
                        // "Kill" (Nick 2026-09-10): the identity goes NOW and so does the process — no vault wipe, relaunch = re-attest. Android: the OS-held sticky session capsule would re-attest the next launch on its own, so Kotlin clears it and ends the process (poll code -2); the desktop exits here.
                        // The reboot capsule goes first (Nick 2026-12-08: "delete, then kill"): with "Auto-attest on reboot" on, the next start opened it and attested again with no handle typed, so Kill ended the process and nothing else.
                        // The toggle stays as it is: the next typed attest writes a fresh capsule.
                        if let Some(v) = crate::storage::device_vault() {
                            crate::log_err!(v.delete_device(PhotonApp::REBOOT_CAPSULE_ENTRY), "the reboot capsule removal on kill");
                        }
                        tohu::clear_session();
                        self.core.session = None;
                        self.core.private_s = crate::crypto::blind::PrivateS::None;
                        { let phase = self.core.not_signed_in_phase(); self.enter(phase); }
                        self.clear_handle_for_reproof();
                        crate::log("SECURITY: kill — session cleared, vault kept; ending the process");
                        // Kill ends Photon on this device: the lifeline's watcher is stopped first, or it would take the lock and run headless within seconds.
                        #[cfg(any(target_os = "linux", target_os = "macos"))]
                        crate::platform::lifeline::stand_down();
                        crate::flush_log_buffer();
                        #[cfg(target_os = "android")]
                        {
                            self.core.pending_broadcast_signal = -2;
                        }
                        #[cfg(not(target_os = "android"))]
                        std::process::exit(0);
                    } else if slot == 5 {
                        // Device remote control (the Shell switch of UPW-027, widened 2026-12-08): device-local, off by default.
                        // A tap does not flip it: it opens the handle gate, and the proven handle carries the change (the verdict drain in the tick).
                        let on = !self.core.bridge_shell;
                        self.unattended_confirm = Some(on);
                        self.confirm_switch = super::GatedSwitch::RemoteControl;
                        self.unattended_confirm_failed = false;
                        if let Some(tb) = self.unattended_confirm_tb.as_mut() {
                            tb.clear();
                            let id = tb.hit_id();
                            self.change_focus(Some(id));
                        }
                    } else if slot == super::security::SECURITY_SHELL_SLOT {
                        // The remote shell (owner 2026-12-30): as the switches beside it, a tap opens the handle gate and the proven handle carries the change.
                        // It turns on only while remote control is on, and off at any time (the pill is drawn disabled otherwise; this is the same test, since a hit map can be stale by a frame).
                        #[cfg(all(unix, not(target_os = "android")))]
                        if self.core.bridge_shell || self.core.remote_shell {
                            let on = !self.core.remote_shell;
                            self.unattended_confirm = Some(on);
                            self.confirm_switch = super::GatedSwitch::Shell;
                            self.unattended_confirm_failed = false;
                            if let Some(tb) = self.unattended_confirm_tb.as_mut() {
                                tb.clear();
                                let id = tb.hit_id();
                                self.change_focus(Some(id));
                            }
                        }
                    } else if slot == 7 {
                        // Root for remote commands: as the switch above, a tap opens the handle gate and the proven handle carries the change; turning it on then puts the computer's own administrator prompt up.
                        #[cfg(any(target_os = "linux", target_os = "macos"))]
                        {
                            let on = !self.core.bridge_root;
                            self.unattended_confirm = Some(on);
                            self.confirm_switch = super::GatedSwitch::Root;
                            self.unattended_confirm_failed = false;
                            if let Some(tb) = self.unattended_confirm_tb.as_mut() {
                                tb.clear();
                                let id = tb.hit_id();
                                self.change_focus(Some(id));
                            }
                        }
                    } else if slot == 6 {
                        // "Copy, then release" / "Stop waiting" (holdings.rs, removal safety phase 3): drawn under Release while something exists only here. Slot 6: slot 5 is the Shell switch, which took every tap on this pill before (both read slot 5, the Shell arm first).
                        self.holdings_copy_then_release_tap();
                    }
                } else if page == SettingsPage::You {
                    if slot == 0 {
                        // "Update" → persist every field fleet-wide as `profile.<id>` settings, in ONE batched push (not one push per field).
                        self.save_you_profile();
                    } else if slot == 1 {
                        // "Change avatar…" — Android hands us the system image picker; desktop is drag/drop ONLY (no file-picker), so the pill just tells the user how.
                        #[cfg(target_os = "android")]
                        {
                            self.change_focus(None);
                            self.avatar_pick_for = None;
                            self.pending_picker_request = true;
                        }
                        #[cfg(not(target_os = "android"))]
                        {
                            self.core.say(tr(Msg::DragDropAvatar).into_owned());
                        }
                    } else if slot == 2 {
                        // "Add" → register the typed label as a custom field (e.g. "Address 2") and append its box.
                        self.add_custom_field();
                    }
                } else if page == SettingsPage::Language {
                    // One tap per language button — adopt, write into the identity space, refresh constructor-frozen labels; the next paint re-translates everything else thru tr().
                    // The slot is a position in ALL (DISPLAY order), so it resolves thru ALL — not thru from_index, which reads the stable STORAGE order. The two coincided only while ALL happened to be sorted by index; the moment the picker is re-sorted (alphabetical by autonym, say) a from_index lookup would select a different language than the one tapped.
                    let n = crate::ui::lang::Lang::ALL.len() as HitId;
                    if slot < n {
                        let l = crate::ui::lang::Lang::ALL[slot as usize];
                        if l != crate::ui::lang::lang() {
                            crate::ui::lang::set_lang(l);
                            self.core.set_pref(crate::network::fgtw::alias::Prefs { base: None, lang: Some(l.iso()) });
                            self.relabel_for_language();
                        }
                    }
                } else if page == SettingsPage::Updates {
                    use crate::network::updates::Channel;
                    // The two channel buttons install the version they already show (from the page-open auto-check). An "Already on …" button is inert — spawn_update_apply no-ops when the row equals ours.
                    // A press is the human's decision (Nick 2026-11-06: "manual update should just ... update"): it swaps now, past every hold, and an update already downloaded and waiting is swapped in rather than fetched again.
                    #[cfg(target_os = "android")]
                    let staged = self.pending_apk_install.is_some();
                    #[cfg(not(target_os = "android"))]
                    let staged = self.core.update_reexec.is_some();
                    if staged && (slot == 1 || slot == 2) {
                        self.update_pressed = true;
                        #[cfg(target_os = "android")]
                        {
                            self.pending_apk_manual = true;
                        }
                        self.core.update_reexec_held_logged = false;
                        crate::log("UPDATE: pressed with an update already downloaded — swapping now");
                    } else if slot == 1 {
                        self.update_pressed = true;
                        self.spawn_update_apply(Channel::Release);
                    } else if slot == 2 {
                        self.update_pressed = true;
                        self.spawn_update_apply(Channel::Dev);
                    }
                } else if page == SettingsPage::Wave {
                    // 0 quieter · 1 louder · 2 measure now · 8+i forget the i-th listed mic.
                    match slot {
                        0 => self.core.step_rx_trim(-1),
                        1 => self.core.step_rx_trim(1),
                        2 => self.start_voice_measure(),
                        20 => self.toggle_mic_test(),
                        21 => self.core.cycle_mic(),
                        22 => self.core.cycle_speaker(),
                        8..=13 => {
                            let mic = self.wave_profiles.get((slot - 8) as usize).map(|p| p.0.clone());
                            if let Some(mic) = mic {
                                self.forget_voice_profile(&mic);
                            }
                        }
                        _ => {}
                    }
                    self.core.mark_dirty();
                    ctx.window.request_redraw();
                } else if page == SettingsPage::Vault {
                    if slot == 0 {
                        self.request_vault_stats();
                        self.compute_vault_breakdown();
                        ctx.window.request_redraw();
                    } else if (1..=7).contains(&slot) {
                        // Breakdown filter pills: everything / waves / pictures / songs / files / kept, and beams (slot 7, drawn after waves).
                        use super::VaultFilter;
                        self.vault_filter = [VaultFilter::All, VaultFilter::Waves, VaultFilter::Pictures, VaultFilter::Songs, VaultFilter::Files, VaultFilter::Kept, VaultFilter::Beams][(slot - 1) as usize];
                        self.compute_vault_breakdown();
                        ctx.window.request_redraw();
                    } else if slot == 8 || slot == 9 {
                        // What this device keeps: its own limits, or the fleet's (keep.rs).
                        self.set_keep_follow(slot == 9);
                        self.core.mark_dirty();
                        ctx.window.request_redraw();
                    }
                } else if page == SettingsPage::Octopus {
                    use super::render::{OCTOPUS_PILL_ALL, OCTOPUS_PILL_BUCKET0, OCTOPUS_PILL_FILTER, OCTOPUS_PILL_NUKE, OCTOPUS_PILL_REFRESH};
                    if slot == OCTOPUS_PILL_FILTER {
                        self.change_focus(None);
                        self.octopus_filter();
                    } else if slot == OCTOPUS_PILL_ALL {
                        if let Some(tb) = self.octopus_search_textbox.as_mut() {
                            tb.clear();
                        }
                        self.octopus_filter();
                    } else if slot == OCTOPUS_PILL_REFRESH {
                        self.octopus_armed = None;
                        self.octopus_refresh();
                    } else if slot == OCTOPUS_PILL_NUKE || slot >= OCTOPUS_PILL_BUCKET0 {
                        // The first tap arms the pill, the second on the same pill acts; the bucket is looked up by its slot in the view the page drew (a refresh can reorder it, and then the slot names nothing).
                        if self.octopus_armed != Some(slot) {
                            self.octopus_armed = Some(slot);
                        } else {
                            self.octopus_armed = None;
                            if slot == OCTOPUS_PILL_NUKE {
                                self.octopus_clear(None);
                            } else if let Some(name) = self.octopus_view.as_ref().and_then(|v| v.buckets.get((slot - OCTOPUS_PILL_BUCKET0) as usize)).map(|b| b.name.clone()) {
                                self.octopus_clear(Some(name));
                            }
                        }
                    }
                    self.core.mark_dirty();
                } else if page == SettingsPage::Ideas {
                    if slot == super::render::IDEAS_PILL_IDEA {
                        self.submit_gripe("idea");
                    } else if slot == super::render::IDEAS_PILL_FIX {
                        self.submit_gripe("fix");
                    }
                } else if page == SettingsPage::Diagnostics {
                    if slot >= super::render::DEBUG_PILL_SLOT0 && slot < super::render::DEBUG_PILL_SLOT0 + super::render::DEBUG_PILL_CHORDS.len() as HitId {
                        // The debug row: a pill IS the chord (see render.rs DEBUG ROW).
                        let key = super::render::DEBUG_PILL_CHORDS[(slot - super::render::DEBUG_PILL_SLOT0) as usize];
                        if let Some(ch) = key.chars().next() {
                            self.handle_chord_action(ch, ctx);
                        }
                        self.core.mark_dirty();
                    } else if slot == 3 {
                        // "View"/"Back" → in the record inspector, back to the list; else toggle the whole viewer.
                        if self.diag_log_inspect.is_some() {
                            self.diag_log_inspect = None;
                            self.diag_log_follow = true; // return pinned to the newest record
                        } else if self.diag_log_view {
                            self.diag_log_close();
                        } else {
                            self.diag_log_open();
                        }
                        self.core.mark_dirty();
                    } else if self.diag_log_view {
                        // The viewer replaces the Clear/Snapshot/Submit pills — their hit stamps can outlive a frame, and a stale tap must not clear or submit invisibly.
                    } else if slot == 0 {
                        // "Clear" → wipe the on-device log; the next line reopens a fresh, empty file.
                        crate::clear_log();
                        self.core.say(tr(Msg::LogCleared).into_owned());
                    } else if slot == 2 {
                        // "Submit" → upload the log + optional note to FGTW (outbound HTTPS, NAT-immune — works where P2P is failing, no USB pull needed).
                        // Greyed guard — the disabled pill stamps no hit id, but the hit map is a frame stale right after a success, so a fast second tap could still dispatch here. Same predicate as the render.
                        let submit_disabled = self.log_submit_inflight
                            || self.log_submitted_len == Some(crate::log_size_bytes());
                        if !submit_disabled {
                            let note: String = self
                                .settings_note_textbox
                                .as_ref()
                                .map(|tb| tb.chars.iter().collect())
                                .unwrap_or_default();
                            self.spawn_log_submit(note);
                        }
                    }
                } else if page == SettingsPage::About {
                    if slot == 3 {
                        // Version row tapped → toggle dozenal glyphs ↔ spelled-out voca words (+ the dozenal index).
                        self.about_version_spelled = !self.about_version_spelled;
                    } else if slot == 4 {
                        // The passless weblink → system browser, every platform thru the one opener (Android rides the Kotlin Intent bridge now).
                        open_url_in_browser("https://passless.org/");
                        crate::log("ABOUT: passless.org link tapped");
                    } else if slot == 5 && self.core.alias_alone() {
                        // Photon on the alias alone signs itself out (two taps): the list without it, then its state here discarded (alias.rs).
                        self.alias_sign_out_tap();
                    }
                } else if page == SettingsPage::Conversations {
                    // 0/1 = the default newcomer-history policy for groups we found (a linked fleet setting); 2.. = Mute pill per group row (this device only).
                    if slot == 0 || slot == 1 {
                        let from_gen = slot == 1;
                        if self.core.settings_set("molecule.history_from_genesis", vsf::VsfType::u(from_gen as usize, false)) {
                            crate::logf!("SETTINGS: molecule.history_from_genesis = {} (linked write)", from_gen);
                        }
                    } else if slot >= 2 {
                        if let Some(gid) = self.core.molecule_rosters.get((slot - 2) as usize).map(|(g, _)| *g) {
                            self.core.toggle_molecule_mute(gid);
                        }
                    }
                    ctx.window.request_redraw();
                } else if page == SettingsPage::Beam {
                    self.on_beam_pill(slot);
                } else if page == SettingsPage::Dozenal {
                    // The base pills (slots 0..=2): the render-edge static flips NOW so every number on screen switches base this frame, and the choice goes into the identity space, which every device of the person's follows.
                    // Historical order, matching the pills in render.rs (Nick 2026-09-30): arabic, hexadecimal, dozenal.
                    let pick = match slot {
                        0 => Some(crate::NumBase::Arabic),
                        1 => Some(crate::NumBase::Hex),
                        2 => Some(crate::NumBase::Dozenal),
                        _ => None,
                    };
                    if let Some(b) = pick {
                        if b != crate::num_base() {
                            crate::set_num_base(b);
                            self.core.set_pref(crate::network::fgtw::alias::Prefs { base: Some(b as u8), lang: None });
                        }
                    }
                    if slot == 5 {
                        // A tap anywhere within the dozenal index → the custodian riddle appears beneath it. One tap; session-permanent once found.
                        self.about_riddle_revealed = true;
                    }
                } else {
                    crate::logf!(
                        "settings-stub: pill {} on {} (no behaviour wired)",
                        slot,
                        format!("{:?}", page)
                    );
                }
                ctx.window.request_redraw();
                return EventResponse::Handled;
            }
        }

        // The title on ferros's title arc: its tap brings up the picker of every page, or puts it away.
        if hit_id == self.settings_title_hit && hit_id != HIT_NONE && self.title_arc_screen() {
            self.toggle_page_picker();
            ctx.window.request_redraw();
            return EventResponse::Handled;
        }

        // Orb tap (chrome app-icon) — a no-op widget, so intercept here. Destined for the settings/about/help panel; until that exists it carries the INTERIM add-device entry on Ready (AddDevice cancel is now the dedicated back button, not the orb). Routed by `on_orb_click`.
        let orb_id = self.chrome.as_ref().map(|c| c.app_icon_btn.id());
        // Not while the wave panel owns the device: the orb's hit is laid with the chrome, in front of the panel, and its page change would land under the panel unseen (the panel is left thru ‹ Contact, Escape or Hang up).
        if Some(hit_id) == orb_id && hit_id != HIT_NONE && !self.wave_screen() && self.on_orb_click(ctx.text) {
            ctx.window.request_redraw();
            return EventResponse::Handled;
        }

        // INVITATION rows (docs/conversations.md): Bind (slot 2k) or Decline (2k + 1) on the open offer row k names — the consent, or the undo.
        if matches!(self.state, AppState::Ready) && self.invite_hit_base != HIT_NONE && hit_id >= self.invite_hit_base && hit_id < self.invite_hit_base + 32 {
            let k = (hit_id - self.invite_hit_base) as usize;
            if let Some(gid) = self.core.bond_offers.get(k / 2).filter(|o| !o.accepted).map(|o| o.molecule_id) {
                if k % 2 == 0 {
                    self.core.bind_offer(gid);
                } else {
                    self.core.decline_offer(gid);
                }
            }
            self.core.mark_dirty();
            ctx.window.request_redraw();
            return EventResponse::Handled;
        }
        // Ready filter strip (docs/conversations.md D2, D8): two buttons — the filter, cycling All → People → Atoms → Molecules (→ Invitations while any wait), and New atom.
        if matches!(self.state, AppState::Ready)
            && self.ready_filter_base != HIT_NONE
            && hit_id >= self.ready_filter_base
            && hit_id < (self.ready_filter_base + 2)
        {
            let k = hit_id - self.ready_filter_base;
            match k {
                0 => {
                    let waiting = self.core.bond_offers.iter().any(|o| !o.accepted);
                    self.ready_filter = self.ready_filter.next(waiting);
                }
                _ => {
                    // NEW ATOM: the search box becomes the title box; the plus (or Enter) founds it. Tapping again cancels.
                    self.atom_naming = !self.atom_naming;
                    self.atom_picks.clear();
                    if let Some(tb) = self.contacts_textbox.as_mut() {
                        tb.clear();
                    }
                    if self.atom_naming {
                        let id = self.contacts_textbox.as_ref().map(|t| t.hit_id());
                        self.change_focus(id);
                    }
                }
            }
            self.contacts_scroll = 0;
            self.core.mark_dirty();
            ctx.window.request_redraw();
            return EventResponse::Handled;
        }

        // Group row tap (docs/molecules.md §10.5) — hit IDs in [molecule_hit_base, molecule_hit_base + 64).
        if matches!(self.state, AppState::Ready)
            && self.molecule_hit_base != HIT_NONE
            && hit_id >= self.molecule_hit_base
            && hit_id < (self.molecule_hit_base + 64)
        {
            let gi = (hit_id - self.molecule_hit_base) as usize;
            if gi < self.core.molecule_rosters.len() {
                crate::logf!("group-tap: opening \"{}\"", self.core.molecule_rosters[gi].1.title());
                self.enter_molecule(gi);
                ctx.window.request_redraw();
                return EventResponse::Handled;
            }
        }

        // Contact row tap — hit IDs in [contact_hit_base, contact_hit_base + 255].
        if matches!(self.state, AppState::Ready)
            && self.contact_hit_base != HIT_NONE
            && hit_id >= self.contact_hit_base
            && hit_id < (self.contact_hit_base + 256)
        {
            let ci = (hit_id - self.contact_hit_base) as usize;
            if ci < self.core.contacts.len() {
                // Naming a new atom the list is the member picker: a tap checks or unchecks the friend, opening nothing.
                if self.atom_naming {
                    let party = self.core.contacts[ci].handle_hash;
                    match self.atom_picks.iter().position(|p| *p == party) {
                        Some(i) => {
                            self.atom_picks.remove(i);
                        }
                        None => self.atom_picks.push(party),
                    }
                    self.core.mark_dirty();
                    ctx.window.request_redraw();
                    return EventResponse::Handled;
                }
                // PEOPLE lists people, not conversations (Nick 2026-10-29: "people shows atoms and molecules"): a person tapped there opens their page, where Message opens the two of you.
                if self.ready_filter == ReadyFilter::People {
                    crate::logf!("contact-tap: opening the person page of '{}'", self.core.contacts[ci].display_name());
                    self.open_person_page(ci);
                    ctx.window.request_redraw();
                    return EventResponse::Handled;
                }
                crate::logf!(
                    "contact-tap: opening conversation with '{}'",
                    self.core.contacts[ci].display_name()
                );
                // Everywhere else a contact row IS the conversation of exactly the two of you: open it, founding it over the bond when there is none yet.
                if self.core.contacts[ci].friendship_id.is_none() {
                    self.core.found_pair_conversation(ci);
                }
                self.enter_pair_conversation(ci);
                ctx.window.request_redraw();
                return EventResponse::Handled;
            }
        }

        // Message-row tap (conversation) — toggle that message's details strip (direction, age, delivery, copy). The copy pill copies the message text via the platform clipboard (arboard / Kotlin poll bridge).
        if matches!(self.state, AppState::Conversation) && !self.wave_screen() && self.msg_hit_base != HIT_NONE {
            if hit_id == self.msg_copy_id && hit_id != HIT_NONE {
                if let Some((sci, ts, out)) = self.strip_target() {
                    let text_opt = self.core.conv_by_id(sci).and_then(|v| {
                        v.messages
                            .iter()
                            .find(|m| m.timestamp == ts && m.is_outgoing == out)
                            .map(display_content)
                    });
                    if let Some(text) = text_opt {
                        if self.copy_to_clipboard(&text) {
                            crate::log("msg-details: message text copied");
                            // Pill flips green + "copied" on this message's strip alone — event-cleared when the selection moves/closes.
                            self.selected_msg_copied = Some((sci, ts, out));
                            self.core.mark_dirty();
                        }
                    }
                }
                ctx.window.request_redraw();
                return EventResponse::Handled;
            }
            // Details-strip reaction row: ranked glyph pills + the circled "+" on the selected message. Tap your current glyph = retract; another = replace; "+" arms the compose box as the picker.
            if self.react_strip_base != HIT_NONE
                && hit_id >= self.react_strip_base
                && hit_id < (self.react_strip_base + 10)
            {
                let slot = (hit_id - self.react_strip_base) as usize;
                if let Some((sci, ts, _)) = self.strip_target() {
                    if slot == 9 {
                        // The circled "+": type anything, send commits it as the reaction.
                        self.compose_react_to = Some(ts);
                        self.compose_reply_to = None;
                        self.compose_edit_of = None;
                        if let Some(tb) = self.message_textbox.as_mut() {
                            tb.clear();
                            let id = tb.hit_id();
                            self.change_focus(Some(id));
                        }
                        self.selected_msg = None;
                        self.core.mark_dirty();
                    } else if let Some(glyph) = self.react_strip_glyphs.get(slot).cloned() {
                        let ours: Option<String> =
                            self.core.conv_by_id(sci).and_then(|v| v.current_reaction(ts, true));
                        let toggled_off = ours.as_deref() == Some(glyph.as_str());
                        let body = if toggled_off {
                            String::new()
                        } else {
                            glyph.clone()
                        };
                        if self.core.send_in_conversation(sci, &body, Some((crate::types::RefKind::React, ts))) && !toggled_off
                        {
                            self.core.stamp_react_used(&glyph);
                        }
                        self.selected_msg = None;
                        self.core.mark_dirty();
                    }
                    ctx.window.request_redraw();
                    return EventResponse::Handled;
                }
            }

            // Details-strip action row: reply / edit / resend / delete on the selected message.
            if self.msg_action_base != HIT_NONE
                && hit_id >= self.msg_action_base
                && hit_id < (self.msg_action_base + 16)
            {
                let slot = hit_id - self.msg_action_base;
                // STOP (slot 5, the bridge locus strip's pill): no selected row needed — it always targets the in-flight command; each press escalates the signal.
                if slot == 5 {
                    if let Some(ci) = self.core.active_contact() {
                        self.core.bridge_send_interrupt(ci);
                    }
                    ctx.window.request_redraw();
                    return EventResponse::Handled;
                }
                if let Some((sci, ts, out)) = self.strip_target() {
                    match slot {
                        // LOFT (slot 12): shred the LOCAL blob only — no tombstone, no marker, no sibling push; the row stays and its pill flips to fetch. Incoming pigeons only (the sender's fleet holds the original).
                        12 => {
                            let names = self
                                .core.conv_by_id(sci)
                                .and_then(|c| c.messages.iter().find(|m| m.timestamp == ts && m.is_outgoing == out && !m.is_outgoing && !m.deleted))
                                .and_then(|m| m.file.as_ref().map(|f| f.stored_names()));
                            if let Some(names) = names {
                                queue_job(&self.core.attach_job_tx, move || names.iter().for_each(crate::storage::blob_delete));
                                crate::log("msg-details: pigeon lofted — local bytes dropped, the row and re-fetch stay");
                            }
                            self.core.mark_dirty();
                        }
                        // PLAY/STOP for a music pigeon (slot 9) — the action-row twin of the wave card's glyph.
                        // PLAY / STOP the wave's recording (slot 11): the only way a wave starts playing.
                        11 => {
                            // The RECORDING row specifically ("wave.audio") — three rows reference a wave (the recording, our wave.env, the PEER's wave.env off the friend chain), and the first-match finder used to grab an env row in the minute before the transcode landed, toasting "fetching from your devices" at a wave whose recording was right here (Nick, 2026-09-13).
                            let rec_hash = self.core.conv_by_id(sci).and_then(|v| {
                                v.messages.iter().find(|m| !m.deleted && matches!(m.reference, Some((crate::types::RefKind::Wave, t)) if t == ts) && m.is_wave_recording()).and_then(|m| m.file_parts().map(|(h, _, _)| h))
                            });
                            if let Some(hash) = rec_hash {
                                if crate::storage::blob_present(&hash) {
                                    // Playing this one: the pill is Stop. Otherwise Play opens the replayed wave screen (replay.rs) and starts it.
                                    if self.wave_playback_hash == Some(hash) { self.toggle_recording_playback(hash); } else { self.open_replay(hash); }
                                } else {
                                    self.core.attach_fetch_in(sci, &hash);
                                    self.core.say(tr(Msg::FetchingFromDevices).into_owned());
                                }
                            }
                            self.core.mark_dirty();
                        }
                        9 => {
                            if let Some(hash) = self.core.conv_by_id(sci).and_then(|c| c.messages.iter().find(|m| m.timestamp == ts && m.is_outgoing == out)).and_then(|m| m.file_parts()).map(|(h, _, _)| h) {
                                match self.music_play.as_ref().filter(|m| m.hash == hash) {
                                    Some(m) => m.toggle(),
                                    None => {
                                        let dur = self.wave_env.get(&hash).and_then(|o| o.as_ref()).and_then(|envs| envs.first()).map(|e| e.bins as f32 * e.samples_per_bin as f32 / e.sample_rate.max(1) as f32).unwrap_or(0.0); // WHY/PROOF: the sample rate is the envelope blob's header — file data; the duration divides by it
                                        let bytes = self.core.messenger_root().and_then(|seed| crate::storage::blob_load(&seed, &hash));
                                        self.music_play = bytes.and_then(|b| super::music_play::MusicPlay::start(hash, b, dur));
                                    }
                                }
                                self.core.mark_dirty();
                            }
                        }
                        // ★ toggle (slot 10): stamp the toggle with now — larger |osc| wins the merge, so the latest choice propagates fleet-wide.
                        10 => {
                            if let Some(conv) = self.core.conv_by_id_mut(sci) {
                                if let Some(m) = conv.messages.iter_mut().find(|m| m.timestamp == ts && m.is_outgoing == out) {
                                    let now = vsf::eagle_time_oscillations();
                                    m.star_osc = if m.star_osc > 0 { -now } else { now };
                                    let row = m.clone();
                                    conv.invalidate_digest();
                                    self.core.persist_and_push_rows(sci, std::slice::from_ref(&row));
                                }
                            }
                            self.core.mark_dirty();
                        }
                        // REPLY = a REFERENCE, never a quote: arm the target eagle_time; the compose strip shows the referenced message at half alpha, and the sent row carries only the reference — the renderer resolves it live, so a later edit of the target updates every reply pointing at it.
                        0 => {
                            // The reference is by eagle_time alone (either direction resolves it).
                            self.compose_reply_to = Some(ts);
                            self.compose_edit_of = None;
                            if let Some(tb) = self.message_textbox.as_mut() {
                                let id = tb.hit_id();
                                self.change_focus(Some(id));
                            }
                            self.selected_msg = None;
                            self.core.mark_dirty();
                        }
                        // EDIT = supersede-by-reference: prefill the box with the target's CURRENT body (respecting prior edits), arm the target, and the send button becomes a check mark. The original row never mutates — its content is braid key material (strands resolve stored content by eagle_time), so the correction rides as its own referencing row.
                        1 => {
                            let body: Option<String> = self.core.conv_by_id(sci).and_then(|v| {
                                v.latest_edit_for(ts).map(|(_, b)| b).or_else(|| {
                                    v.messages
                                        .iter()
                                        .find(|m| m.timestamp == ts && m.is_outgoing == out)
                                        .map(display_content)
                                })
                            });
                            if let (Some(b), Some(tb)) = (body, self.message_textbox.as_mut()) {
                                tb.clear();
                                tb.insert_str(&b, ctx.text);
                                let id = tb.hit_id();
                                self.change_focus(Some(id));
                                self.compose_edit_of = Some(ts);
                                self.compose_reply_to = None;
                                self.selected_msg = None;
                                self.core.mark_dirty();
                            }
                        }
                        // RESEND: manually re-fire an undelivered outgoing at its ORIGINAL timestamp (identity preserved — every member dedups + re-ACKs, so this is always safe), in any conversation; a device that cannot reach anyone re-pushes thru the fleet instead.
                        2 => {
                            let row = self.core.conv_by_id(sci).and_then(|v| v.messages.iter().find(|m| m.timestamp == ts && m.is_outgoing == out && !m.delivered).cloned());
                            if let Some(row) = row {
                                // A conversation with nobody else in it: delivery IS the disk write (write-confirm-then-send, 2026-08-21), so resend retries the SIGNALLED persist — the verdict flips it bright or toasts the refusal again. Re-pushing a never-durable row to siblings is exactly the amplification the law forbids.
                                let us = self.core.own_party_id();
                                let alone = us.is_some_and(|us| self.core.conv_by_id(sci).is_some_and(|v| v.remote_count(&us) == 0));
                                if alone {
                                    self.core.persist_conversation_signalled(sci, vec![ts]);
                                    self.core.say(tr(Msg::RewritingVault).into_owned());
                                } else if self.core.retransmit_row(sci, ts) {
                                    self.core.say(tr(Msg::ResentOnChain).into_owned());
                                } else {
                                    self.core.push_conversation_rows_to_siblings(sci, std::slice::from_ref(&row), None);
                                    self.core.say(tr(Msg::RepushedFleet).into_owned());
                                }
                            }
                        }
                        // SAVE / FETCH (attachments): blob held → write to Downloads; missing → ask friend + siblings over PT.
                        4 => {
                            let att = self
                                .core.conv_by_id(sci)
                                .and_then(|v| {
                                    v.messages
                                        .iter()
                                        .find(|m| m.timestamp == ts && m.is_outgoing == out)
                                })
                                .and_then(|m| m.file_parts());
                            let is_rec = self
                                .core.conv_by_id(sci)
                                .and_then(|v| v.messages.iter().find(|m| m.timestamp == ts && m.is_outgoing == out))
                                .is_some_and(|m| m.is_wave_recording());
                            if let Some((hash, name, _)) = att {
                                let held = crate::storage::blob_present(&hash);
                                // Opening moved to a tap on the visual itself (2026-09-12); this pill is the file verb: fetch, play a standalone recording, or save.
                                if !held {
                                    self.core.attach_fetch_in(sci, &hash);
                                    self.core.say(tr(Msg::FetchingFromDevices).into_owned());
                                } else if is_rec {
                                    // A kept wave recording — tap toggles play/stop on this very bubble (wave/playback.rs); the bubble label shows ■ progress while it plays. No more force-close to stop (field 2026-09-08).
                                    // Playing this one: the pill is Stop. Otherwise Play opens the replayed wave screen (replay.rs) and starts it.
                                    if self.wave_playback_hash == Some(hash) { self.toggle_recording_playback(hash); } else { self.open_replay(hash); }
                                } else {
                                    match self.core.attach_save(&name, &hash) {
                                        Ok(dest) => {
                                            self.core.say(tr(Msg::SavedTo(&dest)).into_owned());
                                            crate::logf!("attach: saved to {}", dest);
                                        }
                                        Err(super::attachments::SaveMiss::Cancelled) => {}
                                        Err(super::attachments::SaveMiss::Failed) => {
                                            // Named in the log (2026-10-07): a held-looking file that will not save was a toast and nothing else, so a report of "it won't fetch" left no trace to read.
                                            crate::logf!("attach: save of {}… failed — the blob reads as held but did not land", hex::encode(&hash[..4]));
                                            self.core.say(tr(Msg::SaveFailed).into_owned());
                                        }
                                    }
                                }
                            }
                        }
                        // DELETE: arm the deferred delete — the strip repaints "deleting…" THIS frame, and the tick performs the removal + mirror-verified persist after that frame painted (doing it synchronously here blocked the UI for the save's duration, reading as stuck). Tombstone caveat unchanged: until they exist, fleet sync can resurrect the row.
                        3 => {
                            self.pending_delete = Some(((sci, ts, out), false));
                        }
                        // EXPORT FLAVOUR chosen (slots 14.. = ExportFormat::ALL): decode the recording off the UI thread and hand the file to Downloads.
                        14 | 15 => {
                            let fmt = crate::wave::export::ExportFormat::ALL[(slot - 14) as usize];
                            self.wave_export_choosing = None;
                            self.wave_export_start(sci, ts, fmt);
                        }
                        // WAVE BACK (the wave card's option): place a wave to this conversation's contact; the strip closes.
                        6 => {
                            self.selected_msg = None;
                            if let Some(ci) = self.core.pair_contact_of(sci) { self.request_wave(super::wave_ui::GrantIntent::Place { ci, beam: false }); }
                            self.core.mark_dirty();
                        }
                        // The wave card's recording options: SAVE (blob held → Downloads) or FETCH (missing → ask the fleet), and REPLICATE (a fleet-internal fetch hint so every sibling holds the blob now, not on demand).
                        7 | 8 => {
                            // Same "wave.audio"-only selection as the play slot: export/replicate act on the recording, never a wave.env row that happens to reference the same wave.
                            let rec = self.core.conv_by_id(sci).and_then(|v| {
                                v.messages
                                    .iter()
                                    .filter(|m| !m.deleted && matches!(m.reference, Some((crate::types::RefKind::Wave, t)) if t == ts))
                                    .find(|m| m.is_wave_recording())
                                    .and_then(|m| m.file_parts().map(|(h, n, _)| (m.timestamp, h, n)))
                            });
                            if let Some((rec_ts, hash, _name)) = rec {
                                if slot == 7 {
                                    if crate::storage::blob_present(&hash) {
                                        // EXPORT asks which flavour (Nick 2026-09-28): the pill opens the format choice on this card; a second press closes it.
                                        self.wave_export_choosing = if self.wave_export_choosing == Some(ts) { None } else { Some(ts) };
                                    } else {
                                        self.core.attach_fetch_in(sci, &hash);
                                        self.core.say(tr(Msg::FetchingFromDevices).into_owned());
                                    }
                                } else {
                                    let hint = ChatMessage::new(String::new(), true).with_reference(crate::types::RefKind::FetchHint, rec_ts);
                                    let mut hint = hint;
                                    hint.notified = true;
                                    hint.delivered = true;
                                    if let Some(conv) = self.core.conv_by_id_mut(sci) {
                                        conv.insert_message_sorted(hint.clone());
                                    }
                                    self.core.persist_and_push_rows(sci, std::slice::from_ref(&hint));
                                    self.core.say(tr(Msg::ReplicatingToFleet).into_owned());
                                    crate::logf!("WAVE: replicate hint pushed for recording {}…", hex::encode(&hash[..4]));
                                }
                            }
                            self.core.mark_dirty();
                        }
                        _ => {}
                    }
                    self.core.mark_dirty();
                    ctx.window.request_redraw();
                }
                return EventResponse::Handled;
            }
            // The replayed wave screen's controls and tiles (replay.rs).
            if self.on_replay_hit(hit_id, x as f32) {
                ctx.window.request_redraw();
                return EventResponse::Handled;
            }
            // Viewer / reader pills: back, original (decode the file), save; the pane hit swallows.
            if self.viewer_base != HIT_NONE
                && (self.viewer.is_some() || self.reader.is_some())
                && hit_id >= self.viewer_base
                && hit_id < (self.viewer_base + 8)
            {
                match hit_id - self.viewer_base {
                    0 => {
                        self.close_viewers();
                    }
                    // The reader's second pill is Save, or "send as tuhinga" while a Markdown file waits on its sender (tuhinga.rs); the third is "send as file".
                    2 if self.reader.as_ref().is_some_and(|r| r.tuhinga.as_ref().is_some_and(|p| p.ask.is_some())) => self.tuhinga_send(true),
                    2 => self.viewer_save(),
                    4 => self.tuhinga_send(false),
                    _ => {}
                }
                ctx.window.request_redraw();
                return EventResponse::Handled;
            }
            // Link consent pills: Open / Copy / Cancel — every path closes the dialog (interaction-cleared, no timers).
            if self.link_consent_base != HIT_NONE
                && self.link_consent.is_some()
                && hit_id >= self.link_consent_base
                && hit_id < (self.link_consent_base + 3)
            {
                let dest = self.link_consent.take().unwrap_or_default();
                let slot = hit_id - self.link_consent_base;
                if slot == 0 {
                    crate::logf!("CHAT: link consent → open ({} bytes)", dest.len());
                    open_url_in_browser(&dest);
                } else if slot == 1 {
                    let ok = self.copy_to_clipboard(&dest);
                    crate::logf!("CHAT: link consent → copy ({})", if ok { "ok" } else { "failed" });
                }
                ctx.window.request_redraw();
                return EventResponse::Handled;
            }
            // A tap on a rendered link span opens the consent dialog INSTEAD of the row strip — checked before the row arm because the spans live inside row bands.
            if hit_id >= self.msg_hit_base && hit_id < (self.msg_hit_base + super::MSG_HIT_SPAN) {
                let (cx_f, cy_f) = (ctx.cursor_x as f32, ctx.cursor_y as f32);
                if let Some(dest) = self
                    .msg_link_hits
                    .iter()
                    .find(|(x0, y0, x1, y1, _)| cx_f >= *x0 && cx_f <= *x1 && cy_f >= *y0 && cy_f <= *y1)
                    .map(|(_, _, _, _, d)| d.clone())
                {
                    self.link_consent = Some(dest);
                    ctx.window.request_redraw();
                    return EventResponse::Handled;
                }
                // Field 2026-10-15 (Mac): a link in a just-sent row did not open until the conversation was re-entered — say what the tap saw when it misses every link rect.
                if crate::is_dev_build() && !self.msg_link_hits.is_empty() {
                    let near = self.msg_link_hits.iter().map(|(x0, y0, x1, y1, _)| ((cx_f - cx_f.clamp(*x0, *x1)).abs() + (cy_f - cy_f.clamp(*y0, *y1)).abs()) as i32).min().unwrap_or(-1);
                    crate::logf!("CHAT: row tap missed every link — slot {} at ({}, {}), {} link rect(s), nearest {} px", hit_id - self.msg_hit_base, cx_f as i32, cy_f as i32, self.msg_link_hits.len(), near);
                }
            }
            // The stream filter pill cycles all → waves → text. The wrap cache keys on the filter, so the list rebuilds itself.
            // THE DIGIT STRIP (Nick 2026-09-16, "use them in casual conversation"): a tap on a glyph key inserts that digit byte into the message box, focus untouched.
            if self.digit_strip_base != HIT_NONE && hit_id >= self.digit_strip_base && hit_id < (self.digit_strip_base + 12) {
                let d = (hit_id - self.digit_strip_base) as u8;
                let glyph = char::from(0x10 + d).to_string();
                if let Some(tb) = self.message_textbox.as_mut() {
                    tb.insert_str(&glyph, ctx.text);
                }
                self.core.mark_dirty();
                ctx.window.request_redraw();
                return EventResponse::Handled;
            }
            if hit_id != HIT_NONE && hit_id == self.conv_filter_hit {
                self.conv_filter = self.conv_filter.next();
                self.selected_msg = None;
                self.core.mark_dirty();
                ctx.window.request_redraw();
                return EventResponse::Handled;
            }
            if hit_id >= self.msg_hit_base && hit_id < (self.msg_hit_base + super::MSG_HIT_SPAN) {
                let vis = (hit_id - self.msg_hit_base) as usize;
                // A tap inside an attachment's VISUAL (the picture, the code lines) opens it straight away; anywhere else on the row is the actions strip (Nick 2026-09-12).
                if let Some(v) = self.msg_attach_visuals.get(vis).copied().flatten() {
                    let (px, py) = (ctx.cursor_x as f32, ctx.cursor_y as f32);
                    if v.contains(px, py) {
                        // MUSIC PIGEON (Nick 2026-09-12): first tap opens the options (the strip below, stats above, the play twelfth on the band); the twelfth toggles play; while playing the rest of the band seeks; idle elsewhere closes the options.
                        if v.kind == crate::types::AttachKind::Audio {
                            let key = self.core.active_conversation.and_then(|id| {
                                self.core.conv_by_id(id).and_then(|c| c.messages.iter().find(|m| m.file_parts().is_some_and(|(h, _, _)| h == v.hash)).map(|m| (id, m.timestamp, m.is_outgoing)))
                            });
                            if key.is_some() {
                                if self.selected_msg != key {
                                    self.selected_msg = key;
                                    self.selected_msg_copied = None;
                                } else {
                                    if self.music_play.as_ref().is_some_and(|m| m.hash == v.hash && m.playing()) {
                                        let f = ((px - v.x0) / (v.x1 - v.x0).max(1.0)).clamp(0.0, 1.0); // WHY/PROOF: the pointer can press past the bar's ends — a seek holds to the track's start or end
                                        if let Some(m) = self.music_play.as_ref() {
                                            m.seek_frac(f);
                                        }
                                    } else {
                                        // Close must ALSO dismiss: the newest row auto-opens its strip whenever nothing is selected, so a bare deselect popped straight back — the undismissable strip (field 2026-09-12).
                                        self.selected_msg = None;
                                        self.strip_dismissed = key;
                                    }
                                }
                                self.core.mark_dirty();
                                ctx.window.request_redraw();
                                return EventResponse::Handled;
                            }
                        }
                        if let Some(id) = self.core.active_conversation {
                            let name = self.core.conv_by_id(id).and_then(|c| c.messages.iter().find_map(|m| m.file_parts().filter(|(h, _, _)| *h == v.hash).map(|(_, n, _)| n))).unwrap_or_default();
                            // A VSF document that is a tuhinga opens in the reader; any other document is the viewer's.
                            let tuhinga = v.kind == crate::types::AttachKind::Document && v.held && name.to_ascii_lowercase().ends_with(".vsf") && self.open_tuhinga(v.hash, name.clone());
                            if tuhinga {
                            } else if v.kind.is_image() || v.kind == crate::types::AttachKind::Document {
                                // The in-app viewer IS opsin's view now — no separate window, on any platform. A document opens on its page one (the viewer's fallback decoder renders a PDF), Save exports the file itself.
                                self.open_viewer(id, v.hash);
                            } else if v.held {
                                self.open_reader(v.hash, name);
                            } else {
                                self.core.attach_fetch_conversation(id, &v.hash);
                                self.core.say(tr(Msg::FetchingFromDevices).into_owned());
                            }
                        }
                        ctx.window.request_redraw();
                        return EventResponse::Handled;
                    }
                }
                // A tap inside a wave card's band: the glyph toggles play/stop (or fetches the blob); the waveform itself was handled as a scrub on the release edge — never a row select either way.
                // A tap on a wave's band is a ROW tap (select / deselect) — never play (2026-09-12: play is the strip's button, two steps, and fluor's arbiter already drops the release after a scroll). A scrub while playing was handled on the release edge and never reaches here.
                if let (Some(id), Some((ts, out, ref_band))) =
                    (self.core.active_conversation, self.msg_hit_rows.get(vis).copied().flatten())
                {
                    // Reference-line tap = JUMP to the source row, centered — the hint is a link, not part of the select band.
                    if let Some((band_y0, band_y1, target)) = ref_band {
                        if (ctx.cursor_y as f32) >= band_y0 && (ctx.cursor_y as f32) <= band_y1 {
                            self.scroll_to_message(id, target);
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                    }
                    // A music row obeys the band rule ANYWHERE on the row (Nick 2026-09-12): while its song plays, any tap on the row seeks; the toggle below handles open/close otherwise.
                    if let Some(v) = self.msg_attach_visuals.get(vis).copied().flatten() {
                        if v.kind == crate::types::AttachKind::Audio {
                            if let Some(m) = self.music_play.as_ref().filter(|m| m.hash == v.hash && m.playing()) {
                                let f = (((ctx.cursor_x as f32) - v.x0) / (v.x1 - v.x0).max(1.0)).clamp(0.0, 1.0); // WHY/PROOF: a drag leaves the bar; the seek holds to its ends
                                m.seek_frac(f);
                                self.core.mark_dirty();
                                ctx.window.request_redraw();
                                return EventResponse::Handled;
                            }
                        }
                    }
                    let key = (id, ts, out);
                    // Toggle: same message deselects; another message moves the strip. The NEWEST row shows its strip unasked, so a tap on it while nothing is selected CLOSES it (remembered by key until a newer row arrives). Event-shown, interaction-cleared — no timers.
                    let newest = self.core.conv_by_id(id).and_then(|v| {
                        let raw: &[crate::types::ChatMessage] = &v.messages;
                        let targets = RowTargets::of(raw);
                        raw.iter().rev().find(|m| chat_row_visible(&targets, m, self.conv_filter)).map(|m| (m.timestamp, m.is_outgoing))
                    });
                    let auto_open = self.selected_msg.is_none() && newest == Some((ts, out)) && self.strip_dismissed != Some(key);
                    let was = self.selected_msg;
                    self.selected_msg = if self.selected_msg == Some(key) || auto_open {
                        self.strip_dismissed = Some(key);
                        None
                    } else {
                        self.strip_dismissed = None;
                        Some(key)
                    };
                    // Leaving a wave row (a tap outside it, or its own second tap) stops its playback (Nick 2026-09-12: "clicking outside that wave whilst playing should cancel said wave playage").
                    if was.is_some() && was != self.selected_msg {
                        self.stop_playback_if_row_left(was);
                    }
                    // A fresh selection (or a close) resets the copy pill to its ready state.
                    self.selected_msg_copied = None;
                    self.core.mark_dirty();
                    ctx.window.request_redraw();
                }
                return EventResponse::Handled;
            }
        }

        // A textbox release is ALREADY fully handled by the press/drag/release path in `on_event` (focus + caret + selection — see `textbox_press`). So skip `dispatch_release` for it: fluor's on_click would re-place the caret at the release column and wipe a drag selection. `textbox_by_hit_mut` is the single registry — every box (incl. `you_fields`) is covered with no hand-list. The multi-line compose box lives OUTSIDE that registry, so it is named here too (Nick 2026-10-28: typing, Backspace and Delete over a drag-selection in the chat box acted at the caret instead — the release had already wiped the selection).
        if self.textbox_by_hit_mut(hit_id).is_some() || self.message_textbox.as_ref().is_some_and(|t| t.hit_id() == hit_id) {
            ctx.window.request_redraw();
            return EventResponse::Handled;
        }

        // Release-activated Buttons (attest / + / send): `dispatch_release` fires only `activate_on_release()` widgets — a Button's `Click::on_click` (→ `fire`) runs here; the Released arm's `take_click` polls then submits. A drag-off yields no activation → no fire, so nothing commits on a mis-touch.
        let response = widget::dispatch_release(self, hit_id, x, y, mods);
        if matches!(response, EventResponse::Handled) {
            ctx.window.request_redraw();
        }
        response
    }

    fn on_event(&mut self, event: &Event, ctx: &mut Context) -> EventResponse {
        // FLEET ATTENTION transition edge (2026-08-18): qualifying human input on a NON-holder takes the ball — one frame, only when the human actually moves between devices (take_fleet_attention early-outs while we hold it, so typing here is free). A POKE only (Nick 2026-10-10): a press, a key press or a text commit. The wheel is out — X11 delivers a scroll to whatever window sits under the pointer, focused or not, so a scroll over this window was taking the ball with no click; CursorMoved is bump-and-jitter-prone; Focused has its own edge in on_focus_changed. The same set stamps `last_poke`, the clock the notification recency guard reads. Android touches arrive as these same variants via fluor's shell.
        let poke = match event {
            Event::MouseInput { state: ElementState::Pressed, .. } => true,
            Event::KeyboardInput { event: k, .. } => k.state == ElementState::Pressed,
            Event::Ime(Ime::Commit(_)) => true,
            _ => false,
        };
        if poke {
            self.last_poke = Some(Instant::now());
            self.take_fleet_attention();
        }
        // TYPING CLEARS EVERY OTHER SELECTION (Nick 2026-10-28: "If something is selected, regardless of where it is, it should clear if you type … all textboxes"): the box being typed in replaces its own selection in its edit, and a selection left in any other box drops here, so nothing stays highlighted that the keystroke did not touch. Chorded keys (copy, paste, zoom) and caret moves are not typing.
        let typing = !ctx.modifiers.control_key()
            && !ctx.modifiers.super_key()
            && match event {
                Event::Ime(Ime::Commit(_)) => true,
                Event::KeyboardInput { event: kev, .. } => kev.state == ElementState::Pressed && matches!(&kev.logical_key, Key::Character(_) | Key::Named(NamedKey::Backspace) | Key::Named(NamedKey::Delete) | Key::Named(NamedKey::Enter) | Key::Named(NamedKey::Space)),
                _ => false,
            };
        if typing && self.clear_other_selections(self.focused) {
            self.core.mark_dirty();
        }
        // Live shift mirror for `on_close_requested` (which has no Context): a shift-held close — the chrome ✕, Alt-F4, anything — means the REAL exit, not the resident hide. Refreshed on every event so the click that lands on the close button has already stamped it.
        self.shift_held = ctx.modifiers.shift_key();
        // Every event except cursor movement may move immediate-mode content, so it claims a full-viewport frame. CursorMoved's effects are all narrow-tracked: hover tints live in the host overlay pass, drag-select is the textbox's own damage, and the one content-flavoured hover (the Ready avatar hint) sets `scene_dirty` at its flip site.
        // COMPOSE TYPING is the other narrow case: a plain keystroke (or Android IME commit) into the focused compose box only moves pixels the box's own damage tracking already claims — and the full-viewport re-raster it used to trigger cost the phone an average 21ms PER KEYSTROKE against a 16.6ms frame budget (the 2026-08-08 typing lag, measured by the render probe). Chorded keys stay full (zoom/clipboard reach beyond the box), as do Enter (submits), Esc (disarms/navigates), and Tab (moves focus). Emptiness transitions need nothing extra since the placeholder's removal — no scene pixels depend on the box's char count.
        let compose_typing = matches!(self.state, AppState::Conversation)
            && !self.wave_screen()
            && !ctx.modifiers.control_key()
            && !ctx.modifiers.super_key()
            && self
                .message_textbox
                .as_ref()
                .is_some_and(|tb| Some(tb.hit_id()) == self.focused)
            && match event {
                Event::Ime(Ime::Commit(_)) => true,
                Event::KeyboardInput { event: kev, .. } => matches!(
                    &kev.logical_key,
                    Key::Character(_)
                        | Key::Named(NamedKey::Backspace)
                        | Key::Named(NamedKey::Delete)
                        | Key::Named(NamedKey::ArrowLeft)
                        | Key::Named(NamedKey::ArrowRight)
                        | Key::Named(NamedKey::ArrowUp)
                        | Key::Named(NamedKey::ArrowDown)
                        | Key::Named(NamedKey::Home)
                        | Key::Named(NamedKey::End)
                        | Key::Named(NamedKey::Space)
                        | Key::Named(NamedKey::Shift)
                ),
                _ => false,
            };
        // THE WHEEL is the third narrow case (SCROLL AS A MEMMOVE, 2026-10-06): its every consumer marks what it moves itself — `pane_scroll` (a rigid shift repaints a band over a memmove; a non-rigid one dirties the scene or the layers), the compose-box scroll, the viewer/reader — so the blanket claim here would only force the full repaint the memmove exists to avoid. The first dev build with the memmove shipped WITH this claim still in place: no frame ever qualified, and the skipped layer invalidations left the bg noise standing still under moving rows.
        if !matches!(event, Event::CursorMoved { .. } | Event::MouseWheel { .. }) && !compose_typing {
            if !self.core.scene_dirty {
                self.dirty_event = match event {
                    Event::CloseRequested => "the event CloseRequested",
                    Event::Resized { .. } => "the event Resized",
                    Event::CursorLeft => "the event CursorLeft",
                    Event::MouseInput { .. } => "the event MouseInput",
                    Event::KeyboardInput { .. } => "the event KeyboardInput",
                    Event::ModifiersChanged(_) => "the event ModifiersChanged",
                    Event::Focused(_) => "the event Focused",
                    Event::Ime(_) => "the event Ime",
                    Event::DroppedFile(_) => "the event DroppedFile",
                    Event::MenuItem(_) => "the event MenuItem",
                    _ => "another event",
                };
            }
            self.core.mark_dirty();
        }
        // THE IMAGE VIEWER IS OPSIN'S VIEW: while it is open, pointer, wheel and key events go to it first with the hit id under the cursor. Photon keeps what is photon's — its own Back/Save pills (their ids are not the view's, and a press on them must not start a pan under them), the arrow keys (they step between the conversation's images), Shift+Escape (the real exit). `Close` is the view's Escape asking to leave; an export request from its Save pill is photon's save.
        if let Some(view) = self.viewer.as_mut().and_then(|v| v.view.as_mut()) {
            let forward = matches!(event, Event::CursorMoved { .. } | Event::MouseInput { .. } | Event::MouseWheel { .. } | Event::KeyboardInput { .. } | Event::Focused(_));
            let own_pill = |hit: HitId| self.viewer_base != HIT_NONE && hit != HIT_NONE && hit >= self.viewer_base && hit < (self.viewer_base + 3);
            let photon_key = match event {
                Event::KeyboardInput { event: k } => matches!(k.logical_key, Key::Named(NamedKey::ArrowLeft) | Key::Named(NamedKey::ArrowRight)) || (matches!(k.logical_key, Key::Named(NamedKey::Escape)) && ctx.modifiers.shift_key()),
                _ => false,
            };
            // A touch host (Android, ferros) follows each move of a held finger with the same move as a pixel wheel step, for panes that scroll by the wheel; the view's own drag already pans the picture by the move, so the echo is swallowed here or the picture would pan twice as far as the finger.
            let finger_echo = cfg!(any(target_os = "android", target_os = "ferros")) && view.plain() && (self.press_held || self.pointer_down) && matches!(event, Event::MouseWheel { delta: MouseScrollDelta::Pixels(..) });
            if finger_echo {
                return EventResponse::Handled;
            }
            if forward && !photon_key {
                let hit = self.chrome.as_ref().map(|c| c.hit_at(ctx.cursor_x, ctx.cursor_y)).unwrap_or(HIT_NONE);
                if !(matches!(event, Event::MouseInput { .. }) && own_pill(hit)) {
                    match view.on_event(event, ctx, hit) {
                        EventResponse::Close => {
                            self.close_viewers();
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        EventResponse::Handled => {
                            let export = view.take_export_request();
                            if export {
                                self.viewer_save();
                            }
                            self.core.mark_dirty();
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        _ => {}
                    }
                }
            }
        }
        match event {
            Event::CursorMoved { .. } => {
                // DRAG-OUT: the press on a file travelled past the slop — the OS's own drag takes it from here (fluor host/file_drag.rs: a promise on macOS, a virtual file on Windows, an XDND source on X11).
                #[cfg(not(target_os = "android"))]
                if self.press_held {
                    if let Some((_, _, x0, y0)) = self.file_drag_from.as_ref() {
                        let (dx, dy) = (ctx.cursor_x as f32 - x0, ctx.cursor_y as f32 - y0);
                        if dx * dx + dy * dy > super::FILE_DRAG_SLOP * super::FILE_DRAG_SLOP {
                            if let Some(r) = self.start_file_drag() {
                                return r;
                            }
                        }
                    }
                }
                // Hit-test the shared map (chrome stamps its buttons, widgets stamp their pill silhouettes — all into chrome's map). `hit_at` returns the id under the cursor regardless of owner.
                let mut new_hit = self
                    .chrome
                    .as_ref()
                    .map(|c| c.hit_at(ctx.cursor_x, ctx.cursor_y))
                    .unwrap_or(HIT_NONE);
                // While a scroll runs nothing lights up; a move with no button down and no fling running ends the quiet and hovers again.
                if self.hover_quiet {
                    if self.pointer_down || self.list_fling != 0 || self.compose_fling != 0 {
                        new_hit = HIT_NONE;
                    } else {
                        self.hover_quiet = false;
                    }
                }
                let mut changed = false;
                // Chrome tracks its OWN hover (title-bar controls); the app widgets are flipped in ONE walk below.
                if let Some(chrome) = self.chrome.as_mut() {
                    changed |= chrome.set_hover(new_hit);
                }
                // A live waveform scrub follows the pointer (x only; the band is the whole track) — the card redraws the playhead at the new fraction.
                if let Some(s) = self.wave_scrub.as_mut() {
                    let f = s.band.frac_at(ctx.cursor_x as f32);
                    if f != s.frac {
                        s.frac = f;
                        self.dirty_from("a pointer move");
                        changed = true;
                    }
                }
                // Pointer-down over a textbox → this move pans its TEXT with the pointer (the caret rides the grabbed character), and while panning the hover doesn't matter. Handled first so a drag reads as a gesture, not a hover.
                if self.pointer_down && self.drag_select_hit != HIT_NONE {
                    if self.drag_pan_text(ctx.cursor_x, ctx.cursor_y) {
                        changed = true;
                    }
                }
                // A keep limit's slider under the finger follows it (its label redraws with it; the write waits for release).
                if let Some(i) = self.keep_drag {
                    self.keep_sliders[i].set_value_from_x(ctx.cursor_x as f32);
                    if self.keep_sliders[i].take_change() {
                        self.dirty_from("a pointer move");
                        changed = true;
                    }
                }
                self.cursor_in_window = true;
                if self.apply_hover(new_hit, false) {
                    changed = true;
                }
                {
                    let want = self.avatar_hit_id != HIT_NONE && new_hit == self.avatar_hit_id;
                    if self.avatar_hovered != want {
                        self.avatar_hovered = want;
                        // The avatar hover hint is CONTENT (drawn text, not an overlay tint), so its flip needs the full-viewport frame CursorMoved otherwise avoids.
                        self.dirty_from("a pointer move");
                        changed = true;
                    }
                    // A group's big avatar on its Manage page shows the same hint (group_avatar.rs).
                    let want = matches!(self.state, AppState::ConversationPanel(crate::ui::state::ConversationPage::Manage)) && self.conv_panel_btn_base != HIT_NONE && new_hit == self.conv_panel_btn_base + super::conv_panel::SLOT_AVATAR;
                    if self.group_face_hovered != want {
                        self.group_face_hovered = want;
                        self.dirty_from("a pointer move");
                        changed = true;
                    }
                }
                if changed {
                    ctx.window.request_redraw();
                }
                EventResponse::Pass
            }
            Event::CursorLeft { .. } => {
                self.press_held = false;
                self.cursor_in_window = false;
                self.hover_hit = HIT_NONE;
                let mut changed = false;
                if let Some(chrome) = self.chrome.as_mut() {
                    changed |= chrome.set_hover(HIT_NONE);
                }
                if let Some(tb) = self.textbox.as_mut() {
                    if tb.is_hovered() {
                        tb.set_hovered(false);
                        changed = true;
                    }
                }
                if let Some(btn) = self.attest_btn.as_mut() {
                    if btn.is_hovered() {
                        btn.set_hovered(false);
                        changed = true;
                    }
                }
                if let Some(tb) = self.contacts_textbox.as_mut() {
                    if tb.is_hovered() {
                        tb.set_hovered(false);
                        changed = true;
                    }
                }
                if let Some(btn) = self.contacts_plus_btn.as_mut() {
                    if btn.is_hovered() {
                        btn.set_hovered(false);
                        changed = true;
                    }
                }
                if let Some(tb) = self.message_textbox.as_mut() {
                    if tb.is_hovered() {
                        tb.set_hovered(false);
                        changed = true;
                    }
                }
                if let Some(btn) = self.message_send_btn.as_mut() {
                    if btn.is_hovered() {
                        btn.set_hovered(false);
                        changed = true;
                    }
                }
                if let Some(btn) = self.compose_link_btn.as_mut() {
                    if btn.is_hovered() {
                        btn.set_hovered(false);
                        changed = true;
                    }
                }
                if let Some(btn) = self.compose_attach_btn.as_mut() {
                    if btn.is_hovered() {
                        btn.set_hovered(false);
                        changed = true;
                    }
                }
                // Wave overlay controls (cross-screen) clear their hover too — otherwise a tint sticks when the pointer leaves the window mid-wave.
                for btn in [
                    self.wave_start_btn.as_mut(),
                    self.wave_action_btn.as_mut(),
                    self.wave_decline_btn.as_mut(),
                    self.beam_btn.as_mut(),
                    self.beam_cal_btn.as_mut(),
                ]
                .into_iter()
                .flatten()
                {
                    if btn.is_hovered() {
                        btn.set_hovered(false);
                        changed = true;
                    }
                }
                if changed {
                    ctx.window.request_redraw();
                }
                EventResponse::Pass
            }
            Event::ModifiersChanged(mods) => {
                // Zoom hint persists only while a zoom modifier is held. The instant Ctrl/Cmd is released, drop the top-centre percentage watermark (render arms it when `ru` changes under a held modifier). Releasing focus mid-zoom also lands here via the WM clearing modifiers.
                if !(mods.control_key() || mods.super_key()) && self.zoom_hint {
                    self.zoom_hint = false;
                    // The release edge after a zoom IS the persistence point (event-driven, no debounce timer): save the settled ru as this DEVICE's zoom — per-device (unlinked) but mirrored thru the fleet's device maps like every device setting.
                    self.core.save_zoom_setting(ctx.viewport.ru);
                    // The watermark lives in the bg layer, which `rasterize_bg` only repaints when dirty — invalidate it so the clearing frame actually re-runs the closure without the hint, instead of leaving the stale glyphs painted.
                    if let Some(chrome) = self.chrome.as_mut() {
                        chrome.invalidate_bg();
                    }
                    ctx.window.request_redraw();
                }
                EventResponse::Pass
            }
            Event::Focused(focused) => {
                // Feed the desktop-notification gate: focused = someone's looking, stay quiet; unfocused/hidden = ding.
                #[cfg(not(target_os = "android"))]
                crate::platform::desktop_notify::set_window_focused(*focused);
                // On focus GAIN, force an immediate presence sweep so rings are fresh the instant the user looks — clearing last_presence_ping makes the next tick treat a sweep as due without waiting out the 30 s refresh.
                if *focused {
                    self.core.last_presence_ping = None;
                    ctx.window.request_redraw();
                }
                // Chrome's edges + title + orb dim when the window loses focus (palette swap to `WINDOW_*_UNFOCUSED` + `TEXT_COLOUR_UNFOCUSED` + `ORB_DARKEN_UNFOCUSED`). The host independently dims the drop shadow via its own `is_focused` tracker; this handler just propagates to chrome's internal flag so the chrome layer re-rasterizes with the dimmed palette.
                if let Some(chrome) = self.chrome.as_mut() {
                    if chrome.set_focused(*focused) {
                        ctx.window.request_redraw();
                    }
                }
                // The blinkey sleeps with the window (Nick 2026-08-28): an unfocused window can't take a keystroke, so pulsing a caret in it burns a wakeup + a damage rect every ~150ms for nobody. Logical textbox focus is KEPT — only the blink engine stops (the caret freezes at whatever phase it held, like every native app) — so refocusing the window resumes typing exactly where it was. The refocus edge restarts the timer iff a textbox actually holds focus.
                if *focused {
                    let tb_focused = self.textboxes_mut().any(|(_, tb)| tb.is_focused())
                        || self.message_textbox.as_ref().map_or(false, |tb| tb.is_focused());
                    if tb_focused {
                        self.blink_timer.start(Instant::now());
                    }
                } else {
                    self.blink_timer.stop();
                }
                EventResponse::Pass
            }
            Event::MouseWheel { delta } => {
                // THE WAVE PANEL IS MODAL (Nick 2026-09-29, "a weird double window"): while the full-screen wave shows, a scroll must not reach the conversation hidden behind it — it moved the conversation, its blind and the speckle under the panel. Nothing on the wave screen scrolls.
                if self.wave_screen() {
                    return EventResponse::Handled;
                }
                // The viewer / reader own the wheel while open: pixel deltas (touch drag, trackpads) PAN; line deltas (a wheel) ZOOM the picture or SCROLL the text.
                if self.viewer.is_some() || self.reader.is_some() || self.wave_replay.is_some() {
                    let (dx, dy, pixel) = match delta {
                        MouseScrollDelta::Lines(x, y) => (*x, *y, false),
                        MouseScrollDelta::Pixels(x, y) => (*x as f32, *y as f32, true),
                    };
                    // The image viewer's wheel is opsin's view's (forwarded above); before the decode lands the preview just sits fitted.
                    if let Some(r) = self.reader.as_mut() {
                        let step = if pixel { 1.0 } else { 24.0 };
                        // The render settles this onto the top line and stops it at either end (it is where a line's wrapped height is known).
                        r.scroll -= dy * step;
                        r.hscroll = (r.hscroll - dx * step).max(0.0); // the algorithm: scrolling past the left edge stops there
                    }
                    self.core.mark_dirty();
                    ctx.window.request_redraw();
                    return EventResponse::Handled;
                }
                // THE TITLE ARC (ferros, a safe circle): a finger that goes across a settings or conversation panel page turns the pages (the page's body and the title riding the arc with it, 1:1), one that goes down or up scrolls the page; it chooses once it has gone a 64th of the span.
                // The settings' root is one list, not a page among pages: there every drag scrolls it.
                if let (true, MouseScrollDelta::Pixels(dx, dy)) = (self.press_held && self.title_arc_screen() && !self.settings_root(), delta) {
                    let (dx, dy) = (*dx as f32, *dy as f32);
                    if self.turn_axis == 0 {
                        self.turn_travel.0 += dx.abs();
                        self.turn_travel.1 += dy.abs();
                        if self.turn_travel.0 + self.turn_travel.1 > ctx.viewport.effective_span() / 64. {
                            self.turn_axis = if self.turn_travel.0 > self.turn_travel.1 { 1 } else { 2 };
                        }
                    }
                    if self.turn_axis != 2 {
                        if self.turn_axis == 1 {
                            self.turn_by(-dx, ctx.viewport.width_px as f32);
                            ctx.window.request_redraw();
                        }
                        return EventResponse::Handled;
                    }
                }
                // Bg-noise scroll. Vertical-only for now — horizontal trackpad gestures and shift-modified wheel both fold into the same `bg_scroll` axis. Discrete wheel notches (`Lines`) get multiplied to feel like a normal scroll step; continuous trackpad pixels (`Pixels`) are used directly. The scroll value feeds both `scroll_offset` (translates the noise pattern up/down on screens that want it) and `shimmer` (colour-bias cycle on every screen) in `render`.
                // Pixel deltas (touch drag, trackpads) are REAL distances — they must track 1:1 (Android touch was riding the conversation arm's extra ×8 and outran the finger 8-fold). Discrete notches keep their synthetic step.
                let (dy, is_pixel_delta) = match delta {
                    MouseScrollDelta::Lines(_, y) => ((*y as isize) * 8, false),
                    MouseScrollDelta::Pixels(_, y) => (*y as isize, true),
                };
                if dy != 0 {
                    return self.pane_scroll(ctx, dy, is_pixel_delta, false);
                }
                EventResponse::Pass
            }
            Event::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                // A new finger chooses its way afresh on the title arc (ferros), and catches the turning pages where they are.
                self.turn_axis = 0;
                self.turn_travel = (0.0, 0.0);
                self.turn_recent = [0; 3];
                self.turn_frame_acc = 0.0;
                // A new finger ends any fling (the tick's fling waits on the release; a tap with no drag must not resume the old one).
                if self.list_fling != 0 {
                    if crate::is_dev_build() {
                        crate::logf!("SCROLL: fling cut by a press at {} px/frame — renders since the last press: {} memmove, {} full", self.list_fling, self.scroll_frames_hinted, self.scroll_frames_full);
                    }
                    self.core.mark_dirty(); // the settle frame the cut fling never reached
                }
                self.list_fling = 0;
                self.fling_recent = [0; 5];
                self.fling_frame_acc = 0;
                self.drag_frames = 0;
                self.drag_events = 0;
                self.drag_px = 0;
                self.fling_logged = false;
                self.scroll_frames_hinted = 0;
                self.scroll_frames_full = 0;
                self.hint_refusals_logged = 0;
                self.press_held = true;
                // Any click dismisses the standing hints (event-driven — never hover or time).
                self.clear_hints();
                // Resize edges OUTRANK widget hits — the CSD rule. The edge check used to run only on HIT_NONE, so a contact row reaching the window edge swallowed the press and the bottom edge was ungrabbable wherever content touched it (field report, 2026-08-16). The band is a thin perimeter strip (strip_height/4), so widget interiors are untouched; cursor_for gives the same band the resize cursor, so the grab matches the cue.
                if !ctx.is_maximized {
                    let edge = chrome::get_resize_edge(ctx.viewport, ctx.cursor_x, ctx.cursor_y);
                    if edge != ResizeEdge::None {
                        return EventResponse::StartResize(edge);
                    }
                }
                let hit_id = self
                    .chrome
                    .as_ref()
                    .map(|c| c.hit_at(ctx.cursor_x, ctx.cursor_y))
                    .unwrap_or(HIT_NONE);
                // THE GROUP SLATS (2026-11-01, Nick: a group's Beam and Wave pills are lit yet never light on press, on every member's device): what a press in a group conversation lands on, beside the two slats' own ids and enabled state — one line per press, so the next dead tap names its thief.
                if matches!(self.state, AppState::Conversation) && self.core.active_molecule().is_some() {
                    let slat = |b: &Option<Button>| b.as_ref().map_or("none".to_string(), |b| format!("{} enabled {}", b.hit_id(), b.is_enabled()));
                    crate::logf!("TAP: group conversation press at {} {} lands on hit {} — Beam {}, Wave {}", ctx.cursor_x as i64, ctx.cursor_y as i64, hit_id, slat(&self.beam_btn), slat(&self.wave_start_btn));
                }

                // CLICK OFF (Nick 2026-10-29: "Click off or moving the window around should deselect the textbox and do whatever the click wants to do at that location"): a press anywhere but the focused textbox takes its focus away and then goes on to do what it does there — select, open, drag, move the window.
                // The compose box's own buttons are part of it (Send, the link button, the paperclip): pressing one leaves the box focused, so typing carries on.
                if self.is_textbox(self.focused) && Some(hit_id) != self.focused {
                    let own = |b: &Option<Button>| b.as_ref().is_some_and(|b| b.hit_id() == hit_id);
                    let compose_part = self.message_textbox.as_ref().is_some_and(|t| Some(t.hit_id()) == self.focused)
                        && (own(&self.message_send_btn) || own(&self.compose_link_btn) || own(&self.compose_attach_btn));
                    // A BOX'S OWN SUBMIT BUTTON IS PART OF IT TOO (idea 7a048ab4, Android 0.165.0: "attest button on android only hides the keyboard, a second press is needed"): the press took the focus, the keyboard left, the screen laid out again without it, and the button was no longer under the finger at the release, so nothing fired.
                    // The handle box and Attest, the add-a-friend box and its plus, the handle gate's box and its yes: each keeps its box focused across the press, and what the button does decides the focus after.
                    let focused_is = |t: &Option<Textbox>| t.as_ref().is_some_and(|t| Some(t.hit_id()) == self.focused);
                    let submit_part = (focused_is(&self.textbox) && own(&self.attest_btn))
                        || (focused_is(&self.contacts_textbox) && own(&self.contacts_plus_btn))
                        || (focused_is(&self.unattended_confirm_tb) && self.unattended_confirm_base != HIT_NONE && hit_id == self.unattended_confirm_base);
                    if !compose_part && !submit_part && self.change_focus(None) {
                        ctx.window.request_redraw();
                    }
                }

                // DRAG-OUT (desktop): a press on a held file's visual remembers itself; a move past the slop drags the file out of the window (the CursorMoved arm).
                self.file_drag_from = None;
                #[cfg(not(target_os = "android"))]
                if hit_id >= self.msg_hit_base && hit_id < (self.msg_hit_base + super::MSG_HIT_SPAN) {
                    let (px, py) = (ctx.cursor_x as f32, ctx.cursor_y as f32);
                    if let Some(v) = self.msg_attach_visuals.get((hit_id - self.msg_hit_base) as usize).copied().flatten().filter(|v| v.held && v.contains(px, py)) {
                        if let Some(id) = self.core.active_conversation {
                            let name = self.core.conv_by_id(id).and_then(|c| c.messages.iter().find_map(|m| m.file_parts().filter(|(h, _, _)| *h == v.hash).map(|(_, n, _)| n))).unwrap_or_default();
                            self.file_drag_from = Some((v.hash, name, px, py));
                        }
                    }
                }

                // WAVEFORM SCRUB: a press on a held recording's waveform picks the playhead up; moves carry it (drawn live), the release seeks. The glyph zone is a plain tap (on_activate).
                if hit_id >= self.msg_hit_base && hit_id < (self.msg_hit_base + super::MSG_HIT_SPAN) {
                    let vis = (hit_id - self.msg_hit_base) as usize;
                    if let Some(band) = self.msg_wave_bands.get(vis).copied().flatten() {
                        let (px, py) = (ctx.cursor_x as f32, ctx.cursor_y as f32);
                        // A press on a SELECTED, held wave's band picks the playhead up whether or not it is playing yet (the release seeks, and play_recording_from starts playback from there if it wasn't) — the old playing-only gate made seeking impossible on a selected wave that hadn't started (Nick 2026-09-14).
                        if band.held && band.selected && band.contains(px, py) && px >= band.glyph_x1 {
                            self.wave_scrub = Some(WaveScrub { band, frac: band.frac_at(px) });
                            self.core.mark_dirty();
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                    }
                }

                // Permanence interstitial ("Yes — forever"): a press ANYWHERE other than the attest button cancels back to the pre-proof Fresh state. Editing the handle already cancels; this makes a tap on empty space, the field, the orb — anything else — cancel too, so a stray tap can never corner the user into the forever-claim (on Android "click elsewhere" was otherwise swipe-up → home → long-press → switch away). The attest button press itself is the deliberate confirm, so it's excluded; we fall thru afterwards so the tap still does its normal thing (focus the field, start a drag, open settings, …).
                if matches!(self.state, AppState::Launch(LaunchState::Confirm)) {
                    let attest_hit = self
                        .attest_btn
                        .as_ref()
                        .map(|b| b.hit_id())
                        .unwrap_or(HIT_NONE);
                    // The handle box is where the minting retype is typed, so a press on it never cancels.
                    let field_hit = self.textbox.as_ref().map(|t| t.hit_id()).unwrap_or(HIT_NONE);
                    if hit_id != attest_hit && hit_id != field_hit {
                        self.clear_launch_error();
                        ctx.window.request_redraw();
                    }
                }

                // KnownHandle fork (docs/lifecycle.md D1), the Join machine's question: the two pills act; any OTHER press cancels back to Fresh (interstitial rules) and falls thru to its normal meaning.
                // The owner's sentence ("Yes, I really would like to add this device and this is my identity and not a typo") is the FIRST moment anything leaves this device; the machine refuses it on a busy device.
                if matches!(self.state, AppState::Launch(LaunchState::KnownHandle)) {
                    if hit_id == self.known_mine_hit {
                        self.probed_handle = None;
                        self.join_confirm();
                        ctx.window.request_redraw();
                        return EventResponse::Handled;
                    }
                    if hit_id == self.known_pick_hit {
                        crate::log("KnownHandle: pick-another — back to the field");
                        self.clear_launch_error();
                        self.refocus_handle_select_all();
                        ctx.window.request_redraw();
                        return EventResponse::Handled;
                    }
                    self.clear_launch_error();
                    ctx.window.request_redraw();
                }

                // Log-viewer row tap → the VSF inspector for that record (the same coloured structural view vsfinfo prints, parsed from vsf::inspect_vsf's ANSI). Geometric — rows carry no hit ids; the maths mirrors the render/culling exactly.
                if hit_id == HIT_NONE
                    && self.diag_log_view
                    && self.diag_log_inspect.is_none()
                    && matches!(self.state, AppState::Settings(SettingsPage::Diagnostics))
                {
                    let sl = SettingsLayout::compute(&ctx.viewport);
                    let inset = sl.content_inset();
                    let line = sl.content_line_h();
                    let band_top = inset.y + 2. * line;
                    if ctx.cursor_x >= inset.x
                        && ctx.cursor_x <= inset.x + inset.w
                        && ctx.cursor_y >= band_top
                        && ctx.cursor_y <= inset.y + inset.h
                    {
                        let row_h = line * 0.5;
                        let idx = ((ctx.cursor_y - band_top + self.settings_content_scroll)
                            / row_h)
                            .floor();
                        if idx >= 0.0 {
                            let idx = idx as usize;
                            if let Some(rec) = self.diag_log_rows.get(idx) {
                                let text = match vsf::inspect::inspect_vsf(&rec.raw) {
                                    Ok(t) => t,
                                    Err(e) => tr(Msg::InspectFailed(&e.to_string())).into_owned(),
                                };
                                let lines: Vec<Vec<(String, u32)>> = text
                                    .lines()
                                    .map(|l| ansi_line_to_spans(l, *theme::LABEL_COLOUR))
                                    .collect();
                                crate::logf!(
                                    "LOGVIEW: inspecting record {} ({} line(s))",
                                    idx,
                                    lines.len()
                                );
                                self.diag_log_inspect = Some((idx, lines));
                                self.diag_log_follow = false;
                                self.settings_content_scroll = 0.0; // inspector opens at the TOP of the record
                                self.core.mark_dirty();
                                ctx.window.request_redraw();
                                return EventResponse::Handled;
                            }
                        }
                    }
                }

                // HIT_BLOCK is a front surface with no click of its own (the full-screen wave panel's wash, the link consent panel, an open dropdown's frame): no widget, the window's own surface, as it was when such surfaces left the map empty.
                if hit_id == HIT_NONE || hit_id == HIT_BLOCK {
                    // No widget under the cursor — clear focus, then start a move-drag (the host promotes it to an actual drag once the cursor moves). Resize edges were already claimed at the top of this arm, before ANY hit dispatch.
                    if self.change_focus(None) {
                        ctx.window.request_redraw();
                    }
                    return EventResponse::StartWindowDrag;
                }

                // Textbox press: photon owns textbox pointer gestures end-to-end — focus + place the caret + drop a drag anchor here (double-click → word, triple → all), extend on drag in `CursorMoved`, finalize on release. `on_activate` therefore SKIPS `dispatch_release` for textboxes, so fluor's on_click can't clobber the selection on release.
                if self.textbox_press(hit_id, ctx.cursor_x, ctx.cursor_y) {
                    ctx.window.request_redraw();
                    return EventResponse::Handled;
                }

                // A slider is dragged ALONG, never thru to the window — it keeps its press.
                if self.settings_zoom_slider.as_ref().is_some_and(|sl| sl.hit_id() == hit_id) {
                    ctx.window.request_redraw();
                    return EventResponse::Handled;
                }
                // A keep limit's slider follows the finger until release, which writes it (keep.rs).
                if let Some(i) = self.keep_sliders.iter().position(|sl| sl.hit_id() == hit_id) {
                    self.keep_drag = Some(i);
                    self.keep_sliders[i].set_value_from_x(ctx.cursor_x as f32);
                    self.core.mark_dirty();
                    ctx.window.request_redraw();
                    return EventResponse::Handled;
                }
                // Every OTHER item — contacts, pills, nav, orb, back, avatar, start-fresh, the Buttons — activates on RELEASE over the same element (fluor's PointerArbiter → `on_activate`); a drag-off before release cancels. So the press arm does NO activation and NO focus change for them: focusing on press left a button stuck in its dark focused tint after a drag-off (and swallowed hover).
                // DRAG ANYWHERE MOVES THE WINDOW (Nick 2026-09-25): only text boxes, the waveform scrub, the viewer and sliders own a drag (all claimed above); a press on anything else arms a window move. The host commits it past the OS drag threshold and then cancels this press's activation, so a still click still clicks and a drag never fires the button. Hosts without a movable window (Android) ignore the response.
                ctx.window.request_redraw();
                EventResponse::StartWindowDrag
            }
            Event::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                self.press_held = false;
                self.file_drag_from = None;
                // The title arc (ferros): a finger lifted turns to the page its momentum rests nearest, and the snap takes the rest of the way home.
                if self.turn_axis == 1 {
                    self.settle_title_arc(ctx.viewport.width_px as f32);
                    ctx.window.request_redraw();
                }
                // THE LIFT (2026-10-06 phone log: a 187 px/frame flick sampled [187, 182, 2, 0, 0] and died at 2; 2026-10-07: the fastest flicks moved everything in one or two frames and then showed three or four still frames before Android reported UP — the finger was already off the glass). Up to FOUR trailing still frames (≈ 67 ms, the UP's latency) are dropped before the median; five or more (≈ 83 ms+) is a genuine hold and the fling is zero, as Nick asked.
                if self.drag_px > 0 {
                    let oldest_first: Vec<i32> = self.fling_recent.iter().rev().copied().collect();
                    let mut end = oldest_first.len();
                    let mut dropped = 0;
                    while end > 0 && dropped < 4 && oldest_first[end - 1] == 0 {
                        end -= 1;
                        dropped += 1;
                    }
                    if dropped > 0 && end > 0 && oldest_first[end - 1] != 0 {
                        let newest_three: Vec<i32> = oldest_first[..end].iter().rev().take(3).copied().collect();
                        self.list_fling = fling_pick(&newest_three);
                    }
                }
                // A drag that ends with no fling to follow settles now (see the fling's end): one full repaint after memmove frames.
                if self.drag_px > 0 && self.list_fling == 0 {
                    self.core.mark_dirty();
                }
                // A keep limit's release is its write edge (keep.rs): the limit lands in the settings and the trim runs once.
                if let Some(i) = self.keep_drag.take() {
                    self.keep_sliders[i].set_value_from_x(ctx.cursor_x as f32);
                    self.commit_keep_slider(i);
                    self.core.mark_dirty();
                    ctx.window.request_redraw();
                }
                // Waveform scrub release = THE seek edge: play from the carried fraction (a release anywhere lands where the playhead was carried to — no timer, no debounce).
                if let Some(s) = self.wave_scrub.take() {
                    let slot = (s.frac * s.band.total as f32) as usize;
                    self.play_recording_from(s.band.hash, slot);
                    ctx.window.request_redraw();
                }
                // End any textbox drag-select and finalize the caret/selection (fires on EVERY release, so a drag-off outside the box clears the state too).
                if self.pointer_down {
                    self.textbox_release();
                    ctx.window.request_redraw();
                }
                // Attest button: poll `take_click` AFTER release — Button::on_click increments the counter at press; we observe the rising edge here so submit fires once per press/release pair regardless of how chrome dispatches subsequent events.
                let clicked = self
                    .attest_btn
                    .as_mut()
                    .map(|b| b.take_click())
                    .unwrap_or(false);
                if clicked {
                    // The press reached the button: with no probe line after this one, the submit itself returned (an empty box, or a state that takes no handle).
                    crate::logf!("ATTEST: the button fired ({} characters in the box)", self.textbox.as_ref().map_or(0, |t| t.chars.len()));
                    self.submit_handle();
                    ctx.window.request_redraw();
                }
                // Contacts plus button — same release-edge polling pattern.
                let plus_clicked = self
                    .contacts_plus_btn
                    .as_mut()
                    .map(|b| b.take_click())
                    .unwrap_or(false);
                if plus_clicked {
                    if self.atom_naming {
                        self.submit_new_atom();
                    } else {
                        self.submit_add_friend();
                    }
                    ctx.window.request_redraw();
                }
                // Conversation send button — same release-edge polling pattern as the plus button.
                let send_clicked = self
                    .message_send_btn
                    .as_mut()
                    .map(|b| b.take_click())
                    .unwrap_or(false);
                let link_clicked = self.compose_link_btn.as_mut().map(|b| b.take_click()).unwrap_or(false);
                if link_clicked {
                    self.compose_link_click(ctx.text);
                    if let Some(id) = self.message_textbox.as_ref().map(|t| t.hit_id()) {
                        self.focused = Some(id);
                    }
                    ctx.window.request_redraw();
                }
                let attach_clicked = self.compose_attach_btn.as_mut().map(|b| b.take_click()).unwrap_or(false);
                if attach_clicked {
                    self.compose_attach_click();
                    ctx.window.request_redraw();
                }
                if send_clicked {
                    self.submit_message();
                    // Return focus to the compose box so the send button releases its focused/active (dark, pressed-in) tint — otherwise it sticks down — and the user keeps typing.
                    if let Some(id) = self.message_textbox.as_ref().map(|t| t.hit_id()) {
                        self.change_focus(Some(id));
                    }
                    ctx.window.request_redraw();
                }
                // Wave overlay controls (answer/decline/start) — same release-edge poll.
                self.dispatch_wave_button_clicks(ctx);
                EventResponse::Pass
            }
            Event::KeyboardInput { event: kev, .. } => {
                // The wave screen takes no typing: keys must not reach the conversation's compose box behind it. Escape (Android's back lands here too) minimises a wave that is ringing out or talking to the compact bar, the same as its ‹ Contact button, so the person is never held on the panel; a ring stays until answered or declined.
                if self.wave_screen() {
                    let escape = kev.state == ElementState::Pressed && matches!(kev.logical_key, Key::Named(NamedKey::Escape));
                    // The deliberate quit chord reaches the host from here too (the viewer forwards it the same way).
                    if escape && ctx.modifiers.shift_key() {
                        self.exit_requested = true;
                        return EventResponse::Close;
                    }
                    // The first press only: a held key's repeats would otherwise walk on thru the conversation's back and out of the app.
                    if escape && !kev.repeat && matches!(self.core.wave_phase(), Some(crate::wave::WavePhase::Active | crate::wave::WavePhase::Outgoing)) {
                        self.minimize_wave_to_contact();
                        ctx.window.request_redraw();
                    }
                    return EventResponse::Handled;
                }
                // Any keystroke dismisses the standing hints (event-driven — never hover or time).
                self.clear_hints();
                // A PLAIN keystroke also acknowledges the toast — but zoom chords (Ctrl/Cmd + anything) don't, so the user can zoom in to read it (fluor host handles the zoom itself; the modifier guard covers any chords that fall thru to us).
                if !(ctx.modifiers.control_key() || ctx.modifiers.super_key()) {
                    self.clear_toast();
                }
                // Bracket chord first — tracks Press/Release timestamps regardless of focus so the debug overlay arms as soon as both brackets are held, and the chord action runs before delivery to the focused widget (so an action letter like 'h' doesn't also type into the textbox).
                if let Key::Character(c) = &kev.logical_key {
                    let cs = c.as_str();
                    let now = Instant::now();
                    let mut action_char: Option<char> = None;
                    match (cs, kev.state) {
                        ("[", ElementState::Pressed) => self.chord_lb_press = Some(now),
                        ("[", ElementState::Released) => self.chord_lb_release = Some(now),
                        ("]", ElementState::Pressed) => self.chord_rb_press = Some(now),
                        ("]", ElementState::Released) => self.chord_rb_release = Some(now),
                        (_, ElementState::Pressed) if !kev.repeat => {
                            if self.brackets_held(now) {
                                action_char = c.to_ascii_lowercase().chars().next();
                            }
                        }
                        _ => {}
                    }
                    if cs == "[" || cs == "]" {
                        ctx.window.request_redraw();
                    }
                    if let Some(ac) = action_char {
                        if self.handle_chord_action(ac, ctx) {
                            return EventResponse::Handled;
                        }
                    }
                }

                // Press-only routing for Tab / Esc / Enter and delivery to the focused widget. Released arms (key-up) don't insert characters or trigger actions, so we no-op them. `repeat` keys DO insert characters (auto-repeat typing) so we don't filter on it here.
                if kev.state != ElementState::Pressed {
                    return EventResponse::Pass;
                }

                // Clipboard chords (Ctrl/Cmd + C / X / V) are intercepted HERE, before delivery to the focused widget — fluor's design keeps the OS clipboard (arboard) with the app, not on Textbox (the clipboard is a single global resource; threading it thru every widget would be premature). Ctrl+A stays on the widget (pure selection, no OS resource). Desktop only: Android paste arrives thru the IME commit path.
                #[cfg(not(target_os = "android"))]
                if ctx.modifiers.control_key() || ctx.modifiers.super_key() {
                    if let Key::Character(c) = &kev.logical_key {
                        let lc = c.to_lowercase();
                        if lc == "c" || lc == "x" || lc == "v" {
                            let resp = self.clipboard_chord(&lc, ctx.text);
                            if matches!(resp, EventResponse::Handled) {
                                ctx.window.request_redraw();
                                self.blink_timer.start(Instant::now());
                            }
                            return resp;
                        }
                    }
                }

                match &kev.logical_key {
                    // Tab cycles focus thru the widget tree in registration order (launch widgets first, then chrome). Intercepted BEFORE delivery so the traversal pair stays traversal; Ctrl+Tab is NOT intercepted — it falls thru to the focused widget, which types a literal tab (the verbatim-insert escape hatch; paste is the other).
                    Key::Named(NamedKey::Tab) if !ctx.modifiers.control_key() => {
                        let dir = if ctx.modifiers.shift_key() {
                            TabDir::Backward
                        } else {
                            TabDir::Forward
                        };
                        let current_focus = self.focused;
                        let next = widget::linear_tab_next(self, current_focus, dir);
                        if self.change_focus(next) {
                            ctx.window.request_redraw();
                        }
                        EventResponse::Handled
                    }
                    // Esc = BACK, one level per press; at the top of the stack it hides the app (resident) on every platform. Shift+Esc = the real exit, from anywhere. Also cancels an in-flight attestation back to Fresh — without this the user is stuck on the "Attesting…" indicator with no way out if the FGTW response never lands. Android's hardware/gesture back routes here via `nativeOnBackPressed` → Escape (long-press back on 3-button nav = the Activity's real close).
                    // Viewer: arrows step between the conversation's images.
                    Key::Named(NamedKey::ArrowLeft) if self.viewer.is_some() => {
                        self.viewer_step(-1);
                        ctx.window.request_redraw();
                        return EventResponse::Handled;
                    }
                    Key::Named(NamedKey::ArrowRight) if self.viewer.is_some() => {
                        self.viewer_step(1);
                        ctx.window.request_redraw();
                        return EventResponse::Handled;
                    }
                    Key::Named(NamedKey::Escape) => {
                        if ctx.modifiers.shift_key() {
                            // The deliberate quit chord: bypasses residency for ONE close so the host actually exits.
                            self.exit_requested = true;
                            return EventResponse::Close;
                        }
                        if self.close_viewers() {
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        if self.link_consent.is_some() {
                            self.link_consent = None;
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        if self.fleet_rename.is_some() {
                            // Rename abandoned — drop the box, nothing written.
                            self.fleet_rename = None;
                            self.change_focus(None);
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        // The conversation panel's page picker (ferros's title arc) goes first, leaving the page it was over.
                        if self.settings_picker && self.title_arc_screen() && matches!(self.state, AppState::ConversationPanel(_)) {
                            self.settings_picker = false;
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        // The settings under the title arc (ferros) step up one level: out of what a page has open inside it, then from the page to the settings' root; from the root Back leaves, below.
                        if self.title_arc_screen() && matches!(self.state, AppState::Settings(_)) && self.arc_step_back() {
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        if matches!(self.state, AppState::ConversationPanel(_)) {
                            // Same as the Back button — a Person page to Bonds, any other page to the conversation, front-of-eyes again.
                            self.leave_conversation_panel();
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        if matches!(self.state, AppState::Conversation) {
                            // First Esc (or Android back) disarms a pending reply/edit/react — clearing an armed edit also clears its prefill; the next Esc navigates back.
                            if self.compose_reply_to.is_some()
                                || self.compose_edit_of.is_some()
                                || self.compose_react_to.is_some()
                            {
                                if self.compose_edit_of.take().is_some() {
                                    if let Some(tb) = self.message_textbox.as_mut() {
                                        tb.clear();
                                    }
                                }
                                self.compose_reply_to = None;
                                self.compose_react_to = None;
                                self.core.mark_dirty();
                                ctx.window.request_redraw();
                                return EventResponse::Handled;
                            }
                            self.core.broadcast_focus_claim(false);
                            self.state = AppState::Ready;
                            self.set_active_conversation(None);
                            self.wave_playback = None;
                            self.wave_playback_hash = None;
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        if matches!(self.state, AppState::Settings(_)) {
                            // Mirror the panel's Back affordance: Settings closes to the contacts screen (post-attest) or the launch screen.
                            self.change_focus(None);
                            if self.core.signed_in() {
                                self.state = AppState::Ready;
                            } else {
                                let phase = self.core.not_signed_in_phase();
                                self.enter(phase);
                            }
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        if matches!(self.state, AppState::AddDevice) {
                            // Escape cancels back to the Fleet page the flow came from.
                            self.end_add_device_flow();
                            self.refresh_fleet_retired();
                            self.state = AppState::Settings(SettingsPage::Fleet);
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        // Cancel launch JOIN mode (stops the join thread so it quits re-posting its request).
                        if self.launch_add_mode {
                            self.launch_add_mode = false;
                            self.end_join_flow();
                            self.add_join_status.clear();
                            if let Some(tb) = self.textbox.as_mut() {
                                tb.clear();
                            }
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        if matches!(self.state, AppState::Launch(LaunchState::Attesting)) {
                            self.enter(LaunchState::Fresh);
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        if self.change_focus(None) {
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        // Top of the stack (contacts screen / idle launch, nothing focused): Escape = the close button. Resident desktop → the host hides the window; Android → the shell reports unhandled and the Activity moveTaskToBack()s. Either way: hidden, still running, never an exit.
                        // ferros: Escape is the helm's Back, which stops at the app's root (owner, 2026-11-18: "Back should stop at the root screen of the app, not go to the deck"); unclaimed, fluor's ferros host reports the spare Escape to the deck (op 76) instead of ending Photon.
                        #[cfg(target_os = "ferros")]
                        return EventResponse::Pass;
                        #[cfg(not(target_os = "ferros"))]
                        EventResponse::Close
                    }
                    // Enter submits the handle when the textbox is focused — intercepted before delivery so the textbox doesn't insert a literal newline. When the attest button is focused, route to its on_key (Button activates on Enter / Space and we observe via take_click in tick / on_event Release path). Both Launch and Ready screens follow the same shape with their respective widgets.
                    Key::Named(NamedKey::Enter) => {
                        let focused_is_launch_textbox = self
                            .textbox
                            .as_ref()
                            .map(|t| Some(t.hit_id()) == self.focused)
                            .unwrap_or(false);
                        if focused_is_launch_textbox {
                            // On the words-entry screen Enter does nothing: the Add machine matches on every edit and again whenever a device answers.
                            if !matches!(self.state, AppState::AddDevice) {
                                self.submit_handle();
                            }
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        let focused_is_contacts_textbox = self
                            .contacts_textbox
                            .as_ref()
                            .map(|t| Some(t.hit_id()) == self.focused)
                            .unwrap_or(false);
                        if focused_is_contacts_textbox {
                            if self.atom_naming {
                                self.submit_new_atom();
                            } else {
                                self.submit_add_friend();
                            }
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        // Enter in a handle box is its pill: the typed handle goes to its proof, and no newline lands in the box to spoil the match.
                        if self.unattended_confirm.is_some() && self.unattended_confirm_tb.as_ref().is_some_and(|t| Some(t.hit_id()) == self.focused) {
                            self.handle_gate_submit();
                            self.core.mark_dirty();
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        if self.security_box_open() && self.release_confirm_tb.as_ref().is_some_and(|t| Some(t.hit_id()) == self.focused) {
                            self.security_box_submit();
                            self.core.mark_dirty();
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        let focused_is_fleet_rename = self
                            .fleet_rename
                            .as_ref()
                            .map(|(_, t)| Some(t.hit_id()) == self.focused)
                            .unwrap_or(false);
                        if focused_is_fleet_rename {
                            self.commit_fleet_rename();
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        let focused_is_compose = self
                            .message_textbox
                            .as_ref()
                            .map(|t| Some(t.hit_id()) == self.focused)
                            .unwrap_or(false);
                        if focused_is_compose {
                            // Desktop: Enter sends, Shift+Enter inserts the newline. ANDROID: every Enter is a newline — a soft IME has no Shift+Enter, so the send button is the only send (the messenger convention thumbs already know).
                            if ctx.modifiers.shift_key() || cfg!(target_os = "android") {
                                if let Some(focus_id) = self.focused {
                                    let resp = widget::dispatch_key(
                                        self,
                                        focus_id,
                                        kev,
                                        ctx.modifiers,
                                        ctx.text,
                                    );
                                    if matches!(resp, EventResponse::Handled) {
                                        ctx.window.request_redraw();
                                    }
                                    return resp;
                                }
                            }
                            self.submit_message();
                            ctx.window.request_redraw();
                            return EventResponse::Handled;
                        }
                        if let Some(focus_id) = self.focused {
                            let resp =
                                widget::dispatch_key(self, focus_id, kev, ctx.modifiers, ctx.text);
                            // Either button can activate on Enter; poll both and route to the matching submit.
                            let attest_clicked = self
                                .attest_btn
                                .as_mut()
                                .map(|b| b.take_click())
                                .unwrap_or(false);
                            if attest_clicked {
                                self.submit_handle();
                            }
                            let plus_clicked = self
                                .contacts_plus_btn
                                .as_mut()
                                .map(|b| b.take_click())
                                .unwrap_or(false);
                            if plus_clicked {
                                self.submit_add_friend();
                            }
                            // Send button Space-activation (when focused).
                            let send_clicked = self
                                .message_send_btn
                                .as_mut()
                                .map(|b| b.take_click())
                                .unwrap_or(false);
                            if send_clicked {
                                self.submit_message();
                            }
                            let link_clicked = self.compose_link_btn.as_mut().map(|b| b.take_click()).unwrap_or(false);
                            if link_clicked {
                                self.compose_link_click(ctx.text);
                            }
                            let attach_clicked = self.compose_attach_btn.as_mut().map(|b| b.take_click()).unwrap_or(false);
                            if attach_clicked {
                                self.compose_attach_click();
                            }
                            // Wave overlay controls — Enter/Space activation when one holds focus.
                            let wave_clicked = self.dispatch_wave_button_clicks(ctx);
                            if attest_clicked
                                || plus_clicked
                                || send_clicked
                                || wave_clicked
                                || matches!(resp, EventResponse::Handled)
                            {
                                ctx.window.request_redraw();
                            }
                            return resp;
                        }
                        EventResponse::Pass
                    }
                    // All other keys → focused widget via dispatch_key. The Textbox's on_key handles character insertion, backspace, arrows, selection, clipboard (Ctrl+A); Button's on_key handles Space activation. Unfocused → Pass so the host can ignore. Request redraw on Handled so character insertion paints immediately instead of waiting for the next tick.
                    _ => {
                        // Words-entry screen accepts ONLY letters and space — the 23 pairing words are ASCII-alphabetic voca words, so digits/punctuation/emoji are always typos. Named keys (backspace, arrows, Tab) aren't Character events and pass thru untouched.
                        if matches!(self.state, AppState::AddDevice) {
                            if let Key::Character(c) = &kev.logical_key {
                                if !c.chars().all(|ch| ch.is_ascii_alphabetic() || ch == ' ') {
                                    return EventResponse::Handled;
                                }
                            }
                        }
                        if let Some(focus_id) = self.focused {
                            // Snapshot the handle text so an EDIT (typing, backspace, delete-selection — any content change) tears down the Error/Confirm interstitial. The clipboard chords do this explicitly; this covers the plain-keystroke path, which previously didn't — so a user could arm Confirm on handle A, retype it to handle B, and the press fired A's probed roots (observed: attested as the fresh handle while the box showed the taken one).
                            let launch_text_before: Option<Vec<char>> =
                                if matches!(self.state, AppState::Launch(_)) {
                                    self.textbox.as_ref().map(|tb| tb.chars.clone())
                                } else {
                                    None
                                };
                            let resp =
                                widget::dispatch_key(self, focus_id, kev, ctx.modifiers, ctx.text);
                            if let Some(before) = launch_text_before {
                                if self.textbox.as_ref().map(|tb| &tb.chars) != Some(&before) {
                                    self.on_launch_edit();
                                }
                            }
                            if matches!(resp, EventResponse::Handled) {
                                ctx.window.request_redraw();
                                // Reset blink so the cursor stays solid thru fast typing instead of blinking mid-keystroke.
                                self.blink_timer.start(Instant::now());
                            }
                            return resp;
                        }
                        EventResponse::Pass
                    }
                }
            }
            Event::Ime(Ime::Commit(s)) => {
                if self.wave_screen() {
                    return EventResponse::Handled;
                }
                // IME typing also dismisses the standing hints (event-driven — never hover or time).
                self.clear_hints();
                // Soft-keyboard input is a keystroke: it acknowledges the toast too (Android has no zoom chords to guard).
                self.clear_toast();
                // Android: soft IME committed `s` (typing, swipe, autocomplete). Route it to whichever textbox holds focus — the attest handle field OR the contacts search box. (This used to be hardcoded to the attest box, so typing on the contacts screen was silently dropped on Android even tho focus + the soft keyboard were correct; desktop never hit this because physical keys go thru the focus-generic `widget::dispatch_key`.) Backspace arrives as the literal "\b" character from PhotonSurfaceView's deleteSurroundingText / composing-text replacement path, so peel those off and route to `backspace`; everything else inserts verbatim. No-op when no textbox is focused (focus might sit on the attest button via Tab).
                let mut handled = false;
                let words_screen = matches!(self.state, AppState::AddDevice);
                // The multi-line compose box lives OUTSIDE the single-line registry — its IME branch comes first. A committed "\n" inserts (the Android model: Enter is a newline, the send button sends).
                let compose_focused = self
                    .message_textbox
                    .as_ref()
                    .map(|t| Some(t.hit_id()) == self.focused)
                    .unwrap_or(false);
                if compose_focused {
                    if let Some(tb) = self.message_textbox.as_mut() {
                        for c in s.chars() {
                            if c == '\u{0008}' {
                                tb.backspace(ctx.text);
                            } else {
                                tb.insert_char(c, ctx.text);
                            }
                        }
                        handled = true;
                    }
                } else if let Some(tb) = self.focused_textbox_mut() {
                    for c in s.chars() {
                        if c == '\u{0008}' {
                            tb.backspace(ctx.text);
                        } else if !words_screen || c.is_ascii_alphabetic() || c == ' ' {
                            // Words entry accepts only letters and space — swipe/autocomplete punctuation is silently dropped.
                            tb.insert_char(c, ctx.text);
                        }
                    }
                    handled = true;
                }
                if handled {
                    // Soft-IME edits are edits: tear down the Error/Confirm interstitial exactly like physical keystrokes, so Android can't re-arm stale probed roots either.
                    if matches!(self.state, AppState::Launch(_)) {
                        self.on_launch_edit();
                    }
                    self.blink_timer.start(Instant::now());
                    ctx.window.request_redraw();
                    return EventResponse::Handled;
                }
                EventResponse::Pass
            }
            Event::DroppedFile(path) => {
                // Every drop is logged as it arrives, by where it fell and never by its path: a drop that left no line at all could not be told from one the window never received (owner, 2026-12-26).
                let fell = if self.wave_screen() {
                    "the wave screen (ignored)"
                } else if matches!(self.state, AppState::Conversation) {
                    if self.core.active_contact().is_some_and(|ci| self.core.contacts.get(ci).is_some_and(|c| c.is_sibling)) {
                        "a sibling conversation (a pigeon)"
                    } else if self.core.active_conversation.is_some() {
                        "a conversation (an attachment)"
                    } else {
                        "the conversation screen with no conversation open (ignored)"
                    }
                } else if matches!(self.state, AppState::Ready) {
                    "the Ready screen (an avatar)"
                } else {
                    "another screen"
                };
                crate::logf!("DROP: a file fell on {}", fell);
                // A file dropped on an OPEN CONVERSATION = send it as an attachment. (Ready-screen drops stay the avatar pipeline below.) Not while the wave screen covers it.
                if self.wave_screen() {
                    return EventResponse::Handled;
                }
                if matches!(self.state, AppState::Conversation) {
                    // A drop on a BRIDGE (a sibling's shell) is a pigeon: ephemeral, lands in the host's cwd, never a fleet attachment (docs/PT.md spooled receive).
                    if let Some(ci) = self.core.active_contact().filter(|&ci| self.core.contacts.get(ci).is_some_and(|c| c.is_sibling)) {
                        self.core.send_bridge_pigeon(ci, std::path::Path::new(path));
                        ctx.window.request_redraw();
                        return EventResponse::Handled;
                    }
                    // Any other open conversation, at any size: a roster conversation has no contact, and keying the send on one dropped every attachment in it.
                    if let Some(id) = self.core.active_conversation {
                        self.core.send_attachment_from_path(id, path);
                        ctx.window.request_redraw();
                        return EventResponse::Handled;
                    }
                }
                // A GROUP's Manage page (group_avatar.rs): a picture dropped anywhere on it becomes the group's picture, unless we have left the group.
                if let AppState::ConversationPanel(crate::ui::state::ConversationPage::Manage) = self.state {
                    if let Some(gid) = self.core.active_molecule().map(|gi| self.core.molecule_rosters[gi].0).filter(|g| !self.core.molecule_is_left(g)) {
                        // Sized before it is read (security audit UPW-015), like every drop.
                        match super::attachments::read_for_send(std::path::Path::new(path), super::attachments::MAX_ATTACH) {
                            Ok(bytes) => self.set_molecule_avatar(gid, bytes),
                            Err(super::attachments::ReadRefused::Oversize(n)) => crate::logf!("group avatar drop: refused, {} bytes is past the limit", n),
                            Err(super::attachments::ReadRefused::Other(e)) => crate::logf!("group avatar drop: read failed: {}", e),
                        }
                        ctx.window.request_redraw();
                    }
                    return EventResponse::Handled;
                }
                // Desktop avatar update: a file dropped on the window (Ready screen) is read and run thru the same encode→save→load→install→upload pipeline as the Android picker. Ignored off the Ready screen and when no handle is attested yet (set_avatar_from_file no-ops without a handle). Android has no drop path — it uses the picker.
                if matches!(self.state, AppState::Ready) {
                    // Sized before it is read (security audit UPW-015): the avatar drop had no cap at all.
                    match super::attachments::read_for_send(std::path::Path::new(path), super::attachments::MAX_ATTACH).map_err(|e| match e {
                        super::attachments::ReadRefused::Oversize(n) => format!("refused, {} bytes is past the limit", n),
                        super::attachments::ReadRefused::Other(e) => e,
                    }) {
                        Ok(bytes) => {
                            self.set_avatar_from_file(bytes);
                            // Force a FULL repaint, not just a redraw request: on macOS the drop arrives during the drag-session teardown and the incremental present can get swallowed — the avatar then only appeared after the next click. Invalidate everything so the post-drop frame rebuilds + re-presents the whole window.
                            self.core.mark_dirty();
                            if let Some(chrome) = self.chrome.as_mut() {
                                chrome.invalidate_bg();
                                chrome.invalidate_chrome();
                            }
                            ctx.window.request_redraw();
                        }
                        Err(e) => crate::logf!("avatar drop: read failed: {}", e),
                    }
                }
                EventResponse::Handled
            }
            _ => EventResponse::Pass,
        }
    }

    fn wake_at(&self) -> Option<Instant> {
        // Schedule the next wakeup at the soonest of: * `blink_timer.next_tick()` — drives the focused-textbox cursor pulse (random 0-300ms intervals); `None` while no textbox is focused.
        // * `now` when an attestation is in flight — `tick()` advances `attest_anim_phase` at 1 cycle/sec for the "query in flight" wave shift; we need a wakeup every frame to keep it animating smoothly. Without this, the host blocks waiting for input and the animation stalls.
        let blink = self.blink_timer.next_tick();
        // An attestation OR an in-flight add-friend search both need a wakeup every frame to animate (the spectrum wave / the hourglass wobble).
        // Not while the handle proof runs: the attest screen holds still for it, and the worker wakes the UI when the stage moves on (handle_query::set_attest_stage).
        let proving = crate::network::handle_query::ATTEST_STAGE.load(std::sync::atomic::Ordering::Relaxed) == crate::network::handle_query::attest_stage::PROVING;
        let animating = (matches!(self.state, AppState::Launch(LaunchState::Attesting)) && !proving)
            || matches!(self.state, AppState::Searching)
            || self.core.add_in_flight
            // The full-screen ring panel's pulse rings animate every frame while a wave is Ringing (phase is a pure function of now; the wakeup is what keeps frames coming).
            || self
                .core
                .active_wave
                .as_ref()
                .map_or(false, |c| c.phase == crate::wave::WavePhase::Ringing)
            // The wave field ripples with every audio frame while an Active wave owns the screen: the audio is the edge, the display rate is how often it is shown.
            || (!self.wave_minimized && self.core.wave_field_watched() && matches!(self.core.wave_phase(), Some(crate::wave::WavePhase::Active | crate::wave::WavePhase::Outgoing)));
        // While the proof runs the attest band moves at PROVING_FRAME_EVERY (tick), not at every display frame.
        let proving_anim = matches!(self.state, AppState::Launch(LaunchState::Attesting)) && proving;
        let anim = animating
            .then(Instant::now)
            .or_else(|| proving_anim.then(|| self.attest_band_drawn_at.map_or(Instant::now(), |t| t + PROVING_FRAME_EVERY)));
        let now = Instant::now();
        // The protocol cadences, each from the SAME gate advance_protocol services (protocol.rs): a wake arm never fires for work the pump will not do, so none of them can sit in the past.
        // Presence refresh on a watched presence surface, and the LAN beacon everywhere else while online.
        let presence = self.presence_due_at(now);
        let lan_beacon = self.core.lan_beacon_due_at(now);
        // The join-words flow (new device) results arrive on an mpsc channel from its worker thread, with nothing else guaranteed to drive a tick while the user's hands are off — so poll-drain at 2 Hz while it is live.
        // This is channel plumbing, not time-based UI: nothing is shown or cleared on a clock.
        // The Octopus page's one request rides the same poll: its answer has nothing else to wake the tick either.
        // The Add machine's jobs wake the UI thread themselves when they answer.
        let pairing = (self.add_join_rx.is_some() || self.octopus_rx.is_some())
            .then(|| Instant::now() + std::time::Duration::from_millis(500));
        // The Add machine's one deadline: a request or a nearby mark lapsing changes the candidates by time alone.
        let add_lapse = self.add_wake_at(now);
        // The Join machine's one deadline: the hearing window after the yes, or the request's re-mint.
        let join_lapse = self.join_wake_at(now);
        // Periodic own-chain re-fold (the fleet-membership doorbell) — only where advance_protocol runs it: a Settings page someone is watching.
        let fleet_refold = self.fleet_refold_due_at(now);
        // Live wave timer: an Active wave recomputes its duration each frame, so it needs frames flowing — but only at ~2 Hz (seconds granularity), not the pulse's full rate. A minimized Active wave still ticks so the strip's timer stays honest. Ringing already animates at full rate above.
        let wave_timer = (self.core.wave_phase() == Some(crate::wave::WavePhase::Active))
            .then(|| Instant::now() + std::time::Duration::from_millis(500));
        // The conversation-enter presence probe's verdict deadline (Nick 2026-09-15: "going into a contact should trigger a ping and 1s timeout for offline/no response") — one wake at the deadline, nothing while it isn't armed.
        let probe = self.presence_probe.map(|(_, at)| at + std::time::Duration::from_secs(1));
        // An edited compose draft's write deadline (drafts.rs) — one wake at it, nothing while no edit is unwritten.
        let draft = self.draft_deadline();
        // LIVE DIGITS (Nick 2026-10-01): the Base page's clock and since-opened counter, and a selected message's live age, each wake at the exact moment their last digit next changes — an edge computed from the reading, never a timer. In dozenal the counter's edges are a gross-th of a doubling apart and a message's age moves only at each doubling; in hex and arabic the clock ticks on the second.
        let live = self.live_digit_edge();
        // Soonest of all scheduled wakeups.
        [blink, anim, presence, lan_beacon, pairing, add_lapse, join_lapse, fleet_refold, wave_timer, probe, draft, live]
            .into_iter()
            .flatten()
            .min()
    }

    fn tick(&mut self, ctx: &mut Context) -> bool {
        self.dirty_before_tick = self.core.scene_dirty;
        // Our public IPv4 as the candidate gather judges contacts' addresses by (traverse::our_public_v4): taken from the reflexive addresses we hold, each tick, so every place that learns or forgets them is followed.
        crate::network::traverse::set_our_public(&[self.core.our_reflexive, self.core.our_reflexive_other]);
        // The phonebook keeps our friends first at its cap: told whenever the friend set changes.
        self.core.give_phonebook_friends();
        // Dev instrument (scroll memmove hunt): the first checkpoint that sees `scene_dirty` newly raised this tick names the block before it.
        let mut dirty_blame: u32 = 0;
        macro_rules! dirty_checkpoint {
            () => {
                if dirty_blame == 0 && self.core.scene_dirty && !self.dirty_before_tick {
                    dirty_blame = line!();
                }
            };
        }
        let now = Instant::now();
        // What each section had cost before this tick, for the one line a slow tick writes (below, beside the tick profile).
        let prof_before = self.tick_prof.clone();
        let mut needs_redraw = false;
        if self.poll_resume_vault() {
            // THE LIST FIRST (the owner, 2026-12-27: contacts, then draw, then the rest): the resume just put the people and their faces in place, and the frame that shows them goes out before this tick's other work, which measured three tenths of a second ahead of it.
            // The wake brings the tick that does that work.
            self.core.note_redraw();
            self.core.mark_dirty();
            if let Some(w) = self.core.event_proxy.as_ref() {
                super::wake_ui(w);
            }
            return true;
        }
        if !self.core.fleet_refresh_owed.is_empty() {
            let hps = std::mem::take(&mut self.core.fleet_refresh_owed);
            self.core.spawn_contact_fleet_refresh(hps);
        }
        if self.adopt_launch_facts() {
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // The rows landing after Ready, a conversation at a time (rows_load.rs).
        if self.drain_rows_landed() {
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // Marks a draw asked for go to their worker, and each one that lands repaints (a placeholder until then, never a render on this thread).
        if super::marks_tick(self.core.event_proxy.clone()) {
            self.core.mark_dirty();
            { needs_redraw = true; self.core.note_redraw(); }
        }
        if self.presence_probe_tick(now) {
            { needs_redraw = true; self.core.note_redraw(); }
        }
        if self.drafts_tick(now, ctx.text) {
            { needs_redraw = true; self.core.note_redraw(); }
        }
        if self.drain_voice_measure() {
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // A missed message rings the taskbar and tray orb in magenta, as the contacts list rings the avatar (Nick 2026-11-08): exactly when a row the list shows wears the ring (unread_rows).
        // An edge of the state the list draws from, pushed once per change; ctx.window reaches the taskbar on Windows and X11, and the tray backends cover the rest.
        #[cfg(not(any(target_os = "android", target_os = "ferros")))]
        {
            let unread = self.core.unread_rows().next().is_some();
            if unread != self.unread_orb {
                self.unread_orb = unread;
                crate::platform::tray::set_unread(unread);
                let icon = if unread { crate::platform::tray::orb_rgba(crate::platform::tray::WINDOW_ORB, true) } else { None };
                ctx.window.set_icon(icon.as_ref().map(|(rgba, w, h)| (rgba.as_slice(), *w, *h)));
                if unread {
                    crate::logf!("UNREAD: the orb wears the magenta dot ({})", self.core.unread_rows().collect::<Vec<_>>().join(", "));
                } else {
                    crate::log("UNREAD: the orb drops the magenta dot");
                }
            }
        }
        // The glass radius lands from the insets listener after the first layout — apply it the frame it arrives (no-op once installed).
        #[cfg(target_os = "android")]
        if let Some(chrome) = self.chrome.as_mut() {
            // Both asked after the chrome is let go (the asks take the app).
            let glass = chrome.set_glass_radius(crate::platform::jni_android::glass_radius_px());
            // The status-bar inset lands from the same listener; the orb and every top-anchored layout follow it (ui::safe_top_px reads the static live, so the layouts are right on the next frame).
            let insets = chrome.set_orb_insets(crate::platform::jni_android::top_inset_px() as f32, crate::platform::jni_android::left_inset_px() as f32);
            if glass {
                { needs_redraw = true; self.core.note_redraw(); }
            }
            if insets {
                self.core.mark_dirty();
                { needs_redraw = true; self.core.note_redraw(); }
            }
        }
        // Frame fence for the deferred send drain: entries queued during THIS tick's input pass wait until the next one, guaranteeing the pending bubble a rendered frame before the wire half runs.
        self.core.tick_serial += 1; // u64 per tick — centuries at any frame rate
        // Storage-failure latch → the amber banner. Writer threads and open paths can only set a static (no &mut self there); this mirror is how a fence error or a dead vault open reaches the screen — 1,276 of them once ran for hours as log lines while the UI claimed all was well (2026-08-24).
        dirty_checkpoint!();
        if crate::storage::vault_sick() && !self.core.vault_degraded {
            self.core.vault_degraded = true;
            self.core.vault_degraded_latched = true;
            self.core.mark_dirty();
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // The recovery edge, mirrored back: a writer cleared the latch (a persist succeeded after a failure). Only a LATCH-raised amber clears — a mirror healed at open or a dead open is not undone by a later write. Interaction-free and timer-free: the write itself is the edge.
        if self.core.vault_degraded_latched && !crate::storage::vault_sick() {
            self.core.vault_degraded = false;
            self.core.vault_degraded_latched = false;
            self.core.say(tr(Msg::StorageRecovered).into_owned());
            self.core.mark_dirty();
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // The lost latch rides the same mirror, one severity up: pruned values or a dead vault open → the RED banner.
        if crate::storage::vault_data_lost() && !self.core.vault_data_lost {
            self.core.vault_data_lost = true;
            self.core.mark_dirty();
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // Android foreground edges, latched by nativeSetForeground on the Activity main thread and drained here where &mut self lives (2026-08-18). Pause retracts the clearer claim (siblings may ding again — the drop-sweep at their end covers anything that crossed in flight); resume is the same human-is-here edge as a desktop focus gain. When both latched since the last tick (fast pause→resume), apply them in the order that ends at the CURRENT truth.
        #[cfg(target_os = "android")]
        {
            let (lost, gained) = crate::platform::jni_android::take_foreground_edges();
            if lost || gained {
                // Intermediate flapping collapses to the current truth: a pause→resume that both landed since the last tick is just "still here" (claim never retracted — continuity), and a resume→pause is just "gone".
                self.on_focus_changed(crate::platform::jni_android::app_in_foreground());
            }
        }

        // A NOTIFICATION TAP opens the conversation it named (latched by the Activity, or by a clicked desktop notification, and taken here where &mut self lives). Only once signed in; until then it stays latched for the first signed-in tick.
        if self.core.signed_in() {
            #[cfg(target_os = "android")]
            let tapped = crate::platform::jni_android::take_open_conversation();
            #[cfg(not(target_os = "android"))]
            let tapped = crate::platform::desktop_notify::take_open_conversation();
            if let Some(id) = tapped {
                let id = crate::types::ConversationId::from_bytes(id);
                if self.enter_conversation_id(id) {
                    crate::logf!("NOTIFY: tap opened conversation {}", hex::encode(&id.as_bytes()[..4]));
                    { needs_redraw = true; self.core.note_redraw(); }
                } else {
                    crate::logf!("NOTIFY: tap named conversation {}, which this device does not hold", hex::encode(&id.as_bytes()[..4]));
                }
            }
            // A departure request's notification opens the Fleet page at its top, where the request's Approve and Deny are (owner, 2026-11-10).
            #[cfg(target_os = "android")]
            let fleet_tapped = crate::platform::jni_android::take_open_fleet();
            #[cfg(not(target_os = "android"))]
            let fleet_tapped = crate::platform::desktop_notify::take_open_fleet();
            if fleet_tapped {
                self.change_focus(None);
                self.settings_content_scroll = 0.0;
                self.refresh_fleet_retired();
                self.state = AppState::Settings(SettingsPage::Fleet);
                crate::log(if self.depart_asked().is_some() {
                    "NOTIFY: tap opened the Fleet page on the departure request"
                } else {
                    "NOTIFY: tap opened the Fleet page; the departure request was settled meanwhile"
                });
                { needs_redraw = true; self.core.note_redraw(); }
            }
        }

        // Point the top-left orb at the current subject (peer avatar + their presence ring in a conversation, else the Photon orb + our connectivity). Self-diffing — a no-op unless the contact / avatar / screen changed.
        let orb_redraw = self.update_orb();

        // Deferred message delete: runs only AFTER the "deleting…" frame painted (see pending_delete). TOMBSTONE, not removal: the flag propagates monotonically thru fleet sync (push + sweep + merge true-wins), and a hidden DELETE marker rides the chain to the FRIEND so their side tombstones too — delete-for-everyone. Content is preserved internally (braid weave dependency — see ChatMessage::deleted).
        let armed = match self.pending_delete {
            Some(((id, ts, out), true)) => {
                self.pending_delete = None;
                // The conversation may have gone while the "deleting…" frame painted — nothing left to tombstone then.
                self.core.conv_by_id(id).is_some().then_some((id, ts, out))
            }
            _ => None,
        };
        if let Some((sci, ts, out)) = armed {
            let mut tombstoned: Option<ChatMessage> = None;
            // Deleting a wave card deletes the wave: the recording row that references it goes too (its blob is shredded below like any attachment).
            let mut cascade: Vec<ChatMessage> = Vec::new();
            if let Some(conv) = self.core.conv_by_id_mut(sci) {
                let is_wave = conv.messages.iter().any(|m| m.timestamp == ts && m.is_outgoing == out && m.wave.is_some());
                if let Some(m) = conv
                    .messages
                    .iter_mut()
                    .find(|m| m.timestamp == ts && m.is_outgoing == out)
                {
                    if !m.deleted {
                        m.deleted = true;
                        tombstoned = Some(m.clone());
                    }
                }
                if is_wave {
                    for m in conv.messages.iter_mut().filter(|m| !m.deleted && matches!(m.reference, Some((crate::types::RefKind::Wave, t)) if t == ts)) {
                        m.deleted = true;
                        cascade.push(m.clone());
                    }
                }
                if tombstoned.is_some() || !cascade.is_empty() {
                    conv.invalidate_digest(); // a tombstone drops a row from the syncable set
                }
            }
            // Blob shredding runs OFF-THREAD (field 2026-09-12: deleting a wave froze photon for minutes — a kept recording is a CHUNKED blob, one vault commit per chunk, and the vault was committing at seconds per op; the UI thread owes nobody those commits). Deletes are idempotent and nothing here awaits them.
            let mut shred: Vec<[u8; 32]> = Vec::new();
            for row in &cascade {
                if let Some(f) = row.file.as_ref() {
                    shred.extend(f.stored_names());
                }
            }
            if !cascade.is_empty() {
                self.core.push_conversation_rows_to_siblings(sci, &cascade, None);
            }
            if tombstoned.is_some() {
                // OFF-THREAD (ticket 2026-09-02): this was the last save_messages call still running synchronously on the UI thread — a delete froze the frame behind an encrypted table write (the delta gate shrank it, but the vault commit is still milliseconds the render loop doesn't have). The async writer's coalescing + quit drain cover it like any other persist.
                self.core.persist_conversation_async(sci);
            }
            if let Some(row) = &tombstoned {
                // Attachments truly shred: only ROW CONTENT is braid-bound (preserved) — the blob file has no weave duty, so the bytes themselves are deleted (off-thread, below) here and on every device that applies this tombstone, under every name a copy can rest under (`AttachRef::stored_names`).
                if let Some(f) = row.file.as_ref() {
                    shred.extend(f.stored_names());
                }
            }
            if !shred.is_empty() {
                queue_job(&self.core.seal_job_tx, move || {
                    for h in shred {
                        crate::storage::blob_delete(&h);
                    }
                });
            }
            if let Some(row) = tombstoned {
                // Fleet-wide: the tombstoned row rides the ordinary sibling push (merge upgrades true-wins).
                self.core.push_conversation_rows_to_siblings(sci, std::slice::from_ref(&row), None);
                // Cross-party: the hidden delete marker on the chain (friend conversations with a local chain; a chainless device's fleet tombstone still reaches the chain owner, which is where a follow-up marker could ride — v1 logs the gap).
                // Send the marker only where there is someone to send it TO. Zero remote participants (our own notes) means the row is already gone everywhere it exists; a sibling is our own fleet, which the push above already covered.
                // AUTHORSHIP PROPAGATES, EXPERIENCE DOESN'T (Nick 2026-09-14): the marker rides ONLY for a row WE authored — deleting the friend's message or a wave is decluttering OUR fleet, never a reach into theirs (a wave is a shared event; each side's archive is their own memory of it).
                let us = self.core.own_party_id();
                let has_remote = us.is_some_and(|us| self.core.conv_by_id(sci).is_some_and(|v| v.remote_count(&us) > 0));
                let is_sib = self.core.pair_contact_of(sci).is_some_and(|ci| self.core.contacts[ci].is_sibling);
                if has_remote && !is_sib && !row.is_outgoing {
                    crate::log("msg-details: their row (or a shared record) — fleet tombstone only, the friend keeps their copy");
                } else if has_remote && !is_sib && row.wave.is_none() {
                    if self.core.send_control_in_conversation(sci, crate::types::RowControl::Delete { target: ts }, crate::network::time_base::stamp_osc()) {
                        crate::log(
                            "msg-details: delete marker sent to the friend (delete-for-everyone)",
                        );
                    } else {
                        crate::log("msg-details: no local chain for the delete marker — fleet tombstone propagates; the friend keeps their copy until a chain-holding device re-sends");
                    }
                }
                crate::log("msg-details: message tombstoned (deleted-for-everyone)");
            }
            self.selected_msg = None;
            self.selected_msg_copied = None;
            self.msg_wrap = None; // row set changed — drop the wrap cache outright
            self.core.mark_dirty();
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // The core's edges that need no screen (chain replication, the roster's seed push, the phonebook's load, our own record, the fleet sweep): `core_edges`, which the headless tick runs too.
        self.core.core_edges(now);


        // IME-inset watch (Android): the surface never resizes for the keyboard, so an inset change arrives with NO resize event — diff it here and relayout the bottom-anchored widgets + repaint. Cheap atomic read per tick.
        #[cfg(target_os = "android")]
        {
            let ime = crate::platform::jni_android::ime_inset_px();
            if ime != self.last_ime_inset {
                // Said on the launch screen only, where the form rides the keyboard: a tap that lands as the attest button moves is read from these lines beside fluor's TOUCH lines.
                if matches!(self.state, AppState::Launch(_)) {
                    crate::logf!("IME: the keyboard's inset moved {} to {} px on the launch screen; the attest form is laid out again", self.last_ime_inset, ime);
                }
                self.last_ime_inset = ime;
                self.update_widget_layout(ctx);
                self.core.mark_dirty();
                { needs_redraw = true; self.core.note_redraw(); }
            }
        }

        // The host's keyboard watch (ferros, `on_keyboard_inset`): as Android's above, the frame never resizes for the keyboard, so a change of its rows lays the bottom-anchored widgets out again here; and so does the launch form's extra lift coming or going (the permanence warning under the button, `launch_lift_below`), which can change with the keyboard already up. The rows are never set on a host without a composited keyboard, so they stay 0 there.
        let lift_below = self.launch_lift_below(ctx.viewport.width_px as usize, ctx.viewport.height_px as usize, ctx.viewport.ru);
        // The safe circle (ferros, `on_safe_area`) moves the orb and everything laid round it; elsewhere it is never set and this never fires.
        if crate::ui::safe_circle() != self.safe_laid {
            self.place_orb(ctx);
        }
        if self.keyboard_rows != self.keyboard_rows_laid || lift_below != self.lift_below_laid || crate::ui::safe_circle() != self.safe_laid {
            self.keyboard_rows_laid = self.keyboard_rows;
            self.lift_below_laid = lift_below;
            self.safe_laid = crate::ui::safe_circle();
            self.update_widget_layout(ctx);
            self.core.mark_dirty();
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // Android sticky-session freshness: while signed in, on a fresh resume/attest (deadline None) and every jittered 30–60 min after, fire the "ensure" signal — Kotlin reads the sticky and only re-posts if the OS evicted it. Keeps the reinstall-survival capsule alive against Samsung's sticky eviction, cheaply (the read-then-skip means no churn when it's already there). Only overrides an idle signal so a fresh attest's force-post (1) or a nuke (-1) is never clobbered.
        #[cfg(target_os = "android")]
        if self.core.session.is_some() && self.core.pending_broadcast_signal == 0 {
            let due = self.core.next_session_broadcast.map_or(true, |t| now >= t);
            if due {
                self.core.pending_broadcast_signal = 2;
                self.core.next_session_broadcast =
                    Some(now + std::time::Duration::from_secs(crate::jitter(3600).max(60) as u64));
            }
        }

        // Toast screen-change watch: capture the screen the toast first renders on; a later mismatch (user navigated — INCLUDING settings page-to-page, hence the full AppState value not the discriminant) clears it. Clicks/scrolls/zoom never clear a toast — see clear_toast.
        self.drain_core_events();
        if self.ready_toast.is_some() {
            match &self.ready_toast_screen {
                None => self.ready_toast_screen = Some(self.state.clone()),
                Some(s) if *s != self.state => {
                    self.clear_toast();
                    { needs_redraw = true; self.core.note_redraw(); }
                }
                _ => {}
            }
        }

        // Page-change focus drop (see `last_screen`): a screen swap must never leave the previous screen's textbox focused — the orphaned box kept its blinkey firing and its focus glow lit after navigating away. `change_focus(None)` also lowers the Android IME via the pending-keyboard signal.
        if self.state != self.last_screen {
            let same_screen = match (&self.state, &self.last_screen) {
                (AppState::Launch(_), AppState::Launch(_)) => true,
                (AppState::Ready | AppState::Searching, AppState::Ready | AppState::Searching) => {
                    true
                }
                (AppState::Settings(a), AppState::Settings(b)) => a == b,
                _ => false,
            };
            dirty_checkpoint!();
            if !same_screen {
                self.change_focus(None);
                // A screen swap must also re-raster the CACHED bg layer — it's dirty-gated and nothing else invalidates it on navigation, so the previous screen's backdrop stayed baked beneath the new one (the launch chromatic wave + wordmark showing thru the settings panel; the settings divider-split noise lingering after Back). One noise re-raster per screen change is cheap.
                if let Some(chrome) = self.chrome.as_mut() {
                    // The dirty bg layer makes the frame a whole one, so the host clears the previous screen's hits everywhere before the render (fluor `paint::clear_hits`), and the chrome claims its own (the orb's) at its flatten every frame (until 2026-11-17 the chrome was invalidated here too, only so its re-raster would wipe the map).
                    chrome.invalidate_bg();
                }
                { needs_redraw = true; self.core.note_redraw(); }
            }
            self.last_screen = self.state.clone();
        }

        // The orb's ring: green while fgtw.org answers OR any peer is heard, red with neither (network_reachable), moved on the edge of that value; a conversation or a wave owns the orb then and paints its own.
        let reachable = self.network_reachable();
        if reachable != self.shown_reachable {
            self.shown_reachable = reachable;
            if self.orb_contact.is_none() && self.orb_wave.is_none() {
                if let Some(chrome) = self.chrome.as_mut() {
                    chrome.set_orb_tint(orb_tint_for(reachable));
                }
            }
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // Freeze / unfreeze the busy widgets (attest field+button while attesting, search box+plus while adding) before anything else this frame — disabled widgets drop out of dispatch via their fluor accessors.
        if self.sync_busy_freeze() {
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // The Add machine's edges Photon learns by looking: the AddDevice screen shown or gone by any path (back, orb, an add starting), the fleet key's RAM copy, the BLE beacons heard since the last tick, and its deadline.
        if self.add_tick() {
            { needs_redraw = true; self.core.note_redraw(); }
        }
        if self.join_tick() {
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // Pairing v2 beacon scan (docs/pairing-v2.md): scan exactly while the Add machine asks for it (its Radios), diffed per tick so the radio follows its state without scattered call sites.
        // The scanner is identity-agnostic — it collects photon-magic service UUIDs and the machine resolves each to a candidate by keyed tag.
        let want_scan = self.add_radios.0;
        if want_scan != self.core.beacon_scan_active {
            if want_scan {
                crate::network::pairing_beacon::start_scan();
                self.core.beacon_scan_active = true;
                // The scan clears its heard list on start, so every hearing from here on is new to the machine.
                self.add_ble_fed = None;
            } else {
                crate::network::pairing_beacon::stop_scan();
                self.core.beacon_scan_active = false;
            }
        }
        // The NFC reader: while the Add machine asks for it (a joiner's tap), and while a departure request is pending on an attested device (owner, 2026-11-10: a tap of the leaving device, which serves its request's salt, is Approve; the reverse of add).
        // Android reader mode runs only with the app in front, so the screen is on.
        // Diffed per tick like the scan, so every exit path stops the radio.
        let want_add_reader = self.add_radios.1;
        let want_depart_reader = self.depart_asked().is_some() && self.core.session.is_some();
        let want_reader = want_add_reader || want_depart_reader;
        if want_reader != self.depart_nfc_reader {
            if want_reader {
                crate::network::pairing_nfc::start_reader();
            } else {
                crate::network::pairing_nfc::stop_reader();
            }
            self.depart_nfc_reader = want_reader;
        }
        // A tap that read the pending departure request's salt approves it.
        let mut tapped = if want_reader { crate::network::pairing_nfc::take_secret() } else { None };
        if want_depart_reader {
            if let Some(s) = tapped.filter(|s| self.depart_asked().is_some_and(|(_, _, salt)| salt == *s)) {
                crate::logf!("NFC: tap read departure request {}: approving", hex::encode(&s[..4]));
                tapped = None;
                self.depart_step(fgtw::flow::Event::NfcRead { secret: s });
                { needs_redraw = true; self.core.note_redraw(); }
            }
        }
        // NFC instant add: a tapped secret matching a candidate's published commitment IS the proximity and intent proof, so the machine adds with no words typed and no press (a secret matching no candidate changes nothing).
        if want_add_reader {
            if let Some(s) = tapped {
                crate::logf!("NFC: tap read secret {}: handed to the add flow", hex::encode(&s[..4]));
                self.add_step(fgtw::flow::Event::NfcRead { secret: s });
                // Field 2026-12-31: a phone from before v164 could not read a v166 phone's request, held no candidate, and three taps each vibrated and left no line saying why nothing was added.
                if let Some(v) = self.add_view.as_ref().filter(|v| v.adding.is_none()) {
                    crate::logf!("NFC: the tapped secret {} matched none of the {} request(s) held: nothing added", hex::encode(&s[..4]), v.rows.len());
                    self.core.say(tr(fgtw::text::Msg::TapNoRequest).into_owned());
                }
                { needs_redraw = true; self.core.note_redraw(); }
            }
        }

        // Compute per-tick delta_time for the attest-animation accumulator. `last_tick` is None on the very first tick — bootstrap to "zero elapsed" so the accumulator doesn't take a huge jump on startup.
        let delta_time = match self.last_tick {
            Some(prev) => now.duration_since(prev).as_secs_f32(),
            None => 0.,
        };
        self.last_tick = Some(now);
        // The display frames this tick spans (FrameClock): on ferros from the real time at the panel's rate, so a slow tick steps every frame it missed; elsewhere one a tick, as every per-frame step ran before.
        #[cfg(target_os = "ferros")]
        let frames = self.frame_clock.advance(delta_time, FERROS_PANEL_HZ);
        #[cfg(not(target_os = "ferros"))]
        let frames = 1u32;
        // The title arc's snap (ferros): its halving once for each display frame passed while the pages turn home.
        // Its frame is the pages' band alone (slide_dirty, damage_rect), so it asks for a frame without dirtying the scene.
        let slide_redraw = self.title_arc_tick(frames);

        // Spectrum animation while attesting: wave phase advances at 2π rad/sec = 1 cycle/sec. Provides the visual "query in flight" cue the legacy build had — the bar slowly slides while we wait for FGTW to answer. Idle / Fresh / Error states leave the phase frozen so the screen stays calm.
        // HELD STILL FOR THE PROOF (owner 2026-11-17: a Pixel's handle proof went from 2.5 s to about 14 s while this redrew the whole screen every frame): the memory-hard proof gets the cores and the memory bandwidth, and the screen redraws once per stage change (the stage line under the wave), the stage's own edge.
        let proving = matches!(self.state, AppState::Launch(LaunchState::Attesting)) && crate::network::handle_query::ATTEST_STAGE.load(std::sync::atomic::Ordering::Relaxed) == crate::network::handle_query::attest_stage::PROVING;
        let stage = crate::network::handle_query::ATTEST_STAGE.load(std::sync::atomic::Ordering::Relaxed);
        if matches!(self.state, AppState::Launch(LaunchState::Attesting)) && stage != self.attest_stage_drawn {
            self.attest_stage_drawn = stage;
            { needs_redraw = true; self.core.note_redraw(); }
        }
        if !proving && (matches!(self.state, AppState::Launch(LaunchState::Attesting))
            || matches!(self.state, AppState::Searching))
        {
            self.attest_band_drawn_at = None;
            self.attest_anim_phase += delta_time * std::f32::consts::TAU;
            self.attest_anim_phase %= std::f32::consts::TAU;
            if let Some(chrome) = self.chrome.as_mut() {
                chrome.invalidate_bg();
            }
            { needs_redraw = true; self.core.note_redraw(); }
        } else if proving {
            // THE PROOF KEEPS THE CORES AND THE WAVE STILL MOVES (owner 2026-11-30, "the logo animation freezes completely upon attesting"): sixteen frames a second of the attest band alone (the spectrum and the wordmark over it, render.rs), instead of the whole screen at every display frame that made a Pixel's proof five times slower (2026-11-17 above).
            let due = self.attest_band_drawn_at.map_or(true, |t| now.duration_since(t) >= PROVING_FRAME_EVERY);
            if due {
                let since = self.attest_band_drawn_at.map_or(delta_time, |t| now.duration_since(t).as_secs_f32());
                self.attest_band_drawn_at = Some(now);
                self.attest_anim_phase += since * std::f32::consts::TAU;
                self.attest_anim_phase %= std::f32::consts::TAU;
                self.attest_band_only = true;
                { needs_redraw = true; self.core.note_redraw(); }
            }
        }

        // Add-friend hourglass: stochastic wobble (≈ −12..+13°/tick) while a search is in flight, so the icon "shakes" like sand. xorshift keeps it dependency-free; the icon lives in the foreground (not the bg layer), so a plain redraw repaints it.
        if self.core.add_in_flight {
            self.hourglass_rng ^= self.hourglass_rng << 13;
            self.hourglass_rng ^= self.hourglass_rng >> 7;
            self.hourglass_rng ^= self.hourglass_rng << 17;
            let wobble = (self.hourglass_rng % 26) as f32 - 12.0; // −12..+13
            self.hourglass_angle = (self.hourglass_angle + wobble).rem_euclid(360.0);
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // Answer/Decline pressed on the Android wave notification (backgrounded ring): the action intent latched a flag on the service thread; drain it here on the UI thread that owns the wave state.
        #[cfg(target_os = "android")]
        if let Some(answer) = crate::platform::jni_android::take_wave_action() {
            if answer {
                // The notification's Answer is a Wave back, thru the grants gate like the button.
                self.request_wave(super::wave_ui::GrantIntent::Answer { beam: false });
            } else {
                self.decline_wave();
            }
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // LIVE DIGITS (Nick 2026-10-01, "doesn't update live"): the wake landed at a digit edge; repaint iff a live reading's text actually changed since the last tick, so the edge lands one frame and a cursor blink in a conversation lands none.
        {
            let live = self.live_readings();
            if live != self.live_last {
                self.live_last = live;
                // A conversation's reading is its strip's age alone: drawn in the box the last frame drew its lines in (`strip_live_rect`), and not at all when the strip was off the list.
                // A frame since that was not the conversation's leaves no box, and the frame is whole.
                match (matches!(self.state, AppState::Conversation), self.strip_live_rect) {
                    (true, Some(r)) => {
                        if !r.is_empty() && !self.ring_damage.contains(&r) {
                            self.ring_damage.push(r);
                            self.core.note_redraw();
                        }
                    }
                    _ => {
                        needs_redraw = true;
                        self.core.note_redraw();
                    }
                }
            }
        }
        // Full-screen ring panel: the pulse rings are a pure function of now, so a ringing wave just needs the frame to repaint fully (the panel covers the whole surface; partial damage would leave stale pulse arcs).
        if self
            .core
            .active_wave
            .as_ref()
            .map_or(false, |c| c.phase == crate::wave::WavePhase::Ringing)
        {
            self.core.mark_dirty();
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // THE WAVE FIELD repaints every tick while an Active wave owns the screen (field 2026-09-28, "like 1fps": the wakeups flowed at 32/s but only the once-a-second timer below marked the scene, so the ripples moved once a second). The audio is the edge; the tick rate is how often it is shown.
        // Frozen while nobody is looking (unfocused, hidden, or the display off — the proximity blank at the ear included): the once-a-second timer below still keeps the panel honest.
        // Ringing OUT too: our mic ripples from our avatar before they answer (Nick 2026-09-29).
        if !self.wave_minimized && self.core.wave_field_watched() && self.core.active_wave.as_ref().map_or(false, |c| matches!(c.phase, crate::wave::WavePhase::Active | crate::wave::WavePhase::Outgoing)) {
            self.core.mark_dirty();
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // Minimised with a beam flowing: a new picture (every fourth, so a run of them is one repaint) marks the scene for the bar's thumbnail; nothing wakes the tick on a picture, so the 2 Hz wave wake samples this, and the thumbnail moves at most twice a second under someone typing.
        if self.wave_minimized && matches!(self.core.wave_phase(), Some(crate::wave::WavePhase::Active | crate::wave::WavePhase::Outgoing)) {
            let gen = crate::wave::beam_session::PICTURE_GEN.load(std::sync::atomic::Ordering::Relaxed);
            if gen - self.bar_picture_gen >= 1 << 2 {
                self.bar_picture_gen = gen;
                self.core.mark_dirty();
                { needs_redraw = true; self.core.note_redraw(); }
            }
        }
        // An ACTIVE wave, a pair's or a group's, repaints once a second (field 2026-09-12: the wakeups flowed at 2 Hz but nothing marked the scene, so the timer, the live stats and the path ring froze on their first frame).
        if matches!(self.core.wave_phase(), Some(crate::wave::WavePhase::Active | crate::wave::WavePhase::Outgoing)) {
            if self.last_wave_redraw.map_or(true, |t| now.duration_since(t) >= std::time::Duration::from_secs(1)) {
                self.last_wave_redraw = Some(now);
                self.core.mark_dirty();
                { needs_redraw = true; self.core.note_redraw(); }
            }
        } else {
            self.last_wave_redraw = None;
        }

        // Rubber-band spring: any scroll axis stretched past its bounds closes half the way back each frame, the ferros convention (Nick 2026-11-14: "100px away, we move 50, then 25, then 12"): whole pixels, the magnitude shifted right by one, so it floors toward the bound and lands exactly on it. The shift is on the magnitude with the sign put back, since an arithmetic shift of a negative floors away from zero (-1 >> 1 is -1) and the top end would never land. The e^(-8t) ease this replaces stuck past the top: the contacts offset is whole pixels, and below about 4 px of overshoot the eased value rounded back to the same pixel every frame. Runs only while an axis is out of range, so steady-state ticks are free. Scroll moves content (and its hit stamps), so a spring frame is a full scene frame with chrome invalidated — same as the wheel handler's frames.
        {
            let relax = |v: &mut f32, hi: f32| -> bool {
                let bound = if *v < 0.0 {
                    0.0
                } else if *v > hi {
                    hi
                } else {
                    return false;
                };
                // The cast drops the fraction: an overshoot under a pixel lands at once.
                let over = (*v - bound) as i32;
                *v = bound + ((over.abs() >> 1) * over.signum()) as f32;
                true
            };
            // Once for each display frame passed, until the axis is back in range.
            let relax_frames = |v: &mut f32, hi: f32| -> bool {
                let mut any = false;
                for _ in 0..frames {
                    if !relax(v, hi) {
                        break;
                    }
                    any = true;
                }
                any
            };
            dirty_checkpoint!();
            let mut spring = false;
            if matches!(self.state, AppState::Settings(_)) {
                spring |= relax_frames(&mut self.settings_rail_scroll, self.settings_rail_extent);
                spring |= relax_frames(
                    &mut self.settings_content_scroll,
                    self.settings_content_extent,
                );
            }
            if matches!(self.state, AppState::Ready) {
                let mut c = self.contacts_scroll as f32;
                if relax_frames(&mut c, self.contacts_scroll_extent as f32) {
                    self.contacts_scroll = c.round() as isize;
                    spring = true;
                }
            }
            if matches!(self.state, AppState::Conversation) && !self.wave_screen() {
                let ceiling = self.msg_max_scroll;
                let floor = self.msg_max_floor;
                if let Some(conv) = self.core.active_conv_mut() {
                    spring |= relax_frames(&mut conv.scroll_offset, f32::INFINITY);
                    // Clamp the STORED offset to the last-rendered ceiling: the 0-end rubber-bands (relax above, hi=∞), but drifting PAST the top (offset > max_scroll after the viewport shrank/grew) must snap back, else the list sticks above the oldest message until you scroll down thru the excess. Only pull DOWN — never fight an active drag toward 0.
                    // A ceiling that rows landing above the screen left a floor (`msg_max_floor`) pulls nothing down: the true one is higher, and the next frame measures it.
                    if !floor && conv.scroll_offset > ceiling {
                        conv.scroll_offset = ceiling;
                        spring = true;
                    }
                }
            }
            if spring {
                self.core.mark_dirty();
                { needs_redraw = true; self.core.note_redraw(); }
                if let Some(chrome) = self.chrome.as_mut() {
                    chrome.invalidate_bg();
                    chrome.invalidate_chrome();
                }
            }
            // Compose-box fling: apply this frame's velocity, then decay it — magnitude >> 1, minus one — so it lands on exactly zero (zero = done, no timer). Hitting either end of the band ends it early.
            // Once for each display frame passed.
            if self.compose_fling != 0 && !self.pointer_down && frames > 0 {
                for _ in 0..frames {
                    let v = self.compose_fling;
                    let moved = self.message_textbox.as_mut().is_some_and(|tb| tb.scroll_by(v as f32));
                    let m = (v.abs() >> 1) - 1;
                    self.compose_fling = if !moved || m <= 0 { 0 } else { m * v.signum() };
                    if self.compose_fling == 0 {
                        break;
                    }
                }
                self.core.mark_dirty();
                { needs_redraw = true; self.core.note_redraw(); }
            }
            // THE LIST FLING'S SAMPLER: one sample per FRAME while the finger is down — this frame's accumulated drag delta, zero when it did not move — and the fling is the median of the last five. Frames keep coming at vsync for as long as the touch is down, so a still finger pushes zeros and a lift after a pause carries no fling.
            if self.press_held || self.pointer_down {
                // A FRAME IS A NOMINAL FRAME (2026-10-07 phone log: a flick sampled 523 px in ONE tick — a slow, full-repaint tick had swallowed two or three frames' worth of finger, and the glide then replayed that whole lump every real frame). A tick that spanned n nominal frames contributes n samples of acc/n, so the window counts frames whatever the render cost.
                // WHY/PROOF: `delta_time` is the OS's frame gap — a doze or a stall makes it seconds, and an unbounded count would flood the five-sample window with one lump; a sub-frame tick still counts as one.
                // On ferros the frames are the display's own (FrameClock): a tick inside one frame pushes nothing and its movement waits in the accumulator for the frame that ends.
                #[cfg(target_os = "ferros")]
                let nominal = frames.min(8) as i32;
                #[cfg(not(target_os = "ferros"))]
                let nominal = ((delta_time / (1.0 / 60.0)).round() as i32).clamp(1, 8);
                if nominal > 0 {
                    let acc = std::mem::take(&mut self.fling_frame_acc);
                    let per = acc / nominal;
                    for i in 0..nominal {
                        self.fling_recent.rotate_right(1);
                        // The division's remainder rides the oldest of the n samples so the sum stays exact.
                        self.fling_recent[0] = if i == nominal - 1 { acc - per * (nominal - 1) } else { per };
                    }
                    // THE FLING SPEED: the largest by magnitude of the newest three nominal-frame samples, sign kept (Nick 2026-10-07, "I honestly thought max of three was a touch better" — with samples normalised per frame and the lift frames handled at release, the two faults that made max-of-three over-eager are gone). The window keeps five for the lift logic below.
                    self.list_fling = fling_pick(&self.fling_recent[..3]);
                    self.drag_frames += nominal as u32;
                    // The title arc's turn is sampled the same way, a frame's movement a sample, for the page its lift rests on (settle_step).
                    if self.turn_axis == 1 {
                        let acc = std::mem::take(&mut self.turn_frame_acc) as i32;
                        let per = acc / nominal;
                        for i in 0..nominal {
                            self.turn_recent.rotate_right(1);
                            self.turn_recent[0] = if i == nominal - 1 { acc - per * (nominal - 1) } else { per };
                        }
                    }
                }
            }
            dirty_checkpoint!();
            // THE LIST FLING (see pane_scroll): the previous frame's delta, one pixel less each frame, until zero or a bound; a tick moves the pixels of every display frame it spans (fling_frames), none when it spans none.
            if self.list_fling != 0 && !self.pointer_down && !self.press_held && frames == 0 {
                ctx.window.request_redraw();
            } else if self.list_fling != 0 && !self.pointer_down && !self.press_held {
                let v = self.list_fling;
                if !self.fling_logged && crate::is_dev_build() {
                    self.fling_logged = true;
                    let samples = format!("{:?}", self.fling_recent);
                    let (off, max) = self.pane_offset_and_max().unwrap_or((0.0, 0.0));
                    crate::logf!(
                        "SCROLL: fling starts at {} px/frame — last five frame samples {}; the drag: {} frames sampled, {} wheel events, {} px; offset {} of {}; renders so far: {} memmove, {} full",
                        v, samples, self.drag_frames, self.drag_events, self.drag_px, off.round() as i64, max.round() as i64, self.scroll_frames_hinted, self.scroll_frames_full
                    );
                }
                let (step, after) = fling_frames(v, frames);
                let before = self.scroll_signature();
                self.pane_scroll(ctx, step, true, true);
                let moved = self.scroll_signature() != before;
                // A BOUND ENDS THE FLING (2026-10-06 phone log: every fling frame was a full repaint and the list crept at a fraction of the flick — the fling had run into the rubber zone, where each frame moves a resisted sliver, the spring fights it back, and `moved` stays true forever). Past either end the glide is over; the spring eases whatever overshoot the last step left.
                let in_bounds = self.pane_in_bounds();
                self.list_fling = if !moved || !in_bounds { 0 } else { after };
                if self.list_fling == 0 {
                    // THE SETTLE FRAME: memmove frames paint only the band, so a row's link tap targets and the like are last-known from its last full paint — one ordinary repaint at rest puts every row's bookkeeping back to truth.
                    // A conversation needs none: its walk lays out every row on the screen on every frame and measures a link its band culled, so each memmove frame leaves the bookkeeping a whole frame would (the render rig holds them equal, 2026-11-22); the contacts list skips the rows its band misses and still settles.
                    if !matches!(self.state, AppState::Conversation) {
                        self.core.mark_dirty();
                    }
                    if crate::is_dev_build() {
                        crate::logf!(
                            "SCROLL: fling ended ({}) — renders since the press: {} memmove, {} full",
                            if !moved || !in_bounds { "hit a bound" } else { "ran out" }, self.scroll_frames_hinted, self.scroll_frames_full
                        );
                    }
                }
                // `pane_scroll` decided how the frame repaints (a rigid shift, or a dirty scene at a bound) — so the next frame is asked for DIRECTLY, never thru `needs_redraw`: the tick's last line folds that into `scene_dirty`, which is exactly what made every fling frame a full repaint while the drag's frames (asked for by the touch events) rode the memmove (2026-10-06 phone log, checkpoint 3878).
                ctx.window.request_redraw();
                self.core.note_redraw();
            }
            dirty_checkpoint!();
            // Textbox TEXT-pan spring: any box carried past its scroll bounds closes half the way home each frame, as the panes do (fluor's spring takes the factor; its offset is not whole pixels, so its sub-third-pixel snap ends it). Skip the box still under the finger (the drag owns it until release). Narrow damage — the box's own text_cache_dirty → damage_rect covers the repaint, so no scene_dirty needed.
            let panning = if self.pointer_down {
                self.drag_select_hit
            } else {
                HIT_NONE
            };
            let mut tb_spring = false;
            for (_, tb) in self.textboxes_mut() {
                if tb.hit_id() != panning && tb.spring_scroll(0.5) {
                    tb_spring = true;
                }
            }
            if tb_spring {
                { needs_redraw = true; self.core.note_redraw(); }
            }
        }

        // Drive the blinkey on the focused textbox. `BlinkTimer::poll(now)` returns `true` ONLY on the rising edge of each fire (then schedules the next random 0-300ms interval and returns false the rest of the time). On each fire, toggle the focused textbox's blinkey via `flip_blinkey` — which is a no-op on an unfocused textbox, so we can call it on every textbox without gating. Tracked SEPARATELY from `needs_redraw`: a blinkey flip is fully covered by the textbox's own `damage_rect`, so a pure-blink frame must not raise `scene_dirty` — that's what keeps the idle repaint a teeny cursor-sized rect instead of the whole window.
        let mut blink_redraw = false;
        if self.blink_timer.poll(now) {
            if let Some(tb) = self.message_textbox.as_mut() {
                if tb.flip_blinkey() {
                    blink_redraw = true;
                }
            }
            for (_, tb) in self.textboxes_mut() {
                if tb.flip_blinkey() {
                    blink_redraw = true;
                }
            }
        }

        // Diagnostics log viewer: drain the off-thread decode / tail-follow the live file (no-op unless the viewer is open on its page). Rows are CONTENT — a change needs the full scene frame, not just a widget-overlay pass.
        dirty_checkpoint!();
        if self.drive_diag_log() {
            self.core.mark_dirty();
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // Self-update: drain check/apply results, then re-exec if a verified swap landed. The exec MUST happen here on the main thread, outside every borrow — the process image is replaced in place (unix) or handed off (windows), so nothing after it runs.
        // Update events (progress bar, channel states, status lines) are all page CONTENT — without scene_dirty the redraw runs but the dirty-gated content pass skips the page, so the bar painted its empty track once and froze (observed).
        dirty_checkpoint!();
        if self.drain_update_events() {
            self.core.mark_dirty();
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // Keep-transcode results: a finished N-channel recording mints its `wave.audio` row here (off-thread transcode posted back over the channel).
        self.drain_wave_env_wants();
        // A playing music pigeon sweeps its playhead (and clears itself at the end of the song — an edge, not a timer).
        if let Some(m) = self.music_play.as_ref() {
            if m.done() {
                self.music_play = None;
                self.core.mark_dirty();
            } else if m.playing() {
                self.core.mark_dirty();
            }
        }
        dirty_checkpoint!();
        if self.drain_vault_stats() {
            ctx.window.request_redraw();
        }
        // The core's own channels (holdings, the alias, the space, retention, bonds, a kept wave's row, route reports): drained in `drain_core_channels`, which the headless tick runs too.
        if self.drain_core_channels() {
            { needs_redraw = true; self.core.note_redraw(); }
            ctx.window.request_redraw();
        }
        // Bonds edits go out on the edge of leaving the page (molecules.rs).
        self.commit_bonds_if_left();
        if self.drain_wave_env() {
            { needs_redraw = true; self.core.note_redraw(); }
        }
        if self.drain_wave_export() {
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // Release's typed handle: its proof is in, and the Depart machine decides (sent, held for the copies, or the mismatch said).
        let release_verdict = self.release_verify.as_ref().and_then(|(rx, hold)| rx.try_recv().ok().map(|p| (p, *hold)));
        if let Some((proof, hold)) = release_verdict {
            self.release_verify = None;
            self.release_unbind(proof, hold);
            self.core.mark_dirty();
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // A shred's typed handle: its proof is in, and matched it carries the shred out.
        if self.security_verify_drain() {
            self.core.mark_dirty();
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // Auto-attest arm/disarm: apply the off-thread handle-proof verdict (spawned on the confirm click). Done here on the main thread so set_unattended's vault write, the checkbox, and focus stay UI-thread. Compute the verdict first so `self` isn't borrowed while we mutate it.
        let unattended_verdict = self
            .unattended_verify
            .as_ref()
            .and_then(|(rx, t)| rx.try_recv().ok().map(|ok| (ok, *t)));
        if let Some((ok, target_on)) = unattended_verdict {
            self.unattended_verify = None;
            if ok {
                self.unattended_confirm = None;
                self.change_focus(None);
                match self.confirm_switch {
                    super::GatedSwitch::Unattended => {
                        self.set_unattended(target_on);
                        if let Some(cb) = self.settings_unattended_check.as_mut() {
                            cb.set_checked(target_on);
                        }
                        self.core.say(if target_on {
                            tr(Msg::UnattendedArmedToast).into_owned()
                        } else {
                            tr(Msg::UnattendedDisarmedToast).into_owned()
                        });
                    }
                    super::GatedSwitch::Root => {
                        #[cfg(any(target_os = "linux", target_os = "macos"))]
                        self.root_switch(target_on);
                    }
                    super::GatedSwitch::Shell => {
                        self.core.set_remote_shell(target_on);
                        #[cfg(all(unix, not(target_os = "android")))]
                        if !target_on {
                            self.end_remote_shells();
                        }
                        crate::logf!("SECURITY: remote shell → {} (handle proven)", if target_on { "on" } else { "off" });
                        self.core.say(tr(if target_on { fgtw::text::Msg::SecShellOn } else { fgtw::text::Msg::SecShellOff }).into_owned());
                    }
                    super::GatedSwitch::RemoteControl => {
                        self.core.set_bridge_shell(target_on);
                        #[cfg(all(unix, not(target_os = "android")))]
                        if !target_on {
                            self.end_remote_shells();
                        }
                        crate::logf!("SECURITY: device remote control → {} (handle proven)", if target_on { "on" } else { "off" });
                        self.core.say(tr(if target_on { fgtw::text::Msg::SecRemoteOn } else { fgtw::text::Msg::SecRemoteOff }).into_owned());
                    }
                }
            } else {
                // The wrong entry is cleared, as the shred's is, so the mismatch line stands until the next keystroke (the tick clears it once the box holds text again).
                if let Some(tb) = self.unattended_confirm_tb.as_mut() {
                    tb.clear();
                }
                crate::log("SECURITY: the handle typed at a switch's gate is not this identity's; nothing changed");
                self.unattended_confirm_failed = true;
            }
            self.core.mark_dirty();
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // The swap waits out a live wave, group wave or ceremony (update_swap_blocked, Nick 2026-11-04): the new binary is on disk and verified, so the wave's end is the edge that lets it go.
        if let Some(blocker) = self.core.update_reexec.as_ref().filter(|_| !self.update_pressed).and_then(|_| self.update_swap_blocker()) {
            if !self.core.update_reexec_held_logged {
                self.core.update_reexec_held_logged = true;
                crate::logf!("UPDATE: the new binary is ready — holding the swap for {}", blocker);
            }
        } else if let Some(exe) = self.core.update_reexec.take() {
            crate::log("UPDATE: re-exec into the new binary");
            // The open draft first (2026-10-06): drafts persist on blur/leave/quit and a 60 s deadline, so without this up to a minute of typing died with the image.
            self.flush_draft();
            // exec() replaces the process image (and the Windows arm exits) — drain the durable writers first (same law as the quit edge: a queued row must not die with the image), then flush the soft-mode batch or the update trail (and everything since the last edge) dies here.
            self.core.drain_durable_writers();
            crate::flush_log_buffer();
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                let err = std::process::Command::new(&exe)
                    .args(std::env::args().skip(1))
                    .exec();
                // exec only returns on failure.
                crate::logf!(
                    "UPDATE: re-exec failed: {} — keep running the old image",
                    err
                );
            }
            #[cfg(windows)]
            {
                match std::process::Command::new(&exe)
                    .args(std::env::args().skip(1))
                    .spawn()
                {
                    Ok(_) => std::process::exit(0),
                    Err(e) => crate::logf!(
                        "UPDATE: relaunch failed: {} — keep running the old image",
                        e
                    ),
                }
            }
            #[cfg(not(any(unix, windows)))]
            {
                // No re-exec on this platform: the staged image is not launched.
                drop(exe);
            }
        }

        // Everything network/protocol lives in advance_protocol(): presence sweep, channel drains, CLUTCH ceremony + chain advancement, retransmits. It touches NO surface, so it can also run headless from the Android foreground service while the app is backgrounded (screen off ⇒ the Choreographer stops calling tick, but the state is alive — see docs/background-tick.md). The frame-only work (animations above, render below) stays here in tick.
        // Compose GROWTH is a layout edge: a keystroke that changes the wrapped line count moves list_bottom, so the following frame reflows the scene — the keystroke frame itself stays narrow (the grown box paints over the stale list for that one frame; its own damage covers the new bbox).
        let compose_lines = self
            .message_textbox
            .as_ref()
            .map(|t| t.line_count())
            .unwrap_or(1);
        dirty_checkpoint!();
        if compose_lines != self.painted_compose_lines {
            self.painted_compose_lines = compose_lines;
            self.core.mark_dirty();
            { needs_redraw = true; self.core.note_redraw(); }
        }

        {
            let t = Instant::now();
            needs_redraw |= self.advance_protocol(now);
            self.tick_prof_add("advance_protocol (whole)", t.elapsed().as_secs_f32() * 1000.0);
            self.tick_prof_add("tick (whole)", now.elapsed().as_secs_f32() * 1000.0);
        }

        // REDRAW-STORM REPORT (2026-09-10, Nick's phone at 100% CPU on Ready with nothing on screen moving): once per five seconds, only when more than thirty dirty ticks a second went by, name the lines that asked for them (`RedrawAsk`: each a file and line).
        self.front_keep();
        // A SLOW TICK NAMES ITSELF: the thread that draws stood still this long, and these sections are where (a section with no timer of its own shows as the remainder).
        // Until 2026-12-27 only the sections with a timer could say so, and a vault write waiting out the vault's walk in one without stopped the screen for seven seconds with no line naming it.
        let tick_ms = now.elapsed().as_secs_f32() * 1000.;
        if tick_ms >= (1 << 8) as f32 {
            let parts: Vec<String> = self.tick_prof.iter().filter_map(|(l, t)| {
                let was = prof_before.iter().find(|(b, _)| b == l).map_or(0., |(_, t)| *t);
                (*t - was >= (1 << 4) as f32).then(|| format!("{} {:.0}", l, *t - was))
            }).collect();
            crate::logf!("PERF: a tick took {} ms (UI thread): {}", tick_ms as u32, parts.join(", "));
        }
        {
            self.tick_stat_n += 1;
            if needs_redraw {
                self.tick_stat_dirty += 1;
            }
            let since = *self.tick_stat_at.get_or_insert(now);
            let secs = now.duration_since(since).as_secs_f32();
            let storm = self.tick_stat_dirty as f32 / secs > 30.0;
            if (secs >= 5.0 && storm) || secs >= 30.0 {
                if storm {
                    let why = format!("{:?}", self.core.redraw_why);
                    crate::logf!("PERF: redraw storm — {} ticks/s, {} dirty/s, asked at lines {}", (self.tick_stat_n as f32 / secs).round() as u32, (self.tick_stat_dirty as f32 / secs).round() as u32, why);
                }
                // TICK PROFILE every 30 s: the sections' average cost per tick, largest first, anything over a tenth of a millisecond.
                if secs >= 30.0 {
                    let n = self.tick_stat_n.max(1) as f32; // WHY/PROOF: a stats window can close before its first tick
                    let mut prof: Vec<(&'static str, f32)> = self.tick_prof.iter().map(|(l, t)| (*l, *t / n)).filter(|(_, ms)| *ms >= 0.1).collect();
                    prof.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
                    let line: Vec<String> = prof.iter().take(10).map(|(l, ms)| format!("{l} {ms:.2}")).collect();
                    crate::logf!("PERF: tick profile — {} ticks/s, ms per tick: {}", (self.tick_stat_n as f32 / secs).round() as u32, line.join(", "));
                    self.tick_prof.clear();
                }
                self.tick_stat_n = 0;
                self.tick_stat_dirty = 0;
                self.core.redraw_why.clear();
                self.whole_frames_logged = 0;
                self.hint_refusals_logged = 0;
                self.tick_stat_at = Some(now);
            }
        }

        // Content-flavoured redraws dirty the scene (full-viewport frame); a pure blinkey flip stays out so its frame narrows to the textbox's own damage rect.
        // A handler that marked the scene dirty during this tick without raising `needs_redraw` (an invitation parked by a deferred control row) still owes the screen a frame: without one the Ready list sat stale until the next tap (Nick 2026-10-25).
        // A change the service tick made between frames counts too (see `scene_owed`): it was already dirty when this tick began, so the raised-this-tick test alone misses it.
        let raised = (self.core.scene_dirty && !self.dirty_before_tick) || std::mem::take(&mut self.scene_owed);
        self.core.scene_dirty |= needs_redraw;
        // Every source names itself (`mark_dirty`, `note_redraw`, `dirty_from`); one that did not is named here, at the tick's end, so the idle whole-frame log never reads an empty list and the gap is plain in the log.
        if self.core.scene_dirty && !self.dirty_before_tick && self.core.frame_why.is_empty() && self.dirty_event.is_empty() {
            crate::log("RENDER: the scene was marked dirty this tick by a source that named no line (named as the tick's end)");
            self.core.note_redraw();
        }
        // The contacts screen's title (people online) set here, before the frame's damage: a changed count dirties the chrome alone, and its band is the frame (render.rs ready_title).
        let title_redraw = if matches!(self.state, AppState::Ready) && !self.wave_screen() {
            let t = self.core.ready_title();
            self.chrome.as_mut().is_some_and(|c| c.set_title(t))
        } else {
            false
        };
        // A presence ring that changed alone owes its own box a frame (`ring_damage`), not the scene.
        let redraw = needs_redraw || blink_redraw || raised || title_redraw || orb_redraw || slide_redraw || !self.ring_damage.is_empty();
        dirty_checkpoint!();
        self.dirty_blame_line = dirty_blame;
        if redraw {
            ctx.window.request_redraw();
        }
        redraw
    }

    fn damage_rect(&mut self, viewport: Viewport) -> Option<PixelRect> {
        let vw = viewport.width_px as usize;
        let vh = viewport.height_px as usize;
        // Full viewport whenever immediate-mode content may have moved (`scene_dirty`), and whenever the chord hint is up or just released (stale hint pixels need one covering frame to clear).
        let chord = self.last_chord_held || self.brackets_held(Instant::now());
        // SCROLL AS A MEMMOVE (Nick 2026-10-06): a frame whose ONLY change is a rigid pane shift repaints just the exposed band plus the fixed overlays (where they sit and where their smeared copy landed); the host memmoves scratch + screen, the render memmoves the bg layer + hit map. Idempotent — the host may ask more than once a frame; the render clears the shift.
        self.scroll_hint_armed = None;
        self.damage_parts.clear();
        // THE ONE NOISE FIELD (owner 2026-11-21): the background under the whole screen sits at one offset (`noise_scroll`), and a frame that draws only part of the screen lays it at the offset the rest already shows (`noise_drawn`).
        // So a frame where it moved is drawn whole, unless a memmove carries the move: then the pane's rows bring their noise with them, and every row the move does not carry is drawn again below.
        let noise_want = (self.noise_scroll(), self.core.noise_base());
        if self.scroll_shift != 0 {
            let shift = self.scroll_shift;
            let chrome_dirty = self.chrome.as_ref().is_some_and(|c| c.damage_rect().is_some());
            let want: u8 = match self.state {
                AppState::Conversation => 1,
                AppState::Ready => 2,
                _ => 0,
            };
            // A ring owed a frame is at the place the last frame drew it, which a move has just carried away: the moved frame is drawn whole.
            let quiet = !self.core.scene_dirty && !chord && !chrome_dirty && self.ring_damage.is_empty() && want != 0 && self.viewer.is_none() && self.reader.is_none() && !self.wave_screen();
            // The contacts' filters' slat (a safe circle) is carried by the move while it moves with the list; otherwise it is drawn again where it sat and where the move took it, and a move longer than the slat leaves a gap between the two that its new place may fall in, so that frame is drawn whole.
            let slat = match (want == 2 && crate::ui::safe_circle().is_some(), self.ready_slat_rect) {
                (true, Some(r)) => {
                    let (_, off) = super::render::ready_slat_at(self.ready_blind, self.ready_blind_scroll, self.contacts_scroll as f32, self.contacts_scroll_extent as f32, self.ready_slat_h);
                    // Carried: it rose as far as the list did (the shift is the list's move down).
                    if off - self.ready_slat_off == -(shift as f32) { None } else { Some(r) }
                }
                _ => None,
            };
            let quiet = quiet && !(slat.is_some() && shift.unsigned_abs() as f32 >= self.ready_slat_h);
            // The noise moved exactly as the pane did (a zoom or a base colour in the same frame did not move it too).
            let quiet = quiet && noise_want == (self.noise_drawn.0 + shift as isize, self.noise_drawn.1);
            if let (true, Some((tag, rect, overlays))) = (quiet, self.last_pane.as_ref()) {
                let n = shift.unsigned_abs() as usize;
                let h = rect.y1 - rect.y0; // both pane writers in render.rs build y0 ≤ y1 (a top floored to the bottom, a bottom floored to the top)
                if *tag == want && n < h && rect.y1 <= vh && rect.x1 <= vw {
                    let band = if shift > 0 { PixelRect::new(rect.x0, rect.y0, rect.x1, rect.y0 + n) } else { PixelRect::new(rect.x0, rect.y1 - n, rect.x1, rect.y1) };
                    let mut dmg = band;
                    // The same pieces apart, for a host that takes damage as several rects (`damage_rects`).
                    let mut parts = vec![band];
                    // Everything outside the pane stands still while the noise under it moves with the pane: drawn again whole, so the noise there meets the pane's with no seam (a ferros contact list's pinned box and orb, a conversation's header and compose bar, the desktop's title strip).
                    // The pane lies inside the frame (checked above), so none of them reaches past it.
                    for r in super::render::around_pane(*rect, vw, vh) {
                        if !r.is_empty() {
                            dmg = dmg.union(r);
                            parts.push(r);
                        }
                    }
                    for r in overlays.iter().chain(slat.iter()) {
                        dmg = dmg.union(*r);
                        parts.push(*r);
                        // WHY/PROOF: an overlay moved by the shift can land partly or wholly off the viewport — the clip keeps its damage band inside the buffer, and an empty one is skipped just below.
                        let (y0, y1) = ((r.y0 as i64 + shift as i64).clamp(0, vh as i64) as usize, (r.y1 as i64 + shift as i64).clamp(0, vh as i64) as usize);
                        if y1 > y0 {
                            dmg = dmg.union(PixelRect::new(r.x0, y0, r.x1, y1));
                            parts.push(PixelRect::new(r.x0, y0, r.x1, y1));
                        }
                    }
                    let mut dmg = PixelRect::new(dmg.x0.min(vw), dmg.y0.min(vh), dmg.x1.min(vw), dmg.y1.min(vh));
                    self.scroll_hint_armed = Some((*rect, shift, band));
                    // Widgets with their own damage this frame (a caret blink, a drag-select) still repaint — unioned in, not dropped for the frame.
                    self.visit_app_widgets(&mut |w| {
                        if let Some(r) = w.damage_rect(vw, vh) {
                            dmg = dmg.union(r);
                            parts.push(r);
                        }
                    });
                    self.damage_parts = super::disjoint_rects(parts.into_iter().map(|r| PixelRect::new(r.x0.min(vw), r.y0.min(vh), r.x1.min(vw), r.y1.min(vh))).collect(), fluor::canvas::DAMAGE_RECTS);
                    return Some(dmg);
                }
            }
            // A shift the hint cannot carry (no pane recorded yet, a shift past the pane's height, something else changed too) is an ordinary full repaint — never a skipped one.
            if self.hint_refusals_logged < 6 && crate::is_dev_build() {
                self.hint_refusals_logged += 1;
                let pane = self.last_pane.as_ref().map(|(t, r, o)| format!("pane {} {}..{} with {} overlays", t, r.y0, r.y1, o.len())).unwrap_or_else(|| "no pane recorded".to_string());
                let why = format!("{:?}", self.core.redraw_why);
                crate::logf!(
                    "SCROLL: memmove hint refused for a {} px shift — scene_dirty {} (already set before the tick: {}, first tick checkpoint to see it: line {}), chord {}, chrome_dirty {}, screen {}, viewer {}, wave {}, fling {}; {}; redraw asks at lines {}",
                    shift, self.core.scene_dirty, self.dirty_before_tick, self.dirty_blame_line, chord, chrome_dirty, want, self.viewer.is_some() || self.reader.is_some(), self.wave_screen(), self.list_fling, pane, why
                );
            }
            return Some(PixelRect::new(0, 0, vw, vh));
        }
        // The noise moved with no memmove to carry it (a move the hint refused was made whole above): the whole frame, so it moves everywhere at once.
        let noise_moved = noise_want != self.noise_drawn;
        // THE PAGES' BAND (ferros, the title arc): a frame whose only change is the turn (a finger across a page, or its snap) moves the titles on their arc and the page bodies beside each other, and nothing above the header or below the body's floor, so the orb, the helm's corners and the rest keep their pixels.
        if self.slide_dirty && !self.core.scene_dirty && !chord && !noise_moved && self.title_arc_screen() && !self.chrome.as_ref().is_some_and(|c| c.damage_rect().is_some()) {
            let sl = SettingsLayout::compute(&viewport);
            // The header's top is the orb's bottom and the body's floor is the frame's height less the circle's floor, which is never negative (safe_layout): both rows of the frame.
            let mut dmg = PixelRect::new(0, sl.header.y as usize, vw, sl.content.bottom() as usize);
            // Widgets with their own damage this frame (a caret blink) still repaint, unioned in.
            self.visit_app_widgets(&mut |w| {
                if let Some(r) = w.damage_rect(vw, vh) {
                    dmg = dmg.union(r);
                }
            });
            return Some(dmg);
        }
        if self.core.scene_dirty || chord || noise_moved {
            // The idle whole-frame hunt: name where this frame's dirty came from, a few times per stats window.
            if self.core.scene_dirty && self.whole_frames_logged < 4 && crate::is_dev_build() {
                self.whole_frames_logged += 1;
                let from = if self.dirty_after_render {
                    "the previous render left it set".to_string()
                } else if !self.dirty_event.is_empty() {
                    self.dirty_event.to_string()
                } else if self.dirty_before_tick {
                    "outside the tick (a service drain or a handler)".to_string()
                } else {
                    "this tick".to_string()
                };
                let (screen, asks) = (format!("{:?}", self.state), format!("{:?}", self.core.frame_why));
                crate::logf!(
                    "RENDER: whole frame on {} — scene_dirty from {}; first tick checkpoint to see it: line {}; redraw asks since the last frame at lines {}",
                    screen, from, self.dirty_blame_line, asks
                );
            }
            if !self.core.scene_dirty && chord && self.whole_frames_logged < 4 && crate::is_dev_build() {
                self.whole_frames_logged += 1;
                crate::log("RENDER: whole frame for the chord hint (held or just released)");
            }
            if !self.core.scene_dirty && !chord && self.whole_frames_logged < 4 && crate::is_dev_build() {
                self.whole_frames_logged += 1;
                crate::logf!("RENDER: whole frame on {} — the background moved from {} to {} with no memmove to carry it", format!("{:?}", self.state), format!("{:?}", self.noise_drawn), format!("{:?}", noise_want));
            }
            let mut combined = PixelRect::new(0, 0, vw, vh);
            if chord {
                combined = combined.union(chord_hint_bbox(viewport, vw, vh));
            }
            return Some(combined);
        }
        // Pure widget frame (blinkey flip, drag-select growth): union each active widget's self-reported damage. This walks the SAME `visit_app_widgets` registry as dispatch/hover/render, so the gate AUTOMATICALLY mirrors what's drawn — a new textbox's blinkey/selection damage is claimed with zero hand-list (the recurring "new box's blinkie stacks / forces full-screen redraws" bug). `None` = nothing changed, host skips the render entirely.
        let mut combined: Option<PixelRect> = None;
        // Who named what, for the idle whole-frame log below (the chrome as id 0).
        let mut named: Vec<(HitId, PixelRect)> = Vec::new();
        if let Some(chrome) = self.chrome.as_ref() {
            if let Some(r) = chrome.damage_rect() {
                combined = Some(combined.map_or(r, |c| c.union(r)));
                named.push((0, r));
            }
        }
        self.visit_app_widgets(&mut |w| {
            if let Some(r) = w.damage_rect(vw, vh) {
                combined = Some(combined.map_or(r, |c| c.union(r)));
                named.push((w.id(), r));
            }
        });
        // Presence rings that changed alone (`ring_damage`), each its own box; named as id 0 too, after the chrome.
        for r in &self.ring_damage {
            // WHY/PROOF: a row at the frame's right or bottom edge has a ring box past it (the box is the ring's reach, not the frame's), and the host clears and converts the scratch up to a rect's far edges, so an overhang would index past the buffer; the cut keeps every rect inside it, as the scroll path's rects are cut above.
            let r = PixelRect::new(r.x0.min(vw), r.y0.min(vh), r.x1.min(vw), r.y1.min(vh));
            combined = Some(combined.map_or(r, |c| c.union(r)));
            named.push((0, r));
        }
        // Rings far apart are their own rects (`damage_rects`), not one box down the list between them.
        if !self.ring_damage.is_empty() {
            self.damage_parts = super::disjoint_rects(named.iter().map(|(_, r)| *r).collect(), fluor::canvas::DAMAGE_RECTS);
        }
        // The idle whole-frame hunt: a frame the widgets and the chrome made whole, with each one's rect (ferros Pro 2026-11-17: whole frames at rest with no scene_dirty).
        if combined.is_some_and(|c| c.width() * c.height() >= vw * vh / 2) && self.whole_frames_logged < 4 && crate::is_dev_build() {
            self.whole_frames_logged += 1;
            let list: Vec<String> = named.iter().map(|(id, r)| format!("{} {}x{} at {},{}", if *id == 0 { "chrome".to_string() } else { format!("widget {}", id) }, r.width(), r.height(), r.x0, r.y0)).collect();
            crate::logf!("RENDER: half the frame or more from widget damage on {} — {}", format!("{:?}", self.state), list.join("; "));
        }
        combined
    }

    /// A memmove frame's damage as its pieces (the band, each overlay where it sits and where its moved copy landed, each widget's own), merged to at most four disjoint rects (`disjoint_rects`); every other frame is `damage_rect`'s one rect (2026-11-17, the Pro: the band and the orb's overlay made one box of 16 % of the frame for a 20-row move).
    fn damage_rects(&mut self, viewport: Viewport, out: &mut [PixelRect; fluor::canvas::DAMAGE_RECTS]) -> usize {
        let Some(one) = self.damage_rect(viewport) else {
            return 0;
        };
        if self.damage_parts.is_empty() {
            out[0] = one;
            return 1;
        }
        for (o, r) in out.iter_mut().zip(&self.damage_parts) {
            *o = *r;
        }
        self.damage_parts.len()
    }

    /// The render reads the frame only inside its damage (it clears and draws there, front to back over what is already opaque, and memmoves its own bg layer and hit map), so the ferros host may skip a scroll frame's move of the scratch.
    /// On ferros no pixel of Photon's frame is ever see-through: the host is always maximized, so the chrome is full-edge (no window-shape clip, no edge left bare) and the noise goes under the whole frame on every screen; the display then never reads what the window covers. The desktop window's corners are see-through, so only ferros says so.
    fn opaque(&self) -> bool {
        cfg!(target_os = "ferros")
    }

    fn scratch_unread_outside_damage(&self) -> bool {
        true
    }

    fn scroll_hint(&mut self, _viewport: Viewport) -> Option<(PixelRect, i32)> {
        self.scroll_hint_armed.map(|(rect, dy, _)| (rect, dy))
    }

    fn render(&mut self, target: &mut [Px], ctx: &mut Context) {
        self.render_frame(target, ctx);
        // A command waiting on this frame takes it now, drawn and not yet handed to the screen.
        #[cfg(all(unix, not(any(target_os = "android", target_os = "ferros"))))]
        if let Some(layer) = self.frame_ask.take() {
            self.answer_frame_ask(layer, target, ctx);
        }
        // RE-RESOLVE HOVER against the map this frame just stamped (Nick 2026-10-24: after a page change no button lit or answered until the mouse moved — hover only re-walked on motion, so the new page's widgets never learned the pointer sat on them).
        // The forced walk is idempotent; only a moved id asks for another frame, so a still pointer settles after one.
        // Touch screens have no hover (Android, ferros): a lifted finger leaves its last point behind, and re-walking it after every frame flipped a row's hover as the list changed under it, a whole frame each time (ferros Pro 2026-11-17: pairs of "a hover change" every few seconds at rest).
        #[cfg(not(any(target_os = "android", target_os = "ferros")))]
        if self.cursor_in_window {
            let hit = self.chrome.as_ref().map(|c| c.hit_at(ctx.cursor_x, ctx.cursor_y)).unwrap_or(HIT_NONE);
            let chrome_moved = self.chrome.as_mut().is_some_and(|c| c.set_hover(hit));
            if self.apply_hover(hit, true) || chrome_moved {
                ctx.window.request_redraw();
            }
        }
    }

    fn hit_test_map(&mut self) -> Option<(&mut [HitId], usize, usize)> {
        Some(self.chrome.as_mut()?.hit_map_mut())
    }

    /// The same map as fluor's HitMap, for a host that lends it somewhere else: on ferros the display's hit plane (fluor 28fc155, ferros docs/HITMAP.md), so the display sees every widget of Photon's and not one flat id.
    fn hit_map(&mut self) -> Option<&mut fluor::paint::HitMap> {
        Some(self.chrome.as_mut()?.hit_map())
    }

    fn overlay_deltas(&mut self) -> Vec<u32> {
        // Walk the container once; every Hover-capable widget contributes its tint to the slot indexed by its HitId. Slot 0 is HIT_NONE (= 0 tint). Chrome's four buttons emit their per-action hover colours via the impl in chrome_widget; future Photon widgets get the same treatment for free as soon as they impl Hover::tint_delta.
        let count = self.hit_counter as usize + 1;
        widget::build_overlay_deltas(self, count)
    }

    fn overlay_bboxes(
        &mut self,
        viewport_w: usize,
        viewport_h: usize,
    ) -> Vec<Option<fluor::canvas::PixelRect>> {
        // Parallel to overlay_deltas: each Hover widget's pill bbox by HitId, so the host bounds the tint scan to the hovered widget's rect instead of the whole window. Widgets without a bbox (e.g. chrome buttons that don't impl hover_bbox yet) get None → full-window fallback for that id.
        let count = self.hit_counter as usize + 1;
        widget::build_overlay_bboxes(self, count, viewport_w, viewport_h)
    }

    fn cursor_for(&self, x: Coord, y: Coord, ctx: &Context) -> CursorIcon {
        // Resize edges OUTRANK every widget cue — the CSD rule, and the same priority the press arm gives them. Checked first: a contact row (or any widget) reaching the window edge used to win the cursor here, so the bottom band showed Pointer and the edge read as ungrabbable wherever content touched it (field report, 2026-08-16). The band is a thin perimeter strip (strip_height/4); widget interiors are untouched.
        if !ctx.is_maximized {
            match chrome::get_resize_edge(ctx.viewport, x, y) {
                ResizeEdge::None => {}
                ResizeEdge::Top | ResizeEdge::Bottom => return CursorIcon::NsResize,
                ResizeEdge::Left | ResizeEdge::Right => return CursorIcon::EwResize,
                ResizeEdge::TopLeft | ResizeEdge::BottomRight => return CursorIcon::NwseResize,
                ResizeEdge::TopRight | ResizeEdge::BottomLeft => return CursorIcon::NeswResize,
            }
        }
        let hit = self
            .chrome
            .as_ref()
            .map(|c| c.hit_at(x, y))
            .unwrap_or(HIT_NONE);
        if let Some(chrome) = self.chrome.as_ref() {
            // Every chrome button is pressable — including the orb (settings/about/help panel; interim add-device wiring) — so all get the pointer cue, matching the orb's hover brighten.
            if chrome.owns_hit(hit) {
                return CursorIcon::Pointer;
            }
        }
        // The image viewer (opsin's view): its divider arrows and pill hand.
        if let Some(c) = self.viewer.as_ref().and_then(|v| v.view.as_ref()).and_then(|view| view.cursor_for(x, y, hit)) {
            return c;
        }
        // The About page's passless.org link — a real hyperlink cue: hand cursor (the render bolds it on the same hover).
        if matches!(self.state, AppState::Settings(SettingsPage::About))
            && self.settings_btn_base != HIT_NONE
            && hit == (self.settings_btn_base + 4)
        {
            return CursorIcon::Pointer;
        }
        if let Some(btn) = self.attest_btn.as_ref() {
            if btn.hit_id() == hit {
                return CursorIcon::Pointer;
            }
        }
        if let Some(btn) = self.contacts_plus_btn.as_ref() {
            if btn.hit_id() == hit {
                return CursorIcon::Pointer;
            }
        }
        if let Some(btn) = self.message_send_btn.as_ref() {
            if btn.hit_id() == hit {
                return CursorIcon::Pointer;
            }
        }
        if let Some(btn) = self.compose_link_btn.as_ref() {
            if btn.hit_id() == hit {
                return CursorIcon::Pointer;
            }
        }
        if let Some(btn) = self.compose_attach_btn.as_ref() {
            if btn.hit_id() == hit {
                return CursorIcon::Pointer;
            }
        }
        // Wave overlay controls (cross-screen) — pointer cursor when hovered.
        for btn in [
            self.wave_start_btn.as_ref(),
            self.wave_action_btn.as_ref(),
            self.wave_decline_btn.as_ref(),
            self.beam_btn.as_ref(),
            self.beam_cal_btn.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if btn.hit_id() == hit {
                return CursorIcon::Pointer;
            }
        }
        // A LINK in a message (field 2026-10-15: "hovering over hyperlinks doesn't give hand"): the hand over the very rects a tap opens (msg_link_hits, rebuilt each frame by the render) — inside a message row's hit band only, as the tap dispatch reads them.
        if self.msg_hit_base != HIT_NONE && hit >= self.msg_hit_base && hit < (self.msg_hit_base + super::MSG_HIT_SPAN) {
            let (cx, cy) = (x as f32, y as f32);
            if self.msg_link_hits.iter().any(|(x0, y0, x1, y1, _)| cx >= *x0 && cx <= *x1 && cy >= *y0 && cy <= *y1) {
                return CursorIcon::Pointer;
            }
        }
                // Any textbox under the cursor → I-beam. `hover_is_textbox` is set by the ONE hover walk (via `Widget::is_text_input`) on every `CursorMoved`, so every box on every screen is covered with no hand-list.
        if self.hover_is_textbox && hit == self.hover_hit {
            return CursorIcon::Text;
        }
        // Contact rows and conversation back button — pointer cursor.
        if self.contact_hit_base != HIT_NONE
            && hit >= self.contact_hit_base
            && hit < (self.contact_hit_base + 256)
        {
            return CursorIcon::Pointer;
        }
        if hit == self.back_btn_hit_id && self.back_btn_hit_id != HIT_NONE {
            return CursorIcon::Pointer;
        }
        if self.atom_naming && hit == self.avatar_hit_id && self.avatar_hit_id != HIT_NONE {
            return CursorIcon::Pointer;
        }
        match chrome::get_resize_edge(ctx.viewport, x, y) {
            ResizeEdge::Top | ResizeEdge::Bottom => CursorIcon::NsResize,
            ResizeEdge::Left | ResizeEdge::Right => CursorIcon::EwResize,
            ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorIcon::NwseResize,
            ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorIcon::NeswResize,
            ResizeEdge::None => CursorIcon::Default,
        }
    }
}

/// Open a URL in the system browser — the About-weblink commands, factored for the link consent dialog. Android is gated upstream (the Open pill disables until the Intent-thru-Kotlin bridge exists).
fn open_url_in_browser(url: &str) {
    #[cfg(all(unix, not(target_os = "android"), not(target_os = "macos")))]
    {
        crate::log_err!(std::process::Command::new("xdg-open").arg(url).spawn(), "the browser launch");
    }
    #[cfg(target_os = "macos")]
    {
        crate::log_err!(std::process::Command::new("open").arg(url).spawn(), "the browser launch");
    }
    #[cfg(target_os = "windows")]
    {
        // NEVER thru `cmd` (security audit UPW-003): cmd.exe reads `&`, `|`, `^` and `%` in an unquoted argument as its own syntax, so `start <url>` ran whatever followed an `&`. The URL protocol handler takes the URL as one argument with no shell between.
        crate::log_err!(crate::platform::quiet("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn(), "the browser launch");
    }
    #[cfg(target_os = "android")]
    {
        // The Intent bridge: Kotlin fires ACTION_VIEW. Consent already happened upstream — this is the post-Open hop.
        if !crate::platform::jni_android::open_url(url) {
            crate::log("CHAT: open link failed (service ref down?)");
        }
    }
}

// The display-free startup half lives OUTSIDE the FluorApp impl so the lifeline can call it with no host at all.
impl PhotonApp {
    /// THE ONE HOVER WALK: flip every active widget's hover to `new_hit` (`force` re-walks even when the id under the cursor did not change, since a page change can put a different widget under the same id). Returns whether the hovered id moved.
    fn apply_hover(&mut self, new_hit: HitId, force: bool) -> bool {
        // Hover only re-walks (and repaints) when the hit under the cursor actually changes — one walk over EVERY active widget, so every textbox/button on every screen inherits hover + the I-beam with no hand-list. Frozen (busy) widgets return `None` from `hover()`, so they stay inert for free.
        if new_hit != self.hover_hit || force {
            let moved = new_hit != self.hover_hit;
            // Contact-row hover tint is CONTENT (painted into the canvas, not an overlay delta), so entering/leaving a row needs the full frame the widget-overlay path avoids.
            let row_hover = |hit: HitId| {
                (self.contact_hit_base != HIT_NONE
                    && hit >= self.contact_hit_base
                    && hit < (self.contact_hit_base + 256))
                    || (self.back_btn_hit_id != HIT_NONE && hit == self.back_btn_hit_id)
                    // The member picker's create pill sits on the avatar's id: a stub pill, brightened in the content pass.
                    || (self.atom_naming && self.avatar_hit_id != HIT_NONE && hit == self.avatar_hit_id)
                    // Settings pill band: stub pills brighten and the About passless.org link BOLDS on hover — all CONTENT-pass paint (not overlay deltas), so entering/leaving needs the full frame (the link's bold didn't appear until something else forced a redraw, field 2026-09-02).
                    || (self.settings_btn_base != HIT_NONE
                        && hit >= self.settings_btn_base
                        && hit < (self.settings_btn_base + SETTINGS_PILL_SLOTS))
                    // The conversation panel's pills, rows and rail, and the Ready strip's filter, group rows and invitation pills: all stub-painted CONTENT, so they brighten only on a full frame (Leave never lit on hover, 2026-10-24).
                    || (self.conv_panel_btn_base != HIT_NONE && hit >= self.conv_panel_btn_base && hit < self.conv_panel_btn_base + super::conv_panel::CONV_PANEL_SLOTS)
                    || (self.conv_nav_base != HIT_NONE && hit >= self.conv_nav_base && hit < self.conv_nav_base + crate::ui::state::ConversationPage::RAIL.len() as HitId)
                    || (self.molecule_hit_base != HIT_NONE && hit >= self.molecule_hit_base && hit < self.molecule_hit_base + 64)
                    || (self.ready_filter_base != HIT_NONE && hit >= self.ready_filter_base && hit < self.ready_filter_base + 2)
                    || (self.invite_hit_base != HIT_NONE && hit >= self.invite_hit_base && hit < self.invite_hit_base + 32)
            };
            // Not while a finger (or button) drags the pane: the rows passing under it are not being hovered, and the full repaint would defeat the scroll memmove every frame.
            if (row_hover(new_hit) || row_hover(self.hover_hit)) && !self.press_held {
                self.dirty_from("a hover change");
            }
            self.hover_hit = new_hit;
            let mut is_tb = false;
            self.visit_app_widgets(&mut |w| {
                let over = new_hit == w.id();
                if over && w.is_text_input() {
                    is_tb = true;
                }
                if let Some(h) = w.hover() {
                    h.set_hovered(over);
                }
            });
            self.hover_is_textbox = is_tb;
            return moved;
        }
        false
    }

    /// Every live reading on screen right now, as the text it would draw, concatenated: the Base page's clock and since-opened counter, or a selected message's age. Pure function of now and state; tick() compares it with the last one and repaints on a change.
    fn live_readings(&self) -> String {
        // Nobody watching, nothing live (Nick's MacBook 2026-10-20: 13,227 Conversation frames overnight, one per second, for a message age no one saw). The focus or reveal edge repaints, and the reading lands fresh there.
        if !self.core.wave_field_watched() {
            return String::new();
        }
        let now_osc = vsf::eagle_time_oscillations();
        match self.state {
            AppState::Settings(SettingsPage::Dozenal) => {
                let mut s = crate::fmt_clock(&chrono::Local::now());
                if let Some(t0) = self.base_opened_osc {
                    s.push_str(&crate::live_since(now_osc - t0));
                }
                s
            }
            // The Beam page's HDR line: the display's grant and the frame's ask, in the half-stops it prints.
            #[cfg(target_os = "android")]
            AppState::Settings(SettingsPage::Beam) => fluor::host::android::hdr_surface::status()
                .map(|(g, _, d)| format!("{} {}", (2.0 * g.max(1.0).log2()).round(), (2.0 * d.max(1.0).log2()).round()))
                .unwrap_or_default(),
            // The strip's row, selected or the newest shown unasked — the same resolution the render uses.
            // Its age as the strip draws it (`ago_label`), so a reading changes exactly when the drawn words do.
            // Until 2026-11-22 it was the age in whole seconds while arabic draws the largest whole unit ("3 h ago"), and on the Pro a conversation drew a whole frame every second at rest.
            AppState::Conversation => self.strip_target().map(|(_, ts, _)| super::ago_label(now_osc - ts)).unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// THE PANE SCROLL — one body for a wheel notch, a touch drag's pixel delta, and the fling that continues a drag after the finger lifts (Nick 2026-10-03). `dy` is in the wheel's sign convention; `from_fling` keeps the fling from re-recording itself.
    /// THE FLING (Nick 2026-10-03, Android): on release the list keeps the previous frame's delta and sheds one pixel per frame until it reaches zero — 8, 7, 6 … 0 — drawing each frame and halting the redraws at zero. A pixel delta while the finger is down records itself as the next fling; a notch, a release off a drag, or a new finger records nothing.
    fn pane_scroll(&mut self, ctx: &mut Context, dy: isize, is_pixel_delta: bool, from_fling: bool) -> EventResponse {
            // SCROLL AS A MEMMOVE: set when this scroll moved a pane RIGIDLY inside its bounds — the frame then rides `scroll_shift` (band repaint over a memmove) instead of dirtying the scene and the bg/chrome layers.
            let mut rigid = false;
            // What is under the pointer, read from the hit map here: hover is quiet during a scroll, so `hover_hit` no longer says it.
            let under = self.chrome.as_ref().map(|c| c.hit_at(ctx.cursor_x, ctx.cursor_y)).unwrap_or(HIT_NONE);
            // A scroll's first step puts out every hover (glow, tint, bold): nothing under the pointer lights up until the scroll is over (owner 2026-11-20).
            // One full frame drops a content-painted hover (a row's bold); the scroll's own frames ride the memmove after it.
            if !self.hover_quiet {
                self.hover_quiet = true;
                if self.hover_hit != HIT_NONE {
                    if let Some(chrome) = self.chrome.as_mut() {
                        chrome.set_hover(HIT_NONE);
                    }
                    self.apply_hover(HIT_NONE, true);
                    self.dirty_from("a scroll put the hover out");
                }
            }
            // COMPOSE BOX SCROLL (Nick 2026-09-09): a wheel or finger over the multi-line box moves its TEXT when there is more than fits; the pane behind stays put. Wheel down (negative dy) reveals the lines below → the band offset grows. A finger drag (a live press on the box, Android's synthesized pixel deltas) also carries a fling velocity for the release.
            if matches!(self.state, AppState::Conversation) {
                let compose_id = self.message_textbox.as_ref().map(|t| t.hit_id()).unwrap_or(HIT_NONE);
                let over_compose = compose_id != HIT_NONE
                    && (under == compose_id || (self.pointer_down && self.drag_select_hit == compose_id))
                    && self.message_textbox.as_ref().is_some_and(|t| t.max_scroll() > 0.0);
                if over_compose {
                    let px = -(dy as f32) * if is_pixel_delta { 1.0 } else { 8.0 };
                    if let Some(tb) = self.message_textbox.as_mut() {
                        tb.scroll_by(px);
                    }
                    self.compose_fling = if self.pointer_down && self.drag_select_hit == compose_id { px.round() as i32 } else { 0 };
                    self.core.mark_dirty();
                    ctx.window.request_redraw();
                    return EventResponse::Handled;
                }
            }
            // A live textbox pan owns the gesture: the finger is carrying the TEXT, so the pane must not also scroll under it (Android's touch-drag synthesizes wheel events alongside the CursorMoved the pan rides).
            if self.pointer_down && self.drag_select_hit != HIT_NONE {
                return EventResponse::Handled;
            }
            // So does a keep limit's slider: the finger carries the handle, not the page.
            if self.keep_drag.is_some() {
                return EventResponse::Handled;
            }
            // Rubber-band scrolling on every axis, every platform: past either end the step is asymptotically resisted (never further than `reach` past the bound), and `tick()` eases the overshoot back once the wheel stops. `reach` scales with the window so the give feels the same on a watch and an 8K panel.
            let reach = ctx.viewport.height_px as f32 / (1 << 3) as f32;
            if matches!(self.state, AppState::Ready) {
                // On the contacts screen the wheel scrolls the WHOLE user section + list as one block. Down-scroll (negative dy) moves the block up (reveals lower contacts), so subtract; render publishes the block extent (`contacts_scroll_extent`) and re-runs `update_widget_layout` so the search box + plus button (whose rects are set off `contacts_scroll`) track the same offset.
                let old = self.contacts_scroll;
                self.contacts_scroll = rubber_step(
                    self.contacts_scroll as f32,
                    -(dy as f32),
                    self.contacts_scroll_extent as f32,
                    reach,
                )
                .round() as isize;
                // Inside the bounds the whole block translates rigidly — content moves DOWN as the offset shrinks; the rubber zones repaint in full.
                let ext = self.contacts_scroll_extent;
                if (0..=ext).contains(&old) && (0..=ext).contains(&self.contacts_scroll) {
                    self.scroll_shift += (old - self.contacts_scroll) as i32;
                    rigid = true;
                }
            } else if matches!(
                self.state,
                AppState::Settings(_) | AppState::ConversationPanel(_)
            ) {
                // Settings + the contact panel (its structural mirror): the wheel scrolls the nav rail when the cursor is over it, else the content pane. Down-scroll (negative dy) reveals lower rows → add.
                // Under the title arc (ferros) the rail is the picker's list over the whole body while it is up, so the wheel is the rail's then.
                let over_rail = (self.settings_picker && self.title_arc_screen()) || {
                    let sl = SettingsLayout::compute(&ctx.viewport);
                    (ctx.cursor_x as f32) < sl.content.x
                };
                // The foreground panes (rail + content) position rows as `inset.y − scroll`, the OPPOSITE sign to the background texture's `row − scroll` — so with the raw wheel delta they scrolled against the background (the "foreground inverted" report). Negate the delta here so the foreground gesture lands on the OS natural-scroll convention (down-scroll reveals lower rows); the background is handed the negated offsets below so ITS direction is unchanged (it reads correct already). Android touch rides the same `step`, so this one sign serves both.
                let step = -(dy as f32);
                if over_rail {
                    self.settings_rail_scroll = rubber_step(
                        self.settings_rail_scroll,
                        step,
                        self.settings_rail_extent,
                        reach,
                    );
                } else {
                    self.settings_content_scroll = rubber_step(
                        self.settings_content_scroll,
                        step,
                        self.settings_content_extent,
                        reach,
                    );
                    // Log viewer tail-follow rides where the user LEAVES the scroll: at (or past) the extent = pinned to the newest record; anywhere above = reading history, appends must not yank the view.
                    if self.diag_log_view
                        && matches!(
                            self.state,
                            AppState::Settings(SettingsPage::Diagnostics)
                        )
                    {
                        self.diag_log_follow = self.settings_content_scroll
                            >= self.settings_content_extent - 1.0;
                    }
                }
            } else if matches!(self.state, AppState::Conversation) {
                // In a conversation the wheel scrolls the message history. The list lays out bottom-up with newest at the bottom; a positive offset pushes messages down (reveals older ones above). Scroll-up (positive dy) shows older → add. Only the 0 end rubber-bands (hi = ∞); the old-history end is backfill-paged, not clamped.
                if self.core.active_conversation.is_some() {
                    let can_scroll = self.msg_max_scroll > 0.0;
                    let max_scroll = self.msg_max_scroll;
                    let mut shift: Option<i32> = None;
                    if let Some(conv) = self.core.active_conv_mut() {
                        let old = conv.scroll_offset.round();
                        conv.scroll_offset = rubber_step(
                            conv.scroll_offset,
                            // Notches get the wheel step-up; pixel sources are already distances.
                            dy as f32 * if is_pixel_delta { 1.0 } else { (1 << 3) as f32 },
                            f32::INFINITY,
                            reach,
                        );
                        // Inside [0, max] the list translates rigidly — rows sit at `… + scroll`, so content moves DOWN as the offset grows (the render rounds the offset the same way).
                        let new = conv.scroll_offset.round();
                        if can_scroll && (0.0..=max_scroll).contains(&old) && (0.0..=max_scroll).contains(&new) {
                            shift = Some((new - old) as i32);
                        }
                        // Scrollback jumps the history-backfill queue: the user is heading toward the old edge, so the next page request fires on the next tick instead of waiting out the trickle interval.
                        if dy > 0 {
                            if let Some(rec) = conv.history_recovery.as_mut() {
                                if !rec.complete {
                                    rec.urgent = true;
                                }
                            }
                        }
                    }
                    // Top-bar slide: the strip rides the SAME deltas as the content, sliding off as you scroll one way and back on with the other — position-tied like a browser toolbar, no snap, no timers. Only when the conversation can actually scroll.
                    if can_scroll {
                        let unit_b = ReadyLayout::compute(
                            ctx.viewport.width_px as usize,
                            ctx.viewport.height_px as usize,
                            ctx.viewport.ru,
                        )
                        .unit_height;
                        // The blind's full rise (render::conv_blind_extent) — the same number the layout draws with, so the row can never stop short and peek.
                        let strip_floor = if cfg!(target_os = "android") { 0.0 } else { fluor::host::chrome::strip_height(ctx.viewport) };
                        let bar_h = super::render::conv_blind_extent(ctx.viewport.height_px as usize, unit_b, strip_floor);
                        // Sign: scrolling toward the NEWEST slides the bar off; heading back into history brings it with you (the first mapping shipped inverted — user: "the contacts thing is backwards").
                        let step = -(dy as f32)
                            * if is_pixel_delta { 1.0 } else { (1 << 3) as f32 };
                        // The slats' rest bottoms (render::conv_blind_rests), the orb's read from the chrome at rest.
                        let orb_rest_b = self.chrome.as_ref().and_then(|c| c.orb_geometry().map(|(_, cy, r)| cy as f32 - c.orb_dy + r as f32 + super::ring_thickness(r as f32)));
                        let rests = super::render::conv_blind_rests(ctx.viewport.height_px as usize, unit_b, strip_floor, orb_rest_b);
                        super::render::conv_blind_step(&mut self.conv_blind_h, &mut self.conv_blind_edge, rests, bar_h, step);
                        let off = self.conv_blind_h[2]; // the row's hidden amount — what the rest of the screen (the filter pill, the ‹ Contacts hit gate) reads
                        let blind_moved = (off - self.conv_topbar_off).abs() > 0.01;
                        // A safe circle (ferros) draws no blind: what follows its rise there is the filter pill alone, in its own band below the list, which a memmove frame draws again whole (`around_pane`), so the list still rides the memmove.
                        // Until 2026-11-21 every scroll toward the newest row on the Pro was a whole frame for as long as the unseen blind rose (the render rig: 18 of a 32-frame fling's way back).
                        let blind_over_list = blind_moved && crate::ui::safe_circle().is_none();
                        if let (Some(s), false) = (shift, blind_over_list) {
                            self.scroll_shift += s;
                            rigid = true;
                        }
                        if blind_moved || step != 0.0 {
                            self.conv_topbar_off = off;
                            // The blind's slats move with the header, not with the list: a frame where they moved is an ordinary repaint; a frame where only the list moved rides the memmove.
                            if !rigid {
                                self.core.mark_dirty();
                            }
                        }
                    }
                }
            } else {
                self.bg_scroll = self.bg_scroll.wrapping_add(dy);
            }
            // A rigid shift leaves both layers alone: the render memmoves the bg layer and the hit map by the same dy and repaints only the exposed band (SCROLL AS A MEMMOVE).
            if !rigid {
                if let Some(chrome) = self.chrome.as_mut() {
                    // The dirty bg layer makes this frame a whole one, and the host clears the hit map over all of it (fluor `paint::clear_hits`) before anything claims at the scrolled positions, so no hit zone is left behind at the old ones.
                    // Until 2026-11-17 the chrome was invalidated here too, only so its re-raster would wipe the map.
                    chrome.invalidate_bg();
                }
            }
        if !from_fling {
            // A pixel delta while a press is held is a finger dragging the pane (a trackpad's pixel deltas come with no press and record nothing; the textbox pan's own drag is `pointer_down`).
            // The move's delta joins THIS FRAME's accumulator; the tick pushes one sample per frame (zeros included) and takes the median of the last five — see `fling_recent`. (Nick 2026-10-05, "max of last three" — then five).
            if is_pixel_delta && (self.press_held || self.pointer_down) {
                self.fling_frame_acc += dy as i32;
                self.drag_events += 1;
                self.drag_px += (dy as i32).abs();
            } else {
                self.list_fling = 0;
                self.fling_recent = [0; 5];
                self.fling_frame_acc = 0;
            }
        }
        ctx.window.request_redraw();
        EventResponse::Pass
    }

    /// The active pane's offset and its ceiling — (offset, max) — for the fling's bound test and the scroll instrument; `None` on a screen with no fling pane.
    pub(super) fn pane_offset_and_max(&self) -> Option<(f32, f32)> {
        match self.state {
            AppState::Ready => Some((self.contacts_scroll as f32, self.contacts_scroll_extent as f32)),
            AppState::Settings(_) | AppState::ConversationPanel(_) => Some((self.settings_content_scroll, self.settings_content_extent)),
            AppState::Conversation => self
                .core
                .active_conversation
                .and_then(|id| self.core.conversations.iter().find(|v| v.id() == id))
                .map(|c| (c.scroll_offset, self.msg_max_scroll)),
            _ => None,
        }
    }

    /// Inside [0, max] (a hair of slack for the rounding the memmove path does) — the fling lives only here; the rubber zones belong to the spring.
    fn pane_in_bounds(&self) -> bool {
        // A conversation's ceiling left a floor by rows landing above the screen (`msg_max_floor`) bounds nothing yet: the step past it draws a whole frame, which measures the true one.
        let floor = matches!(self.state, AppState::Conversation) && self.msg_max_floor;
        self.pane_offset_and_max().map_or(false, |(o, m)| o >= -0.5 && (floor || o <= m + 0.5))
    }

    /// The scroll positions the fling can move — compared before and after a fling step, so a step that hit a bound ends the fling.
    fn scroll_signature(&self) -> [f32; 5] {
        [
            self.contacts_scroll as f32,
            self.settings_rail_scroll,
            self.settings_content_scroll,
            self.core.active_conversation.and_then(|id| self.core.conversations.iter().find(|v| v.id() == id)).map_or(0.0, |c| c.scroll_offset),
            self.bg_scroll as f32,
        ]
    }


    /// The next instant at which a live reading on screen changes its last digit (see `wake_at`): the Base page's clock (six share digits in dozenal, whole seconds otherwise), its since-opened counter (two fraction digits of a doubling), or the selected message's age. None when nothing live is showing.
    fn live_digit_edge(&self) -> Option<Instant> {
        // No wake for a digit nobody is watching (see live_readings).
        if !self.core.wave_field_watched() {
            return None;
        }
        let now_osc = vsf::eagle_time_oscillations();
        let osc_to_instant = |delta_osc: f64| Instant::now() + std::time::Duration::from_secs_f64((delta_osc / crate::OSC_PER_SEC as f64).max(0.0));
        // A magnitude's next digit edge, from an age in oscillations: `frac` fraction digits (the Base counter shows two, a message's age none — it changes only at each doubling).
        let age_edge = |stamp: i64, frac: usize| -> Option<Instant> {
            let age = (now_osc - stamp).max(0) as f64;
            match crate::num_base() {
                crate::NumBase::Dozenal => Some(osc_to_instant(crate::next_fine_edge(age, frac) - age)),
                _ => Some(osc_to_instant(crate::OSC_PER_SEC as f64 - age.rem_euclid(crate::OSC_PER_SEC as f64))),
            }
        };
        match self.state {
            AppState::Settings(SettingsPage::Dozenal) => {
                let t = chrono::Local::now();
                let f = crate::fraction_of_day(&t);
                let clock = match crate::num_base() {
                    crate::NumBase::Dozenal => osc_to_instant((crate::next_day_share_edge(f, 6) - f) * 86_400.0 * crate::OSC_PER_SEC as f64),
                    _ => osc_to_instant((1.0 - (f * 86_400.0).rem_euclid(1.0)) * crate::OSC_PER_SEC as f64),
                };
                let since = self.base_opened_osc.and_then(|t0| age_edge(t0, 2));
                [Some(clock), since].into_iter().flatten().min()
            }
            // In arabic the strip shows the age's largest whole unit, so it wakes when that unit turns over, not every second.
            AppState::Conversation => self.strip_target().and_then(|(_, ts, _)| match crate::num_base() {
                crate::NumBase::Arabic => Some(osc_to_instant(super::ago_label_next_osc(now_osc - ts) as f64)),
                _ => age_edge(ts, 0),
            }),
            _ => None,
        }
    }

    /// The display-free half of startup: network stack, job channels, unattended capsule, vault open + session resume. Called by `FluorApp::init` after the widget half, and by `lifeline::run_lifeline` with no UI at all. MUST stay ctx-free.
    pub(super) fn core_init(&mut self) {
        // HandleQuery: device keypair is derived deterministically from the machine fingerprint (NEVER stored to disk — same machine yields the same keypair so attestations are reproducible across restarts). HandleQuery owns the UDP socket + sends/receives FGTW packets; an empty PeerStore wires the transport so query packets have somewhere to fan out to. The proxy expect is structurally safe: fluor's host calls `set_event_proxy` BEFORE `init` (see `run_app` in fluor/src/host/app.rs) and the lifeline sets it before core_init, so `event_proxy` is always `Some` here.
        let proxy = self
            .core
            .event_proxy
            .as_ref()
            .expect("event_proxy must be set before init (host contract)");
        // Prefer an externally-injected keypair (Android: PhotonContext sets it from NetworkContext before AndroidShell::new calls init, together with the signing bundle derived from the same oracle). Fall back to deriving from the OS machine fingerprint — desktop reads /etc/machine-id etc.; a missing keypair on Android is a panic-worthy programmer error, since shipping a zero-derived keypair would silently downgrade every cryptographic identity in the app.
        // The PQ bundle derives from the SAME fingerprint as the Ed25519 key, so "same hardware, same keys" holds for every scheme on every platform.
        let (keypair, signing_bundle) = match self.core.device_keypair.take() {
            Some(kp) => (kp, self.core.signing_bundle.take()),
            None => {
                #[cfg(not(target_os = "android"))]
                {
                    // Derived beside the window's opening where the launch started them (main.rs); here, as before, anywhere it did not (a test, the lifeline).
                    match crate::network::fgtw::fingerprint::device_keys_ahead() {
                        Some((kp, bundle)) => (kp, Some(bundle)),
                        None => {
                            let fingerprint = get_machine_fingerprint()
                                .expect("device-key derivation: machine fingerprint unavailable");
                            (
                                crate::network::fgtw::derive_device_keypair(&fingerprint),
                                Some(crate::network::fgtw::fleet::SigningBundle::derive(&fingerprint)),
                            )
                        }
                    }
                }
                #[cfg(target_os = "android")]
                {
                    panic!(
                        "PhotonApp::set_device_keypair must be called before init on Android — \
                         the JNI shim wires thru the keypair derived from the OS fingerprint \
                         in PhotonConnectionService; a missing keypair here means the wiring was \
                         skipped and would produce a zeroed/insecure key derivation"
                    );
                }
            }
        };
        // Stash a clone for app-level operations that need the keypair after init (avatar upload via `upload_avatar`). The clone is cheap (Ed25519 keypair is ~64 bytes); we can't ask HandleQuery for it back because its constructor moves the keypair into the worker threads.
        self.core.device_keypair = Some(keypair.clone());
        self.core.signing_bundle = signing_bundle;
        crate::network::fgtw::fleet::install_device_signer(match &self.core.signing_bundle {
            Some(b) => crate::network::fgtw::fleet::DeviceSigner::Pq(b.clone()),
            None => crate::network::fgtw::fleet::DeviceSigner::Ed(keypair.clone()),
        });
        // Hand the device secret to storage so the pre-identity device vault (D2 binding, opt-in flags, reboot capsule) resolves from here on — on Android this is the ONLY route (no in-Rust fingerprint oracle).
        crate::storage::install_device_secret(*keypair.secret.as_bytes());
        // The vault's first open runs on a worker from that call; when its read of the launch facts lands, the screen is woken to draw them.
        crate::storage::on_launch_facts(Box::new({
            let w = proxy.clone();
            move || super::wake_ui(&w)
        }));
        #[cfg(not(target_os = "android"))]
        let hq = HandleQuery::new(keypair, proxy.clone());
        #[cfg(target_os = "android")]
        // Android HandleQuery wakes thru JNI, not the proxy.
        let hq = HandleQuery::new(keypair);
        // ONE shared peer store: HandleQuery populates it from fgtw fetches, the status receiver serves/merges phonebook-gossip records into it, and the app harvests learned addresses from it for stalled contacts. All three hold clones of the same Arc.
        let peer_store = Arc::new(Mutex::new(PeerStore::new()));
        self.core.peer_store = Some(peer_store.clone());
        hq.set_transport(peer_store.clone());

        // Wire the CLUTCH job channels (replace the disconnected placeholders from `new`).
        {
            let (ktx, krx) = std::sync::mpsc::channel();
            self.core.clutch_keygen_tx = ktx;
            self.core.clutch_keygen_rx = krx;
            let (etx, erx) = std::sync::mpsc::channel();
            self.core.clutch_kem_encap_tx = etx;
            self.core.clutch_kem_encap_rx = erx;
            let (ctx_, crx) = std::sync::mpsc::channel();
            self.core.clutch_ceremony_tx = ctx_;
            self.core.clutch_ceremony_rx = crx;
            let (dtx, drx) = std::sync::mpsc::channel();
            self.core.clutch_kem_decap_tx = dtx;
            self.core.clutch_kem_decap_rx = drx;
            // A job still running sends into the replaced channel and is never drained, so the count starts over with the channels.
            self.core.clutch_jobs_in_flight.set(0);
            let (atx, arx) = std::sync::mpsc::channel();
            self.core.avatar_dl_tx = atx;
            self.core.avatar_dl_rx = arx;
            let (aitx, airx) = std::sync::mpsc::channel();
            self.core.attach_installed_tx = aitx;
            self.core.attach_installed_rx = airx;
            let (pltx, plrx) = std::sync::mpsc::channel();
            self.core.pigeon_landed_tx = pltx;
            self.core.pigeon_landed_rx = plrx;
            let (pptx, pprx) = std::sync::mpsc::channel();
            self.core.pigeon_prepared_tx = pptx;
            self.core.pigeon_prepared_rx = pprx;
            let (aptx, aprx) = std::sync::mpsc::channel();
            self.core.attach_prepared_tx = aptx;
            self.core.attach_prepared_rx = aprx;
            let (idtx, idrx) = std::sync::mpsc::channel();
            self.img_decoded_tx = idtx;
            self.img_decoded_rx = idrx;
            let (ivtx, ivrx) = std::sync::mpsc::channel();
            self.img_view_tx = ivtx;
            self.img_view_rx = ivrx;
            let (prtx, prrx) = std::sync::mpsc::channel();
            self.core.presence_tx = prtx;
            self.core.presence_rx = prrx;
            let (hptx, hprx) = std::sync::mpsc::channel();
            self.core.hist_opened_tx = hptx;
            self.core.hist_opened_rx = hprx;
            let (cstx, csrx) = std::sync::mpsc::channel();
            self.core.chain_sync_opened_tx = cstx;
            self.core.chain_sync_opened_rx = csrx;
            let (brtx, brrx) = std::sync::mpsc::channel();
            self.core.braid_rx_tx = brtx;
            self.core.braid_rx_rx = brrx;
            self.core.chat_replay_queue.clear();
            let (bttx, btrx) = std::sync::mpsc::channel();
            self.core.braid_tx_tx = bttx;
            self.core.braid_tx_rx = btrx;
            self.core.send_encrypt_busy.clear();
            let (frtx, frrx) = std::sync::mpsc::channel();
            self.core.fleet_rotated_tx = frtx;
            self.core.fleet_rotated_rx = frrx;
            let (cctx, ccrx) = std::sync::mpsc::channel();
            self.core.clock_check_tx = cctx;
            self.core.clock_check_rx = ccrx;
            let (ictx, icrx) = std::sync::mpsc::channel();
            self.core.inbox_check_tx = ictx;
            self.core.inbox_check_rx = icrx;
        }

        // One-shot wall-clock sanity check via nunc-time, a few seconds behind attest (off-thread, so the several-seconds consensus query never blocks the UI). Warns via banner if the system clock is grossly wrong — never corrects it. Mid-session re-checks fire from the jump detector in `update`. On Android the wake handle is `None` (redraws come thru the JNI/Choreographer path); the result is drained on a subsequent tick.
        #[cfg(not(target_os = "android"))]
        crate::network::spawn_clock_check(self.core.clock_check_tx.clone(), Some(proxy.clone()));
        #[cfg(target_os = "android")]
        crate::network::spawn_clock_check(self.core.clock_check_tx.clone(), None);

        // One-shot fleet-inbox drain: pull any worker-observed alerts (bind attempts on our devices). Off-thread — a blocking HTTPS round trip — with the verdict drained on a later tick.
        self.core.spawn_inbox_drain();

        // Spawn the presence + CLUTCH status checker on HandleQuery's shared socket. Done BEFORE `hq` is moved into the field so we can take its socket. Without this the UDP recv/pong worker never runs — the socket is bound but nothing reads it or replies, so the device is invisible to every peer (no presence, no CLUTCH). The desktop and Android constructors differ only in the wake sender: desktop passes the winit event proxy; Android's redraws come thru the JNI/Choreographer path so its constructor takes none.
        #[cfg(not(target_os = "android"))]
        let checker_result = crate::network::status::StatusChecker::new(
            hq.socket(),
            self.core.device_keypair
                .clone()
                .expect("device_keypair set above"),
            self.core.contact_pubkeys.clone(),
            self.core.sync_records.clone(),
            self.core.pong_seal_keys.clone(),
            proxy.clone(),
            peer_store.clone(),
        );
        #[cfg(target_os = "android")]
        let checker_result = crate::network::status::StatusChecker::new(
            hq.socket(),
            self.core.device_keypair
                .clone()
                .expect("device_keypair set above"),
            self.core.contact_pubkeys.clone(),
            self.core.sync_records.clone(),
            self.core.pong_seal_keys.clone(),
            peer_store.clone(),
        );
        match checker_result {
            Ok(c) => {
                self.core.status_checker = Some(c);
                crate::log("UI: status checker started (presence + CLUTCH)");
            }
            Err(e) => crate::logf!("UI: status checker failed to start: {}", e),
        }

        self.core.handle_query = Some(hq);
        self.core.start_portmap();
        // ferros asks for a right at its use, so a first start has no network: said in the window, in words (found 2026-12-30, when that start was a panic).
        #[cfg(target_os = "ferros")]
        if crate::platform::ferros_net::udp_right_missing() {
            self.core.say(tr(Msg::NoNetworkRight).into_owned());
        }

        // UNATTENDED MODE (off by default, Security → "Auto-attest on reboot"): the boot-locked tohu session dies on reboot BY DESIGN, so a normal reboot lands on the typed-attest screen. When the operator has explicitly opted a failsafe box into unattended mode, a device-bound reboot capsule (sealed under the hardware fingerprint, not the wairua) survives the reboot — adopt it into tohu's live session here so the identical resume path below runs with no handle typed. The capsule opens ONLY on the same hardware; a copy elsewhere fails. If tohu already has a live session (warm restart, same boot) this is a no-op.
        if tohu::session().is_none() {
            // WHY NO SESSION (field 2026-10-14, Jeff: "got kicked off again and did not reboot"): the reason tohu found (no capsule / a different boot / a damaged one, with its age) beside how long the device has been up — a phone that restarted itself overnight reads as exactly that.
            crate::logf!(
                "RESUME: no live session — {} · device up {}",
                tohu::session_miss().unwrap_or_else(|| "no capsule store on this platform".into()),
                crate::platform::uptime_text()
            );
            if let Some(cap) = crate::storage::device_vault_if_open()
                .and_then(|v| v.read_device(Self::REBOOT_CAPSULE_ENTRY).ok().flatten())
                .and_then(|bytes| tohu::open_reboot_capsule(&bytes))
            {
                crate::log("RESUME: unattended reboot capsule opened — auto-attesting with no handle (Security toggle is ON)");
                crate::log_err!(tohu::set_session(&cap), "the session re-arm from the reboot capsule"); // re-arm the normal (boot-locked) session so the rest of this boot behaves like a warm restart
            }
        }

        // No session to resume: no vault worker reads the chip's salt, so the plate's line has the chip to itself.
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        if tohu::session().is_none() {
            std::thread::spawn(log_device_plate);
        }

        // Auto-resume from the remembered session roots. If tohu has this login's roots (persisted on a prior, FGTW-confirmed attest), paint Ready IMMEDIATELY from local state — we already own this identity, so there is no reason to block the first frame on the network. The avatar comes from a local cache file (no vault, no network); contacts + peer presence + cloud-merge arrive a beat later via the background `query_resume` and merge in thru `on_query_result`. A rejection (handle claimed by another device) bails back to the attest screen; a transient network error leaves the local session on Ready untouched. None (first run / post-logout) falls thru to the normal typed-attest flow.
        // ferros (PHOTON.md step 4): the person came in as PhotonKeys with no identity seed, so there is no handle screen and no FGTW part here: the vault opens under the messenger root, off the UI thread as below, and the resume lands Photon on its contacts.
        // ferros has no handle screen: without its keys Photon waits on one line until std/photon hands them in (set_photon_keys opens the vault then).
        #[cfg(target_os = "ferros")]
        if self.core.photon_keys.is_none() {
            crate::log("RESUME: no PhotonKeys yet; waiting for the identity service");
            self.enter(LaunchState::WaitingForIdentity);
        }
        if self.core.photon_keys.as_ref().is_some_and(|k| k.legacy_seed.is_none()) {
            self.open_with_photon_keys();
        } else if let Some(remembered) = tohu::session() {
            // Blob name key + the one-time v0→v1 filename re-key walk — BEFORE the first Ready frame, so render-path blob_present reads work immediately (and the plaintext-hash possession oracle is closed the moment a seed exists).
            crate::storage::blob_init_names(&remembered.identity_seed);
            self.core.session = Some(remembered);
            self.hints_dismissed = false; // fresh Ready entry → the avatar prompt gets a chance until first interaction
                                          // Initialize local storage and load contacts immediately so the contact list is visible before the FGTW round-trip completes.
            if let Some(kp) = &self.core.device_keypair {
                let device_secret = *kp.secret.as_bytes();
                // open_session_vault = the ONE device vault via the shared registry: query_resume below spawns the attest worker, which opens this same vault — a second independent engine racing this one is how the vault corruption happened (stale engine committed over the live one's blocks → seal verification failed at every subsequent open).
                // Phase-timed (the PERF summary below): everything in this arm runs on the UI thread BEFORE the first Ready frame, and the field measured ~1.2s of it with no line naming the eater — the timers make the next boot log ground truth.
                // The worker the launch started ahead (resume_ahead), when it was started for exactly this session, this device and these ids: its handle is polled as the one spawned below would be.
                #[cfg(not(any(target_os = "android", target_os = "ferros")))]
                if let Some(ahead) = RESUME_AHEAD.lock().ok().and_then(|mut g| g.take()) {
                    if ahead.identity_seed == remembered.identity_seed && ahead.device_secret == device_secret && ahead.pids == self.core.resume_pids() {
                        if let (Ok(mut g), Some(w)) = (RESUME_AHEAD_WAKE.lock(), self.core.event_proxy.clone()) {
                            *g = Some(Box::new(move || super::wake_ui(&w)));
                        }
                        self.core.resume_vault_rx = Some((ahead.rx, Some(remembered), ahead.t_boot));
                        crate::log("RESUME: vault opening off the UI thread, begun at the launch");
                        self.show_opening();
                        // The one wait of the launch: for the front page, which the worker sends the moment the vault is open, so the window's first frame is the list at its place, size and zoom and not a launch screen that moves (the owner, 2026-12-27: the settings and the list read, then fed to fluor, then drawn).
                        // A worker that died sends nothing, and the launch screen stands as before.
                        self.adopt_front(ahead.front_rx.recv().ok().flatten());
                        // The worker may have handed over before the wake was set: the tick after this init polls it.
                        self.core.mark_dirty();
                        return;
                    }
                    crate::log("RESUME: the worker begun at the launch was for another session or device; starting one for this");
                }
                let t_boot = std::time::Instant::now();
                // THE VAULT OPENS OFF THE UI THREAD (field 2026-09-12, Nick's note "persistent photon isn't responding nag": Android's input dispatcher waited 5001 ms for the focus event while the main thread sat in this open — 3.7 s of a 5.1 s resume, grown with the kept waves; nothing ever stalls to a person, the OS counts it). A worker opens the vault and sends the handle back; `poll_resume_vault` finishes the resume on the tick it lands, and the launch screen keeps consuming input meanwhile.
                let (tx, rx) = std::sync::mpsc::channel();
                let (identity_seed, vault_seed) = (remembered.identity_seed, remembered.vault_seed);
                // The worker reads the contacts and their conversations' summaries too, so the first Ready frame waits on no vault call here (rows_load.rs).
                let pids = self.core.resume_pids();
                let wake = self.core.event_proxy.clone();
                let spawned = std::thread::Builder::new()
                    .name("vault-open".into())
                    .spawn(move || {
                        // The key root from the capsule's slot, or the stretch when the capsule is older than the root (storage::key_root_for): off the UI thread either way.
                        let key_root = crate::storage::key_root_for(&identity_seed, &vault_seed);
                        let opened = super::rows_load::open_and_load_contacts(crate::storage::open_session_vault(identity_seed, key_root, device_secret), &pids, t_boot);
                        crate::log_err!(tx.send(opened), "the opened vault to the UI thread");
                        // The handle is polled on a tick, and nothing else owes this screen one: without the wake it sat until a packet happened to arrive (1.4 s, 2026-12-27).
                        if let Some(w) = wake.as_ref() {
                            super::wake_ui(w);
                        }
                        #[cfg(any(target_os = "linux", target_os = "windows"))]
                        log_device_plate();
                    })
                    .is_ok();
                if spawned {
                    self.core.resume_vault_rx = Some((rx, Some(remembered), t_boot));
                    crate::log("RESUME: vault opening off the UI thread");
                    self.show_opening();
                } else {
                    // No thread: open inline, the old way, rather than never becoming Ready.
                    let opened = super::rows_load::open_and_load_contacts(crate::storage::open_session_vault(identity_seed, crate::storage::key_root_for(&identity_seed, &vault_seed), device_secret), &pids, t_boot);
                    self.core.resume_vault_rx = None;
                    self.finish_resume_load(Some(remembered), opened, t_boot);
                }
            }
            // The vault worker finishes the resume (Ready, the announce, the first pings) when the handle lands; only the no-thread fallback reached Ready synchronously above.
            if self.core.resume_vault_rx.is_none() && !matches!(self.state, AppState::Ready) {
            self.core.phase = super::app_core::Phase::Attested;
            self.state = AppState::Ready;
            if let Some(hq) = self.core.handle_query.as_ref() {
                crate::log("UI: resumed to Ready from local session roots (tohu) — FGTW announce + presence run in background");
                hq.query_resume(remembered);
            }
            // Kick presence immediately for the just-loaded contacts so their online rings reflect reality without waiting for the FGTW round-trip.
            self.ping_contacts();
            }
        }
    }
}

/// THE RESUME'S VAULT WORKER, STARTED AHEAD: what `core_init` would spawn for a remembered session, begun by the launch the moment the root is named, so the vault's open and the contacts' read run beside the window's opening and the network's start.
/// Held with what it was started for (the identity seed and the ids each conversation derives from); `core_init` takes it only when those are exactly what it would have started with, and starts its own otherwise.
#[cfg(not(any(target_os = "android", target_os = "ferros")))]
static RESUME_AHEAD: std::sync::Mutex<Option<ResumeAhead>> = std::sync::Mutex::new(None);
/// How the worker started ahead wakes the screen, once `core_init` has a screen to wake.
#[cfg(not(any(target_os = "android", target_os = "ferros")))]
static RESUME_AHEAD_WAKE: std::sync::Mutex<Option<Box<dyn Fn() + Send>>> = std::sync::Mutex::new(None);

#[cfg(not(any(target_os = "android", target_os = "ferros")))]
struct ResumeAhead {
    identity_seed: [u8; 32],
    device_secret: [u8; 32],
    pids: super::rows_load::ResumePids,
    t_boot: std::time::Instant,
    rx: std::sync::mpsc::Receiver<Result<super::rows_load::ResumeOpened, crate::storage::StorageError>>,
    /// The front page, sent once the moment the vault is open (None where the vault holds none, or did not open): `core_init` waits for it, so the window's first frame is the list in its place.
    front_rx: std::sync::mpsc::Receiver<Option<super::front::FrontLoaded>>,
}

/// Start the resume's vault worker now, for the session this boot remembers; nothing when there is none (the attest screen, or the reboot capsule `core_init` opens).
/// Called by the launch with the device's keypair, from the root's selection (fingerprint.rs, launch_ahead).
#[cfg(not(any(target_os = "android", target_os = "ferros")))]
pub fn resume_ahead(kp: &crate::network::fgtw::Keypair) {
    let Some(remembered) = tohu::session() else { return };
    let device_secret = *kp.secret.as_bytes();
    let pids = super::rows_load::ResumePids {
        handle_proof: remembered.handle_proof,
        own: Some(crate::crypto::clutch::identity_party_id(&remembered.identity_seed)),
        sibling: Some(crate::crypto::clutch::sibling_party_id(kp.public.as_bytes())),
    };
    let t_boot = std::time::Instant::now();
    let (tx, rx) = std::sync::mpsc::channel();
    let (front_tx, front_rx) = std::sync::mpsc::channel();
    let (identity_seed, vault_seed) = (remembered.identity_seed, remembered.vault_seed);
    let spawned = std::thread::Builder::new().name("vault-open".into()).spawn(move || {
        crate::storage::blob_init_names(&identity_seed);
        let key_root = crate::storage::key_root_for(&identity_seed, &vault_seed);
        let vault = crate::storage::open_session_vault(identity_seed, key_root, device_secret);
        // THE FRONT PAGE FIRST (the owner, 2026-12-27): two values, read the moment the vault is open, and the list is drawn from them while everything below loads.
        let front = vault.as_ref().ok().and_then(|s| super::front::load(s));
        crate::logf!("FRONT: {} {} ms after the launch began", if front.is_some() { "in hand" } else { "none held" }, t_boot.elapsed().as_millis());
        // The receiver is `core_init`'s, or nobody's when the session it finds is another: nothing to say either way.
        let _ = front_tx.send(front);
        let opened = super::rows_load::open_and_load_contacts(vault, &pids, t_boot);
        crate::log_err!(tx.send(opened), "the opened vault to the UI thread");
        if let Ok(g) = RESUME_AHEAD_WAKE.lock() {
            if let Some(wake) = g.as_ref() {
                wake();
            }
        }
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        log_device_plate();
    });
    if spawned.is_ok() {
        if let Ok(mut g) = RESUME_AHEAD.lock() {
            *g = Some(ResumeAhead { identity_seed, device_secret, pids, t_boot, rx, front_rx });
        }
    }
}

/// The TPM plate (tohu/docs/oracle-hardening.md): logged beside the machine-id root, nothing derives from it yet; a BLAKE3 prefix only.
/// The chip takes up to a second to derive the endorsement key and answers one caller at a time, so this runs behind the vault's salt read, never beside it (2026-12-27: the launch's open waited two seconds on the chip behind this line).
#[cfg(any(target_os = "linux", target_os = "windows"))]
fn log_device_plate() {
    match tohu::device::tpm_plate() {
        Ok(plate) => {
            // The key half beside it: the chip's HMAC over a fixed label, the candidate root; logged as a hash prefix, never its own bytes, and still nothing derives from it.
            match tohu::device::tpm_root() {
                Ok(root) => crate::logf!("device plate: tpm {}, key root {}", hex::encode(&plate[..4]), hex::encode(&blake3::hash(&root).as_bytes()[..4])),
                Err(e) => crate::logf!("device plate: tpm {}, key root unavailable ({})", hex::encode(&plate[..4]), e),
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => crate::log("device plate: a TPM is present but Photon may not open it (add this user to the tss group); the machine keeps its machine-id posture"),
        Err(e) => crate::logf!("device plate: none ({}); the machine keeps its machine-id posture", e),
    }
}

impl PhotonApp {
    /// The edge the identity is known and the vault starts opening: the launch screen stops saying it waits for the identity and says what it does now.
    /// No timer: the line shows for exactly as long as the open and the contact load take, so a fast one is never seen.
    /// A person already elsewhere (Settings, while ferros's keys arrived) stays there.
    pub(super) fn show_opening(&mut self) {
        if matches!(self.state, AppState::Launch(_)) {
            self.enter(LaunchState::Opening);
            self.core.mark_dirty();
        }
    }

    /// The resume's back half, once the vault handle lands (or inline when no worker thread could be spawned): every load that used to sit on the UI thread behind the open — contacts, messages, chains, keypairs, settings — then Ready, the announce and the first pings.
    pub(super) fn finish_resume_load(&mut self, remembered: Option<tohu::SessionIdentity>, opened: Result<super::rows_load::ResumeOpened, crate::storage::StorageError>, t_boot: std::time::Instant) {
        // The front page (front.rs) has done its work whichever way this goes: from here the list is the contacts', or the launch screen says why not.
        self.drop_front();
        // The person this resume opens for: the session's on the desktop and Android, PhotonKeys' on ferros, where there is no session (PHOTON.md step 4).
        let (Some(our_hp), Some(our_root)) = (self.core.our_handle_proof(), self.core.messenger_root()) else {
            crate::log("RESUME: neither a session nor PhotonKeys; nothing to open for");
            return;
        };
        let ms_vault = t_boot.elapsed().as_millis();
        // The list is the contacts' from here (front.rs).
        // The conversations whose stored rows load after Ready (rows_load.rs), each with the newest visible row's time it sorts by, newest first.
        let mut rows_jobs: Vec<(Option<i64>, crate::types::ConversationId)> = Vec::new();
                        match opened {
                    Ok(opened) => {
                        // The vault worker opened the vault and read the contacts, the siblings and each conversation's summary (its durable state and newest visible row) off this thread; the rows themselves load after Ready.
                        let super::rows_load::ResumeOpened { storage: s, contacts: loaded_contacts, siblings: loaded_siblings, conversations: loaded_convs, group_heads, chains: loaded_chains, molecules: loaded_molecules, molecule_locals: mut loaded_locals, offers: loaded_offers, avatars: loaded_avatars, avatar_held, ms_open, ms_contacts, ms_summaries } = opened;
                        // The rows are in hand: the values still under an older key re-seal under the domain key from here, never ahead of the first Ready screen (2026-12-02).
                        crate::storage::spawn_domain_key_conversion(s.clone());
                        // Preserve any IN-FLIGHT ceremony round across this reload. CLUTCH keypairs/slots are ephemeral scratch, so a wholesale reload from disk wipes a live round — and a warm resume (Android foregrounds constantly) then trips the keygen sweep into minting a DIVERGENT round the peer never agreed to. That is exactly what stranded the relay ceremony: the slow relay round-trip outlived the keys, the peer's KEM came back addressed to keys we'd already discarded, and it was dropped as "old keys". Re-key must be deliberate on real failure — never a side effect of a lifecycle event. Snapshot rounds that are still FRESH by eagle time (a genuinely stale one is let go, to be re-keyed cleanly) and restore them after the reload.
                        let now = vsf::eagle_time_oscillations();
                        let inflight: crate::linear_map::LinearMap<[u8; 32], _> = self
                            .core
                            .contacts
                            .iter()
                            .filter(|c| {
                                c.clutch_our_keypairs.is_some()
                                    && c.clutch_round_started
                                        .map_or(false, |t| now - t < CLUTCH_ROUND_TTL_OSC)
                            })
                            .map(|c| {
                                (
                                    c.handle_hash,
                                    (
                                        c.clutch_our_keypairs.clone(),
                                        c.clutch_slots.clone(),
                                        c.offer_provenances.clone(),
                                        c.ceremony_id,
                                        c.clutch_round_started,
                                        c.clutch_offer_sent,
                                        c.clutch_pending_kem.clone(),
                                        c.clutch_state,
                                    ),
                                )
                            })
                            .collect();
                        let t_phase = std::time::Instant::now();
                        self.core.contacts = loaded_contacts;
                        // Every contact's mark, and ours, rendered once at 256 off this thread (the owner 2026-11-17: rendered at the mint, locally, never again).
                        super::prewarm_marks(self.core.contacts.iter().map(|c| super::proof_gradient_seed(&c.handle_proof)).chain(self.core.our_handle_proof().map(|hp| super::proof_gradient_seed(&hp))).collect(), self.core.event_proxy.clone());
                        self.apply_locked_set();
                        for c in self.core.contacts.iter_mut() {
                            if let Some((
                                kp,
                                slots,
                                provs,
                                cid,
                                started,
                                offer_sent,
                                pending_kem,
                                state,
                            )) = inflight.get(&c.handle_hash)
                            {
                                c.clutch_our_keypairs = kp.clone();
                                c.clutch_slots = slots.clone();
                                c.offer_provenances = provs.clone();
                                c.ceremony_id = *cid;
                                c.clutch_round_started = *started;
                                c.clutch_offer_sent = *offer_sent;
                                c.clutch_pending_kem = pending_kem.clone();
                                // Keep a mid-ceremony state alive — never downgrade a live AwaitingProof to disk's stale Pending. A persisted Complete on disk wins (the round already sealed).
                                if !matches!(c.clutch_state, crate::types::ClutchState::Complete) {
                                    c.clutch_state = *state;
                                }
                                crate::logf!("CLUTCH: preserved in-flight round for {} across resume (no willy-nilly re-key)", crate::fp(&c.handle_proof));
                            }
                        }
                        // Fleet siblings load from their own index (they never enter the contacts index); on the alias alone they are the alias list's devices, and the reconcile below drops any row the list does not name.
                        if !loaded_siblings.is_empty() {
                            crate::logf!("SIBLING: loaded {} sibling(s) from local vault on resume", loaded_siblings.len());
                        }
                        // THE FACES the worker decoded go to the same drain every avatar load ends in, and each friend is marked as the per-contact load would have marked it, so the sweep starts no second read of a picture already here.
                        for a in loaded_avatars {
                            let Some(c) = a.owner.and_then(|hp| self.core.contacts.iter().find(|c| !c.is_sibling && c.handle_proof == hp)) else { continue };
                            let hp = c.handle_proof;
                            if c.device_key().filter(|_| c.card_claim.is_none()).is_some() {
                                self.core.avatar_dl_started.insert(hp);
                            } else {
                                self.core.avatar_local_started.insert(hp);
                            }
                            crate::log_err!(self.core.avatar_dl_tx.send(a), "a held avatar to the drain");
                        }
                        self.core.contacts.extend(loaded_siblings);
                        // Installed now, so the first frame of the list is drawn with its faces.
                        self.drain_avatar_downloads();
                        // After the drain, which forgets the sweep's probes at every install: what the worker saw the vault hold is the probe's answer for each contact.
                        for (hh, held) in avatar_held {
                            self.avatar_probe_cache.insert(hh, held);
                        }
                        // CONTACTS FIRST (the owner 2026-11-20: "load the contacts first, then show it, then avatars, then show it", messages after): each conversation arrives with its durable state and its newest visible row, which is what the list draws and sorts by, and its stored rows load after Ready off this thread (rows_load.rs).
                        // A conversation already held and hydrated (a warm resume) keeps its RAM, which is ahead of the vault; any other waits for its rows.
                        for conv in loaded_convs {
                            let newest = super::rows_load::newest_visible(&conv.messages);
                            match self.core.conversations.iter_mut().find(|v| v.id() == conv.id()) {
                                Some(v) if v.hydrated => {}
                                Some(v) => {
                                    v.unread_count = conv.unread_count;
                                    v.history_recovery = conv.history_recovery;
                                    for m in conv.messages {
                                        v.insert_message_sorted(m);
                                    }
                                    v.rows_pending = true;
                                    rows_jobs.push((newest, v.id()));
                                }
                                None => {
                                    rows_jobs.push((newest, conv.id()));
                                    self.core.conversations.push(conv);
                                }
                            }
                        }
                        // The bonds' hidden conversations: their control rows, for re-ACK durability (docs/conversations.md §7), load after Ready with the rest.
                        if let Some(us) = self.core.own_party_id() {
                            let bonds: Vec<(crate::types::friendship::BondId, [u8; 32])> = self.core.contacts.iter().filter_map(|c| c.bond_id(&us).map(|b| (b, c.handle_hash))).collect();
                            for (b, them) in bonds {
                                if self.core.conversations.iter().any(|v| v.id().as_bytes() == &b.0) {
                                    continue;
                                }
                                let mut bc = crate::types::Conversation::new_bond(b, [us, them]);
                                bc.rows_pending = true;
                                rows_jobs.push((None, bc.id()));
                                self.core.conversations.push(bc);
                            }
                        }
                        let ms_install = t_phase.elapsed().as_millis();
                        crate::logf!(
                            "UI: loaded {} contact(s) from local vault on resume",
                            self.core.contacts.len()
                        );
                        // The per-conversation STORAGE census lines print as each conversation's rows land (rows_load.rs), and the empty self-stub purge runs once every row has.
                        {
                            // OLD-SELF IMPORT — MIGRATION-EXPIRES: 2027-02-01 (Nick 2026-10-27: "that import of old will be english only and version out in 12 versions, no reason to keep old non atoms around in the code"); grep the tag to find every piece.
                            // THE SELF ROW RETIRES (docs/conversations.md Phase 2; Nick 2026-10-26: "You should drop out of your own people list. As Jeff said 'I should be able to unfriend myself'"): the conversation with only us in it is an atom like any other (found_self_atom), so the contact that used to stand for it goes — from the list, the vault and the index; its rows stay in their table.
                            if let Some(us) = self.core.own_party_id() {
                                if self.core.contacts.iter().any(|c| !c.is_sibling && c.handle_hash == us) {
                                    crate::log("STORAGE: the self row retires — the conversation with only us in it is an atom, its rows stay in their table");
                                    crate::log_err!(crate::storage::contacts::delete_contact(&us, &s), "the self row's contact removal");
                                    self.core.contacts.retain(|c| c.is_sibling || c.handle_hash != us);
                                    let index: Vec<crate::storage::contacts::ContactIdentity> = self.core.contacts.iter().filter(|c| !c.is_sibling).map(|c| crate::storage::contacts::ContactIdentity { handle_proof: c.handle_proof, party_id: c.handle_hash, avatar_pin: c.avatar_pin }).collect();
                                    if let Err(e) = crate::storage::contacts::save_contact_list(&index, &s) {
                                        crate::logf!("STORAGE: self-row retirement index rewrite failed: {}", e);
                                    }
                                }
                            }
                            // The reference values the census hashes are read against — without these in the same log, "is that hash our pid or debris?" needs a second device round-trip.
                            if let (Some(our_pid), Some(sib_pid)) =
                                (self.core.own_party_id(), self.core.our_sibling_pid())
                            {
                                crate::logf!(
                                    "STORAGE: census — OUR ids: identity pid {}, this device's sibling pid {}",
                                    hex::encode(&our_pid[..4]),
                                    hex::encode(&sib_pid[..4])
                                );
                            }
                            // Split-identity detector: two FRIEND rows sharing a handle_proof but keyed by different conversation tables IS the duplicated-contact state (one row per identity is the invariant). SIBLINGS are excluded: the whole fleet shares our handle_proof with a per-device hash BY DESIGN — the first census run flagged ordinary sibling pairs as "duplicates" for two log rounds (2026-08-11). Loud, because every downstream system — recovery walks, digest records, ceremonies — silently picks whichever row it finds first.
                            for i in 0..self.core.contacts.len() {
                                for j in (i + 1)..self.core.contacts.len() {
                                    if !self.core.contacts[i].is_sibling
                                        && !self.core.contacts[j].is_sibling
                                        && self.core.contacts[i].handle_proof
                                            == self.core.contacts[j].handle_proof
                                        && self.core.contacts[i].handle_hash
                                            != self.core.contacts[j].handle_hash
                                    {
                                        crate::logf!("STORAGE: census — DUPLICATE CONTACT for {}: two rows with different conversation keys ({}… vs {}…) — conversations are SPLIT across them", crate::fp(&self.core.contacts[i].handle_proof), hex::encode(&self.core.contacts[i].handle_hash[..4]), hex::encode(&self.core.contacts[j].handle_hash[..4]));
                                    }
                                }
                            }
                        }
                        // Load friendship chains NOW too, not just contacts. Resume paints Ready and the status checker starts answering immediately, but chains used to arrive only later via query_resume — so any chat that landed in that window hit "No friendship found for conversation_token" and was DROPPED (no chain = no decrypt, no buffer). Loading chains here closes that gap so a peer messaging us the instant we come back online doesn't lose messages. query_resume still merges (and won't clobber these — it only adds ids we don't already hold).
                        let t_phase = std::time::Instant::now();
                        // The vault worker read them (rows_load.rs, open_and_load_contacts): every friendship's chains, then every friend's bond (docs/conversations.md §7), by the id both parties derive.
                        for (fid, chains) in loaded_chains {
                            if !self.core.friendship_chains.iter().any(|(id, _)| *id == fid) {
                                self.core.friendship_chains.push((fid, chains));
                            }
                        }
                        // GROUPS (docs/molecules.md §5): the index is the vault's only enumeration — chains join the same registry (the token scan treats them identically), conversations and rosters ride beside. Same never-clobber rule as the friendship pass.
                        // Their rows load after Ready like a pair's (rows_load.rs): each arrives with its head, the newest visible row the vault worker read.
                        let mut group_heads = group_heads;
                        for (gid, roster, chains, mut conv) in loaded_molecules {
                            if let Some(chains) = chains {
                                let fid = *chains.id();
                                if !self.core.friendship_chains.iter().any(|(id, _)| *id == fid) {
                                    self.core.friendship_chains.push((fid, chains));
                                }
                            }
                            if !self.core.conversations.iter().any(|v| v.id().as_bytes() == &gid.0) {
                                if let Some(p) = group_heads.iter().position(|(id, _)| id.as_bytes() == &gid.0) {
                                    conv.messages = group_heads.swap_remove(p).1;
                                }
                                rows_jobs.push((super::rows_load::newest_visible(&conv.messages), conv.id()));
                                self.core.conversations.push(conv);
                            }
                            if !self.core.molecule_rosters.iter().any(|(g, _)| *g == gid) {
                                self.core.molecule_rosters.push((gid, roster));
                            }
                            if !self.core.molecule_locals.iter().any(|(g, _)| *g == gid) {
                                // The worker's read of it, or the default where the vault held none that reads.
                                let local = loaded_locals.iter().position(|(g, _)| *g == gid).map(|p| loaded_locals.swap_remove(p).1).unwrap_or_default();
                                self.core.molecule_locals.push((gid, local));
                            }
                        }
                        // OLD-SELF IMPORT — MIGRATION-EXPIRES: 2027-02-01 (Nick 2026-10-27: "that import of old will be english only and version out in 12 versions, no reason to keep old non atoms around in the code"); grep the tag to find every piece.
                        // The old self conversation, after the atoms: founded in place as one when it holds a photon and is none yet (found_self_atom).
                        self.core.adopt_old_self_conversation(&s);
                        for offer in loaded_offers {
                            if !self.core.bond_offers.iter().any(|o| o.molecule_id == offer.molecule_id) {
                                self.core.bond_offers.push(offer);
                            }
                        }
                        // Anything the loader REJECTED (pre-v8 blobs, the lanes flag-day) leaves its contact keyed-but-chainless — reset those ceremonies now, while every chain that CAN load already has.
                        self.core.reclutch_chainless_contacts("resume load");
                        self.core.update_sync_records();
                        // Seed the checker's answerable-pubkey set with every loaded contact's FULL fleet so pongs/offers from any of their devices are honoured.
                        self.core.reseed_contact_pubkeys();
                        // Wake-up catch-up: re-fold each contact's fleet so a friend's device added while we were off is honoured now, not next launch. Our OWN hp is included explicitly — the drain routes it to sibling reconcile (fleet weave), so a freshly-joined device discovers its siblings on first resume even with an empty contact list.
                        let mut hps: Vec<[u8; 32]> = self
                            .core
                            .contacts
                            .iter()
                            .filter(|c| !c.is_sibling)
                            .map(|c| c.handle_proof)
                            .collect();
                        // Our own fleet only where Photon is a member of it (a session); on the alias alone its fleet is the identity service's (PHOTON.md M3).
                        if remembered.is_some() {
                            hps.push(our_hp);
                        }
                        hps.sort_unstable();
                        hps.dedup();
                        // Owed to the next tick, after the frame that shows the list (fleet_refresh_owed).
                        self.core.fleet_refresh_owed = hps;
                        // The members of our groups we never friended fold too: their devices live in RAM only (molecules.rs fold_molecule_members).
                        self.core.fold_molecule_members("resume load");
                        let ms_chains = t_phase.elapsed().as_millis();
                        // Rehydrate each contact's saved ephemeral keypairs from disk (~588KB each). load_contact_state deliberately doesn't pull these (they're huge and live in a separate vault key), so without this every resume re-runs the McEliece-heavy keygen below — which is what froze the UI on launch. Loading the persisted keypairs makes the re-key filter a no-op for contacts that already have them, so keygen only fires for genuinely keyless Pending ones.
                        // Complete contacts are SKIPPED: their ceremony sealed, the chains carry the conversation, and every live path that could want keys again (peer-lost-chains re-key, reclutch) mints a fresh round anyway — so ~588KB per settled contact was pure frame-one tax (the bulk of the field's 1.2s resume, 2026-08-12).
                        let t_phase = std::time::Instant::now();
                        let mut rehydrated = 0usize;
                        for contact in self.core.contacts.iter_mut() {
                            if contact.clutch_our_keypairs.is_none()
                                && contact.clutch_state != crate::types::ClutchState::Complete
                            {
                                match crate::storage::contacts::load_clutch_keypairs(
                                    &contact.handle_hash,
                                    &s,
                                ) {
                                    Ok(Some(keypairs)) => {
                                        contact.clutch_our_keypairs = Some(keypairs);
                                        rehydrated += 1;
                                    }
                                    Ok(None) => {}
                                    Err(e) => crate::logf!(
                                        "CLUTCH: failed to rehydrate keypairs for {}: {}",
                                        crate::fp(&contact.handle_proof),
                                        e
                                    ),
                                }
                            }
                        }
                        let ms_keypairs = t_phase.elapsed().as_millis();
                        self.core.storage = Some(s);
                        self.merge_people();
                        // The alias's device list as kept, so its devices are siblings before the network answers; then the settle (the list joined, and on the desktop and Android the person key and binding) runs off the UI thread.
                        self.core.load_alias_list();
                        self.core.refresh_alias_pairs();
                        if self.core.photon_keys.as_ref().is_some_and(|k| k.legacy_seed.is_none()) {
                            self.reconcile_fleet_siblings(&[]);
                        }
                        self.core.spawn_alias_settle("resume");
                        // Frame one owns the persisted ergonomics: fleet_settings live on disk, but nothing read them at boot — every ensure_fleet_settings caller was a user action or the network merge drain, so the zoom restore waited ~5s for the first fleet pull (and forever offline), painting every launch at default scale (Nick, 2026-08-12).
                        let t_phase = std::time::Instant::now();
                        self.core.ensure_fleet_settings();
                        let ms_settings = t_phase.elapsed().as_millis();
                        // This device's avatar: ONE cheap vault read decides recovery now; the heavy VSF-parse + AV1 decode runs off-thread and installs thru the avatar drain (owner: None), so frame one never waits on dav1d.
                        let own_avatar_bytes = self.core.storage.as_ref().and_then(|storage| {
                            storage
                                .read_addr(&crate::storage::vault_key(
                                    "avatar",
                                    &our_root,
                                ))
                                .ok()
                                .flatten()
                        });
                        match own_avatar_bytes {
                            Some(bytes) => {
                                let seed = our_root;
                                let tx = self.core.avatar_dl_tx.clone();
                                std::thread::spawn(move || {
                                    let pixels =
                                        crate::ui::avatar::load_avatar_from_bytes_from_seed(
                                            &bytes, &seed,
                                        )
                                        .map(|(_, px)| px);
                                    crate::log_err!(tx.send(crate::ui::avatar::AvatarDownloadResult {
                                        owner: None,
                                        pixels,
                                        name: None, // seed-keyed local decode — the name lives in fstate on this path
                                    }), "the local avatar decode to the UI thread");
                                });
                                // Decode failure (poisoned bytes) arms the FGTW recovery in the drain — never here, or the tick would race the in-flight decode into a pointless network fetch every boot.
                            }
                            // Local vault had no avatar (e.g. this device was cleared, or a ferros Photon that never held one): the tick recovers it from our siblings first, and from fgtw.org only while no LAN beacon is heard and no peer answers (the owner 2026-11-18: the bootstrap is the last rung). Installs via the avatar drain.
                            None => {
                                self.core.self_avatar_recover_pending = Some(our_root);
                            }
                        }
                        // Re-key Pending contacts that still lack keypairs after the rehydrate — but ONE AT A TIME (spawn_next_pending_keygen, repeated each tick), never all at once: parallel McEliece keygens on launch starved the UI thread.
                        self.spawn_next_pending_keygen();
                        crate::logf!(
                            "PERF: resume load — vault {}ms, contacts {}ms, summaries {}ms (vault worker, {}ms to the handle) · install {}ms, chains {}ms, keypairs {}ms ({} rehydrated), settings {}ms (UI thread) → local Ready in {}ms; the rows of {} conversation(s) load after Ready",
                            ms_open, ms_contacts, ms_summaries, ms_vault, ms_install, ms_chains, ms_keypairs, rehydrated, ms_settings, t_boot.elapsed().as_millis(), rows_jobs.len()
                        );
                        // The rows, newest-active conversation first, off this thread; an opened conversation jumps the queue (rows_load.rs).
                        rows_jobs.sort_by_key(|(newest, _)| std::cmp::Reverse(*newest));
                        self.start_rows_load(rows_jobs.drain(..).map(|(_, id)| id).collect());
                    }
                    Err(_) if super::alias::SIGNED_OUT_HELD.swap(false, std::sync::atomic::Ordering::AcqRel) => {
                        // This device signed out of the person whose keys came in (alias.rs): the keys are let go and Photon waits, signed out.
                        crate::log("RESUME: this device signed out of this person; the keys handed in are let go");
                        self.core.photon_keys = None;
                        { let phase = self.core.not_signed_in_phase(); self.enter(phase); }
                        return;
                    }
                    Err(e) => {
                        crate::logf!("STORAGE: init failed on resume: {}", e);
                        // A hard vault-open failure (e.g. seal verification failed) is the WORST storage state — no contacts load and nothing persists. The RED banner, not the amber one.
                        self.core.vault_data_lost = true;
                    }
                }
            // The contacts, from the launch or waiting screen; a person already elsewhere (Settings, while ferros's keys arrived) stays there and finds the contacts on Back.
            self.attested_now();
            if let Some(hq) = self.core.handle_query.as_ref() {
                crate::log("UI: resumed to Ready from local session roots (tohu) — FGTW announce + presence run in background");
                if let Some(remembered) = remembered {
                    hq.query_resume(remembered);
                }
            }
            // Kick presence immediately for the just-loaded contacts so their online rings reflect reality without waiting for the FGTW round-trip.
            self.ping_contacts();
            // Signed in from local state: the hub subscription starts here too, not only on an online attest (2026-11-19: v155's release notice reached no device that had resumed locally, because nothing had subscribed).
            self.core.spawn_fleet_event_sub();
    }

    /// The launch facts the vault-open worker read (storage `launch_bound`, `launch_unattended`): true on the tick they land or move, when a frame is owed.
    pub(super) fn adopt_launch_facts(&mut self) -> bool {
        let now = (crate::storage::launch_bound(), crate::storage::launch_unattended(), crate::storage::launch_background());
        if now == self.launch_facts_seen {
            return false;
        }
        self.launch_facts_seen = now;
        // Resident unless they turned it off; a launch told to start in the background is resident whatever the flag says, as before.
        #[cfg(not(target_os = "android"))]
        if let Some(on) = now.2 {
            self.resident_mode = self.start_in_background || on;
            // The orb parks next to the clock the moment the wish is known (init parks it only for a launch told to start in the background).
            if self.resident_mode && !self.tray_spawned {
                if let Some(proxy) = self.core.event_proxy.clone() {
                    crate::platform::tray::spawn(proxy);
                    self.tray_spawned = true;
                }
            }
        }
        if let Some(on) = now.1 {
            self.unattended_on = on;
            if let Some(cb) = self.settings_unattended_check.as_mut() {
                cb.set_checked(on);
            }
        }
        true
    }

    /// Polls the vault-open worker; true when the resume finished this tick (a frame is owed).
    pub(super) fn poll_resume_vault(&mut self) -> bool {
        let ready = match self.core.resume_vault_rx.as_ref() {
            Some((rx, _, _)) => match rx.try_recv() {
                Ok(opened) => Some(opened),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err(crate::storage::StorageError::Vault("the vault-open worker died".to_string()))),
            },
            None => None,
        };
        let Some(opened) = ready else {
            return false;
        };
        let (_, remembered, t_boot) = self.core.resume_vault_rx.take().unwrap();
        self.finish_resume_load(remembered, opened, t_boot);
        // THE RESUME'S READS ARE IN HAND: the vault's walk, held from the launch, goes from here between requests.
        // Beside them it made every read wait out a step, four seconds of a five second launch; no write lands until it ends, so it starts the moment the list can be drawn (2026-12-27).
        #[cfg(not(target_os = "ferros"))]
        if let Some(s) = self.core.storage.as_ref() {
            s.walk();
        }
        true
    }
}

impl PhotonApp {
    /// A wave row that stopped being the selection takes its playback with it — the band's play glyph is only shown while selected, so a playing wave with no visible stop would be a trap.
    pub(super) fn stop_playback_if_row_left(&mut self, left: Option<(crate::types::ConversationId, i64, bool)>) {
        let Some((id, ts, out)) = left else { return };
        // The recording folds into the wave row by a Wave reference to the row's timestamp (the render's rec_over rule).
        let Some(hash) = self.core.conv_by_id(id).and_then(|c| {
            let raw: &[crate::types::ChatMessage] = &c.messages;
            let is_wave_row = raw.iter().any(|m| m.timestamp == ts && m.is_outgoing == out && m.wave.is_some());
            if !is_wave_row {
                return None;
            }
            raw.iter()
                .find(|r| !r.deleted && r.is_wave_recording() && matches!(r.reference, Some((crate::types::RefKind::Wave, t)) if t == ts))
                .and_then(|r| r.file_parts().map(|(h, _, _)| h))
        }) else { return };
        if self.wave_playback.is_some() && self.wave_playback_hash == Some(hash) {
            self.wave_playback = None;
            self.core.mark_dirty();
        }
    }
}

/// Reserve `n` consecutive hit ids — the SPAN twin of fluor's `next_id`, and like it, fail-loud.
/// WHY: every `base + i` in the UI indexes inside a span handed out here, and a u16 that wrapped would collide with HIT_NONE (0) and with the first spans, sending one control's clicks to another.
/// PROOF: `checked_add` catches the one way that can happen — an allocation pattern that leaks spans — and stops loud, so an in-span offset can never wrap and needs no wrapping arithmetic of its own.
/// The fling's speed from its newest frame samples: the largest by magnitude, sign kept (the max of a flick up, the min of a flick down). The one knob of the fling's feel — the median of five sat here 2026-10-06 and read a touch slow (Nick).
fn fling_pick(samples: &[i32]) -> i32 {
    samples.iter().copied().max_by_key(|v| v.abs()).unwrap_or(0)
}

/// The settings pill block: ONE number for its reservation, its click window and its hover window. The Fleet page's slot map is the widest user — bands at 8/16/24/32/40/48/56 plus a row index below six — so 64 covers it with room; a pill stamped past this lands in the next block's ids.
pub(super) const SETTINGS_PILL_SLOTS: HitId = 64;

fn reserve_hits(counter: &mut HitId, n: HitId) {
    *counter = counter.checked_add(n).expect("hit-id space exhausted: more than 65 535 ids reserved — a span is leaking, not a real need");
}

impl PhotonApp {
    /// The person's people as ferros's identity service handed them (FACETS.md "People", PHOTON.md step 4): each becomes a contact by handle proof and pinned identity key, with the genesis pinned and the name the person gave them shown until the contact publishes their own.
    /// A row already held keeps its state; only a missing genesis pin is filled. Each new or changed row is saved at once.
    fn merge_people(&mut self) {
        if self.core.people.is_empty() {
            return;
        }
        let people = std::mem::take(&mut self.core.people);
        let mut added = 0usize;
        for p in &people {
            let idx = match self.core.contacts.iter().position(|c| !c.is_sibling && c.handle_proof == p.handle_proof) {
                Some(i) => {
                    if self.core.contacts[i].pinned_genesis != [0u8; 32] {
                        continue;
                    }
                    self.core.contacts[i].pinned_genesis = p.genesis;
                    i
                }
                None => {
                    let mut c = crate::types::Contact::from_pin([0u8; 64], p.handle_proof, p.identity, None);
                    c.pinned_genesis = p.genesis;
                    c.published_name = p.name.clone();
                    self.core.contacts.push(c);
                    added += 1;
                    self.core.contacts.len() - 1
                }
            };
            if let Some(storage) = self.core.storage.as_ref() {
                crate::log_err!(crate::storage::contacts::save_contact(&self.core.contacts[idx], storage), "a contact from the person's people");
            }
        }
        crate::logf!("PEOPLE: {} of the person's people handed in, {} new contact row(s)", people.len(), added);
        self.core.people = people;
        self.core.reseed_contact_pubkeys();
        self.dirty_from("the people handed in");
    }
}

/// The panel's refresh on ferros: fluor's ferros host paces its passes at a 120th of a second (`run_app_with`, `freq() / 120`) and the Pro's panel runs at 120 Hz.
/// A hardware rate, not a knob; the display's own count of frames started (its op 24) is the truer clock, and fluor does not yet hand it to an app.
#[cfg(target_os = "ferros")]
const FERROS_PANEL_HZ: f32 = 120.;
/// How often the attest band repaints while the handle proof runs (tick + wake_at): sixteen a second moves the wave and leaves the proof its cores.
const PROVING_FRAME_EVERY: std::time::Duration = std::time::Duration::from_millis(1 << 6);

/// THE FRAME CLOCK (owner 2026-11-18: "we essentially always track actual frames passed and decrease the scroll one px per frame, same with snaps"): the display frames that passed since the last tick, from the real time between ticks at the panel's rate, the fraction of a frame carried to the next tick so no time is lost or counted twice.
/// A tick inside one frame passes none; a slow tick passes as many as went by, and every per-frame step (the fling's pixel, the spring's half) runs once for each.
#[derive(Default)]
pub(super) struct FrameClock {
    carry: f32,
}

impl FrameClock {
    /// `dt` seconds at `hz` frames a second: the whole frames passed, the rest kept.
    #[cfg_attr(not(target_os = "ferros"), allow(dead_code))]
    pub(super) fn advance(&mut self, dt: f32, hz: f32) -> u32 {
        self.carry += dt * hz;
        let n = self.carry as u32; // the cast floors a non-negative count of frames
        self.carry -= n as f32;
        n
    }
}

/// `frames` display frames of the list fling at `v` pixels a frame (signed): each frame moves `v` and then sheds one pixel, until it rests.
/// Returns the distance and the speed after, so a tick that spans three frames moves exactly what three ticks of one frame would.
fn fling_frames(v: i32, frames: u32) -> (isize, i32) {
    let (mut v, mut d) = (v, 0isize);
    for _ in 0..frames {
        if v == 0 {
            break;
        }
        d += v as isize;
        v -= v.signum();
    }
    (d, v)
}

#[cfg(test)]
mod frame_step_tests {
    use super::{fling_frames, FrameClock};

    /// A second of ticks at 60 Hz, at 120 Hz, and at an irregular pace counts the panel's frames in that second, within one.
    #[test]
    fn the_clock_counts_the_panels_frames_whatever_the_tick_rate() {
        let hz = 120.;
        for dts in [vec![1. / 60.; 60], vec![1. / 120.; 120], [1. / 45., 1. / 240., 1. / 90., 1. / 30., 1. / 160.].iter().cycle().copied().take(60).collect::<Vec<f32>>()] {
            let total: f32 = dts.iter().sum();
            let mut clock = FrameClock::default();
            let n: u32 = dts.iter().map(|dt| clock.advance(*dt, hz)).sum();
            assert!((n as f32 - total * hz).abs() <= 1., "{n} frames in {total} s");
        }
    }

    /// The same flick glides the same pixels over the same frames however the ticks group them: one frame a tick (a 60 Hz panel ticking each frame), two a tick, or an irregular mix.
    #[test]
    fn a_fling_covers_the_same_frames_however_the_ticks_fall() {
        let v0 = 40;
        let whole: isize = (1..=v0 as isize).sum();
        for groups in [vec![1u32; 64], vec![2u32; 32], vec![3, 1, 2, 5, 1, 1, 4, 2, 3, 1, 6, 2, 1, 3, 2, 4, 1, 2, 3, 2]] {
            let (mut v, mut d, mut frames) = (v0, 0isize, 0u32);
            for n in groups {
                if v == 0 {
                    break;
                }
                let before = v;
                let (step, after) = fling_frames(v, n);
                frames += n.min(before.unsigned_abs());
                d += step;
                v = after;
            }
            assert_eq!(v, 0);
            assert_eq!(d, whole, "v(v+1)/2 pixels");
            assert_eq!(frames, v0 as u32, "one frame a pixel of speed");
        }
        assert_eq!(fling_frames(-3, 2), (-5, -1), "a fling up sheds toward zero too");
    }
}

#[cfg(test)]
mod scroll_rig;
