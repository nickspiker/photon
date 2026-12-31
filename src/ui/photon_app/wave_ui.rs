//! Wave state machine (docs/waves.md) — offer/answer/hangup edges over the in-lane signaling rows.
//!
//! Doctrine, restated where it bites:
//! - **No ring timer.** Ringing stops on answer/decline edges, a sibling's answer, or the origin's hangup — the origin's patience IS the timeout, and an unanswered hangup mints the missed-wave row.
//! - **Ring requires DIRECT decrypt.** Every online answering device receives the offer frame itself (chat frames already fan to the whole fold via the relay list) and captures the offer's lane key at decrypt — the basket's doomed egg. A signal arriving via SIBLING MERGE is history, not a doorbell: merge signals only ever STOP rings, which also kills the whole stale-offer-rings-days-later class (a woke device replays old signals and correctly rings for none of them).
//! - **The summary row is the wave's visible record**: minted at the end by the devices that lived the wave, stamped offer_osc+1 on BOTH fleets (each side mints its own copy; the shared stamp makes sibling-merge dedup fold the copies).

use super::*;
use crate::wave::signal::WaveSignal;
use crate::wave::{ActiveWave, WavePhase};
use crate::types::{WaveInfo, WaveOutcome};

/// A finished keep-transcode, posted from the worker thread back to the UI thread to mint the `wave.audio` row. `result` is `None` when the recording was empty or the transcode failed (treated as delete).
pub(super) struct WaveKeepResult {
    pub(super) peer: [u8; 32],
    pub(super) offer_osc: i64,
    pub(super) wave_id8: [u8; 8],
    pub(super) result: Option<crate::wave::record::Kept>,
    /// A GROUP wave's keep (docs/group-waves.md): its row lands in the molecule's conversation, not a contact's.
    pub(super) group: Option<crate::types::molecule::MoleculeId>,
    /// The beam's kept video, when the user saves beam video and anyone beamed (wave/beam_keep.rs).
    pub(super) video: Option<crate::wave::beam_keep::VideoKept>,
    /// A group keep's people in channel order (a pair's are named at landing from `peer`).
    pub(super) parties: Vec<[u8; 32]>,
}

/// Format a duration base-aware: `M:SS` in dozenal and arabic, the plain seconds count in hex (hex is linear everywhere, Nick 2026-09-11). A free function so the render can call it under its chrome borrow (the method form reads `&self`). Rendered in the Oxanium face so the dozenal `+glyphs` control-block glyphs resolve. Dozenal seconds pad to two dozenal digits (0–4B).
pub(super) fn fmt_duration_secs(secs: i64) -> String {
    let secs = secs.max(0); // WHY/PROOF: a duration computed across the wall clock, which can step backwards — a negative wave length reads as 0
    let (m, s) = ((secs / 60) as u32, (secs % 60) as u32);
    match crate::num_base() {
        crate::NumBase::Dozenal => {
            let mut ss = crate::dozenal_glyphs(s);
            if s < 12 {
                ss = format!("{}{}", char::from(0x10), ss); // two-digit pad, dozenal zero
            }
            format!("{}:{}", crate::dozenal_glyphs(m), ss)
        }
        crate::NumBase::Hex => crate::hex_linear(secs as u64),
        crate::NumBase::Arabic => format!("{}:{:02}", m, s),
    }
}

#[cfg(test)]
mod duration_kat {
    use super::fmt_duration_secs;
    use crate::base_kat::hold_base;
    use crate::NumBase;

    #[test]
    fn hex_is_the_seconds_count_and_the_others_are_minutes_and_seconds() {
        {
            let _g = hold_base(NumBase::Hex);
            assert_eq!(fmt_duration_secs(3661), "E4D");
            assert_eq!(fmt_duration_secs(0), "0");
        }
        {
            let _g = hold_base(NumBase::Arabic);
            assert_eq!(fmt_duration_secs(3661), "61:01");
            assert_eq!(fmt_duration_secs(0), "0:00");
        }
        {
            let _g = hold_base(NumBase::Dozenal);
            let d = |v: u8| char::from(0x10 + v);
            assert_eq!(fmt_duration_secs(3661), format!("{}{}:{}{}", d(5), d(1), d(0), d(1)));
        }
    }
}

/// The wave card's header line for a wave row: outcome word + live duration, in the current language and base.
pub(super) fn wave_header(w: crate::types::WaveInfo) -> String {
    use crate::types::WaveOutcome as O;
    let dur = fmt_duration_secs(w.secs as i64);
    // A beam says so (the owner 2026-11-24: "Recent beam shows as wave instead"); busy is the same word for both.
    if w.beam {
        return match w.outcome {
            O::Answered => tr(Msg::BeamEndedDur(&dur)).into_owned(),
            O::Dropped => tr(Msg::BeamDroppedDur(&dur)).into_owned(),
            O::Missed => tr(Msg::MissedBeamRow).into_owned(),
            O::Rejected => tr(Msg::RejectedBeamRow).into_owned(),
            O::Declined => tr(Msg::BeamDeclinedRow).into_owned(),
            O::Busy => tr(Msg::BusyRow).into_owned(),
        };
    }
    match w.outcome {
        O::Answered => tr(Msg::WaveEndedDur(&dur)).into_owned(),
        O::Dropped => tr(Msg::WaveDroppedDur(&dur)).into_owned(),
        O::Missed => tr(Msg::MissedWaveRow).into_owned(),
        O::Rejected => tr(Msg::RejectedWaveRow).into_owned(),
        O::Declined => tr(Msg::WaveDeclinedRow).into_owned(),
        O::Busy => tr(Msg::BusyRow).into_owned(),
    }
}


/// A wave the user asked for, as the grants gate holds it (platform/grants.rs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GrantIntent {
    /// Place a wave or a beam to a contact.
    Place { ci: usize, beam: bool },
    /// Start a group wave or beam in a molecule.
    PlaceGroup { gi: usize, beam: bool },
    /// Answer the ring on screen, with our camera (Beam back) or without (Wave back).
    Answer { beam: bool },
}

impl GrantIntent {
    fn beam(self) -> bool {
        match self {
            GrantIntent::Place { beam, .. } | GrantIntent::PlaceGroup { beam, .. } | GrantIntent::Answer { beam } => beam,
        }
    }
}
impl super::app_core::Core {
    /// Format a wave duration as `M:SS`, base-aware (the About-page dozenal toggle). Rendered in the Oxanium face so the dozenal `+glyphs` control-block glyphs resolve. Dozenal seconds pad to two dozenal digits (0–4B).
    pub(super) fn fmt_duration(&self, secs: i64) -> String {
        fmt_duration_secs(secs)
    }
}

impl PhotonApp {

    /// THE GRANTS GATE (Nick 2026-10-31: "when you initiate a beam or wave it should check all permissions first and ask you to grant before it even starts"): every place and every answer comes thru here. The microphone, and the camera for a beam: granted (or no grants on this platform) goes now; not yet asked raises the prompt and holds the wave until the answer's edge; refused stops it — nothing is sent, the settings pane is opened, and the screen says which grant is off.
    pub(super) fn request_wave(&mut self, intent: GrantIntent) {
        self.pending_grant = None;
        self.wave_grant_note = None;
        // The settings pages' tests give way: the microphone test closes so the wave opens its own session; a camera preview is handed to a beam placed from the Beam page (its sender takes the open camera) and closed for anything else.
        if self.mic_test {
            self.mic_test = false;
            crate::platform::audio::stop();
        }
        if self.settings_preview {
            self.settings_preview = false;
            if !matches!(intent, GrantIntent::Place { beam: true, .. } | GrantIntent::PlaceGroup { beam: true, .. }) {
                crate::wave::beam_session::preview_stop();
            }
        }
        self.run_grant_intent(intent);
    }

    fn run_grant_intent(&mut self, intent: GrantIntent) {
        use crate::platform::grants::{self, Need};
        use crate::platform::mic_permission::MicAccess;
        let needs: &[Need] = if intent.beam() { &[Need::Mic, Need::Camera] } else { &[Need::Mic] };
        for &need in needs {
            match grants::status(need) {
                MicAccess::Granted | MicAccess::Unknown => {}
                MicAccess::Undetermined => {
                    grants::request(need);
                    self.pending_grant = Some((intent, grants::answered()));
                    crate::logf!("GRANTS: {} held until the {} prompt is answered", format!("{:?}", intent), grants::name(need));
                    self.core.mark_dirty();
                    return;
                }
                MicAccess::Denied => {
                    self.refuse_wave(intent, need);
                    return;
                }
            }
        }
        match intent {
            GrantIntent::Place { ci, beam } => {
                if beam {
                    self.beam_armed = true;
                }
                self.start_wave(ci);
                if beam {
                    crate::wave::beam_session::preview_start();
                    crate::log("BEAM: wave started from the Beam button — the camera shows now and sends once they answer");
                }
            }
            GrantIntent::PlaceGroup { gi, beam } => {
                if beam {
                    self.beam_armed = true;
                }
                // A wave already running in the group is joined (late, or again after leaving); otherwise this one starts it.
                let joining = self.core.live_group_wave_joinable(gi);
                if joining {
                    self.join_live_group_wave(gi);
                } else {
                    self.start_group_wave(gi);
                }
                if beam {
                    crate::wave::beam_session::preview_start();
                    crate::log(if joining { "BEAM: joined the running group wave from the Beam button — the camera sends on every link" } else { "BEAM: group wave started from the Beam button — the camera shows now and sends on the first link" });
                }
            }
            GrantIntent::Answer { beam } => {
                // The ring may have ended while the prompt was up.
                if self.core.wave_phase() != Some(WavePhase::Ringing) {
                    crate::log("GRANTS: the ring ended while its prompt was up — nothing to answer");
                    return;
                }
                if beam {
                    self.beam_armed = true;
                    crate::log("BEAM: answered with Beam back — the camera follows the engine");
                } else if self.core.active_wave.as_ref().is_some_and(|w| w.beam) {
                    crate::log("WAVE: answered with Wave back on an incoming beam — voice only from here");
                }
                self.answer_wave();
            }
        }
    }

    /// A grant is off: nothing is sent, its settings pane opens, and the screen the user is on says so — the conversation screen's toast for a wave being placed, the ringing status line for a ring (where Wave back still answers when only the camera is off).
    fn refuse_wave(&mut self, intent: GrantIntent, need: crate::platform::grants::Need) {
        use crate::platform::grants::Need;
        self.pending_grant = None;
        crate::logf!("GRANTS: the {} is off for Photon — {} not sent; opening its settings", crate::platform::grants::name(need), format!("{:?}", intent));
        crate::platform::grants::open_settings(need);
        let note = tr(match need {
            Need::Mic => Msg::GrantMicOff,
            Need::Camera => Msg::GrantCameraOff,
        })
        .into_owned();
        match intent {
            GrantIntent::Answer { .. } => self.wave_grant_note = Some(note),
            _ => {
                self.core.say(note);
            }
        }
        self.core.mark_dirty();
    }

    /// The answer's edge, read on the tick: a held wave re-runs the gate once any prompt has been answered since it was held.
    pub(super) fn grants_tick(&mut self) {
        let Some((intent, seen)) = self.pending_grant else {
            return;
        };
        if crate::platform::grants::answered() == seen {
            return;
        }
        self.pending_grant = None;
        self.run_grant_intent(intent);
    }

    /// Poll the retained wave Buttons' rising-edge clicks (docs/waves.md) — mirrors the attest/+/send pattern: `dispatch_release` (or a focused-key activation) fired `on_click`; we observe the edge here and run the phase's action. Called from BOTH the Released arm and the key path so pointer taps and Enter/Space on a focused wave button both fire exactly once. The verb is phase-driven: action = Answer/Keep/Hang up, decline = Decline/Delete, start = place the wave.
    pub(super) fn dispatch_wave_button_clicks(&mut self, ctx: &mut Context) -> bool {
        let phase = self.core.wave_phase();
        let mut any = false;
        // THE RING'S SECOND OPTION (Nick 2026-10-10: "the default/largest button would be what's coming at us… we can beam back or wave back"): the smaller button above the big one is the OTHER answer — Wave back on an incoming beam, Beam back on an incoming wave.
        if self.beam_back_btn.as_mut().map(|b| b.take_click()).unwrap_or(false) && phase == Some(WavePhase::Ringing) {
            // The other answer: Wave back on an incoming beam, Beam back on an incoming wave.
            let incoming_beam = self.core.active_wave.as_ref().is_some_and(|w| w.beam);
            self.request_wave(GrantIntent::Answer { beam: !incoming_beam });
            any = true;
        }
        // Calibrate (beam_calibrate.rs): the next camera frame goes to chameleon; the status line reports.
        if self.beam_cal_btn.as_mut().map(|b| b.take_click()).unwrap_or(false) {
            crate::wave::beam_calibrate::request();
            any = true;
        }
        // The mic and speaker pickers: each tap moves to the next device (Auto first), reopens the streams in place, and remembers the pick on this device.
        if self.wave_mute_btn.as_mut().map(|b| b.take_click()).unwrap_or(false) && matches!(phase, Some(WavePhase::Active | WavePhase::Outgoing)) {
            self.toggle_wave_mute();
            any = true;
        }
        if self.wave_mic_btn.as_mut().map(|b| b.take_click()).unwrap_or(false) {
            self.core.cycle_mic();
            any = true;
        }
        if self.wave_out_btn.as_mut().map(|b| b.take_click()).unwrap_or(false) {
            self.core.cycle_speaker();
            any = true;
        }
        if self.beam_btn.as_mut().map(|b| b.take_click()).unwrap_or(false) {
            match phase {
                Some(WavePhase::Active) => {
                    // Named in the log because a camera that came on with nobody meaning it could not be told from a press (field 2026-12-31).
                    crate::log("BEAM: the Beam button was pressed in a live wave");
                    crate::wave::beam_session::ask_camera_early();
                    self.toggle_beam();
                    any = true;
                }
                // The conversation screen's Beam slat: a wave with the beam armed — the camera goes out the moment the wave is live (the drought tick's edge).
                None => {
                    // The conversation screen's Beam slat: a beam to a contact, or a molecule's group beam — thru the grants gate (microphone and camera first).
                    if let Some(ci) = self.core.active_contact().filter(|_| crate::wave::beam_session::can_send()) {
                        self.request_wave(GrantIntent::Place { ci, beam: true });
                        any = true;
                    } else if let Some(gi) = self.core.active_molecule().filter(|_| crate::wave::beam_session::can_send()) {
                        self.request_wave(GrantIntent::PlaceGroup { gi, beam: true });
                        any = true;
                    }
                }
                _ => {}
            }
        }
        if self
            .wave_action_btn
            .as_mut()
            .map(|b| b.take_click())
            .unwrap_or(false)
        {
            // Name the tap (field 2026-09-02): the SHARED action button means Answer/Keep/Hang-up by phase — a spurious click just after Ringing→Active would read as a hangup. Logging the phase at click catches a double-fire race.
            crate::logf!("WAVE: action button clicked (phase {})", format!("{:?}", phase));
            match phase {
                // The big button answers in KIND: an incoming beam is beamed back (when this device can send one), an incoming wave is waved back.
                Some(WavePhase::Ringing) => {
                    // The big button answers in kind: Beam back on an incoming beam this device can return (a camera it may use), Wave back otherwise.
                    let beam_in = self.core.active_wave.as_ref().is_some_and(|w| w.beam) && crate::wave::beam_session::camera_usable();
                    self.request_wave(GrantIntent::Answer { beam: beam_in });
                }
                Some(_) => self.hangup_wave(),
                None => {}
            }
            any = true;
        }
        if self
            .wave_decline_btn
            .as_mut()
            .map(|b| b.take_click())
            .unwrap_or(false)
        {
            match phase {
                Some(WavePhase::Ringing) => self.decline_wave(),
                _ => {}
            }
            any = true;
        }
        if self
            .wave_reject_btn
            .as_mut()
            .map(|b| b.take_click())
            .unwrap_or(false)
        {
            if matches!(phase, Some(WavePhase::Ringing)) {
                self.reject_wave();
            }
            any = true;
        }
        if self
            .wave_start_btn
            .as_mut()
            .map(|b| b.take_click())
            .unwrap_or(false)
            && self.core.active_wave.is_none()
            && self.core.group_wave.is_none()
        {
            if let Some(ci) = self.core.active_contact() {
                self.request_wave(GrantIntent::Place { ci, beam: false });
                any = true;
            } else if let Some(gi) = self.core.active_molecule() {
                self.request_wave(GrantIntent::PlaceGroup { gi, beam: false });
                any = true;
            }
        }
        // The route pill (Android, field 2026-09-14 "how do we control that?"): each tap asks the service to advance the wave's output to the next available device; the label re-reads the route mirror on the next frame.
        #[cfg(target_os = "android")]
        if self
            .wave_speaker_btn
            .as_mut()
            .map(|b| b.take_click())
            .unwrap_or(false)
        {
            // Outgoing too: the ringback already holds the wave's audio session and route (placing a wave is the wave, 2026-09-29).
            if matches!(phase, Some(WavePhase::Active | WavePhase::Outgoing)) {
                // wave_service_void logs its own failure.
                crate::platform::jni_android::wave_service_void("cycleWaveRoute");
            }
            any = true;
        }
        // Add-handle (Active) — stubbed; multi-party wave join is a follow-up.
        if self
            .wave_addhandle_btn
            .as_mut()
            .map(|b| b.take_click())
            .unwrap_or(false)
        {
            crate::log("WAVE: add-handle tapped (stub — multi-party is a follow-up)");
            any = true;
        }
        // Back to contact (Active) — minimize the full-screen call to the app-wide strip / compact bar.
        if self
            .wave_back_btn
            .as_mut()
            .map(|b| b.take_click())
            .unwrap_or(false)
        {
            if matches!(phase, Some(WavePhase::Active | WavePhase::Outgoing)) {
                self.minimize_wave_to_contact();
            }
            any = true;
        }
        // The compact bar's chip (and the beam thumbnail beside it): a tap brings the full wave screen back (the owner, 2026-12-02: minimised, there was no way back).
        if self
            .wave_status_btn
            .as_mut()
            .map(|b| b.take_click())
            .unwrap_or(false)
        {
            if self.wave_minimized && matches!(phase, Some(WavePhase::Active | WavePhase::Outgoing)) {
                self.restore_wave_screen();
            }
            any = true;
        }
        if any {
            ctx.window.request_redraw();
        }
        any
    }

    /// THE WAVE SCREEN OWNS THE DEVICE (Nick 2026-09-29, "completely distinct screens"): true while the full-screen wave panel shows — ringing in, ringing out or talking, not minimised. Every conversation-screen path (layout, input, scroll, drops, the chrome title) checks this and stands down; the conversation's DATA (rows, delivery, persistence) keeps flowing.
    pub(super) fn wave_screen(&self) -> bool {
        // A ring always owns the device, whatever `wave_minimized` was left at (a Taken while minimised clears the wave but not the flag; the render paints a ring full-screen regardless, so the input must be modal too, review 2026-12-02).
        let ringing = self.core.active_wave.as_ref().is_some_and(|c| c.phase == WavePhase::Ringing);
        ringing || (!self.wave_minimized && (self.core.group_wave.is_some() || self.core.active_wave.as_ref().is_some_and(|c| matches!(c.phase, WavePhase::Outgoing | WavePhase::Active))))
    }

}

impl super::app_core::Core {
    /// The live wave's phase for the wave screen and its buttons, a pair's or a group's.
    pub(super) fn wave_phase(&self) -> Option<WavePhase> {
        self.active_wave.as_ref().map(|c| c.phase).or_else(|| self.group_wave.as_ref().map(|w| w.screen_phase()))
    }
}

impl PhotonApp {

    /// Minimize the in-wave full-screen to the app-wide compact bar and ENTER the peer's conversation (the conversation screen itself, not only the active id: a wave answered from the contacts list used to leave the list showing with the conversation silently active), so messaging, scrolling and the way back to the list stay live during the wave. The wave keeps running (only the modal panel yields); the bar's chip brings the panel back.
    pub(super) fn minimize_wave_to_contact(&mut self) {
        self.wave_minimized = true;
        if let Some(gi) = self.core.group_wave.as_ref().and_then(|w| self.core.molecule_rosters.iter().position(|(g, _)| *g == w.gid)) {
            self.enter_molecule(gi);
            self.core.mark_dirty();
            return;
        }
        let peer = self.core.active_wave.as_ref().map(|c| c.peer_handle_hash);
        if let Some(peer) = peer {
            if let Some(ci) = self.core.contact_index_by_handle_hash(&peer) {
                self.enter_pair_conversation(ci);
            }
        }
        self.core.mark_dirty();
    }

    /// The full wave screen back from the compact bar (its chip or thumbnail tapped): the panel owns the device again, wherever the person had navigated to; that screen and its conversation stay as they were underneath.
    pub(super) fn restore_wave_screen(&mut self) {
        self.wave_minimized = false;
        self.change_focus(None);
        self.core.mark_dirty();
    }

    /// A recording finished playing on its own → drop the handle + the which-row marker so the bubble flips back to ▶ (edge poll on the worker's done flag, no timer).
    pub(super) fn tick_playback_done(&mut self) {
        if self.wave_playback.as_ref().is_some_and(|p| p.is_finished()) {
            self.wave_playback = None;
            self.wave_playback_hash = None;
            self.core.mark_dirty();
        } else if self.wave_playback.is_some() && !matches!(self.state, AppState::Conversation) {
            // A recording plays only while its conversation shows (Nick 2026-11-06: "navigating away from a wave or beam replay it stops"): the contacts list, a settings page or the conversation's own panel all end it, the replay screen and its beam decode with it.
            self.wave_playback = None;
            self.wave_playback_hash = None;
            self.wave_replay = None;
            self.core.mark_dirty();
        } else if self.wave_playback.is_some() {
            // Still playing → repaint so the bubble's ■ progress % advances (a bounded, user-initiated activity; the per-tick cost is one repaint while a recording plays).
            self.core.mark_dirty();
        }
    }

    /// Toggle playback of a kept recording bubble: tap the playing one → stop; tap any other → play it. `blob` = the recording's content hash (the bubble's identity). No force-close to stop anymore (field 2026-09-08).
    pub(super) fn toggle_recording_playback(&mut self, blob: [u8; 32]) {
        if self.wave_playback.is_some() && self.wave_playback_hash == Some(blob) {
            self.wave_playback = None; // drop = stop
            self.wave_playback_hash = None;
            self.core.mark_dirty();
            return;
        }
        self.play_recording_from(blob, 0);
    }

    /// Start (or restart) playback of a kept recording at archive slot `slot` — the wave card's tap-to-seek and scrub-release edge. Any prior playback stops (the handle drop). The card itself is the feedback; the only toast is the refusal (a wave is live and owns the audio session).
    pub(super) fn play_recording_from(&mut self, blob: [u8; 32], slot: usize) {
        // Already playing THIS recording: seek the live stream in place — never tear down and respawn (the old worker's audio release raced the new spawn's "is a wave active?" check and the scrub read "can't play now").
        if self.wave_playback_hash == Some(blob) {
            if let Some(h) = self.wave_playback.as_ref() {
                h.seek(slot);
                self.core.mark_dirty();
                return;
            }
        }
        let Some(seed) = self.core.messenger_root() else {
            return;
        };
        self.wave_playback = None;
        self.wave_playback = crate::wave::playback::play_blob_from(&seed, &blob, slot);
        self.wave_playback_hash = self.wave_playback.as_ref().map(|_| blob);
        if self.wave_playback.is_none() {
            self.core.say(tr(Msg::CantPlayNow).into_owned());
        }
        self.core.mark_dirty();
    }

    /// Place a wave to the open (or named) contact. One live wave at a time — v1 is singular by design.
    /// A wave names its frames by true time (docs/lock.md): one starting on a consensus older than ten minutes asks for a fresh one, so the fit it slews toward is current. The wave's own start is the edge — no timer.
    pub(super) fn freshen_clock_for_wave(&mut self) {
        const FRESH: std::time::Duration = std::time::Duration::from_secs(600);
        if !self.network_reachable() || self.core.clock_last_check.is_some_and(|t| t.elapsed() < FRESH) {
            return;
        }
        self.core.clock_last_check = Some(std::time::Instant::now());
        crate::log("Clock: a wave is starting on a stale fit — asking nunc for a fresh consensus");
        #[cfg(not(target_os = "android"))]
        if let Some(proxy) = self.core.event_proxy.clone() {
            crate::network::spawn_clock_check(self.core.clock_check_tx.clone(), Some(proxy));
        }
        #[cfg(target_os = "android")]
        crate::network::spawn_clock_check(self.core.clock_check_tx.clone(), None);
    }

    pub(super) fn start_wave(&mut self, ci: usize) {
        if self.core.active_wave.is_some() || self.core.group_wave.is_some() {
            crate::log("WAVE: already in a wave");
            return;
        }
        // The ORIGIN's identity check (2026-09-14 18:51: Nick dialed 3 s after leaving his LAN with no public address — the push that followed carried the carrier-NAT interface and the peer had nothing real to aim back at): dialing with no public reflexive asks FGTW right now, so the push exchange carries something routable.
        if self.core.our_reflexive.map_or(true, |h| crate::network::traverse::is_lan_scope(&h)) {
            self.core.reseed_reflexive_from_fgtw();
        }
        let Some(contact) = self.core.contacts.get(ci) else {
            return;
        };
        if contact.is_sibling {
            crate::log("WAVE: sibling rows have no wave plane (v1)");
            return;
        }
        if !contact.is_online {
            crate::log("WAVE: contact offline — v1 rings online devices only");
            return;
        }
        let peer = contact.handle_hash;
        let contact_validated = contact.validated_path.is_some();
        // Ringback digest resolved here, while `contact` is still borrowed — the send below takes &mut self.
        let ringback_digest = self.core.our_party_id(contact).map(|us| relationship_digest(&peer, &us));
        let wave_id: [u8; 16] = rand::random();
        let origin_nonce: [u8; 32] = rand::random();
        let sig = WaveSignal::Offer {
            wave_id,
            nonce: origin_nonce,
            // Name the originating device: the answering side routes its answer at THIS device's freshest address (not the offer's possibly-stale source), and our siblings get a name for the wave-in-progress chip.
            device: self.core.device_keypair.as_ref().map(|kp| *kp.public.as_bytes()),
        };
        // The ring lease's audibility: the ringback rides the same relationship digest the answering side's own ring does — what we hear IS their cadence — and honors the same "Ring on incoming wave" tick as the inbound ring.
        let ring_audible = self
            .core
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.effective("notify.ring_wave"))
            .and_then(crate::storage::fleet_settings::as_bool)
            .unwrap_or(true);
        // Fresh wave: clear any stale minimize state and stop a recording preview (the wave owns the audio session).
        self.wave_minimized = false;
        self.wave_playback.take();
        let now = vsf::eagle_time_oscillations();
        // THIS device placed this wave — the only license to loud-kill a strayed answer for it later (see the Answer arm's sibling law).
        self.core.dialed_wave_ids.insert(wave_id);
        // The Outgoing record exists BEFORE the offer goes out: the offer's lane key is captured at its send COMMIT (messaging.rs drain_braid_tx), and that commit can drain during the send itself when the chain is already at its window (2026-09-10 Esme/Nick: two dials in a row committed inside the send, found no active wave, captured nothing — the express offer never fired and the answering side's ring lease lapsed at 3 s).
        self.freshen_clock_for_wave();
        self.core.active_wave = Some(ActiveWave {
            wave_id,
            peer_handle_hash: peer,
            we_are_origin: true,
            phase: WavePhase::Outgoing,
            phase_osc: now,
            final_osc: None,
            offer_osc: now,
            origin_nonce,
            answer_nonce: None,
            offer_lane_key: None, // filled by the drain_braid_tx capture when the offer commits
            secret: None,
            engine: None,
            spool: None,
            ring: None,
            ringback: None, // started below, once the offer is actually on its way
            express_addr: None,
            peer_device: None,
            reconnecting: false,
            last_anchor_osc: 0,
            last_beat_osc: now,
            express_key: None,
            express_beats: 0,
            reconnect_probe: 0,
            beam_rx: None,
            beam_tx: None,
            beam_opening: None,
            beam: self.beam_armed,
        });
        if !self.core.send_wave_signal(ci, sig, now) {
            crate::log("WAVE: offer send failed (no lane) — not dialing");
            self.core.active_wave = None;
            self.core.dialed_wave_ids.remove(&wave_id);
            return;
        }
        let Some(ringback_digest) = ringback_digest else {
            crate::log("WAVE: no party id for the answering side — dialing without ringback");
            self.core.mark_dirty();
            return;
        };
        // Ringback: the ANSWERER's ring in OUR ear (their identity cadence, so we hear who we're waving), padded to the same headset level as the wave that follows. It also probes the room's coupling (the chirp anchor) so the echo filter has a fit when media lands.
        if ring_audible {
            // A beam we place rings back three times, as it rings at the far end.
            let rb = crate::wave::ringback::start(ringback_digest, self.beam_armed);
            if let Some(wave) = self.core.active_wave.as_mut() {
                wave.ringback = rb;
            }
        }
        if contact_validated {
            crate::logf!("WAVE: dialing {} (id {})", crate::fp(&peer), hex::encode(&wave_id[..4]));
        } else {
            crate::logf!("WAVE: dialing {} (id {}) — NO validated direct path; media waits on a punch or the peer's first packet (relay media does not exist yet)", crate::fp(&peer), hex::encode(&wave_id[..4]));
        }
        self.core.mark_dirty();
    }

    /// Answer the ringing wave — the take-the-ball edge.
    pub(super) fn answer_wave(&mut self) {
        // A ringing GROUP wave answers by joining (every entry point — the button, the notification's Answer — lands here).
        if self.core.group_wave.as_ref().is_some_and(|w| w.phase == super::group_wave::GroupPhase::Ringing) {
            self.join_group_wave();
            return;
        }
        let Some(wave) = self.core.active_wave.as_ref() else {
            return;
        };
        if wave.phase != WavePhase::Ringing {
            return;
        }
        let (wave_id, peer, origin_nonce, offer_lane_key) = (
            wave.wave_id,
            wave.peer_handle_hash,
            wave.origin_nonce,
            wave.offer_lane_key,
        );
        let Some(ci) = self.core.contact_index_by_handle_hash(&peer) else {
            return;
        };
        let Some(offer_key) = offer_lane_key else {
            // Should be unreachable: ring required direct decrypt, which captured the key.
            crate::log("WAVE: answering without the offer lane key — declining instead (basket incomplete)");
            self.decline_wave();
            return;
        };
        let answer_nonce: [u8; 32] = rand::random();
        let our_device = self.core.device_keypair.as_ref().map(|kp| *kp.public.as_bytes());
        if !self.core.send_wave_signal(ci, WaveSignal::Answer { wave_id, nonce: answer_nonce, device: our_device }, vsf::eagle_time_oscillations()) {
            // The reason is already logged by chain_transmit. Field 2026-09-08: a re-CLUTCH with the origin's fleet was mid-ceremony, the friendship had no chain, and the tap silently did nothing while the ring kept going — say so on screen.
            let name = self.core.contacts.get(ci).map(|c| c.display_name()).unwrap_or_default();
            crate::log("WAVE: answer send failed — the friendship can't carry a frame right now (ceremony in progress?)");
            self.core.say(tr(Msg::AnswerFailedReconnecting(&name)).into_owned());
            self.core.mark_dirty();
            return;
        }
        // Answering owns the audio session — stop any recording preview, and clear stale minimize state.
        self.wave_playback.take();
        self.wave_minimized = false;
        let secret = self.core.derive_secret_for(ci, &offer_key, &wave_id, &origin_nonce, &answer_nonce);
        let (engine, spool) = self.spawn_wave_engine(ci, &wave_id, secret, false);
        // The beam's video beside the audio, when the user saves it: our camera and the far party's (receive slot 0 = track 1).
        if let Some(peer) = self.core.active_wave.as_ref().map(|c| c.peer_handle_hash) {
            let id8: [u8; 8] = wave_id[..8].try_into().unwrap();
            self.core.arm_beam_video(&id8, &[(1, peer)]);
        }
        if let Some(wave) = self.core.active_wave.as_mut() {
            wave.answer_nonce = Some(answer_nonce);
            wave.secret = secret;
            wave.phase = WavePhase::Active;
            wave.phase_osc = vsf::eagle_time_oscillations();
            wave.engine = engine;

            // The beam receiver rides with the engine (docs/beams.md): nothing until a beam datagram arrives, then the peer's picture with no signalling.

            wave.beam_rx = wave.secret.map(|s| crate::wave::beam_session::start_receiver(&s, wave.we_are_origin));
            wave.spool = spool;
            wave.ring = None; // Ringing → Active keeps the ActiveWave, so the guard needs an explicit stop here
        }
        #[cfg(target_os = "android")]
        // wave_service_void logs its own failure.
        crate::platform::jni_android::wave_service_void("waveWentActive");
        crate::logf!("WAVE: answered (id {})", hex::encode(&wave_id[..4]));
        super::app_core::Core::stop_ring_alert_platform();
        self.core.mark_dirty();
    }

}

impl super::app_core::Core {
    /// Ring-stop edge, platform half: tear down the Android wave-class notification (it's ongoing — never auto-cancels). Desktop's chirp loop stops via the RingGuard on ActiveWave teardown.
    fn stop_ring_alert_platform() {
        #[cfg(target_os = "android")]
        crate::platform::jni_android::cancel_wave_notification();
    }
}

impl PhotonApp {

    /// Decline the ringing wave.
    pub(super) fn decline_wave(&mut self) {
        if self.core.group_wave.is_some() {
            self.decline_group_wave();
            return;
        }
        let Some(wave) = self.core.active_wave.as_ref() else {
            return;
        };
        if wave.phase != WavePhase::Ringing {
            return;
        }
        let (wave_id, peer, offer_osc) = (wave.wave_id, wave.peer_handle_hash, wave.offer_osc);
        if let Some(ci) = self.core.contact_index_by_handle_hash(&peer) {
            // chain_transmit logs why a signal could not go.
            self.core.send_wave_signal(ci, WaveSignal::Decline { wave_id }, vsf::eagle_time_oscillations());
        }
        self.end_wave(WaveOutcome::Declined, offer_osc);
    }

    /// REJECT (Nick 2026-09-09): dismiss the ring across the fleet WITHOUT telling the origin. No signal leaves the fleet; the origin's own patience ends their side (they mint the missed wave). The wave row's Rejected outcome rides the ordinary sibling push and stops every sibling's ring on merge; the wave id and offer stamp are remembered so a re-expressed offer never rings again.
    pub(super) fn reject_wave(&mut self) {
        // A group ring is declined silently anyway (nothing leaves the fleet): reject is decline there.
        if self.core.group_wave.is_some() {
            self.decline_group_wave();
            return;
        }
        let Some(wave) = self.core.active_wave.as_ref() else {
            return;
        };
        if wave.phase != WavePhase::Ringing {
            return;
        }
        let (wave_id, offer_osc) = (wave.wave_id, wave.offer_osc);
        self.core.rejected_waves.insert(wave_id);
        self.core.rejected_offers.insert(offer_osc);
        crate::logf!("WAVE: rejected {} silently (fleet-wide stop, no signal)", hex::encode(&wave_id[..4]));
        self.end_wave(WaveOutcome::Rejected, offer_osc);
    }

    /// A sibling's REJECT reached this device as a wave row (outcome Rejected, stamped offer_osc+1): stop our ring for that offer silently and remember it, whether our ring has started yet or not.
    pub(super) fn on_sibling_reject(&mut self, wave_ts: i64) {
        let offer_osc = wave_ts - 1;
        self.core.rejected_offers.insert(offer_osc);
        let ringing = self.core.active_wave.as_ref().filter(|c| c.phase == WavePhase::Ringing && c.offer_osc == offer_osc).map(|c| c.wave_id);
        if let Some(wave_id) = ringing {
            self.core.rejected_waves.insert(wave_id);
            crate::logf!("WAVE: sibling rejected {} — ring stops here", hex::encode(&wave_id[..4]));
            self.core.active_wave = None;
            super::app_core::Core::stop_ring_alert_platform();
            self.wave_minimized = false;
            self.core.mark_dirty();
        }
    }

    /// Hang up — covers the origin abandoning an unanswered ring (the human timeout) AND either side ending an active wave.
    pub(super) fn hangup_wave(&mut self) {
        if self.core.group_wave.is_some() {
            self.leave_group_wave();
            return;
        }
        let Some(wave) = self.core.active_wave.as_ref() else {
            return;
        };
        let (wave_id, peer, phase, offer_osc, we_are_origin) = (
            wave.wave_id,
            wave.peer_handle_hash,
            wave.phase,
            wave.offer_osc,
            wave.we_are_origin,
        );
        crate::logf!("WAVE: hangup_wave (phase {}, id {})", format!("{:?}", phase), hex::encode(&wave_id[..4]));
        if let Some(ci) = self.core.contact_index_by_handle_hash(&peer) {
            // chain_transmit logs why a signal could not go.
            self.core.send_wave_signal(ci, WaveSignal::Hangup { wave_id }, vsf::eagle_time_oscillations());
        }
        let outcome = match phase {
            WavePhase::Outgoing if we_are_origin => WaveOutcome::Missed,
            WavePhase::Active => WaveOutcome::Answered,
            // Hanging up a ringing wave IS declining it.
            WavePhase::Ringing => WaveOutcome::Declined,
            _ => WaveOutcome::Answered,
        };
        self.end_wave(outcome, offer_osc);
    }

}

impl super::app_core::Core {
    /// Launch-time wave recovery (record-by-default durability): finish any keep a crash/battery-death interrupted. Once per session, after the vault + session are up — orphaned spool files with surviving registers re-enter the NORMAL keep-transcode path and the wave appears in its conversation as if the hangup had completed.
    pub(super) fn recover_orphan_waves(&mut self) {
        // device_vault_if_open, never device_vault: this runs every tick, and the opening form blocks the UI behind the vault-open worker (the 2026-09-12 ANR).
        if self.orphan_waves_swept || !self.signed_in() || crate::storage::device_vault_if_open().is_none() {
            return;
        }
        self.orphan_waves_swept = true;
        let seed = self.messenger_root().unwrap_or([0u8; 32]);
        let mut claimed: Vec<[u8; 8]> = Vec::new();
        for (ticket, peer, offer_osc, id8) in crate::wave::spool::recover_orphans() {
            crate::logf!(
                "WAVE: recovering orphaned wave spool ({}) — the crash interrupted its keep; transcoding now",
                hex::encode(id8)
            );
            // The beam's video the same crash left, when it was being saved: it rides the same keep.
            let beam = crate::wave::spool::recover_beam(&id8);
            if beam.is_some() {
                claimed.push(id8);
            }
            self.spawn_keep_transcode(ticket, peer, offer_osc, seed, id8, None, beam);
        }
        // Every beam spool no recovered wave claimed goes, with its register.
        crate::wave::spool::beam_sweep_strays(&claimed);
    }

    /// The ring-lease heartbeat (Nick 2026-09-08). Origin: while Outgoing, re-express the offer every ~1s so every ringing answering device keeps its lease — the beat stops the instant we leave Outgoing (answered by anyone / hung up), which is the universal, loss-proof stop. Answerer: a Ringing wave with no offer beat for ~3s lapses SILENTLY (no row — the origin signs the missed-wave record, never the receiver). Instant stops (Hangup/Decline/sibling-answer) still fire on their edges; this is the backstop for when no edge is ever delivered (the desktop+mac forever-ring, 2026-09-08).
    pub(super) fn wave_ring_tick(&mut self) {
        const OSC: i64 = vsf::OSCILLATIONS_PER_SECOND as i64;
        let now = vsf::eagle_time_oscillations();
        let Some(wave) = self.active_wave.as_ref() else {
            return;
        };
        match wave.phase {
            WavePhase::Outgoing if wave.we_are_origin => {
                if now - wave.last_beat_osc < OSC {
                    return;
                }
                let (wave_id, nonce, offer_key, peer) =
                    (wave.wave_id, wave.origin_nonce, wave.offer_lane_key, wave.peer_handle_hash);
                let Some(offer_key) = offer_key else {
                    return; // no lane key captured yet — the first express already carries it once committed
                };
                let Some(ci) = self.contact_index_by_handle_hash(&peer) else {
                    return;
                };
                let device = self.device_keypair.as_ref().map(|kp| *kp.public.as_bytes());
                let sig = WaveSignal::Offer { wave_id, nonce, device };
                self.send_express_signal(ci, &sig, now, Some(offer_key));
                if let Some(c) = self.active_wave.as_mut() {
                    c.last_beat_osc = now;
                }
            }
            WavePhase::Ringing => {
                // The lease runs on the express cadence (3 s) only once an express beat has been seen; a ring that came by the lane alone keeps a 20 s lease, because an origin who vanishes also reaches us as a hangup row and a lane-only peer has no beats to miss.
                let lease_secs: i64 = if wave.express_beats > 0 { 3 } else { 20 };
                if now - wave.last_beat_osc >= lease_secs * OSC {
                    crate::logf!(
                        "WAVE: ring lease lapsed — no offer beat for {}s ({} express beat(s) seen), origin stopped (id {})",
                        lease_secs,
                        wave.express_beats,
                        hex::encode(&wave.wave_id[..4])
                    );
                    self.active_wave = None;
                    Self::stop_ring_alert_platform();
                    self.mark_dirty();
                }
            }
            _ => {}
        }
    }
}

impl PhotonApp {

    /// Media-liveness measurement (edges-not-timers: packet arrival IS the event stream; this is a measurement cadence on it, like the learner tick or PT's RTO — never UI timing). Receive drought past the reconnect line → panel shows reconnecting + anchors fire at the peer's freshest paths; past the drop line → honest teardown with a dropped summary, because a silently-dead Active wave the human must notice and kill is the worse experience. The engine's mute-transmits-zeros contract keeps a muted peer from ever reading as a drought.
    /// THE INTERFACE CHANGED UNDER US (Android's ConnectivityManager, 2026-09-11; on desktop the interface watcher's IPv4 move, 2026-11-26): everything we knew about our own addresses describes a network we have left. Forget the LAN address and the reflexive (the receive loop forgets its copy too), re-arm the reflect bootstrap, sweep presence now so the first pong from any outside peer relearns the public address — that edge pushes it to whoever cannot find us — and if a wave is live, push to its peer on the next tick.
    #[cfg(not(target_os = "ferros"))]
    pub(super) fn on_network_changed(&mut self) {
        crate::log("NET: interface changed — forgetting our LAN and public addresses, relearning from the next pong");
        self.core.alias_retry_edge("the network changed");
        // Nobody has answered on the new network yet, so the node count starts again from nothing.
        if let Some(store) = self.core.peer_store.as_ref() {
            store.lock().unwrap().forget_heard();
        }
        self.core.our_lan_ip = None;
        self.core.our_lan_ips.clear();
        self.core.our_reflexive = None;
        self.core.our_reflexive_other = None;
        self.core.self_record_published_for = None;
        crate::network::traverse::request_reflexive_reset();
        if let Some(checker) = self.core.status_checker.as_ref() {
            checker.set_reflect_needed(true);
        }
        if let Some(dev) = self.core.active_wave.as_ref().and_then(|c| c.peer_device) {
            self.core.wave_needs_addresses.set(Some(dev));
        }
        // Every device a group wave links us to hears where we went.
        let linked: Vec<[u8; 32]> = self.core.group_wave.as_ref().map(|w| w.links.iter().map(|l| l.device).collect()).unwrap_or_default();
        if !linked.is_empty() {
            self.core.push_address_record_to(linked);
        }
        // A new network: the fleet-history sweep runs again on it.
        self.core.last_fleet_sweep = None;
        // And the LAN beacon goes again, answering anew whoever is here.
        self.core.last_lan_beacon = None;
        self.core.lan_answered.clear();
        self.force_presence_sweep();
        // Our public address after the move comes from the sweep's pongs; fgtw.org is asked only once nobody answers (the tick, mesh_silent).
        self.core.reflexive_reseed_wanted = Some(self.core.our_reflexive);
        self.core.start_portmap();
    }

}

impl super::app_core::Core {
    /// Re-announce to FGTW off the UI thread: the ack carries what the server saw as our source — the only public address a carrier-NAT phone can learn before any peer reaches it, and the only one a home phone whose peers are all on its LAN ever learns (a LAN echo is never adopted as reflexive). Seeded by wave_drought_tick from the mailbox. Fired on the interface-change edge and on a LAN-address move.
    pub(super) fn reseed_reflexive_from_fgtw(&self) {
        let parts = (
            self.device_keypair.clone(),
            self.our_handle_proof(),
            self.session.as_ref().map(|s| s.identity_seed),
            self.handle_query.as_ref().map(|hq| hq.port()),
        );
        let missing = (parts.0.is_none(), parts.1.is_none(), parts.2.is_none(), parts.3.is_none());
        if let (Some(kp), Some(hp), Some(seed), Some(port)) = parts {
            crate::log("TRAVERSE: re-asking FGTW for our public address (interface change or LAN move)");
            let wake = self.event_proxy.clone();
            std::thread::Builder::new()
                .name("reflexive-reseed".into())
                .spawn(move || {
                    // RETRY LADDER (field 2026-09-14 18:51: the one-shot fired 88 ms after the interface flip — inside the handover window where cellular is not yet routable — failed "Couldn't reach FGTW" and the wave that followed had no public identity). 1/3/9 s between attempts spans any sane handover.
                    for (i, wait_ms) in [0u64, 1000, 3000, 9000].iter().enumerate() {
                        std::thread::sleep(std::time::Duration::from_millis(*wait_ms));
                        let r = crate::network::http::runtime().block_on(crate::network::fgtw::bootstrap::load_bootstrap_peers(&kp, hp, port, &seed));
                        match r.observed_addr {
                            Some(a) => {
                                crate::logf!("TRAVERSE: FGTW re-observed us at {} after the interface change (attempt {})", a, i + 1);
                                crate::network::traverse::post_reflexive_seed(a);
                                if let Some(w) = wake.as_ref() {
                                    wake_ui(w);
                                }
                                return;
                            }
                            None => crate::logf!("TRAVERSE: FGTW re-announce attempt {} gave no observation{}", i + 1, r.error.map_or(String::new(), |e| format!(" ({e})"))),
                        }
                    }
                })
                .ok();
        } else {
            // The silent bail that hid Jon's Mac from FGTW all day (2026-09-17: a LAN move at 18:17 set the edge and nothing followed) — name the missing piece so the next log convicts it.
            crate::logf!(
                "TRAVERSE: cannot re-ask FGTW — missing {}{}{}{}",
                if missing.0 { "device keypair " } else { "" },
                if missing.1 { "handle proof " } else { "" },
                if missing.2 { "session " } else { "" },
                if missing.3 { "socket port " } else { "" },
            );
        }
    }

    /// PORT MAPPING on the home router (Nick 2026-09-17: "Or I do port mapping on my desktop. And all the things."). One worker per network epoch asks the gateway (NAT-PMP, then PCP, then UPnP) to forward our UDP port; the granted public address lands in the reflexive seed like an FGTW observation, so the published record aims peers straight at a port that needs no punch. Restarted on every LAN move (the gateway changed) and at startup once the socket exists; the previous worker is told to stop and its mapping lapses at the old router. Cellular has no gateway to ask and returns in one line.
    pub(super) fn start_portmap(&mut self) {
        let Some(port) = self.handle_query.as_ref().map(|hq| hq.port()) else {
            return;
        };
        if let Some(prev) = self.portmap_stop.take() {
            prev.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        if std::thread::Builder::new()
            .name("portmap".into())
            .spawn(move || crate::network::traverse::portmap::run(port, flag))
            .is_ok()
        {
            self.portmap_stop = Some(stop);
        }
    }
}

impl PhotonApp {

    /// The armed beam's edge: the wave is live with its engine up and nothing is sending yet — start the camera. A state edge read on the wave tick, never a timer.
    pub(super) fn beam_armed_tick(&mut self) {
        if !self.beam_armed {
            return;
        }
        let live = self.core.active_wave.as_ref().map_or(false, |w| w.phase == WavePhase::Active && w.engine.is_some() && w.beam_tx.is_none() && w.beam_opening.is_none())
            || self.core.group_wave.as_ref().is_some_and(|w| !w.links.is_empty() && w.beam_tx.is_none() && w.beam_opening.is_none() && !(cfg!(target_os = "android") && crate::wave::beam_session::android_sending()));
        // A Mac waiting on the camera prompt: hold the arm until the user answers — asking first if nothing has (Beam back arms without the Beam button's ask), never re-asking every tick.
        if live && !crate::wave::beam_session::camera_ready() {
            crate::wave::beam_session::ask_camera_once();
            return;
        }
        if live {
            self.beam_armed = false;
            self.toggle_beam();
        } else if self.core.active_wave.is_none() && self.core.group_wave.is_none() {
            self.beam_armed = false;
            crate::wave::beam_session::preview_stop();
        }
    }

    pub(super) fn wave_drought_tick(&mut self) {
        // MEDIA FIRST (2026-11-01, Nick and Emma's jerky beam): a launch's replication asked for 214 files and the answers — 263 KB chunks at ~35 Mbit/s — held the receive loop 20-56 ms at a time while the wave's packets waited behind them. No file is asked for while a wave or beam is live; the asks resume on the tick after it ends.
        if self.core.active_wave.is_none() && self.core.group_wave.is_none() {
            self.replicate_sweep();
            self.core.attach_fetch_retry_tick();
        }
        self.core.pigeon_repair_tick();
        #[cfg(target_os = "android")]
        if crate::platform::jni_android::take_network_changed() {
            self.on_network_changed();
        }
        // Desktop: the interface watcher saw this machine's IPv4 addresses change (traverse::note_network_moved), the same edge.
        #[cfg(not(any(target_os = "android", target_os = "ferros")))]
        if crate::network::traverse::take_network_moved() {
            self.on_network_changed();
        }
        if let Some(a) = crate::network::traverse::take_reflexive_seed() {
            // The seed lands when we hold nothing, or only a LAN-scope echo (a home phone whose peers are all on its LAN).
            let held_public = self.core.our_reflexive.is_some_and(|h| !crate::network::traverse::is_lan_scope(&h));
            if !held_public && !crate::network::traverse::gather::is_bogus_addr(&a) && !crate::network::traverse::is_lan_scope(&a) {
                self.core.our_reflexive = Some(a);
                crate::logf!("TRAVERSE: reflexive address seeded from FGTW's re-observation = {} (a peer echo will refine it)", a);
                if let Some(dev) = self.core.active_wave.as_ref().and_then(|c| c.peer_device) {
                    self.core.wave_needs_addresses.set(Some(dev));
                }
            }
        }
        if let Some(dev) = self.core.wave_needs_addresses.take() {
            self.core.push_address_record_to(vec![dev]);
            self.force_presence_sweep();
        }
        if let Some(dev) = crate::wave::take_address_push() {
            self.core.push_address_record_to(vec![dev]);
        }
        self.group_drought_tick();
        const OSC: i64 = vsf::OSCILLATIONS_PER_SECOND as i64;
        // NO GIVE-UP (Nick 2026-10-15: "Reconnecting at 2s or longer, not 5 and I'd pull the 30s dropped. Should be able to wait forever if needed, could be an unattended beam that needs to stay live across network outages"): two seconds of silence starts the reconnect — anchors every 2 s, addresses re-pushed, the answer re-sent while the caller has never been heard — and a live wave or beam then waits through any outage until a person ends it.
        let (reconnect_after, anchor_every) = (2 * OSC, 2 * OSC);
        let Some(wave) = self.core.active_wave.as_ref() else {
            return;
        };
        if wave.phase != WavePhase::Active || wave.engine.is_none() {
            return;
        }
        let (wave_id, peer, _offer_osc, was_reconnecting, last_anchor, answered_by_us) = (
            wave.wave_id,
            wave.peer_handle_hash,
            wave.offer_osc,
            wave.reconnecting,
            wave.last_anchor_osc,
            (!wave.we_are_origin).then_some(wave.answer_nonce).flatten(),
        );
        use std::sync::atomic::Ordering::Relaxed;
        let start = crate::wave::MEDIA_START_OSC.load(Relaxed);
        if start == 0 {
            return;
        }
        let last_rx = crate::wave::LAST_MEDIA_RX_OSC.load(Relaxed).max(start);
        let now = vsf::eagle_time_oscillations();
        let drought = now - last_rx;
        if drought >= reconnect_after {
            if !was_reconnecting {
                crate::logf!(
                    "WAVE: receive drought {}s — reconnecting, anchors firing (id {})",
                    drought / OSC,
                    hex::encode(&wave_id[..4])
                );
                if let Some(c) = self.core.active_wave.as_mut() {
                    c.reconnecting = true;
                }
                // A DROUGHT IS AN ADDRESS EVENT (field 2026-09-11 22:46, wifi off mid-wave): the wave-time exchange fired only at engine start, so a network change mid-wave sent anchors at a dead address for 30 s and never told the peer where we went. The next tick pushes our record to the peer device and sweeps presence with backoff reset, exactly as a wave that starts without a route does.
                if let Some(dev) = self.core.active_wave.as_ref().and_then(|c| c.peer_device) {
                    self.core.wave_needs_addresses.set(Some(dev));
                }
                self.core.mark_dirty();
            }
            if now - last_anchor >= anchor_every {
                if let Some(ci) = self.core.contact_index_by_handle_hash(&peer) {
                    // MEDIA FOLLOWS THE SEARCH (2026-09-11): the engine's TX is pinned to the address the wave opened on; after a network change that address is a black hole and nothing re-points it, because re-pointing waits on media we can no longer receive. Each anchor round moves TX to the next candidate, so within a few rounds we are sending at the peer's live address — which is also what opens our NAT for its return path.
                    // THE WAVE PEER’S DEVICE ONLY: a wave is with one device, and the first version of this probe walked the contact's whole roster — Emma's recovery aimed at Nick's DESKTOP while the wave was with his phone (field 2026-09-11).
                    let peer_dev = self.core.active_wave.as_ref().and_then(|c| c.peer_device);
                    let cands: Vec<std::net::SocketAddr> = match (self.core.contacts.get(ci), peer_dev) {
                        (Some(c), Some(dev)) => crate::network::traverse::gather::gather_device_candidates(c, &dev).sorted().into_iter().map(|x| x.addr).collect(),
                        _ => Vec::new(),
                    };
                    // The freshly PUSHED address joins the walk (the peer told us where it went; a candidate list rebuilt from the phonebook may not carry it yet).
                    let mut cands = cands;
                    // The proven path leads the walk: where the peer's own signal came from (field 2026-11-30, the walk aimed at a hairpin first for two seconds of every cycle).
                    if let Some(proven) = self.core.active_wave.as_ref().and_then(|c| c.express_addr) {
                        cands.retain(|a| *a != proven);
                        cands.insert(0, proven);
                    }
                    if let Some(live) = crate::wave::wave_tx_addr().filter(|a| *a != crate::network::status::RELAY_ADDR) {
                        if !cands.contains(&live) {
                            cands.push(live);
                        }
                    }
                    // A WORKING PATH IS NEVER ABANDONED (field 2026-09-12 22:28, two phones on one LAN): media had flowed both ways over the LAN, a drought hit one side, this probe re-aimed it at the peer's global IPv6, the anchor carried that address across, the other engine followed it — and both left a live path for a dead one. A drought after media has flowed means the PEER stopped, not that we are aimed wrong: keep transmitting where it worked and let the anchors carry the search. The walk runs only while no authenticated media has ever arrived on this wave.
                    let media_has_flowed = crate::wave::LAST_MEDIA_RX_OSC.load(std::sync::atomic::Ordering::Relaxed) > 0;
                    if media_has_flowed {
                        cands.clear();
                    }
                    if !cands.is_empty() {
                        let n = self.core.active_wave.as_ref().map_or(0, |c| c.reconnect_probe) as usize;
                        let addr = cands[n % cands.len()];
                        crate::wave::set_peer_redirect(addr);
                        crate::logf!("WAVE: reconnect probe {} of {} — media aimed at {}", n % cands.len() + 1, cands.len(), addr);
                        if let Some(c) = self.core.active_wave.as_mut() {
                            c.reconnect_probe = c.reconnect_probe.wrapping_add(1);
                        }
                    }
                    self.core.send_express_signal(ci, &WaveSignal::Anchor { wave_id }, now, None);
                    // THE ANSWER RIDES AGAIN (field 2026-10-14, Emma/Nick: the one answer was lost, the caller sat in Outgoing for twenty seconds RECEIVING these very anchors, and the wave died): we answered and have never heard the caller, so the answer may never have landed — re-send it, the same nonce (the secret both sides derive), with every anchor round until media flows. A caller already live ignores it.
                    if let Some(nonce) = answered_by_us.filter(|_| !media_has_flowed) {
                        let device = self.core.device_keypair.as_ref().map(|kp| *kp.public.as_bytes());
                        crate::logf!("WAVE: never heard the caller — the answer goes again with the anchor (id {})", hex::encode(&wave_id[..4]));
                        self.core.send_express_signal(ci, &WaveSignal::Answer { wave_id, nonce, device }, now, None);
                    }
                }
                if let Some(c) = self.core.active_wave.as_mut() {
                    c.last_anchor_osc = now;
                }
            }
        } else if was_reconnecting {
            crate::log("WAVE: media resumed — reconnected");
            if let Some(c) = self.core.active_wave.as_mut() {
                c.reconnecting = false;
                c.reconnect_probe = 0;
            }
            self.core.mark_dirty();
        }
    }

    /// One inbound signal — from the friend's lane directly (`rx_lane_key` present, this device decrypted it) or from a sibling's row push (merge; stop-edges only).
    pub(super) fn on_wave_signal(
        &mut self,
        ci: usize,
        sig: WaveSignal,
        rx_lane_key: Option<[u8; 32]>,
        row_ts: i64,
        from_merge: bool,
        row_is_outgoing: bool,
    ) {
        let peer = match self.core.contacts.get(ci) {
            Some(c) if !c.is_sibling => c.handle_hash,
            _ => return,
        };
        // Presence-chip tombstone: any terminal signal for the chip’s wave clears it, whichever direction it rode in (my sibling hung up, the friend hung up, decline, busy) — the summary/terminal rows replicate everywhere, so every device converges. Taken is deliberately NOT terminal (the wave continues on the winner).
        if matches!(sig, WaveSignal::Hangup { .. } | WaveSignal::Decline { .. } | WaveSignal::Busy { .. }) {
            if let Some((chip_id, _, _)) = self.core.fleet_wave_elsewhere {
                if chip_id == *sig.wave_id() {
                    self.core.fleet_wave_elsewhere = None;
                    self.core.mark_dirty();
                }
            }
        }
        match sig {
            // A rejected wave never rings again: not on a re-expressed offer, not on a late-arriving one after a sibling's reject.
            WaveSignal::Offer { wave_id, .. } if !row_is_outgoing && self.core.ended_waves.contains(&wave_id) => {
                crate::logf!("WAVE: late offer for an ended wave ignored (id {})", hex::encode(&wave_id[..4]));
            }
            WaveSignal::Offer { wave_id, .. } if !row_is_outgoing && (self.core.rejected_waves.contains(&wave_id) || self.core.rejected_offers.contains(&row_ts)) => {}
            WaveSignal::Offer { wave_id, nonce, device } if !row_is_outgoing => {
                match &self.core.active_wave {
                    Some(c) if c.wave_id == wave_id => {
                        // A repeated offer for the LIVE ringing wave is the origin's heartbeat — renew the ring lease (wave_ring_tick lapses it after 3 missed beats).
                        if c.phase == WavePhase::Ringing {
                            if let Some(wave) = self.core.active_wave.as_mut() {
                                wave.last_beat_osc = vsf::eagle_time_oscillations();
                            }
                        }
                    }
                    // GLARE (field 2026-09-02, Emma+Nick dialing each other in the same second → mutual auto-BUSY, no ring, no notification, two "missed wave" rows and no wave): an offer from the peer we are currently WAVING means both humans pressed the button — both consent, so CONNECT, never refuse. Deterministic fold from symmetric information: the smaller wave_id is THE wave; the larger-id side quietly drops its own outgoing (no hangup spray, no missed-wave row — the peer is ignoring that offer by the same rule) and answers the winner. Both sides compute the same rule on the same two ids, so exactly one wave survives.
                    Some(c)
                        if c.peer_handle_hash == peer
                            && matches!(c.phase, WavePhase::Outgoing)
                            && !from_merge =>
                    {
                        if wave_id < c.wave_id {
                            // Their wave wins: fold ours into answering theirs.
                            let Some(offer_key) = rx_lane_key else {
                                return;
                            };
                            crate::logf!(
                                "WAVE: glare with {} — folding our outgoing {} into answering their {}",
                                crate::fp(&peer),
                                hex::encode(&c.wave_id[..4]),
                                hex::encode(&wave_id[..4])
                            );
                            let peer_device = device
                                .filter(|d| self.core.contacts.get(ci).is_some_and(|c| c.knows_device(d)));
                            self.freshen_clock_for_wave();
                            self.core.active_wave = Some(ActiveWave {
                                wave_id,
                                peer_handle_hash: peer,
                                we_are_origin: false,
                                phase: WavePhase::Ringing,
                                phase_osc: vsf::eagle_time_oscillations(),
                                final_osc: None,
                                offer_osc: row_ts,
                                origin_nonce: nonce,
                                answer_nonce: None,
                                offer_lane_key: Some(offer_key),
                                secret: None,
                                engine: None,
                                spool: None,
                                ring: None,
                                ringback: None, // glare fold: we become the ANSWERER, so the ring plays — and dropping the old ActiveWave already stopped our ringback
                                express_addr: None,
                                peer_device,
                                reconnecting: false,
                                last_anchor_osc: 0,
                                last_beat_osc: vsf::eagle_time_oscillations(),
                            express_key: None,
            express_beats: 0,
            reconnect_probe: 0,
                                beam_rx: None,
                                beam_tx: None,
                                beam_opening: None,
                                beam: false,
                            });
                            // Both users already pressed Wave — consent is mutual, connect NOW (a fold that merely rings would ask one of them to press the button twice). If the answer guard refuses (uncalibrated route), the wave stays Ringing and the panel says why — still strictly better than BUSY.
                            self.answer_wave();
                            self.core.mark_dirty();
                        } else {
                            // Ours wins: ignore their offer — their side folds by the same rule and Answers ours.
                            crate::logf!(
                                "WAVE: glare with {} — our {} wins, expecting their answer to it",
                                crate::fp(&peer),
                                hex::encode(&c.wave_id[..4])
                            );
                        }
                    }
                    Some(_) => {
                        // Busy: only the direct receiver replies (merge is history, and every sibling replying would triplicate it).
                        if !from_merge {
                            // chain_transmit logs why a signal could not go.
                            self.core.send_wave_signal(ci, WaveSignal::Busy { wave_id }, vsf::eagle_time_oscillations());
                        }
                    }
                    // In a GROUP wave: busy, exactly as in a pair's.
                    None if self.core.group_wave.is_some() => {
                        if !from_merge {
                            // chain_transmit logs why a signal could not go.
                            self.core.send_wave_signal(ci, WaveSignal::Busy { wave_id }, vsf::eagle_time_oscillations());
                        }
                    }
                    None => {
                        // RING — direct decrypt only (see module doc). The offer's lane key is the basket egg this device will need if IT answers.
                        let Some(offer_key) = rx_lane_key else {
                            return;
                        };
                        if from_merge {
                            return;
                        }
                        // STALE-OFFER GATE (re-serve era, 2026-08-20): the durable-store re-serve can deliver an offer row the live retransmit ladder never landed — hours after the origin gave up. An offer that OLD is history, not a doorbell (the same physics the merge-path rule above encodes; a live origin's retransmits arrive within seconds). Not a ring TIMER — ringing still stops only on edges; this is an age check on STARTING one, made on the row's own stamp.
                        // WHY/PROOF: `row_ts` is the offer row's stamp — the origin's clock, off the wire; an absurd stamp must read as ancient (stale, no ring), not wrap to a negative age.
                        let age = vsf::eagle_time_oscillations().saturating_sub(row_ts);
                        if age > 60 * vsf::OSCILLATIONS_PER_SECOND as i64 {
                            crate::logf!(
                                "WAVE: offer {} arrived {}s stale (re-served history) — recorded, not ringing",
                                hex::encode(&wave_id[..4]),
                                age / vsf::OSCILLATIONS_PER_SECOND as i64
                            );
                            return;
                        }
                        // The offer's claimed origin device, honoured only if the friend's fold vouches for it (routing info, not authentication).
                        let peer_device = device
                            .filter(|d| self.core.contacts.get(ci).is_some_and(|c| c.knows_device(d)));
                        self.freshen_clock_for_wave();
                        self.core.active_wave = Some(ActiveWave {
                            wave_id,
                            peer_handle_hash: peer,
                            we_are_origin: false,
                            phase: WavePhase::Ringing,
                            phase_osc: vsf::eagle_time_oscillations(),
                            final_osc: None,
                            offer_osc: row_ts,
                            origin_nonce: nonce,
                            answer_nonce: None,
                            offer_lane_key: Some(offer_key),
                            secret: None,
                            engine: None,
                            spool: None,
                            ring: None,
                            ringback: None, // inbound: we're the one being waved, the RING plays not the ringback
                            express_addr: None,
                            peer_device,
                            reconnecting: false,
                            last_anchor_osc: 0,
                            last_beat_osc: vsf::eagle_time_oscillations(),
                            express_key: None,
            express_beats: 0,
            reconnect_probe: 0,
                            beam_rx: None,
                            beam_tx: None,
                            beam_opening: None,
                            beam: false,
                        });
                        self.core.ring_alert(ci);
                        // The keyboard has no business over a ring (Nick 2026-09-14): drop focus, which also posts the one-shot IME hide the Android shell polls.
                        self.change_focus(None);
                        crate::logf!(
                            "WAVE: RING from {} (id {})",
                            crate::fp(&peer),
                            hex::encode(&wave_id[..4])
                        );
                        self.core.mark_dirty();
                    }
                }
            }
            WaveSignal::Offer { wave_id, device, .. } => {
                // OUR fleet's outgoing offer, seen on a device that didn't dial it: a sibling is waving someone — light the presence chip ("wave on <device>"). The dialer itself skips (its own wave UI is the display); the chip clears on the terminal rows above.
                if !self.core.dialed_wave_ids.contains(&wave_id)
                    && self.core.active_wave.as_ref().is_none_or(|c| c.wave_id != wave_id)
                {
                    self.core.fleet_wave_elsewhere = Some((wave_id, device, peer));
                    self.core.mark_dirty();
                }
            }
            WaveSignal::Answer { wave_id, nonce, device } => {
                // The claimed answering device, fold-gated BEFORE any active_wave borrow (routing + chip info, not authentication).
                let peer_dev = device.filter(|d| self.core.contacts.get(ci).is_some_and(|c| c.knows_device(d)));
                let Some(wave) = self.core.active_wave.as_mut() else {
                    // A sibling with no ring in progress (came online mid-wave, or its ring row hasn't landed): the fleet's outgoing answer row still lights the chip.
                    if row_is_outgoing {
                        self.core.remember_ended_wave(wave_id);
                        self.core.fleet_wave_elsewhere = Some((wave_id, device, peer));
                        self.core.mark_dirty();
                        return;
                    }
                    // An answer with no active wave. Loud-kill ONLY if THIS device dialed that wave this session (the origin dismissed/lost it and the answer strayed in late — without the hangup the friend sits Active on a dead wave). Any other device is a fleet SIBLING hearing the friend's answer fan-out, and it must stay SILENT: the express key is per-friendship so its hangup authenticates as the whole identity, and on 2026-09-08 the non-waving sibling's "kill it loudly" tore down Brittany's engine 107ms after answer — 17s of nobody hearing anybody. Siblings observe, never destroy (fleetwide wave presence — join/switch mid-wave — rides on exactly that). Trade accepted: an origin that CRASHED (RAM set gone) no longer kills its own stray answer; the friend hangs up a one-way wave by hand, which beats every multi-device wave dying at answer.
                    if !from_merge && !row_is_outgoing {
                        if self.core.dialed_wave_ids.contains(&wave_id) {
                            // chain_transmit logs why a signal could not go.
                            self.core.send_wave_signal(ci, WaveSignal::Hangup { wave_id }, vsf::eagle_time_oscillations());
                        } else {
                            crate::logf!(
                                "WAVE: answer for a wave this device didn't place (id {}) — ignored (sibling's copy)",
                                hex::encode(&wave_id[..4])
                            );
                        }
                    }
                    return;
                };
                if wave.wave_id != wave_id {
                    return;
                }
                if row_is_outgoing {
                    // OUR FLEET answered somewhere. If that somewhere isn't here, stop this device's ring and light the chip — the wave lives on the answering device.
                    if wave.phase == WavePhase::Ringing && wave.answer_nonce != Some(nonce) {
                        crate::log("WAVE: a sibling answered — ring stops here");
                        // ANSWERED ELSEWHERE IS OVER HERE (Emma's Arch desktop 2026-10-31: her phone's Beam back stopped its ring, then the offer's chain row landed a second later — after the express copy — found no wave and rang again until the 20 s lease lapsed): the id joins the ended set, so no later copy of this offer rings.
                        self.core.remember_ended_wave(wave_id);
                        self.core.active_wave = None;
                        self.core.fleet_wave_elsewhere = Some((wave_id, device, peer));
                        super::app_core::Core::stop_ring_alert_platform();
                        self.core.mark_dirty();
                    }
                    return;
                }
                // The FRIEND answered our offer.
                match wave.phase {
                    WavePhase::Outgoing => {
                        let offer_key = wave.offer_lane_key;
                        let origin_nonce = wave.origin_nonce;
                        wave.answer_nonce = Some(nonce);
                        // Media routing pins to the ANSWERING device from here on (its endpoints outrank the pre-answer guesses).
                        if peer_dev.is_some() {
                            wave.peer_device = peer_dev;
                        }
                        wave.phase = WavePhase::Active;
                        wave.phase_osc = vsf::eagle_time_oscillations();
                        // Answered: the ringback stops HERE, before the engine spawns — it must not still be queueing cadence frames into the live wave. Its probe (measured on this route, seconds ago) survives in the module and seeds the engine below.
                        wave.ringback = None;
                        let Some(offer_key) = offer_key else {
                            crate::log("WAVE: answer arrived before our offer commit capture — hanging up (basket incomplete)");
                            self.hangup_wave();
                            return;
                        };
                        let secret = self.core.derive_secret_for(
                            ci,
                            &offer_key,
                            &wave_id,
                            &origin_nonce,
                            &nonce,
                        );
                        let (engine, spool) = self.spawn_wave_engine(ci, &wave_id, secret, true);
                        // The beam's video beside the audio, when the user saves it: our camera and the far party's (receive slot 0 = track 1).
                        if let Some(peer) = self.core.active_wave.as_ref().map(|c| c.peer_handle_hash) {
                            let id8: [u8; 8] = wave_id[..8].try_into().unwrap();
                            self.core.arm_beam_video(&id8, &[(1, peer)]);
                        }
                        if let Some(wave) = self.core.active_wave.as_mut() {
                            wave.secret = secret;
                            wave.engine = engine;

                            // The beam receiver rides with the engine (docs/beams.md): nothing until a beam datagram arrives, then the peer's picture with no signalling.

                            wave.beam_rx = wave.secret.map(|s| crate::wave::beam_session::start_receiver(&s, wave.we_are_origin));
                            wave.spool = spool;
                        }
                        #[cfg(target_os = "android")]
                        // wave_service_void logs its own failure.
                        crate::platform::jni_android::wave_service_void("waveWentActive");
                        crate::logf!("WAVE: answered by {} — active", crate::fp(&peer));
                        self.core.mark_dirty();
                    }
                    WavePhase::Active => {
                        // A second device answered late — first won.
                        if wave.answer_nonce != Some(nonce) && !from_merge {
                            // chain_transmit logs why a signal could not go.
                            self.core.send_wave_signal(ci, WaveSignal::Taken { wave_id }, vsf::eagle_time_oscillations());
                        }
                    }
                    // Ringing/Ended: an answer arriving after we've already left the live window is stale — ignore it.
                    WavePhase::Ringing => {}
                }
            }
            WaveSignal::Decline { wave_id } | WaveSignal::Busy { wave_id } => {
                let Some(wave) = self.core.active_wave.as_ref() else {
                    return;
                };
                if wave.wave_id != wave_id || row_is_outgoing && !from_merge {
                    return;
                }
                if row_is_outgoing {
                    // Our sibling declined for the fleet — ring stops silently here.
                    if wave.phase == WavePhase::Ringing {
                        self.core.active_wave = None;
                        super::app_core::Core::stop_ring_alert_platform();
                        self.core.mark_dirty();
                    }
                    return;
                }
                if wave.we_are_origin {
                    let offer_osc = wave.offer_osc;
                    let outcome = if matches!(sig, WaveSignal::Busy { .. }) {
                        WaveOutcome::Busy
                    } else {
                        WaveOutcome::Declined
                    };
                    self.end_wave(outcome, offer_osc);
                }
            }
            WaveSignal::Hangup { wave_id } => {
                let Some(wave) = self.core.active_wave.as_ref() else {
                    return;
                };
                if wave.wave_id != wave_id {
                    return;
                }
                let (phase, offer_osc, we_are_origin) =
                    (wave.phase, wave.offer_osc, wave.we_are_origin);
                match phase {
                    WavePhase::Ringing => {
                        // The origin gave up before we answered — the missed wave, on every device that was ringing (same stamp, merge-folds to one; a sibling that answered outranks it by outcome).
                        self.end_wave(WaveOutcome::Missed, offer_osc);
                    }
                    WavePhase::Active => {
                        self.end_wave(WaveOutcome::Answered, offer_osc);
                    }
                    WavePhase::Outgoing if !we_are_origin => {}
                    WavePhase::Outgoing => {
                        // Friend-side auto-hangup (e.g. answer hit their dead wave) — treat as declined-ish end.
                        self.end_wave(WaveOutcome::Declined, offer_osc);
                    }
                }
            }
            WaveSignal::Taken { wave_id } => {
                let Some(wave) = self.core.active_wave.as_ref() else {
                    return;
                };
                if wave.wave_id == wave_id && wave.phase == WavePhase::Active && !wave.we_are_origin
                {
                    crate::log("WAVE: another of our devices won the answer race");
                    if let Some(wave) = &self.core.active_wave {
                        if let Some(e) = &wave.engine {
                            e.stop();
                        }
                    }
                    crate::platform::audio::stop();
                    self.core.active_wave = None;
                    // The wave continues on the winning sibling — chip it (device unknown from Taken; the answer row's merge fills the name when it lands).
                    self.core.fleet_wave_elsewhere = Some((wave_id, None, peer));
                    self.core.mark_dirty();
                }
            }
            // Anchor is transport plumbing: the re-point happens in drain_express_signals where the frame's SOURCE address is in hand; the row path never carries one.
            WaveSignal::Anchor { .. } => {}
        }
    }

}

impl super::app_core::Core {
    /// Send one signal on the lane (hidden wire content, probe-pattern) AND store it as a hidden OUTGOING row pushed to our siblings — the fleet's ring/stop fan-out (a sibling seeing our Answer row stops its own ring).
    /// `ts` is the row's stamp, passed in rather than read here: the OFFER must be stamped with the origin's `offer_osc` — every device that lives the wave mints its wave row at offer_osc+1, and the fold-by-shared-stamp dedup only works when the dialing device's local offer_osc IS the row's stamp. A second clock read here gave the dialer a private stamp and every wave showed twice on a multi-device fleet.
    fn send_wave_signal(&mut self, ci: usize, sig: WaveSignal, ts: i64) -> bool {
        let ctl = crate::types::RowControl::Wave(sig);
        let sent = self.send_control(ci, ctl.clone(), ts);
        if sent {
            let mut row = ChatMessage::control(ctl, true, ts);
            row.notified = true;
            if let Some(conv) = self.conv_mut_of(ci) {
                conv.insert_message_sorted(row.clone());
            }
            self.persist_messages_async(ci);
            self.push_rows_to_siblings(ci, std::slice::from_ref(&row), None);
            // EXPRESS copy for everything except the offer — the offer must wait for its lane-key capture at the send commit (messaging.rs), because the express payload carries the doomed egg.
            if !matches!(sig, WaveSignal::Offer { .. }) {
                self.send_express_signal(ci, &sig, ts, None);
            }
        }
        sent
    }

    /// Fire the EXPRESS out-of-band copy of a signal (signal.rs) at the peer's freshest direct paths: the address their last express signal arrived from (the answer rides back the offer's path), then the contact's punch-validated path. Fire-and-forget — the ordered lane row remains the canonical, retransmitted copy; this one just beats it past any chain gap. `lane_key` rides on offers only (the answering side's basket egg).
    pub(super) fn send_express_signal(
        &self,
        ci: usize,
        sig: &WaveSignal,
        ts: i64,
        lane_key: Option<[u8; 32]>,
    ) {
        let Some(contact) = self.contacts.get(ci) else {
            return;
        };
        let Some(fid) = contact.friendship_id else {
            return;
        };
        let Some((_, chains)) = self.friendship_chains.iter().find(|(id, _)| *id == fid) else {
            return;
        };
        let (Some(lane_root), Some(history_key)) = (chains.lane_root(), chains.history_key())
        else {
            return;
        };
        // ERA KEYS (2026-09-10): an OFFER seals under our current era AND our retired one (a peer that has not followed our re-key opens the retired copy); every other signal seals FIRST under the key that opened this wave's first express frame from the peer, then under our current era if that differs. One era of skew either way and the wave still connects.
        let current = crate::wave::signal::express_key(lane_root, history_key);
        let mut keys: Vec<[u8; 32]> = Vec::with_capacity(2);
        if matches!(sig, WaveSignal::Offer { .. }) {
            keys.push(current);
            if let Some(r) = chains.retired_era() {
                if let Some(hk) = r.history_key.as_ref() {
                    keys.push(crate::wave::signal::express_key(&r.lane_root, hk));
                }
            }
        } else {
            if let Some(wave) = self.active_wave.as_ref() {
                if wave.wave_id == *sig.wave_id() {
                    if let Some(k) = wave.express_key {
                        keys.push(k);
                    }
                }
            }
            if !keys.contains(&current) {
                keys.push(current);
            }
            // …and the RETIRED era while it is still readable (field 2026-10-14, Emma/Nick on v118: Emma's phone had just re-keyed with Nick's desktop and answered under the new era only; Nick's MacBook adopted that era by chain sync 17 ms AFTER the answer arrived, so the answer was dropped as "an era we do not hold" and the wave never connected). A peer one ceremony behind opens it under the era it still holds — offers have always carried both.
            if let Some(r) = chains.retired_era() {
                if let Some(hk) = r.history_key.as_ref() {
                    let k = crate::wave::signal::express_key(&r.lane_root, hk);
                    if !keys.contains(&k) {
                        keys.push(k);
                    }
                }
            }
        }
        // A beam wave's offers say so (docs/beams.md).
        let beam_offer = matches!(sig, WaveSignal::Offer { .. }) && self.active_wave.as_ref().is_some_and(|w| w.wave_id == *sig.wave_id() && w.beam);
        let frames: Vec<Vec<u8>> = keys
            .iter()
            .filter_map(|k| crate::wave::signal::seal_express_beam(k, ts, lane_key.as_ref(), sig, beam_offer))
            .collect();
        if frames.is_empty() {
            return;
        }
        // An OFFER fans wide by design; an ANCHOR fans wide because the path it would otherwise trust is the one in doubt.
        let wide = matches!(sig, WaveSignal::Offer { .. } | WaveSignal::Anchor { .. });
        // RING WANTS BREADTH, REPLIES WANT PRECISION (fleet lifecycle, 2026-09-08). An OFFER is the ding — it fans to every known endpoint of every fold-trusted device, so all the answering side's devices ring at express speed instead of waiting on replication. Every other signal is a reply about one specific wave: it targets the ONE peer device driving it — the wave's freshest express source plus that device's own endpoint addresses (multiple addresses of one device is a race, not a misfire; multiple DEVICES was the 2026-09-08 sibling-hangup bug). validated_path is only the no-better-knowledge fallback: it's per-CONTACT (whichever device punch-validated last), not per-wave.
        let mut targets: Vec<std::net::SocketAddr> = Vec::new();
        // THE PATH THE WAVE IS ON (field 2026-09-11 23:02, the ring green the whole time): media ran on a direct IPv6 path while the hangup and the ring-back went to the CONTACT's validated path — the peer's desktop on our LAN — and never reached the phone in the wave. While a wave is live, every signal also goes to the engine's live transmit address, the one path that is proven to work right now.
        if let Some(live) = crate::wave::wave_tx_addr().filter(|a| *a != crate::network::status::RELAY_ADDR) {
            if !live.ip().to_canonical().is_loopback() && !live.ip().is_unspecified() {
                targets.push(live);
            }
        }
        // Never a loopback or unspecified target: a frame sent to ourselves opens under our own friendship key and reads as the peer's (2026-09-10 anchor storm).
        let push = |t: &mut Vec<std::net::SocketAddr>, a: std::net::SocketAddr| {
            if !t.contains(&a) && !a.ip().to_canonical().is_loopback() && !a.ip().is_unspecified() {
                t.push(a);
            }
        };
        if wide {
            // Every candidate the phonebook knows, not just the address this wave came in on — the one that still works is exactly the one the stale pin is hiding. An OFFER fans across the contact's devices by design (every device rings); an ANCHOR belongs to one device's wave, so it stays on that device's addresses.
            match (matches!(sig, WaveSignal::Anchor { .. }), self.active_wave.as_ref().and_then(|c| c.peer_device)) {
                (true, Some(dev)) => {
                    for c in crate::network::traverse::gather::gather_device_candidates(contact, &dev).sorted() {
                        push(&mut targets, c.addr);
                    }
                }
                _ => {
                    for c in crate::network::traverse::gather::gather_peer_candidates(contact).sorted() {
                        push(&mut targets, c.addr);
                    }
                }
            }
            for ep in &contact.device_endpoints {
                if !contact.knows_device(&ep.pubkey) {
                    continue;
                }
                for a in crate::network::traverse::gather::device_addrs(ep) {
                    push(&mut targets, a);
                }
            }
            if let Some((a, _)) = contact.validated_path {
                push(&mut targets, a);
            }
        } else {
            if let Some(wave) = self.active_wave.as_ref() {
                if wave.peer_handle_hash == contact.handle_hash && wave.wave_id == *sig.wave_id() {
                    if let Some(a) = wave.express_addr {
                        push(&mut targets, a);
                    }
                    if let Some(dev) = wave.peer_device {
                        if let Some(ep) = contact.device_endpoints.iter().find(|e| e.pubkey == dev) {
                            for a in crate::network::traverse::gather::device_addrs(ep) {
                                push(&mut targets, a);
                            }
                        }
                    }
                }
            }
            if targets.is_empty() {
                if let Some((a, _)) = contact.validated_path {
                    push(&mut targets, a);
                }
            }
        }
        // AN ANCHOR NEVER TRUSTS THE VALIDATED PATH (field 2026-09-11, Nick/Emma: a deliberate LAN→WAN switch mid-wave — the validated path stayed Some but was dead, so every anchor went to two stale addresses with no relay copy, and the wave dropped at the 30 s deadline with both sides still reachable over the relay). An anchor is fired precisely when the direct path is in doubt, so it goes to every candidate endpoint AND over the relay, always.
        // RELAY-CARRIED EXPRESS (field 2026-09-11, Brittany/Nick: three rings failed in a row — no direct UDP path between the phones, so every express beat and answer vanished, the lane offer sat behind an undelivered text row, and the one ring that did land died at 3 s for want of beats). When the contact has no validated DIRECT path, every express frame also goes to each of their devices thru the relay pipe; an injected pipe frame lands in the same express drain as a datagram would.
        // The relay copy rides with every frame that MUST land whatever the path (an offer rings, an anchor heals, a hangup ends): a contact-level validated path proves nothing about the device in the wave (2026-09-11 23:02: Emma's path to Nick was his desktop, her ring-back and hangup went there, his phone on cellular heard neither).
        // …and an ANSWER connects (field 2026-09-14 01:07, Brittany/Nick wave b65d6dd7: her answer went to two direct paths and never opened on Nick's side; he re-fired the offer for twenty seconds and she hung up on a wave she had already answered — one side connected, the other never knew). The relay copy is the difference between "answered" and "connected".
        let must_land = matches!(sig, WaveSignal::Offer { .. } | WaveSignal::Answer { .. } | WaveSignal::Anchor { .. } | WaveSignal::Hangup { .. });
        let direct_ok = !must_land && contact.validated_path.is_some_and(|(a, _)| a != crate::network::status::RELAY_ADDR);
        let relay_devs: Vec<[u8; 32]> = if direct_ok { Vec::new() } else { contact.relay_device_list() };
        if targets.is_empty() && relay_devs.is_empty() {
            crate::logf!("WAVE: express {} skipped — no direct path and no relay device known (lane only)", sig.kind());
            return;
        }
        'targets: for a in &targets {
            for frame in &frames {
                if !crate::wave::send_media(frame.clone(), *a) {
                    crate::log("WAVE: express frames not sent — the network runtime is gone");
                    break 'targets;
                }
            }
        }
        if let Some(kp) = self.device_keypair.clone().filter(|_| !relay_devs.is_empty()) {
            let kind = sig.kind();
            // A device the relay called offline is parked until it is heard again (crate::wave::express_park): the ring's beat does not post to it, the relay does not refuse it, twice a second.
            for dev in relay_devs.iter().copied().filter(|d| !crate::wave::express_parked(d)) {
                for frame in frames.iter().cloned() {
                    let kp = kp.clone();
                    crate::network::http::runtime().spawn(async move {
                        if let Err(e) = crate::network::fgtw::relay::send_via_relay_always(&kp, &dev, &frame).await {
                            if e.contains("recipient offline") {
                                if crate::wave::express_park(dev) {
                                    crate::logf!("WAVE: express {} via relay to {} refused (offline) — parked until it is heard again", kind, crate::fp(&dev));
                                }
                            } else {
                                crate::logf!("WAVE: express {} via relay to {} failed: {}", kind, crate::fp(&dev), e);
                            }
                        }
                    });
                }
            }
        }
        crate::logf!(
            "WAVE: express {} fired → {} path(s) [{}] + {} relay device(s) × {} era key(s) (id {})",
            sig.kind(),
            targets.len(),
            targets.iter().map(|a| a.to_string()).collect::<Vec<_>>().join(" "),
            relay_devs.len(),
            frames.len(),
            hex::encode(&sig.wave_id()[..4])
        );
    }
}

impl PhotonApp {

    /// Drain express frames the recv worker parked: trial-open against every friendship (a wrong key just fails the AEAD tag), dispatch as a direct non-merge signal, and remember the source address as the wave's freshest direct path. Idempotent against the lane copy arriving later — dup wave_ids are no-ops in `on_wave_signal`.
    pub(super) fn drain_express_signals(&mut self) {
        let frames = crate::wave::take_express_frames();
        for (bytes, src) in frames {
            // REPLAY GUARD (2026-09-11, before anchors carry routing): an express frame is sealed, so it cannot be forged — but a captured one could be replayed by anyone on path, and an anchor's SOURCE ADDRESS is what re-aims our media. Two cheap gates: the sealed stamp must be near now, and a nonce we have already opened is dropped. The nonce is checked before the trial decrypt, so a replay costs nothing.
            let Some(nonce) = crate::wave::signal::express_nonce(&bytes) else {
                continue;
            };
            if self.core.express_seen.contains(&nonce) {
                crate::log("WAVE: express frame replayed (nonce already opened) — dropped");
                continue;
            }
            let mut opened: Option<(usize, i64, Option<[u8; 32]>, WaveSignal, [u8; 32], bool)> = None;
            for (fid, chains) in &self.core.friendship_chains {
                // A molecule's frames open under its group key below, never a pair key.
                if chains.molecule {
                    continue;
                }
                // Current era first, then the retired one: a wave offer minted on the old era that lands after our cutover must still open (it used to read as "opened by no friendship").
                let mut keys: Vec<[u8; 32]> = Vec::with_capacity(2);
                if let (Some(lane_root), Some(history_key)) = (chains.lane_root(), chains.history_key()) {
                    keys.push(crate::wave::signal::express_key(lane_root, history_key));
                }
                if let Some(r) = chains.retired_era() {
                    if let Some(hk) = r.history_key.as_ref() {
                        keys.push(crate::wave::signal::express_key(&r.lane_root, hk));
                    }
                }
                if keys.is_empty() {
                    continue;
                }
                if let Some((key, (ts, lane_key, sig, beam_flag))) = keys
                    .iter()
                    .find_map(|key| crate::wave::signal::open_express_beam(key, &bytes).map(|r| (*key, r)))
                {
                    if let Some(ci) = self
                        .core
                        .contacts
                        .iter()
                        .position(|c| c.friendship_id == Some(*fid) && !c.is_sibling)
                    {
                        opened = Some((ci, ts, lane_key, sig, key, beam_flag));
                    }
                    break;
                }
            }
            let Some((ci, ts, lane_key, sig, opened_key, beam_flag)) = opened else {
                if !self.open_group_express_frame(&bytes, nonce) {
                    crate::log("WAVE: express frame opened by no friendship and no group — dropped (an era we do not hold: neither current nor retired)");
                }
                continue;
            };
            // The stamp is INSIDE the seal, so only the friendship could have written it; all it has to prove is freshness.
            // WHY/PROOF: `ts` is the peer's — `(now - ts).abs()` of a crafted stamp wraps to i64::MIN and passes the skew test; abs_diff is exact for every pair.
            let skew = vsf::eagle_time_oscillations().abs_diff(ts);
            if skew > crate::wave::signal::EXPRESS_MAX_SKEW_OSC as u64 {
                crate::logf!("WAVE: express {} stamped {}s away — dropped as stale (replay guard)", sig.kind(), skew / vsf::OSCILLATIONS_PER_SECOND as u64);
                continue;
            }
            if self.core.express_seen.len() >= 256 {
                self.core.express_seen.drain(..64);
            }
            self.core.express_seen.push(nonce);
            crate::logf!(
                "WAVE: express {} from {} via {} (jumped the lane; id {}, active {})",
                sig.kind(),
                crate::fp(&self.core.contacts[ci].handle_hash),
                src,
                hex::encode(&sig.wave_id()[..4]),
                self.core.active_wave.as_ref().map_or("none".to_string(), |c| hex::encode(&c.wave_id[..4]))
            );
            // A beam's offer rings three times: marked for the ring alert this offer may start.
            if matches!(sig, WaveSignal::Offer { .. }) {
                crate::wave::RING_IS_BEAM.store(beam_flag, std::sync::atomic::Ordering::SeqCst);
            }
            // THE PROVEN PATH, recorded BEFORE the signal is acted on (an Answer spawns the engine, which aims at it) and only from the device this wave is with: a losing sibling's late Answer or Busy overwrote it, and the drought walk led with the wrong device each cycle (review 2026-12-02). Never the relay-injection sentinel nor a loopback/unspecified source: a pipe-injected frame arrives from 127.0.0.1, and re-pointing media there sent a whole wave to ourselves.
            let routable = src != crate::network::status::RELAY_ADDR && !src.ip().to_canonical().is_loopback() && !src.ip().is_unspecified();
            if routable {
                let from_our_peer = match &sig {
                    // The device named in the signal is the one we talk to, or the wave has none yet (the first Answer names it), or the signal names none (a peer from before device ids).
                    WaveSignal::Offer { device, .. } | WaveSignal::Answer { device, .. } => self.core.active_wave.as_ref().is_some_and(|w| w.wave_id == *sig.wave_id() && (w.peer_device.is_none() || device.is_none() || w.peer_device == *device)),
                    // An anchor comes from the device in the wave, by construction.
                    WaveSignal::Anchor { .. } => true,
                    // Busy, Decline, Taken: a sibling of theirs, or a race lost, never the path.
                    _ => false,
                };
                if from_our_peer {
                    if let Some(wave) = self.core.active_wave.as_mut() {
                        if wave.wave_id == *sig.wave_id() {
                            wave.express_addr = Some(src);
                        }
                    }
                }
            }
            let mut restart_ring = false;
            self.on_wave_signal(ci, sig, lane_key, ts, false, false);
            // An express offer beat for the ringing wave: the lease may run on the express cadence from here on.
            if matches!(sig, WaveSignal::Offer { .. }) {
                if let Some(wave) = self.core.active_wave.as_mut() {
                    if wave.wave_id == *sig.wave_id() && wave.phase == WavePhase::Ringing {
                        // A BEAM offer: the ring screen says so and offers Beam back.
                        if beam_flag && !wave.beam {
                            wave.beam = true;
                            crate::log("BEAM: the incoming wave carries a beam");
                            // A plain copy of the offer started a wave's two-burst ring before this flag: it restarts as the beam's three.
                            restart_ring = wave.ring.is_some() && !crate::wave::RING_SOUNDING_BEAM.load(std::sync::atomic::Ordering::SeqCst);
                        }
                        wave.express_beats += 1; // u32 per express frame during one ring
                        // THE ORIGIN'S OWN KEY WINS (2026-10-29, Nick's MacBook waving Josh: every media packet failed to open both ways): the express offer carries the lane key the origin captured when its offer committed, the one its secret derives from. A copy of the offer row on ANOTHER lane — a sibling's fleet forward, a re-serve on a rotated lane — can ring us first and leave a different key behind; until we answer, the origin's word replaces it.
                        if let Some(k) = lane_key {
                            if wave.offer_lane_key != Some(k) {
                                if wave.offer_lane_key.is_some() {
                                    crate::logf!("WAVE: the offer reached us on another lane first — adopting the origin's own lane key from its express offer (id {})", hex::encode(&wave.wave_id[..4]));
                                }
                                wave.offer_lane_key = Some(k);
                            }
                        }
                    }
                }
            }
            if restart_ring {
                crate::log("BEAM: the ring restarts as a beam's three bursts");
                crate::wave::RING_IS_BEAM.store(true, std::sync::atomic::Ordering::SeqCst);
                self.core.ring_alert(ci);
            }
            // Remember the era that opened it — replies for this wave seal under it first (send_express_signal).
            if let Some(wave) = self.core.active_wave.as_mut() {
                if wave.wave_id == *sig.wave_id() && wave.express_key.is_none() {
                    wave.express_key = Some(opened_key);
                }
            }
            // The anchor's heal, on the same routable source (the proven path itself was recorded above, before the signal ran).
            if routable {
                // ANCHOR: the authenticated frame's source IS the peer's fresh address — re-point the live engine's TX there (the both-sides-moved heal). If we're droughted too, answer with our own anchor at that fresh address so the peer heals symmetrically.
                if matches!(sig, WaveSignal::Anchor { .. }) {
                    let echo = self.core.active_wave.as_ref().is_some_and(|wave| {
                        wave.wave_id == *sig.wave_id() && matches!(wave.phase, WavePhase::Active)
                    });
                    if echo {
                        crate::wave::set_peer_redirect(src);
                        crate::logf!("WAVE: anchor received — media re-pointed at {}", src);
                        // Answer with our own anchor at most once a second (last_anchor_osc): two droughted sides otherwise anchor each other in a ms-cadence loop.
                        let now = vsf::eagle_time_oscillations();
                        let fire = self.core.active_wave.as_ref().is_some_and(|c| c.reconnecting && now - c.last_anchor_osc >= vsf::OSCILLATIONS_PER_SECOND as i64);
                        if fire {
                            if let Some(c) = self.core.active_wave.as_mut() {
                                c.last_anchor_osc = now;
                            }
                            let back = WaveSignal::Anchor { wave_id: *sig.wave_id() };
                            self.core.send_express_signal(ci, &back, now, None);
                        }
                    }
                }
            }
        }
    }

}

impl super::app_core::Core {
    /// The basket, assembled (docs/waves.md, wave/keys.rs): lane_root + history_key from the friendship, the offer's doomed lane key, the id, both nonces.
    fn derive_secret_for(
        &self,
        ci: usize,
        offer_lane_key: &[u8; 32],
        wave_id: &[u8; 16],
        origin_nonce: &[u8; 32],
        answer_nonce: &[u8; 32],
    ) -> Option<[u8; 32]> {
        // v2: no era material beyond the offer lane key (keys.rs) — a one-era skew between the fleets used to split the secret. The contact is still required to exist (a wave needs a friendship).
        self.contacts.get(ci)?.friendship_id?;
        Some(crate::wave::keys::derive_wave_secret(
            offer_lane_key,
            wave_id,
            origin_nonce,
            answer_nonce,
        ))
    }

    /// Mint THE WAVE ROW (offer_osc+1 — the shared stamp both fleets agree on, +1 clear of the hidden offer row) with its typed outcome on EVERY end edge, stop the engine, and hand a live wave's spool to the keep transcode. The wave card (2026-09-09): one row per wave; the recording, when it lands, REFERENCES this row and folds into its card — so the card exists at hangup, before the transcode finishes, and a sibling that only rang still shows the same event.
    /// Remember a wave as over on this device, so no late copy of its offer — express or the chain row — rings again; bounded, since a session sees few waves.
    pub(super) fn remember_ended_wave(&mut self, wave_id: [u8; 16]) {
        if self.ended_waves.len() > 256 {
            self.ended_waves.clear();
        }
        self.ended_waves.insert(wave_id);
    }
}

impl PhotonApp {

    fn end_wave(&mut self, outcome: WaveOutcome, offer_osc: i64) {
        // The live rings may have been opened by the ringback alone (a wave that never connected); the field has nothing to show once the wave is over.
        crate::wave::live::stop();
        // The next wave starts with the microphone on.
        self.wave_muted = false;
        if let Some(wave) = &self.core.active_wave {
            // Remember the id so a late copy of its offer never rings again; bounded, since a session sees few waves.
            let id = wave.wave_id;
            self.core.remember_ended_wave(id);
        }
        // WHO tore the wave down (field 2026-09-02: Brittany's active wave died at ~3s the instant an inbound text landed, no wave signal from Nick — the trigger wasn't in any obvious path, so every teardown now names itself). The outcome doubles as the reason tag here.
        if let Some(wave) = &self.core.active_wave {
            crate::logf!(
                "WAVE: end_wave — phase {}, outcome {} (id {})",
                format!("{:?}", wave.phase),
                format!("{:?}", outcome),
                hex::encode(&wave.wave_id[..4])
            );
        }
        // Live seconds from the Active phase base — the keep's slot count refines it when the recording lands (merge = max).
        let secs: u32 = self
            .core
            .active_wave
            .as_ref()
            .filter(|c| c.phase == WavePhase::Active)
            .map(|c| ((vsf::eagle_time_oscillations() - c.phase_osc).max(0) / vsf::OSCILLATIONS_PER_SECOND as i64) as u32) // WHY/PROOF: the wall clock can step back past a phase's start — the age is 0, not a u32 wrapped from a negative
            .unwrap_or(0);
        // THE DISCONNECT SWEEP (Nick 2026-09-29): a wave that was connected ends with the connect sweep reversed — played before the stops below, which it holds until it has left the speaker (platform/audio.rs play_end_sweep).
        if self.core.active_wave.as_ref().is_some_and(|c| c.phase == WavePhase::Active) {
            crate::platform::audio::play_end_sweep();
        }
        // A beam: offered as one, or this device beaming, read before the camera is retired below; a kept beam video marks the row too (the video keep).
        // A beam is a wave that carried video: ours sent (beam_tx) or theirs offered (beam). The spool ticket says nothing (Save beam video arms one for every wave, and a plain wave read as "a beam with Jeff", 2026-12-03).
        let was_beam = self.core.active_wave.as_ref().is_some_and(|c| c.beam || c.beam_tx.is_some());
        // The engine thread outlives `stop()` by the fill drain (engine.rs: the peer hands back the windows we lost); the keep joins it before reading the spool.
        if let Some(w) = self.core.active_wave.as_mut() {
            // The sender's join (capture thread + AVCaptureSession stopRunning) and a camera still opening finish on a worker, never here.
            if let Some(s) = w.beam_tx.take() {
                crate::wave::beam_session::retire(s);
            }
            if let Some(rx) = w.beam_opening.take() {
                crate::wave::beam_session::retire_opening(rx);
            }
            w.beam_rx = None;
        }
        self.beam_armed = false;
        crate::wave::beam_session::android_stop();
        crate::wave::beam_session::preview_stop();
        self.wave_grant_note = None;
        let engine_thread = self.core.active_wave.as_ref().and_then(|wave| {
            let e = wave.engine.as_ref()?;
            e.stop(); // the engine thread zeroizes its chains, clears the sink, and releases audio
            e.take_thread()
        });
        crate::wave::set_wave_peer_device(None);
        crate::wave::set_wave_tx_addr(None);
        crate::platform::audio::stop();
        // The beam video spool stops taking frames; its ticket rides the keep (or the file goes).
        crate::wave::spool::beam_disarm();
        let mut beam = self.core.beam_ticket.take();
        super::app_core::Core::stop_ring_alert_platform();
        // Whether the person was LOOKING at the wave: the recording lands them in its conversation only then. Minimised, they may be writing to someone else (the owner, 2026-12-02: navigate to other people and send pigeons during a wave), and an ending wave must not pull them off that screen.
        let shown = !self.wave_minimized;
        self.wave_minimized = false;
        let peer = self.core.active_wave.as_ref().map(|c| c.peer_handle_hash);
        let was_origin = self.core.active_wave.as_ref().map(|c| c.we_are_origin).unwrap_or(false);
        // RECORDED BY DEFAULT (Nick 2026-09-08: "these are waves, not wireline calls" — a wave spools to disk like an email/attachment and you delete it LATER if you don't want it; NO keep/delete decision, NO ended screen). A completed wave with a spool auto-keeps: transcode off-thread → the wave.audio row lands in the conversation. A missed/declined wave (no spool) mints the text summary instead.
        let wave_id8: [u8; 8] = self
            .core
            .active_wave
            .as_ref()
            .map(|c| c.wave_id[..8].try_into().unwrap())
            .unwrap_or([0u8; 8]);
        let ticket = self.core.active_wave.as_mut().and_then(|c| {
            (c.phase == WavePhase::Active).then(|| c.spool.take()).flatten()
        });
        self.core.active_wave = None;
        let seed = self.core.messenger_root().unwrap_or([0u8; 32]);
        if let Some(peer) = peer {
            if let Some(ci) = self.core.contact_index_by_handle_hash(&peer) {
                // The wave row, always: empty content, typed payload. Same stamp on every device that lived any part of the wave → one row fleet-wide, outcome folded by rank.
                let mut row = ChatMessage::new_with_timestamp(String::new(), was_origin, offer_osc + 1);
                row.wave = Some(WaveInfo { outcome, secs, beam: was_beam });
                row.notified = true;
                row.delivered = true;
                if let Some(conv) = self.core.conv_mut_of(ci) {
                    conv.insert_message_sorted(row.clone());
                }
                self.core.persist_messages_async(ci);
                self.core.push_rows_to_siblings(ci, std::slice::from_ref(&row), None);
                if let Some(ticket) = ticket {
                    // Recorded by default: the transcode lands the recording row against this wave row. Land the user in the conversation so the card shows up where it lives.
                    self.core.spawn_keep_transcode(ticket, peer, offer_osc, seed, wave_id8, engine_thread, beam.take());
                    if shown {
                        self.enter_pair_conversation(ci);
                    }
                }
            }
        }
        // No keep took the beam spool (a wave with no recording): its file goes now.
        if let Some(b) = beam {
            crate::wave::spool::beam_discard(b);
        }
        self.core.mark_dirty();
    }

}

impl super::app_core::Core {
    /// Transcode a kept spool to the durable N-channel blob OFF the UI thread (decode+re-encode is O(wave length)); the worker posts (hash,size) back to `drain_wave_keep`, which mints the fleet-internal wave.audio row. A failed transcode drops the ticket → the spool key zeroizes → safe degrade to nothing kept.
    pub(super) fn spawn_keep_transcode(&mut self, ticket: crate::wave::spool::SpoolTicket, peer: [u8; 32], offer_osc: i64, seed: [u8; 32], wave_id8: [u8; 8], engine_thread: Option<std::thread::JoinHandle<()>>, beam: Option<crate::wave::spool::BeamTicket>) {
        let tx = self.wave_keep_sender();
        let wake = self.event_proxy.clone();
        // KEEP HOLD (2026-09-11, Emma's 13-minute wave kept 53 minutes after hangup): the phone dozed the moment the wave ended and the transcode crawled in maintenance windows. Kotlin holds a partial wake lock while a keep runs (+1 here, −1 in the drain), and the thread asks for a better-than-background priority.
        self.pending_keep_hold = 1;
        let spawned = std::thread::Builder::new()
            .name("wave-keep".into())
            .spawn(move || {
                #[cfg(target_os = "android")]
                {
                    if unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, -4) } != 0 {
                        crate::logf!("WAVE: keep thread priority not raised: {}", std::io::Error::last_os_error());
                    }
                }
                // The spool is still being written while the engine drains fills from the peer — wait for it to go quiet (bounded by engine.rs DRAIN_MAX).
                if let Some(t) = engine_thread {
                    if t.join().is_err() {
                        crate::log("WAVE: the engine thread panicked before the keep — finalizing what the spool holds");
                    }
                }
                let result = crate::wave::record::finalize_nchannel(ticket, &seed);
                // The beam's video beside it, when it was saved (its own document, its own blob).
                let video = beam.and_then(|b| crate::wave::beam_keep::keep(b, &seed));
                crate::log_err!(tx.send(WaveKeepResult { peer, offer_osc, wave_id8, result, group: None, parties: Vec::new(), video }), "hand a finished wave keep to the UI");
                if let Some(w) = wake {
                    wake_ui(&w);
                }
            })
            .is_ok();
        if !spawned {
            crate::log("WAVE: keep-transcode thread failed to spawn — recording shredded");
        }
    }

    /// The ring alert: platform notification + the relationship RING — the identity chirp's instrument conjugated into a wave phrase (`chirp::Chirp::ring_from_hash`: the ding's chord HELD flat under a sin³ 0→9π arc, doubletted), so ears know who’s waving before eyes do. Deliberately BYPASSES the will_ding gates: a wave is the one always-ring event (design decision 2026-08-18).
    ///
    /// Both platforms loop the cadence until a stop edge, no timers: desktop by a thread watching the [`crate::wave::RingGuard`] on the ActiveWave, Android by a MODE_STATIC AudioTrack looping in the HAL until `cancelWaveNotification` (which every teardown edge already calls).
    fn ring_alert(&mut self, ci: usize) {
        let guard = self.ring_alert_guard(ci);
        if let Some(wave) = self.active_wave.as_mut() {
            wave.ring = guard;
        }
    }

    /// The ring itself, for a 1:1 wave or a group wave: the notification, the relationship ring, and (desktop) the loop's stopper for the caller to hold.
    pub(super) fn ring_alert_guard(&mut self, ci: usize) -> Option<crate::wave::RingGuard> {
        let contact = self.contacts.get(ci)?;
        let (sender_name, from_hh) = (contact.display_name(), contact.handle_hash);
        let us = self.our_party_id(contact)?;
        self.ring_alert_for(sender_name, &from_hh, &us)
    }

    /// The ring for anyone — a contact, or a group member we never friended (docs/group-waves.md): their name and party id, our own party id beside it for the relationship ring.
    pub(super) fn ring_alert_for(&mut self, sender_name: String, from_hh: &[u8; 32], us: &[u8; 32]) -> Option<crate::wave::RingGuard> {
        let digest = relationship_digest(from_hh, us);
        // A beam's ring is three bursts: the express path marked this offer (RING_IS_BEAM), consumed here.
        let beam = crate::wave::RING_IS_BEAM.swap(false, std::sync::atomic::Ordering::SeqCst);
        crate::wave::RING_SOUNDING_BEAM.store(beam, std::sync::atomic::Ordering::SeqCst);
        let ring_hp = *blake3::hash(&digest).as_bytes();
        // Honor the Notifications "Ring on incoming wave" tick: unchecked = the notification still posts (the wave is never invisible) but the audible ring loop stays silent. Read BEFORE the platform blocks — Android's ring loops now, and an unhonored mute there is a ring that cannot be silenced.
        let ring_audible = self
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.effective("notify.ring_wave"))
            .and_then(crate::storage::fleet_settings::as_bool)
            .unwrap_or(true);
        // ferros has no notification surface yet: the ring plays on the wave output path through the audio service, the ringback's cadence and level, and the wave screen is the alert.
        #[cfg(target_os = "ferros")]
        {
            let _ = (&ring_hp, &sender_name);
            if !ring_audible {
                crate::log("WAVE: ring muted by notify.ring_wave — the wave screen only");
                return None;
            }
            return crate::wave::ringback::ring_in(digest, beam);
        }
        #[cfg(target_os = "android")]
        {
            // App on screen → the full-screen ring panel IS the alert (and the in-process chirp below rings) — posting the notification too was the double-alert whose heads-up banner covered the old top-bar Answer button. Backgrounded/locked → the WAVE-CLASS notification (fullScreenIntent + Answer/Decline actions) is the whole surface.
            if crate::platform::jni_android::app_in_foreground() {
                if ring_audible {
                    crate::platform::jni_android::play_ring_chirp(&digest, beam);
                } else {
                    crate::log("WAVE: ring muted by notify.ring_wave — panel only");
                }
            } else {
                // Muted still posts the wave-class notification (never an invisible wave); only the looping audio/haptic is withheld.
                crate::platform::jni_android::notify_incoming_wave(
                    &ring_hp,
                    &digest,
                    &sender_name,
                    &tr(Msg::IncomingWave),
                    ring_audible,
                    beam,
                );
            }
        }
        #[cfg(not(any(target_os = "android", target_os = "ferros")))]
        {
            use std::sync::atomic::{AtomicBool, Ordering};
            crate::platform::desktop_notify::notify_new_message(
                &ring_hp,
                &sender_name,
                &tr(Msg::IncomingWave),
                None,
            );
            if !ring_audible {
                crate::log("WAVE: ring muted by notify.ring_wave — notification only");
                return None;
            }
            let stop = std::sync::Arc::new(AtomicBool::new(false));
            let flag = stop.clone();
            std::thread::spawn(move || {
                let ring = crate::wave::ring_chirp(digest, beam);
                while !flag.load(Ordering::Relaxed) {
                    if let Err(e) = ring.clone().play_blocking_at(crate::wave::chirp_gain()) {
                        crate::logf!("WAVE ring chirp: {}", e);
                        break;
                    }
                    // Gap between cadences, polled so a stop edge lands within ~50 ms of flipping.
                    for _ in 0..24 {
                        if flag.load(Ordering::Relaxed) {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                }
            });
            return Some(crate::wave::RingGuard(stop));
        }
        #[cfg(target_os = "android")]
        None
    }

    /// KEEP the recording: finalize the spool into the wave container, store it as a content-addressed blob, and mint a FLEET-INTERNAL attachment row (local insert + sibling push — never chain-transmitted; the friend's fleet keeps its own recording). v1 gap, tracked in docs/waves.md: the blob itself lives on THIS device until sibling blob-fetch lands.
    /// Lazily mint the keep-transcode result channel (worker → UI), mirroring `update_sender`.
    pub(super) fn wave_keep_sender(&mut self) -> std::sync::mpsc::Sender<WaveKeepResult> {
        if self.wave_keep_tx.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            self.wave_keep_tx = Some(tx);
            self.wave_keep_rx = Some(rx);
        }
        self.wave_keep_tx.as_ref().unwrap().clone()
    }
}

impl PhotonApp {

    /// Land finished envelope reads in the cache.
    pub(super) fn drain_wave_env(&mut self) -> bool {
        let mut got = Vec::new();
        if let Some(rx) = self.wave_env_rx.as_ref() {
            while let Ok(ev) = rx.try_recv() {
                got.push(ev);
            }
        }
        let any = !got.is_empty();
        for (hash, envs) in got {
            self.wave_env_pending.remove(&hash);
            // A miss caches None so the render's contains_key gate goes quiet instead of respawning the loader every frame.
            self.wave_env.insert(hash, envs.map(|v| v.into_iter().map(std::sync::Arc::new).collect()));
            self.core.mark_dirty();
        }
        any
    }

    /// Fetch far-party env blobs the render saw but this device doesn't hold — once per hash per session; the blob is small and the fetch rides the ordinary attachment machinery.
    pub(super) fn drain_wave_env_wants(&mut self) {
        let wants = std::mem::take(&mut self.wave_env_wants);
        for (id, h) in wants {
            // A want whose conversation was removed since the render queued it has no one to ask.
            if self.core.conv_by_id(id).is_none() {
                continue;
            }
            if self.core.attach_auto_fetched.insert(h) {
                self.core.attach_fetch_conversation(id, &h);
            }
        }
    }

}

impl super::app_core::Core {
    /// Drain finished keep-transcodes and mint the fleet-internal `wave.audio` attachment row on the UI thread (the mint needs `&mut self`, so results are collected before the row work — same borrow dance as `drain_update_events`). Called from `tick`.
    pub(super) fn drain_wave_keep(&mut self) -> bool {
        let mut pending: Vec<WaveKeepResult> = Vec::new();
        {
            let Some(rx) = self.wave_keep_rx.as_ref() else {
                return false;
            };
            while let Ok(ev) = rx.try_recv() {
                pending.push(ev);
            }
        }
        if pending.is_empty() {
            return false;
        }
        for r in pending {
            self.pending_keep_hold = -1; // the keep finished, one way or the other — Kotlin drops the wake lock
            if let Some(gid) = r.group {
                self.land_group_keep(gid, r.offer_osc, r.result, r.parties, r.video);
                continue;
            }
            match r.result {
                Some(kept) => {
                    // Keep completed (blob stored) → the durable spool register has done its job; a crash from here on has nothing to recover.
                    crate::wave::spool::drop_register(&r.wave_id8);
                    if let Some(ci) = self.contact_index_by_handle_hash(&r.peer) {
                        // "wave.audio" (a beam will mint "beam.video") — no POTS in Photon, so nothing here is a "phone call": see docs/waves.md on why that word is retired. The row REFERENCES the wave row (offer_osc+1) and carries the envelope thumbnail, so every sibling folds it into the card and draws the shape before it holds the blob.
                        // Channel 0 is ours, channel 1 theirs — named so the replay screen shows each voice as its person.
                        let us = self.own_party_id();
                        let parties = us.map(|u| vec![u, r.peer]).unwrap_or_default();
                        let file = crate::types::AttachRef { hash: kept.hash, name: String::new(), size: kept.size, role: crate::types::AttachRole::WaveAudio, head: None, wrap: None, parties };
                        let mut row = ChatMessage::attachment(file, true, r.offer_osc + 2)
                            .with_reference(crate::types::RefKind::Wave, r.offer_osc + 1);
                        row.notified = true;
                        row.delivered = true;
                        // The wave row's seconds refine to the recording's length (merge = max); push the upgraded copy too.
                        let mut pushed = vec![row.clone()];
                        // OUR wave.env (the 3-channel u8 tensor, docs in wave/wave_env.rs): its own row at +3 referencing the wave row, sent on the FRIEND chain (this is the exchange — their card colours from our clean mic, ours from theirs), blob pushed ahead of the audio. A short wave minted none.
                        if let Some((eh, ebytes)) = kept.env.clone() {
                            let efile = crate::types::AttachRef { hash: eh, name: String::new(), size: ebytes.len() as u64, role: crate::types::AttachRole::WaveEnv, head: None, wrap: None, parties: Vec::new() };
                            let ets = r.offer_osc + 3;
                            // The env row lands locally FIRST so the transmit reads its typed file identity off the row (the attachment pattern).
                            let erow_pre = ChatMessage::attachment(efile.clone(), true, ets).with_reference(crate::types::RefKind::Wave, r.offer_osc + 1);
                            if let Some(conv) = self.conv_mut_of(ci) {
                                conv.insert_message_sorted(erow_pre);
                            }
                            if self.chain_transmit(ci, "", ets, Some((crate::types::RefKind::Wave, r.offer_osc + 1)), None) {
                                let mut erow = ChatMessage::attachment(efile, true, ets).with_reference(crate::types::RefKind::Wave, r.offer_osc + 1);
                                erow.notified = true;
                                erow.delivered = true;
                                pushed.push(erow.clone());
                                if let Some(conv) = self.conv_mut_of(ci) {
                                    conv.insert_message_sorted(erow);
                                }
                                self.send_attach_blob(ci, &eh, None);
                            }
                        }
                        // THE BEAM'S VIDEO (saved only when the user turned it on, wave/beam_keep.rs): its own fleet-internal row at +4 against the wave row, each track named by its person — like the audio, never sent to the friend.
                        if let Some(v) = r.video.as_ref() {
                            let vfile = crate::types::AttachRef { hash: v.hash, name: String::new(), size: v.size, role: crate::types::AttachRole::BeamVideo, head: None, wrap: None, parties: v.tracks.clone() };
                            let mut vrow = ChatMessage::attachment(vfile, true, r.offer_osc + 4).with_reference(crate::types::RefKind::Wave, r.offer_osc + 1);
                            vrow.notified = true;
                            vrow.delivered = true;
                            pushed.push(vrow.clone());
                            if let Some(conv) = self.conv_mut_of(ci) {
                                conv.insert_message_sorted(vrow);
                            }
                        }
                        if let Some(conv) = self.conv_mut_of(ci) {
                            conv.insert_message_sorted(row.clone());
                            if let Some(w) = conv.messages.iter_mut().find(|m| m.timestamp == r.offer_osc + 1 && m.wave.is_some()) {
                                let before = w.wave;
                                crate::types::merge_wave_fields(w, Some(WaveInfo { outcome: WaveOutcome::Answered, secs: kept.secs, beam: r.video.is_some() }), &[]);
                                if w.wave != before {
                                    pushed.push(w.clone());
                                }
                            }
                        }
                        self.persist_messages_async(ci);
                        self.push_rows_to_siblings(ci, &pushed, None);
                        crate::logf!(
                            "WAVE: recording kept — {} bytes as blob {}…, {} s",
                            kept.size,
                            hex::encode(&kept.hash[..4]),
                            kept.secs
                        );
                        self.space_check("a recording kept");
                        self.keep_trim("a recording kept");
                    }
                }
                None => {
                    crate::wave::spool::drop_register(&r.wave_id8);
                    crate::log("WAVE: recording not kept — the WAVE: keep line(s) just above say why");
                }
            }
        }
        self.mark_dirty();
        true
    }
}

impl PhotonApp {

    /// Spin up the media engine for an Active wave. None (the wave stays signaling-only + silent) when the basket never completed or the contact has no direct address — media-over-the-relay-pipe is explicitly deferred (docs/waves.md), and the transport dot already tells the human they're on relay.
    /// The Beam button on an active wave: start sending this device's camera, or stop. Receiving is always up (it started with the engine), so the peer's picture needs no action here.
    /// MUTE (Nick 2026-11-01: "We def need to be able to turn on/off the video and mic whilst staying in the wave/beam"): our microphone goes silent on every link (the engine sends zeros, so the cadence and the paths hold) and the next tap brings it back; the wave and the camera go on.
    pub(super) fn toggle_wave_mute(&mut self) {
        self.wave_muted = !self.wave_muted;
        let m = self.wave_muted;
        if let Some(e) = self.core.active_wave.as_ref().and_then(|w| w.engine.as_ref()) {
            e.muted.store(m, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(g) = self.core.group_wave.as_ref() {
            for l in &g.links {
                l.engine.muted.store(m, std::sync::atomic::Ordering::Relaxed);
            }
        }
        crate::logf!("WAVE: microphone {}", if m { "muted" } else { "back on" });
        self.core.mark_dirty();
    }

    pub(super) fn toggle_beam(&mut self) {
        if self.core.group_wave.is_some() {
            self.core.toggle_group_beam();
            return;
        }
        let Some(wave) = self.core.active_wave.as_mut() else { return };
        if let Some(rx) = wave.beam_opening.take() {
            crate::wave::beam_session::retire_opening(rx);
            crate::log("BEAM: camera open cancelled");
            return;
        }
        if let Some(s) = wave.beam_tx.take() {
            match wave.secret {
                Some(secret) => crate::wave::beam_session::retire_ended(s, crate::wave::beam_session::Target::Pair(secret, wave.we_are_origin)),
                None => crate::wave::beam_session::retire(s),
            }
            crate::log("BEAM: stopped sending");
            return;
        }
        let Some(secret) = wave.secret else {
            crate::log("BEAM: no wave secret — cannot beam");
            return;
        };
        // The phone: arm, and Kotlin's pipeline-up edge starts the encoded sender (beam_session::android_started).
        #[cfg(target_os = "android")]
        {
            if crate::wave::beam_session::android_sending() {
                crate::wave::beam_session::android_stop();
                crate::wave::beam_session::signal_end(crate::wave::beam_session::Target::Pair(secret, wave.we_are_origin));
                crate::log("BEAM: stopped sending");
            } else if crate::wave::beam_session::android_arm(crate::wave::beam_session::Target::Pair(secret, wave.we_are_origin)) {
                crate::log("BEAM: armed — camera opening");
            } else {
                crate::log("BEAM: service bridge down — cannot beam");
            }
            return;
        }
        #[cfg(not(target_os = "android"))]
        {
            // The desktop sender reads the secret from the wave itself; this branch only needed to know one exists.
            let _ = secret;
            self.start_desktop_beam();
        }
    }

    /// Open the picked desktop camera and start sending it on the active wave (the Beam button, and every camera switch: the parked transport keeps the chain running across the restart).
    /// THE UI THREAD NEVER OPENS A CAMERA (field 2026-10-21, Nick's MacBook: `PERF: drain beam_armed took 1572ms`): the worker opens it and starts the sender, and `drain_beam_open` installs the result on a later tick.
    #[cfg(not(target_os = "android"))]
    fn start_desktop_beam(&mut self) {
        let Some(wave) = self.core.active_wave.as_mut() else { return };
        let Some(secret) = wave.secret else { return };
        if wave.beam_opening.is_some() {
            return;
        }
        wave.beam_opening = Some(crate::wave::beam_session::start_desktop_async(crate::wave::beam_session::Target::Pair(secret, wave.we_are_origin)));
    }

    /// The camera worker's answer, an edge on the wave tick: install the sender, or say why not — a Mac's camera prompt re-arms the beam so the answer's edge opens the camera.
    pub(super) fn drain_beam_open(&mut self) {
        self.drain_group_beam_open();
        let Some(wave) = self.core.active_wave.as_mut() else { return };
        let Some(rx) = wave.beam_opening.as_ref() else { return };
        let got = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                wave.beam_opening = None;
                return;
            }
        };
        wave.beam_opening = None;
        self.core.scene_dirty = true;
        super::RedrawAsk::here().note(&mut self.core.redraw_why, &mut self.core.frame_why);
        match got {
            Ok(tx) => {
                if wave.phase == WavePhase::Active && wave.beam_tx.is_none() {
                    wave.beam_tx = Some(tx);
                } else {
                    crate::wave::beam_session::retire(tx);
                }
            }
            Err(e) => {
                crate::logf!("BEAM: {}", e);
                // The system's camera prompt is up (a Mac's first beam): stay armed, and the answer's edge opens the camera.
                #[cfg(target_os = "macos")]
                if e == crate::platform::camera_avf::ASKING {
                    self.beam_armed = true;
                }
            }
        }
    }

    /// The self-view was tapped (Nick 2026-10-14 phone, 2026-10-17 every platform): the next camera — a phone's next lens, a desktop's next device, restarting the sender on it.
    pub(super) fn cycle_beam_camera(&mut self) {
        #[cfg(target_os = "android")]
        {
            // A camera that is not sending has nothing to cycle, and the service bridge logs its own failure.
            crate::wave::beam_session::android_cycle_camera();
        }
        #[cfg(not(target_os = "android"))]
        {
            let Some(next) = crate::wave::beam_session::next_desktop_camera() else {
                crate::log("BEAM: one camera — nothing to switch to");
                return;
            };
            crate::logf!("BEAM: camera → {}", crate::wave::beam_session::camera_name().unwrap_or_default());
            self.core.store_device_pick("beam.camera", &Some(next));
            if self.core.group_wave.is_some() {
                self.restart_group_beam();
                return;
            }
            let sending = self.core.active_wave.as_ref().is_some_and(|w| w.beam_tx.is_some());
            if sending {
                if let Some(w) = self.core.active_wave.as_mut() {
                    if let Some(s) = w.beam_tx.take() {
                        crate::wave::beam_session::retire(s);
                    }
                }
                self.start_desktop_beam();
            }
        }
    }

}

impl super::app_core::Core {
    /// The next microphone: Auto, then each input by name, wrapping.
    pub(super) fn cycle_mic(&mut self) {
        let (cur, _) = crate::platform::audio::picks();
        let next = crate::platform::audio::next_pick(&cur, &crate::platform::audio::input_names());
        crate::logf!("AUDIO: mic → {}", next.as_deref().unwrap_or("Auto"));
        crate::platform::audio::set_mic_pick(next.clone());
        self.store_device_pick("audio.mic", &next);
    }

    /// The next speaker: Auto, then each output by name, wrapping (a phone cycles its route pill instead).
    pub(super) fn cycle_speaker(&mut self) {
        #[cfg(not(target_os = "android"))]
        {
            let (_, cur) = crate::platform::audio::picks();
            let next = crate::platform::audio::next_pick(&cur, &crate::platform::audio::output_names());
            crate::logf!("AUDIO: speaker → {}", next.as_deref().unwrap_or("Auto"));
            crate::platform::audio::set_speaker_pick(next.clone());
            self.store_device_pick("audio.speaker", &next);
        }
    }

    /// Remember a device pick on THIS device (device-local, never linked — another machine's devices are not ours): empty = Auto.
    pub(super) fn store_device_pick(&mut self, key: &str, pick: &Option<String>) {
        let now = vsf::eagle_time_oscillations();
        if self.ensure_fleet_settings() {
            let fs = self.fleet_settings.as_mut().unwrap();
            if fs.linked(key) {
                fs.set_link(key, false, now);
            }
            if fs.set(key, vsf::VsfType::x(pick.clone().unwrap_or_default()), now) {
                crate::logf!("SETTINGS: {} = {} (device-local)", key, pick.as_deref().unwrap_or("Auto"));
                self.persist_and_push_settings();
            }
        }
    }

    /// The remembered picks into the audio and camera layers (settings load): the next wave opens them.
    pub(super) fn apply_device_picks(&self) {
        let get = |k: &str| {
            self.fleet_settings
                .as_ref()
                .and_then(|fs| fs.device_local(k))
                .and_then(crate::storage::fleet_settings::as_text)
                .filter(|s| !s.is_empty())
        };
        crate::platform::audio::set_picks(get("audio.mic"), get("audio.speaker"));
        crate::wave::beam_session::set_desktop_camera_pick(get("beam.camera"));
    }

    /// A picker's label: the picked device's name, or "Auto · <what Auto opened>" ("—" when nothing opened).
    pub(super) fn device_label(icon: &str, pick: Option<String>, opened: Option<String>) -> String {
        match pick {
            Some(name) => format!("{icon} {name}"),
            None => format!("{icon} {} · {}", tr(Msg::AutoPick), opened.unwrap_or_else(|| "—".into())),
        }
    }

    /// The self-view caption: the camera's name (a phone's "front|24" descriptor worded in the UI language).
    pub(super) fn camera_label() -> Option<String> {
        let raw = crate::wave::beam_session::camera_name()?;
        Some(match raw.split_once('|') {
            Some((facing, mm)) => {
                let side = tr(if facing == "front" { Msg::CameraFront } else { Msg::CameraBack }).into_owned();
                match mm.parse::<u32>() {
                    Ok(mm) if mm > 0 => format!("{side} · {mm} mm"),
                    _ => side,
                }
            }
            None => raw,
        })
    }
}

impl PhotonApp {

    fn spawn_wave_engine(
        &self,
        ci: usize,
        wave_id: &[u8; 16],
        secret: Option<[u8; 32]>,
        we_are_origin: bool,
    ) -> (
        Option<crate::wave::engine::EngineHandle>,
        Option<crate::wave::spool::SpoolTicket>,
    ) {
        let Some(secret) = secret else {
            crate::log("WAVE: no secret — media engine not started");
            return (None, None);
        };
        // DROUGHT BASELINE ON THIS THREAD, before the engine exists (field 2026-09-08 22:56, "dropped — no authenticated media for 1970s"): the engine thread re-baselines these at its own start, but wave_drought_tick can run between `wave.engine = Some` and that start and read the PREVIOUS wave's clocks — 33 minutes of "drought" on a wave that was 1 ms old.
        crate::wave::MEDIA_START_OSC.store(vsf::eagle_time_oscillations(), std::sync::atomic::Ordering::Relaxed);
        // THE MICROPHONE GRANT (field 2026-10-10, Jon's Mac): ask when undetermined (the system prompt), say and open Settings when denied. A stub off macOS.
        // The status it returns already lands in MIC_DENIED for the wave screen.
        crate::platform::mic_permission::at_wave_start();
        crate::wave::LAST_MEDIA_RX_OSC.store(0, std::sync::atomic::Ordering::Relaxed);
        // No validated direct address is NOT no engine (field 2026-08-20, the "stuck wave": Emma's validated path to Nick expired mid-session, this bail left her engine down, and the wave sat Active-and-silent BOTH ways even tho Nick held a valid path and its media was arriving — with no engine there was no sink to decode it and no TX to answer with). Start on the RELAY_ADDR sentinel instead: RX needs no address at all (the engine installs the sink), sends to the sentinel are swallowed harmlessly, and the peer's FIRST authenticated packet re-points TX at its real source (address-follows-auth). Media stays dead only when NEITHER side holds an address.
        // THE DEVICE IN THE WAVE, NOT THE CONTACT (field 2026-09-11, the green-circle wave: Emma's validated path to Nick pointed at his MACBOOK on her own LAN, because a validated path belongs to the CONTACT — so the engine aimed a wave with his PHONE at a laptop three feet away, and both sides logged zero packets in while the ring sat honestly green). A wave is with one device: take that device's own best address, and only fall back to the contact-level race when we do not know which device answered.
        let peer_dev = self.core.active_wave.as_ref().and_then(|c| c.peer_device);
        // THE PROVEN PATH FIRST (field 2026-11-30, Emma and the MacBook on one LAN behind a carrier NAT whose public address differs per flow): the signal that opened this wave arrived straight from the peer, so that address is the one known to reach it; the candidate walk below aimed the MacBook at Emma's public address (a hairpin that never carried a packet) and Emma at the sentinel.
        let proven = self.core.active_wave.as_ref().and_then(|c| c.express_addr);
        let addr = proven.or_else(|| self
            .core
            .contacts
            .get(ci)
            .and_then(|c| match peer_dev {
                // No device candidate survives the our-LAN filter (the peer's only known address is on a LAN we are not on): the contact-level race would hand back the same black hole, so take the sentinel and let TX follow the peer's first authenticated packet.
                Some(dev) => crate::network::traverse::gather::gather_device_candidates(c, &dev)
                    .sorted()
                    .into_iter()
                    .map(|x| x.addr)
                    .next(),
                None => c.race_addrs().map(|(a, _)| a),
            }))
            .unwrap_or_else(|| {
                crate::log("WAVE: no direct address — engine up on the sentinel; TX will follow the peer's first authenticated packet");
                crate::network::status::RELAY_ADDR
            });
        if let Some(dev) = peer_dev {
            if addr == crate::network::status::RELAY_ADDR {
                crate::logf!("WAVE: no reachable address for the answering device {} — TX waits for its first packet", crate::fp(&dev));
                // A wave with no path and no public address of our own to offer: ask FGTW what it sees, now — the push that follows carries something the peer can actually aim at (2026-09-14, two waves that sat on 0.0.0.0 for thirty seconds).
                if self.core.our_reflexive.map_or(true, |h| crate::network::traverse::is_lan_scope(&h)) {
                    self.core.reseed_reflexive_from_fgtw();
                }
                // WAVE-TIME ADDRESS EXCHANGE (field 2026-09-11 20:47: the wave carried media both ways 18 s after answer, because our new public address was learned from a pong on the presence cadence mid-wave, and they hung up the second it connected). Push whatever we hold to the answering device now — its answer is their record — and sweep presence at once so the pong that teaches our reflexive lands this tick; that edge pushes again with the public address.
                self.core.wave_needs_addresses.set(Some(dev)); // drained by wave_drought_tick (this fn holds only &self)
            } else {
                crate::logf!("WAVE: media aimed at {} — the answering device {}{}", addr, crate::fp(&dev), if proven.is_some() { ", where its signal came from" } else { "" });
            }
        }
        let wave_id8: [u8; 8] = wave_id[..8].try_into().unwrap();
        // Recording by default (docs/waves.md): the engine writes sealed records as the wave runs; the register below is what makes that durable across a crash.
        let (spool_param, ticket) = match crate::wave::spool::mint(&wave_id8) {
            Some((key, path, ticket)) => {
                // Record-by-default durability (Nick 2026-09-08): persist {key, peer, offer_osc} at wave START, so a battery death at 1h59m of a 2h wave recovers at next launch instead of vanishing (spool.rs recover_orphans; the RAM-only key was the old keep/delete model's "crash = delete").
                if let Some(c) = self.core.active_wave.as_ref() {
                    crate::wave::spool::persist_register(&wave_id8, &ticket, &c.peer_handle_hash, c.offer_osc);
                }
                (Some((key, path)), Some(ticket))
            }
            None => (None, None),
        };
        // No wave_id in the engine params — the media wire dropped it (the basket-derived key IS the wave identity; see packet.rs); the id's only job here is naming the spool above.
        crate::wave::set_wave_peer_device(self.core.active_wave.as_ref().and_then(|c| c.peer_device));
        crate::wave::set_wave_tx_addr(Some(addr));
        let handle = crate::wave::engine::start(crate::wave::engine::EngineParams {
            secret,
            we_are_origin,
            peer_addr: addr,
            spool: spool_param,
            cal: self.core.ringback_seeded_cal(),
            plaid_allowed: self.core.is_lan_for_plaid(addr),
            lan_prefixes: self.core.our_v6_prefixes(),
            slot: 0,
            group: None,
        });
        // A muted wave stays muted across an engine restart (a reconnect).
        handle.muted.store(self.wave_muted, std::sync::atomic::Ordering::Relaxed);
        (Some(handle), ticket)
    }

}

impl super::app_core::Core {
    /// SAVE BEAM VIDEO (Settings → Beam, off by default): open the wave's beam spool once, with our camera as track 0, and name each other track's person (`tracks`: 1 + receive slot, party). Nothing happens unless the user saves beam video.
    pub(super) fn arm_beam_video(&mut self, wave_id8: &[u8; 8], tracks: &[(u8, [u8; 32])]) {
        if !crate::wave::beam_settings::current().save_video {
            return;
        }
        use crate::wave::spool::{beam_record, BeamRecKind};
        if self.beam_ticket.is_none() {
            self.beam_ticket = crate::wave::spool::beam_arm(wave_id8);
            if self.beam_ticket.is_none() {
                return;
            }
            if let Some(us) = self.own_party_id() {
                beam_record(BeamRecKind::Party, 0, &us);
            }
        }
        for (t, p) in tracks {
            beam_record(BeamRecKind::Party, *t, p);
        }
    }

    /// LAN for the plaid gate (Nick 2026-09-13: "waves haven’t been switching to plaid"): the waves connect on the router's GLOBAL IPv6 even in the same room, so the private-v4-only test never armed plaid. Same rule as the wave screen's cyan ring — private/link-local v4, ULA/link-local v6, or a global v6 on OUR OWN /64.
    pub(super) fn is_lan_for_plaid(&self, a: std::net::SocketAddr) -> bool {
        crate::wave::engine::lan_class(a, &self.our_v6_prefixes())
    }

    /// Our global IPv6 /64s: every interface's (getifaddrs) and the reflexive's — what [`crate::wave::engine::lan_class`] compares a peer against, at the start and on every re-point.
    pub(super) fn our_v6_prefixes(&self) -> Vec<[u16; 4]> {
        let mut out: Vec<[u16; 4]> = Vec::new();
        let ours = crate::network::udp::own_interface_addrs().into_iter().map(|a| a.ip).chain(self.our_reflexive.map(|o| o.ip().to_canonical()));
        for ip in ours {
            if let std::net::IpAddr::V6(v6) = ip {
                let s = v6.segments();
                let p = [s[0], s[1], s[2], s[3]];
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        out
    }

    /// The engine's calibration seed: the stored voice profile, with the ringback probe's floor standing in only when nothing is stored (the probe measures the room while nobody talks, so it has no voiced level to give).
    fn ringback_seeded_cal(&self) -> Option<crate::wave::engine::CalSnapshot> {
        let stored = self.cal_snapshot();
        let Some(p) = crate::wave::ringback::take_probe() else {
            return stored;
        };
        crate::logf!(
            "WAVE: ringback probe — g {:.4} delay {}ms (conf {:?}, {} window(s)); stored voice profile {}",
            p.g_norm,
            p.delay_bins * 10,
            format!("{:?}", p.confidence),
            p.windows,
            if stored.is_some() { "present" } else { "absent" }
        );
        let floor = stored.as_ref().and_then(|c| c.floor).or(Some(p.floor).filter(|f| *f > 0.0));
        let voiced = stored.as_ref().and_then(|c| c.voiced);
        if voiced.is_none() && floor.is_none() {
            return None;
        }
        Some(crate::wave::engine::CalSnapshot { voiced, floor })
    }

    pub(super) fn contact_index_by_handle_hash(&self, hh: &[u8; 32]) -> Option<usize> {
        self.contacts.iter().position(|c| c.handle_hash == *hh)
    }
}

