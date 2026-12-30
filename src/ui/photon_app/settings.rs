//! Settings + profile — the update channel, avatar pin, profile publish, You-page fields, reaction recency, and settings persistence/push.

use super::*;

impl PhotonApp {
    /// Open settings page `p`: leaving a page clears its arms, a fresh page starts at the top, and each page refreshes what it shows (the rail's tap, the picker's, and a turn of the title arc on ferros all land here).
    pub(super) fn open_settings_page(&mut self, p: SettingsPage) {
        let p = &p;
        self.settings_picker = false;
        self.change_focus(None);
        // Leaving a page clears its selection/destructive-action arms (interaction-cleared).
        if *p != SettingsPage::Fleet {
            self.settings_fleet_selected = None;
            self.fleet_release_armed = None;
            self.fleet_lock_armed = None;
        }
        if *p != SettingsPage::Octopus {
            self.octopus_armed = None;
        }
        if *p != SettingsPage::Security {
            // An act still asked closes with its box (nothing sent), then the page is left: the armed wipe disarms and an ended act's line is said no more.
            if let Some(act) = self.security_asked() {
                self.security_ask_closed(act);
            }
            self.security_page.left();
            // A stranded unattended-confirm modal must not survive navigating away.
            self.unattended_confirm = None;
            self.unattended_confirm_failed = false;
        }
        // Fresh page starts at the top — a leftover scroll from a longer page would strand a short one mid-air.
        self.settings_content_scroll = 0.0;
        // Opening the You page reloads its field boxes from the current settings (fleet-synced state).
        if *p == SettingsPage::You {
            self.you_fields_loaded = false;
        }
        // Opening the Updates page auto-checks BOTH channels so each button shows its target version + colour.
        if *p == SettingsPage::Updates {
            self.core.update_checked = false;
            self.core.update_release = ChannelCheck::Idle;
            self.core.update_dev = ChannelCheck::Idle;
            self.core.check_update_channels();
        }
        // Opening the Fleet page refreshes the retired-device rows (chain history minus current members minus already-released brands).
        if *p == SettingsPage::Fleet {
            self.refresh_fleet_retired();
        }
        // Opening the Vault page snapshots the engine off-thread (the librarian's mailbox queues behind commits — never read it on the UI thread) and walks the in-memory rows for the space breakdown.
        if *p == SettingsPage::Vault {
            self.request_vault_stats();
            self.compute_vault_breakdown();
        }
        // Opening the Ideas page reloads the sent list and asks the worker for each one's status.
        if *p == SettingsPage::Ideas {
            self.load_my_gripes();
            self.refresh_gripe_states();
            self.refresh_public_gripes();
        }
        // Opening the Octopus page copies this device's phonebook and asks fgtw.org for its buckets and log.
        if *p == SettingsPage::Octopus {
            self.octopus_refresh();
        }
        // Opening the Wave page snapshots the profile list (the render reads a copy).
        if *p == SettingsPage::Wave {
            self.wave_profiles = self.core.voice_profiles();
        }
        // Navigating away abandons a rename in progress (Nick 2026-09-10): the box goes, nothing written.
        if self.fleet_rename.is_some() && self.state != AppState::Settings(*p) {
            self.fleet_rename = None;
            self.change_focus(None);
        }
        // Entering the Base page zeroes its live counter (the clock beside it is a pure function of now).
        if *p == SettingsPage::Dozenal && self.state != AppState::Settings(*p) {
            self.base_opened_osc = Some(vsf::eagle_time_oscillations());
        }
        self.state = AppState::Settings(*p);
    }
}

impl super::app_core::Core {
    /// Kick an off-thread update check against `channel`'s manifest; `apply` = install on any version DIFFERENCE (the Get-latest buttons — explicit channel hop, downgrade allowed by user intent), else report-only (the Check button). One op at a time.
    /// Ensure the shared update channel exists; return a fresh Sender clone for a worker thread.
    pub(super) fn update_sender(&mut self) -> std::sync::mpsc::Sender<UpdateEvent> {
        if self.update_tx.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            self.update_tx = Some(tx);
            self.update_rx = Some(rx);
        }
        self.update_tx.as_ref().unwrap().clone()
    }

    /// On Updates-page open: fetch BOTH channel manifests (report-only) so each button can show its target version + colour. Idempotent per visit via `update_checked`.
    /// Effective `updates.auto` (fleet-synced, born linked): absent = ON — the compiled default per docs/updates.md.
    pub(super) fn auto_updates_enabled(&self) -> bool {
        self.fleet_settings
            .as_ref()
            .and_then(|fs| fs.effective("updates.auto"))
            .and_then(crate::storage::fleet_settings::as_bool)
            .unwrap_or(true)
    }
}

impl PhotonApp {

    /// The AUTOMATIC update path (docs/updates.md): a jittered ~6–8h RELEASE-channel poll, gated by the `updates.auto` fleet setting (default ON). Any build — release or dev — that finds a NEWER RELEASE installs it thru the stamp window (Android: thru the installer session, idle and unmetered only). The DEV channel is never polled automatically, so a newer dev build is never installed on its own (Nick 2026-10-14: "if a release comes out that's newer and they have auto-update checked, update it! If a newer dev comes out, don't auto.").
    pub(super) fn drive_auto_update(&mut self) {
        if !self.network_reachable() || self.core.update_busy || !self.core.auto_updates_enabled() {
            return;
        }
        // Android: the FCM `updates` topic notice sets a one-shot flag from the messaging service; drain it only past the act-ability gates above so an offline/busy moment doesn't swallow it.
        #[cfg(target_os = "android")]
        if crate::platform::jni_android::check_fcm_update_notice() {
            crate::log("UPDATE: FCM release notice — manifest poll due now");
            self.core.next_update_check_osc = 1;
        }
        // A peer handed us a verified release manifest that offers a newer version (network/peer_release.rs): the check runs now with the manifest in hand, under the same policy as a poll's, and the host is not asked for a copy we already verified.
        if let Some((stamp, row)) = self.core.peer_release_due.take() {
            crate::logf!("UPDATE: a peer's signed release manifest offers {} — update check due now", row.version_string());
            self.on_auto_update_check(stamp, Some(row));
            return;
        }
        let now = vsf::eagle_time_oscillations();
        if self.core.next_update_check_osc == 0 {
            // First check a jittered minute-or-two after launch — let attest + the network settle first.
            self.core.next_update_check_osc =
                now + 60 * crate::OSC_PER_SEC + crate::jitter(60 * crate::OSC_PER_SEC);
            return;
        }
        if now < self.core.next_update_check_osc {
            return;
        }
        // 4h + jitter(4h) → a 6–8h cadence, de-synchronized across the fleet.
        self.core.next_update_check_osc =
            now + (4 * 3600 + crate::jitter(4 * 3600)) * crate::OSC_PER_SEC;
        let tx = self.core.update_sender();
        std::thread::spawn(move || {
            use crate::network::updates::{fetch_manifest_bytes_blocking, our_row, parse_manifest_stamped, Channel};
            match fetch_manifest_bytes_blocking(Channel::Release).and_then(|bytes| parse_manifest_stamped(&bytes, Channel::Release).map(|(stamp, rows)| (bytes, stamp, rows))) {
                Ok((bytes, stamp, rows)) => {
                    crate::log_err!(tx.send(UpdateEvent::AutoChecked(stamp, our_row(&rows))), "hand the auto update check to the UI");
                    hold_polled_release(&tx, bytes, stamp, rows);
                }
                Err(e) => crate::logf!("UPDATE: auto check failed ({}) — next cadence retries", e),
            }
        });
    }

    /// Policy for a finished automatic check: tuple-forward only (a downgrade is never automatic), then the stamp window `floor < t ≤ now` with the STAGED clock — system eagle time on the happy path, the nunc consensus verdict (conservative edge) consulted exactly when the check fails forward, a fresh consensus requested when none is in hand. Clearing all gates, the release installs — on a dev build too, which thereby lands back on the release channel; Android defers it while a wave or ceremony runs or the network is metered, and a standing band says it is waiting.
    pub(super) fn on_auto_update_check(
        &mut self,
        stamp_osc: i64,
        row: Option<crate::network::updates::ManifestRow>,
    ) {
        use crate::network::updates::{our_version, stamp_window, StampVerdict};
        let Some(row) = row else {
            return; // no artefact for this platform — nothing to move to
        };
        let ours = our_version();
        if row.version <= ours {
            return; // current or ahead — automatic never moves backward
        }
        let now_sys = vsf::eagle_time_oscillations();
        let verdict = match stamp_window(stamp_osc, now_sys) {
            StampVerdict::ForwardDated => match self.core.clock_consensus {
                // Honest-clock tiebreak: the LOWEST plausible now (offset minus the confidence half-width), so a lagging system clock delays an update rather than rejecting it, and a forward-dated stamp still can't slip in.
                // Already oscillations (the verdict stopped being rounded to seconds 2026-09-03) — no unit conversion here, or the tiebreak lands 1.4 billion times off.
                Some((offset, confidence)) => stamp_window(stamp_osc, now_sys + (offset - confidence)),
                None => {
                    crate::log("UPDATE: manifest ahead of the system clock and no consensus verdict in hand — requesting one, deferring");
                    #[cfg(not(target_os = "android"))]
                    if let Some(proxy) = self.core.event_proxy.clone() {
                        crate::network::spawn_clock_check(self.core.clock_check_tx.clone(), Some(proxy));
                    }
                    #[cfg(target_os = "android")]
                    crate::network::spawn_clock_check(self.core.clock_check_tx.clone(), None);
                    StampVerdict::ForwardDated
                }
            },
            v => v,
        };
        match verdict {
            StampVerdict::Stale => {
                crate::log("UPDATE: manifest stamp at/below this build's floor — replay or stale edge, ignored");
                return;
            }
            StampVerdict::ForwardDated => {
                crate::log(
                    "UPDATE: manifest is forward-dated — not yet (re-evaluated next cadence)",
                );
                return;
            }
            StampVerdict::Accept => {}
        }
        // A DEV build takes a newer RELEASE too (Nick 2026-10-14): the only automatic hop is forward onto release, never onto a newer dev (that channel is not polled). patch == 0 IS the release-build predicate: the version scheme guarantees a dev build never wears .0.
        let release_build = ours.2 == 0;
        // Android (Nick 2026-10-06, "that auto update would be very nice"): the APK is downloaded and staged here and handed to the PackageInstaller SESSION (PhotonActivity.installApk) — silent on Android 12+ once photon is its own installer of record (the first self-update is the one confirm tap that makes it so), the system confirm dialog otherwise. The install kills the process, so never mid-ceremony (a lost completion = era split, the 2026-09-10 lesson) or mid-wave, and never on a metered network; a deferred update is re-evaluated at a short cadence instead of the 6–8 h one.
        // The same hold as the swap: a live wave or a CLUTCH job still computing, never a stale per-contact flag.
        let android_busy = cfg!(target_os = "android") && self.update_swap_blocked();
        let android_metered = cfg!(target_os = "android") && crate::network::wfd::net_metered();
        if cfg!(not(target_os = "android")) || !(android_busy || android_metered) {
            crate::logf!(
                "UPDATE: auto-applying release {} over {} build (stamp window clear{})",
                row.version_string(),
                if release_build { "a release" } else { "a dev" },
                if cfg!(target_os = "android") { ", unmetered, idle — staging the APK for the installer session" } else { "" }
            );
            self.core.update_release = ChannelCheck::Ready(Some(row));
            self.update_pressed = false;
            self.spawn_update_apply(crate::network::updates::Channel::Release);
        } else {
            crate::logf!(
                "UPDATE: {} available — deferring the install ({}), re-checking soon",
                row.version_string(),
                if android_busy { "a wave or ceremony is in progress" } else { "metered network" }
            );
            self.core.next_update_check_osc = now_sys + (15 * 60 + crate::jitter(5 * 60)) * crate::OSC_PER_SEC;
            // A standing band, not a toast (Nick 2026-09-09): it stays until the update is on, and it stacks with the other bands.
            if self.update_toasted != Some(row.version) {
                self.update_toasted = Some(row.version);
                crate::logf!("UPDATE: {} available — standing band up", row.version_string());
            }
            self.core.update_available = Some(row.version);
        }
    }

}

impl super::app_core::Core {
    pub(super) fn check_update_channels(&mut self) {
        use crate::network::updates::Channel;
        self.update_checked = true;
        for channel in [Channel::Release, Channel::Dev] {
            let slot = match channel {
                Channel::Release => &mut self.update_release,
                Channel::Dev => &mut self.update_dev,
            };
            *slot = ChannelCheck::Checking;
            let tx = self.update_sender();
            std::thread::spawn(move || {
                use crate::network::updates::{fetch_manifest_bytes_blocking, fetch_release_notes_blocking, our_row, parse_manifest_stamped};
                let fetched = fetch_manifest_bytes_blocking(channel).and_then(|bytes| parse_manifest_stamped(&bytes, channel).map(|(stamp, rows)| (bytes, stamp, rows)));
                let result = fetched.as_ref().map(|(_, _, rows)| our_row(rows)).map_err(|e| e.clone());
                crate::log_err!(tx.send(UpdateEvent::Checked(channel, result)), "hand an update check to the UI");
                // A release manifest this check verified is held and passed on to the peers too, as the automatic poll's is.
                if let (Channel::Release, Ok((bytes, stamp, rows))) = (channel, fetched) {
                    hold_polled_release(&tx, bytes, stamp, rows);
                }
                // The release check also brings the published notes, so the page can say what's new in the release it offers.
                if channel == Channel::Release {
                    match fetch_release_notes_blocking() {
                        Ok(text) => {
                            crate::log_err!(tx.send(UpdateEvent::Notes(text)), "hand release notes to the UI");
                        }
                        Err(e) => crate::logf!("UPDATE: release notes fetch failed: {}", e),
                    }
                }
            });
        }
    }
}

impl PhotonApp {

    /// Button click: install the KNOWN row for `channel` (download → verify → swap/stage). No-op if that channel isn't Ready with an installable row, or an apply is already in flight.
    /// NEVER IN A WAVE (Nick 2026-11-04, after v141 killed a wave between Emma and Brittany five seconds in: "that is the definition of rude"): an update replaces the running process, so it waits while any wave, group wave or key ceremony is live on this device.
    /// The check-time gate (`on_auto_update_check`) only kept a download from STARTING in a wave; the download takes minutes and the swap came after, so this is asked again at the swap itself, on every platform.
    pub(super) fn update_swap_blocked(&self) -> bool {
        self.update_swap_blocker().is_some()
    }

    /// What holds an update swap right now, named for the log: a live wave, a live group wave, or CLUTCH computations not yet taken by this thread.
    /// The jobs, not the per-contact in-progress flags: those also mean "queued" and "waiting on the friend", and one that went stale held every device on a dev build for hours (2026-11-06).
    /// A job always ends and its result is saved on the drain that takes it, so waiting for it protects the completion (a lost one splits the era, 2026-09-10) without letting a stalled friend hold the update forever.
    pub(super) fn update_swap_blocker(&self) -> Option<String> {
        if self.core.active_wave.is_some() {
            return Some("a wave".into());
        }
        if self.core.group_wave.is_some() {
            return Some("a group wave".into());
        }
        if self.core.clutch_jobs_in_flight.get() > 0 {
            return Some(format!("{} key ceremony job(s) still computing", self.core.clutch_jobs_in_flight.get()));
        }
        // The person is here (a press, a key or a commit within ATTENTION_RECENCY): a swap under a hand reads as a crash (2026-11-30, Brittany's Windows device, seven seconds after her photon), so it waits for the lull the poke clock already measures.
        if self.last_poke.is_some_and(|t| t.elapsed() <= super::conversation::ATTENTION_RECENCY) {
            return Some("the person using it".into());
        }
        // A photon of ours sent within that same span and not yet acked: its retransmits ride this process; a restart re-serves it from the persisted tip, but later, and the person is watching for the tick.
        let since = vsf::eagle_time_oscillations() - super::conversation::ATTENTION_RECENCY.as_secs() as i64 * crate::OSC_PER_SEC;
        if self.core.friendship_chains.iter().any(|(_, c)| c.has_pending_since(since)) {
            return Some("a photon still unacked".into());
        }
        None
    }

    /// Android: hand the staged APK to the installer, or keep it parked. `screen` = the caller is the visible screen's frame poll; otherwise it is the background service's poll.
    /// The screen installs only an update the human pressed for; an automatic one goes from the service while no screen shows, so the swap happens in a pocket, never under a hand. The automatic one also waits out `update_swap_blocked`; a pressed one goes at once.
    #[cfg(target_os = "android")]
    pub fn take_apk_install(&mut self, screen: bool) -> Option<String> {
        // A press installs now, past the hold (Nick 2026-11-06: "manual update should just ... update"); only an automatic one waits for a free moment and no screen.
        if self.pending_apk_install.is_none() || (!self.pending_apk_manual && (self.update_swap_blocked() || screen)) {
            return None;
        }
        crate::logf!("UPDATE: handing the staged APK to the installer from the {}", if screen { "screen (the human pressed Update)" } else { "background service (no screen, no wave)" });
        self.pending_apk_install.take()
    }

    pub(super) fn spawn_update_apply(&mut self, channel: crate::network::updates::Channel) {
        if self.core.update_busy {
            return;
        }
        let row = match channel {
            crate::network::updates::Channel::Release => &self.core.update_release,
            crate::network::updates::Channel::Dev => &self.core.update_dev,
        };
        let ChannelCheck::Ready(Some(row)) = row else {
            return;
        };
        if row.version == crate::network::updates::our_version() {
            return; // already on it — the button is inert ("Already on …")
        }
        let row = row.clone();
        self.core.update_busy = true;
        self.core.update_active_dev = Some(matches!(channel, crate::network::updates::Channel::Dev));
        self.update_status = Some(
            tr(Msg::Installing { channel: channel.label(), ver: &dozenal_version_tuple(row.version) }).into_owned(),
        );
        crate::logf!(
            "UPDATE: applying {} {}",
            channel.label(),
            row.version_string()
        );
        let tx = self.core.update_sender();
        let wake = self.core.event_proxy.clone();
        std::thread::spawn(move || {
            // Progress rides the same channel, throttled to whole-percent changes (~100 events for a 40 MiB binary) so the wake path isn't an event storm. The tick drain renders it as the download bar.
            let last_pct = std::sync::atomic::AtomicU64::new(u64::MAX);
            let txp = tx.clone();
            let progress = move |done: u64, total: u64| {
                let pct = if total > 0 {
                    done * 100 / total
                } else {
                    done >> 20
                };
                if last_pct.swap(pct, std::sync::atomic::Ordering::Relaxed) != pct {
                    crate::log_err!(txp.send(UpdateEvent::Progress(done, total)), "hand update progress to the UI");
                    if let Some(w) = wake.as_ref() {
                        wake_ui(w);
                    }
                }
            };
            #[cfg(not(target_os = "android"))]
            {
                match crate::network::updates::apply_desktop_blocking(&row, channel, &progress) {
                    Ok(exe) => {
                        crate::log_err!(tx.send(UpdateEvent::Applied(exe)), "hand an applied update to the UI");
                    }
                    Err(e) => {
                        crate::log_err!(tx.send(UpdateEvent::ApplyFailed(e)), "hand an update failure to the UI");
                    }
                }
            }
            #[cfg(target_os = "android")]
            {
                match crate::network::updates::download_apk_blocking(&row, channel, &progress) {
                    Ok(path) => {
                        crate::log_err!(tx.send(UpdateEvent::ApkReady(path.to_string_lossy().into_owned())), "hand a staged APK to the UI");
                    }
                    Err(e) => {
                        crate::log_err!(tx.send(UpdateEvent::ApplyFailed(e)), "hand an update failure to the UI");
                    }
                }
            }
        });
    }

    /// Drain the update channel (called from tick): per-channel version state, apply status, staged-APK hand-off, re-exec flag.
    pub(super) fn drain_update_events(&mut self) -> bool {
        let Some(rx) = self.core.update_rx.as_ref() else {
            return false;
        };
        let mut changed = false;
        // Auto-check verdicts defer past the loop — the policy handler needs &mut self while `rx` borrows it.
        let mut auto_checked: Option<(i64, Option<crate::network::updates::ManifestRow>)> = None;
        // Verified release manifests likewise: taking one may send frames to peers.
        let mut releases_checked: Vec<([u8; 32], Option<[u8; 32]>, Result<crate::network::peer_release::HeldRelease, String>)> = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            changed = true;
            match ev {
                UpdateEvent::Notes(text) => {
                    self.core.update_notes = Some(text);
                }
                UpdateEvent::Checked(channel, result) => {
                    let state = match result {
                        Ok(row) => ChannelCheck::Ready(row),
                        Err(e) => {
                            // Read (log) the reason — otherwise the field is dead and the failure is invisible.
                            crate::logf!("UPDATE: {} check failed: {}", channel.label(), e);
                            ChannelCheck::Failed
                        }
                    };
                    // Log WHAT settled, not just that it did. "check settled" alone made the field case undiagnosable: a device sat three releases behind while reporting up-to-date, and nothing recorded whether the manifest it fetched was stale, the row was missing for the platform, or the compare itself was wrong.
                    if let ChannelCheck::Ready(row_opt) = &state {
                        let ours = crate::network::updates::our_version();
                        match row_opt {
                            Some(row) => {
                                let manifest_v = format!(
                                    "{}.{}.{}",
                                    row.version.0, row.version.1, row.version.2
                                );
                                let ours_v = format!("{}.{}.{}", ours.0, ours.1, ours.2);
                                let verdict = if row.version > ours {
                                    " → UPDATE AVAILABLE"
                                } else {
                                    ""
                                };
                                crate::logf!(
                                    "UPDATE: {} check settled — manifest has {}, running {}{}",
                                    channel.label(),
                                    manifest_v,
                                    ours_v,
                                    verdict
                                );
                            }
                            None => crate::logf!(
                                "UPDATE: {} check settled — no artefact row for this platform",
                                channel.label()
                            ),
                        }
                    } else {
                        crate::logf!("UPDATE: {} check settled (failed)", channel.label());
                    }
                    match channel {
                        crate::network::updates::Channel::Release => self.core.update_release = state,
                        crate::network::updates::Channel::Dev => self.core.update_dev = state,
                    }
                }
                UpdateEvent::AutoChecked(stamp, row) => {
                    auto_checked = Some((stamp, row));
                }
                UpdateEvent::ReleaseChecked { hash, from, result } => {
                    releases_checked.push((hash, from, result));
                }
                UpdateEvent::Progress(done, total) => {
                    // done == total (or the stream just ended on an unknown length) flips the label to the verify/swap phase.
                    self.core.update_progress = Some((done, total));
                    self.update_status = None; // the bar IS the status while a download runs
                }
                #[cfg(not(target_os = "android"))]
                UpdateEvent::Applied(exe) => {
                    self.core.update_busy = false;
                    self.core.update_progress = None;
                    self.update_status = Some(tr(Msg::UpdatedRestarting).into_owned());
                    // An automatic apply says so where the person is looking, since the restart that follows (held for a lull, update_swap_blocker) is otherwise a window vanishing.
                    if !self.update_pressed {
                        self.core.events.push(super::app_core::CoreEvent::Toast(tr(Msg::UpdatedRestarting).into_owned()));
                    }
                    self.core.update_available = None;
                    self.core.update_reexec = Some(exe);
                }
                #[cfg(target_os = "android")]
                UpdateEvent::ApkReady(path) => {
                    self.core.update_busy = false;
                    self.core.update_progress = None;
                    self.update_status = Some(tr(Msg::DownloadedConfirm).into_owned());
                    self.pending_apk_install = Some(path);
                    self.pending_apk_manual = self.update_pressed;
                }
                UpdateEvent::ApplyFailed(e) => {
                    self.core.update_busy = false;
                    self.core.update_progress = None;
                    self.update_status = Some(tr(Msg::UpdateFailed(&e)).into_owned());
                    crate::logf!("UPDATE: apply failed: {}", e);
                }
            }
        }
        if let Some((stamp, row)) = auto_checked {
            self.on_auto_update_check(stamp, row);
        }
        for (hash, from, result) in releases_checked {
            self.core.take_release_checked(hash, from, result);
        }
        changed
    }

    // (The MINTING ensure_avatar_pin is deliberately gone. It existed to guarantee a pin at publish time, and its authoritative-pull gate was still one drain-ordering hazard wide: inside ensure_fleet_settings' lazy load it minted 4ms before the merge delivered the fleet's real pin, which then lost LWW to the mint — every wiped boot, forever. A pin is born in exactly one place now: the avatar-set rotation, where an image actually stands behind it.)

}

impl super::app_core::Core {
    /// The avatar pin as it stands, WITHOUT minting one — the serve path runs inside the drain's immutable borrows, and a peer's request is never a reason to create a pin (no pin means no avatar to serve anyway).
    pub(super) fn ensure_avatar_pin_readonly(&self) -> Option<[u8; 64]> {
        let v = self
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.effective("profile.avatar_pin"))
            .and_then(crate::storage::fleet_settings::as_bytes)?;
        (v.len() == 64).then(|| {
            let mut p = [0u8; 64];
            p.copy_from_slice(&v);
            p
        })
    }
}

impl PhotonApp {

    /// Push our avatar pin into the status thread's pong slot, so friends receive the friend-gated avatar capability on their next ping cycle. Called on avatar set, on settings load, and when a sibling's merged edit lands.
    pub(super) fn publish_avatar_pin(&mut self) {
        // READONLY, deliberately: publishing must never mint. The minting variant ran inside ensure_fleet_settings' lazy load — 4ms BEFORE the fstate merge delivered the slot's real pin, which then lost LWW to the mint it had just enabled. Every wiped boot re-minted, the wall copy stayed one pin behind, and the avatar never recovered (caught by the FSTATE fingerprints, 2026-08-02). A pin now exists ONLY when an avatar set rotates one in — a pin with no image behind it was never worth announcing.
        self.core.publish_profile_records();
        if let Some(pin) = self.core.ensure_avatar_pin_readonly() {
            crate::network::status::set_avatar_pin(&pin);
            // A new pin is a new avatar: every contact hears it now, not at its next ping (docs/phonebook-web.md "Changes travel to the people who care").
            if self.core.published_pin.replace(pin).is_some_and(|old| old != pin) {
                self.announce_profile();
            }
        }
    }

    /// Rotate the avatar bearer pin WITHOUT a new image — the removal-heal follow-up (braid.md §14.2). The pin is a bearer credential (AES key ‖ wall lookup) held at rest by friends and the whole fleet, and it otherwise rotates only on an avatar CHANGE — so a departed device would keep fetching + decrypting the avatar forever. Mirrors `set_avatar_from_file`'s rotate-on-set half: mint + set + publish + stamp-bump on the UI thread (the stamp makes siblings refetch, since the old wall slot is about to die), then re-upload the vault-cached avatar under the new pin and delete the old slot off-thread. Skips — pin left standing — when there's no pin at rest (nothing to revoke) or no vault copy to re-upload (deleting the wall blob without a replacement would blank the avatar fleet-wide; the next avatar set/sync closes it). Same accepted ordering as set: the new pin is announced before the upload lands, so an upload failure leaves a dangling pin that heals on the next set.
    pub(super) fn rotate_avatar_pin(&mut self) {
        let Some(identity_seed) = self.core.messenger_root() else {
            return;
        };
        let (Some(storage), Some(kp), Some(hp)) = (
            self.core.storage.clone(),
            self.core.device_keypair.clone(),
            self.core.our_handle_proof(),
        ) else {
            return;
        };
        let Some(old_pin) = self
            .core
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.effective("profile.avatar_pin"))
            .and_then(crate::storage::fleet_settings::as_bytes)
            .filter(|v| v.len() == 64)
            .map(|v| {
                let mut p = [0u8; 64];
                p.copy_from_slice(&v);
                p
            })
        else {
            return; // no pin at rest = no bearer credential to revoke
        };
        let have_local = matches!(
            storage.read_addr(&crate::storage::vault_key("avatar", &identity_seed)),
            Ok(Some(_))
        );
        if !have_local {
            crate::log("AVATAR: pin rotate skipped — no vault copy to re-upload yet (next avatar set/sync closes it)");
            return;
        }
        let mut new_pin = [0u8; 64];
        {
            use rand::RngCore;
            rand::thread_rng().fill_bytes(&mut new_pin);
        }
        self.core.settings_set("profile.avatar_pin", vsf::VsfType::hR(new_pin.to_vec()));
        self.publish_avatar_pin();
        self.core.settings_set(
            "profile.avatar_ts",
            vsf::VsfType::e(vsf::types::EtType::e6(vsf::eagle_time_oscillations())),
        );
        // The re-upload rides the current preferred name (the wall blob carries both slots under the new pin).
        let our_name = self
            .core
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.effective("profile.name"))
            .and_then(crate::storage::fleet_settings::as_text)
            .filter(|n| !n.is_empty());
        std::thread::spawn(move || {
            crate::platform::lower_this_thread();
            match crate::ui::avatar::upload_avatar_from_seed(&kp.secret, &identity_seed, &new_pin, &hp, our_name.as_deref(), &storage) {
                Ok(_) => {
                    crate::log("AVATAR: re-uploaded under the rotated pin (removal heal)");
                    let sk = ed25519_dalek::SigningKey::from_bytes(kp.secret.as_bytes());
                    match crate::ui::avatar::delete_avatar_blocking(&sk, &identity_seed, &old_pin) {
                        Ok(()) => crate::log("AVATAR: old wall slot deleted — departed device's pin is dead"),
                        Err(e) => crate::logf!("AVATAR: old slot delete failed (orphan blob remains): {}", e),
                    }
                }
                Err(e) => crate::logf!("AVATAR: pin-rotate upload failed (old slot left serving, pin dangling until the next set): {}", e),
            }
        });
    }

    /// Push our `profile.name` into the status thread's pong slot, so every friend's next ping cycle carries the current name (the always-granted slot). Called on settings load, on Update, and when a sibling's merged edit lands.
    pub(super) fn publish_profile_name(&mut self) {
        let name = self
            .core
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.effective("profile.name"))
            .and_then(crate::storage::fleet_settings::as_text)
            .unwrap_or_default();
        crate::network::status::set_profile_name(&name);
        self.core.publish_profile_records();
        if self.core.published_name.replace(name.clone()).is_some_and(|old| old != name) {
            self.announce_profile();
        }
    }

}

impl super::app_core::Core {
    /// Our own name and avatar pin as owner-signed records (fgtw FLOWS.md "Profile" P1), kept in step with the fleet settings and handed to the status thread, whose pongs carry them beside the bare fields.
    /// Called wherever the name or pin is published: on settings load, on our own edits, and when a sibling's merged settings land.
    pub(super) fn publish_profile_records(&mut self) {
        // Our name or picture moved: the carried document holds both.
        super::card::owe();
        use fgtw::profile::Field;
        let value_of = |fs: &crate::storage::fleet_settings::FleetSettings, key: &str| fs.effective(key).cloned();
        let Some((name, pin)) = self.fleet_settings.as_ref().map(|fs| (value_of(fs, "profile.name"), value_of(fs, "profile.avatar_pin"))) else {
            return;
        };
        let mut records = Vec::new();
        if let Some(name) = name.as_ref().and_then(crate::storage::fleet_settings::as_text) {
            records.extend(self.ensure_own_record(Field::Name, "profile.name", name.into_bytes()));
        }
        // WHY: the same 64-byte gate ensure_avatar_pin_readonly applies; a settings value of another length is no pin, and a record of it would be refused by every receiver (Contact::offer_profile_record).
        if let Some(pin) = pin.as_ref().and_then(crate::storage::fleet_settings::as_bytes).filter(|p| p.len() == 64) {
            records.extend(self.ensure_own_record(Field::AvatarPin, "profile.avatar_pin", pin));
        }
        crate::network::status::set_profile_records(records);
        // SELF owed: one of our own fields is newer here than what the identity space last said (an edit on this device, a sibling's merged edit, a fresh load), so a settle carries it there. A field SELF never held is owed only when it says something; an empty one would ask a settle that changes nothing.
        if !self.alias_alone() {
            if self_owed_by(&self.own_profile_stamped(), &self.self_settled) {
                self.self_owed = true;
                self.spawn_alias_settle("our profile changed");
            }
        }
    }

    /// Our own name and avatar pin as the fleet settings hold them, each with the stamp it was set at: what a settle offers the identity space's SELF (network/fgtw/alias.rs settle).
    pub(super) fn own_profile_stamped(&self) -> Vec<(fgtw::profile::Field, Vec<u8>, i64)> {
        use crate::storage::fleet_settings::{as_bytes, as_text};
        use fgtw::profile::Field;
        let Some(fs) = self.fleet_settings.as_ref() else {
            return Vec::new();
        };
        let mut own = Vec::new();
        if let (Some(name), Some(at)) = (fs.effective("profile.name").and_then(as_text), fs.effective_stamp("profile.name")) {
            own.push((Field::Name, name.into_bytes(), at));
        }
        // WHY: the same 64-byte gate ensure_avatar_pin_readonly applies; a settings value of another length is no pin, and set_own refuses it.
        if let (Some(pin), Some(at)) = (fs.effective("profile.avatar_pin").and_then(as_bytes).filter(|p| p.len() == 64), fs.effective_stamp("profile.avatar_pin")) {
            own.push((Field::AvatarPin, pin, at));
        }
        own
    }
}

impl PhotonApp {

    /// Take SELF's values where they are newer than our own settings, written at SELF's stamp so a record signed from either carries the same revision; then what a sibling's merged profile edit does follows (devices.rs: the You page reloads, the name and pin publish, the picture syncs).
    pub(super) fn adopt_self(&mut self, own: Vec<(fgtw::profile::Field, Vec<u8>, i64)>) {
        use fgtw::profile::Field;
        if !self.core.ensure_fleet_settings() {
            return;
        }
        let (mut name_moved, mut pin_moved) = (false, false);
        for (field, value, at) in own {
            let key = match field {
                Field::Name => "profile.name",
                Field::AvatarPin => "profile.avatar_pin",
            };
            // ensure_fleet_settings above made it.
            let fs = self.core.fleet_settings.as_mut().unwrap();
            if fs.effective_stamp(key).is_some_and(|held| held >= at) {
                continue;
            }
            let typed = match field {
                Field::Name => match String::from_utf8(value) {
                    Ok(s) => vsf::VsfType::x(s),
                    Err(_) => continue,
                },
                // Photon removes no avatar (a pin is only ever replaced by a new picture), so a cleared avatar from another keeper of the identity is left as it is here.
                Field::AvatarPin if value.is_empty() => {
                    crate::logf!("PROFILE: SELF cleared our avatar at {}; Photon keeps its picture (it has no removal)", at);
                    continue;
                }
                Field::AvatarPin => vsf::VsfType::hR(value),
            };
            if fs.set(key, typed, at) {
                crate::logf!("PROFILE: our {} taken from SELF (set at {})", field.label(), at);
                match field {
                    Field::Name => name_moved = true,
                    Field::AvatarPin => pin_moved = true,
                }
            }
        }
        if !name_moved && !pin_moved {
            return;
        }
        self.core.persist_and_push_settings();
        self.you_fields_loaded = false;
        self.publish_profile_name();
        self.publish_avatar_pin();
        if pin_moved {
            self.core.spawn_avatar_sync();
            self.want_own_avatar_from_siblings();
        }
    }

}

impl super::app_core::Core {
    /// The fleet-settings key our own record for `field` lives under, beside the bare value, so every device of ours carries the one signed copy, revision and all.
    pub(super) fn own_record_key(field: fgtw::profile::Field) -> &'static str {
        match field {
            fgtw::profile::Field::Name => "profile_record.name",
            fgtw::profile::Field::AvatarPin => "profile_record.avatar_pin",
        }
    }

    /// Our own record for `field`, in step with `value` (the fleet settings' `value_key`): a held record for that value is kept as it is, whichever of our devices signed it, its revision unchanged; a held record newer than the value is kept too.
    /// Otherwise our IDENTITY signs one whose revision is the moment the value was set (the setting's own stamp, never a later one) and keeps it in the fleet settings at that same stamp.
    /// None while there is no identity or value yet.
    fn ensure_own_record(&mut self, field: fgtw::profile::Field, value_key: &str, value: Vec<u8>) -> Option<fgtw::profile::ProfileRecord> {
        use fgtw::profile::ProfileRecord;
        let hp = self.our_handle_proof()?;
        let identity_seed = self.session.as_ref().map(|s| s.identity_seed)?;
        let key = Self::own_record_key(field);
        let fs = self.fleet_settings.as_ref()?;
        let set_at = fs.effective_stamp(value_key)?;
        let held = fs.effective(key).and_then(|v| ProfileRecord::from_value(v).ok()).filter(|r| r.subject == hp && r.field == field);
        if let Some(h) = held.filter(|h| h.value == value || h.rev >= set_at) {
            return Some(h);
        }
        // Signed by OUR IDENTITY (fgtw sign_as_identity), not this device: the record then stays valid for every contact through any device rotation or ownership change (owner, 2026-11-26) — a device-signed one lapsed the moment this device's root rotated, which is what made the fleet forget names. Envelope tier (Ed25519 + Falcon, ~730 bytes) so it still rides a pong in one datagram; SPHINCS+ stays off the wire. A contact on a build that predates the identity-accept rule falls back to the pong's bare name slot, still sent, so nothing regresses there.
        let rec = ProfileRecord::sign_as_identity(&identity_seed, &hp, field, value, set_at);
        crate::logf!("PROFILE: own {} record signed at revision {}", field.label(), set_at);
        if self.fleet_settings.as_mut()?.set(key, rec.to_value(), set_at) {
            self.persist_and_push_settings();
        }
        Some(rec)
    }
}

impl PhotonApp {

    /// A profile change (avatar or name) goes to every contact now: each contact device is owed one announce pong, the unsolicited pong whose sealed tail carries the name and the avatar pin, and a ping round goes out at once to deliver it.
    pub(super) fn announce_profile(&mut self) {
        let devices: Vec<[u8; 32]> = self.core.contacts.iter().filter_map(|c| c.public_identity.as_ref().map(|d| *d.as_bytes())).collect();
        crate::logf!("PROFILE: changed — announcing to {} contact device(s)", devices.len());
        for d in devices {
            self.core.profile_announce.insert(d);
        }
        self.ping_contacts();
    }

    /// Read the notification preferences from the settings layer into their checkboxes and the process-wide flags the notifiers read (absent = ON).
    pub(super) fn sync_notify_prefs(&mut self) {
        let pref = |key: &str| self.core.fleet_settings.as_ref().and_then(|fs| fs.effective(key)).and_then(crate::storage::fleet_settings::as_bool).unwrap_or(true);
        let (chime, vib_msg, ring_wave, vib_wave) = (pref("notify.chime"), pref("notify.vibrate_msg"), pref("notify.ring_wave"), pref("notify.vibrate_wave"));
        crate::platform::notify_prefs::set(chime, vib_msg, vib_wave);
        for (cb, on) in [(self.settings_chime_check.as_mut(), chime), (self.settings_vibrate_msg_check.as_mut(), vib_msg), (self.settings_ring_wave_check.as_mut(), ring_wave), (self.settings_vibrate_wave_check.as_mut(), vib_wave)] {
            if let Some(cb) = cb {
                cb.set_checked(on);
            }
        }
    }

    /// Mirror the settings layer into the widgets that display it (after a load or an adopted fleet merge). updates.auto defaults ON until a value exists (the compiled default per docs/updates.md).
    pub(super) fn apply_settings_to_ui(&mut self) {
        let auto = self
            .core
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.effective("updates.auto"))
            .and_then(crate::storage::fleet_settings::as_bool)
            .unwrap_or(true);
        if let Some(cb) = self.settings_autoupdate_check.as_mut() {
            cb.set_checked(auto);
        }
        // The number base and the language are the person's, kept in their identity space (fgtw::prefs) for every app of theirs; Photon follows them (owner 2026-11-22).
        // A host that says either (ferros: the device's own setting) decides it over the space.
        // Until the space has been read or holds one, what the fleet settings kept is shown (legacy_display_prefs, under its dated pin); with neither, the base is the house default dozenal and the language is the OS's, shown and never written.
        let (legacy_base, legacy_lang) = self.core.legacy_display_prefs();
        let base = crate::host_base().or_else(|| self.core.space_prefs.base.or(legacy_base.map(|(b, _)| b)).and_then(|b| crate::NumBase::from_radix(b as u64))).unwrap_or(crate::NumBase::Dozenal);
        if crate::num_base() != base {
            crate::logf!("SETTINGS: base → {}", base.radix());
        }
        crate::set_num_base(base);
        let lang = crate::host_lang()
            .or_else(|| self.core.space_prefs.lang.or(legacy_lang.map(|(l, _)| l)).and_then(crate::ui::lang::Lang::from_iso))
            .or_else(|| crate::platform::locale::os_language().and_then(|c| crate::ui::lang::Lang::from_code(&c)));
        if let Some(l) = lang.filter(|l| *l != crate::ui::lang::lang()) {
            crate::logf!("SETTINGS: language → {}", l.code());
            crate::ui::lang::set_lang(l);
        }
        // Hard logs: DEVICE-LOCAL (an investigation concerns one piece of hardware — never the fleet global) and self-expiring; the stored value is the ARM TIME, the sink owns the 24h window, and the checkbox displays the sink's verdict so the two can't disagree.
        let armed_at = self
            .core
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.device_local("logs.hard"))
            .and_then(crate::storage::fleet_settings::as_osc)
            .filter(|t| *t > 0);
        crate::set_hard_logs(armed_at);
        if let Some(cb) = self.settings_hardlogs_check.as_mut() {
            cb.set_checked(crate::hard_logs_active());
        }
        self.core.load_release_when_copied();
        self.core.load_space_evicted();
        // Hold every wave here: device-local, absent = ON (replication is the default; a watch opts out).
        self.wave_hold = self
            .core
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.device_local("waves.hold"))
            .and_then(crate::storage::fleet_settings::as_bool)
            .unwrap_or(true);
        if let Some(cb) = self.settings_wave_hold_check.as_mut() {
            cb.set_checked(self.wave_hold);
        }
        self.load_ideas_ticker();
        self.core.load_bridge_shell();
        self.core.load_remote_shell();
        self.core.load_bridge_root();
        // The remembered mic / speaker / camera picks (device-local): the next wave and beam open them.
        self.core.apply_device_picks();
        // Settings → Beam (per device unless it follows the fleet) into the senders.
        self.load_beam_settings();
        // The Vault page's limits (keep.rs; per device unless it follows the fleet): a change trims.
        self.load_keep_settings();
        // The phone's voice processing: device-local, absent = OFF.
        // Absent = OFF on the phone (the raw earpiece sounds best and runs 50 ms sooner), ON on the Mac (Nick 2026-10-03: a MacBook's mic is next to its speakers; the unit's gain control is off there, so nothing of ours is lost).
        let voice_dsp = self
            .core
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.device_local("waves.voice_dsp"))
            .and_then(crate::storage::fleet_settings::as_bool)
            .unwrap_or(cfg!(target_os = "macos"));
        crate::platform::audio::VOICE_DSP.store(voice_dsp, std::sync::atomic::Ordering::Relaxed);
        if let Some(cb) = self.settings_voice_dsp_check.as_mut() {
            cb.set_checked(voice_dsp);
        }
        // A wave is a call to Android: device-local, absent = ON (Nick 2026-11-01).
        let in_call = self
            .core
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.device_local("waves.in_call"))
            .and_then(crate::storage::fleet_settings::as_bool)
            .unwrap_or(true);
        crate::platform::audio::IN_CALL_MODE.store(in_call, std::sync::atomic::Ordering::Relaxed);
        if let Some(cb) = self.settings_in_call_check.as_mut() {
            cb.set_checked(in_call);
        }
        // The earpiece trim (device-local, stops; absent = 0) applied live.
        let trim = self
            .core
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.device_local("audio.rx.trim"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0) as i32;
        crate::platform::audio::set_rx_trim_stops(trim);
        // The user's own output and its volumes (device-local): the wave starts where they last picked, at the level they last set on each route.
        if let Some(fs) = self.core.fleet_settings.as_ref() {
            let picked = fs.device_local("audio.route").and_then(|v| match v {
                vsf::VsfType::x(s) => Some(s.clone()),
                _ => None,
            });
            crate::platform::audio::set_picked_route(picked);
            let mut vols = crate::linear_map::SortedMap::new();
            if let Some(dev) = fs.devices.iter().find(|d| d.device_pubkey == fs.our_device) {
                for e in &dev.entries {
                    if let (Some(k), Some(v)) = (e.key.strip_prefix("audio.vol."), e.value.as_i64()) {
                        vols.insert(k.to_string(), v as i32);
                    }
                }
            }
            crate::platform::audio::set_route_volumes(vols);
        }
        // Show edit history: linked (a view preference follows the person), absent = OFF — today's clean look until opted in.
        self.chat_history = self
            .core
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.effective("chat.history"))
            .and_then(crate::storage::fleet_settings::as_bool)
            .unwrap_or(false);
        if let Some(cb) = self.settings_history_check.as_mut() {
            cb.set_checked(self.chat_history);
        }
        // The notification preferences (absent = ON): the checkboxes show what is saved, and every notifier reads the same flags.
        self.sync_notify_prefs();
        // Restore THIS DEVICE'S persisted zoom (display.zoom, f32 LE bytes — binary at rest), device-local ONLY: never the fleet global. Zoom is monitor ergonomics, so a device that has never set one keeps the default rather than adopting another screen's value — reading it thru `effective` is what made a fresh device jump to a 4K desktop's zoom seconds after launch. Handed to the host as a one-shot absolute request; applies exactly like a user zoom.
        // ONCE per process, and only at load. `apply_settings_to_ui` also runs after EVERY fleet merge that changed anything, and the fleet poll fires every ~15s -- so without this guard the stored zoom was re-applied on a timer, stomping whatever the window was actually at. That is the "scaling elements go half size a few moments after the contacts show up" report: the first pull after contacts load re-armed the restore, and every pull after it did so again. A restore is a startup action, not a steady-state one; the host applies it exactly like a user zoom and the user must stay in control after that.
        if !self.zoom_restored {
            if let Some(ru) = self
                .core
                .fleet_settings
                .as_ref()
                .and_then(|fs| fs.device_local("display.zoom"))
                .and_then(crate::storage::fleet_settings::as_f32)
                .filter(|ru| ru.is_finite() && *ru > 0.0)
            {
                self.pending_zoom_restore = Some(ru);
                crate::logf!("SETTINGS: restoring device zoom = {} (one-shot)", ru);
            }
            // Window geometry rides the same one-shot: two typed PAIRS (display.window.pos t_i5[x,y], .size t_u5[w,h] — fluor window_rect desktop units), device-local like zoom. Pos and size are atomic pairs (a move never changes just an x), so each is one value that reads as itself in the inspector. The host clamps into live surfaces at apply, so a rect from an unplugged monitor snaps back on-screen.
            {
                use crate::storage::fleet_settings::{as_i32_pair, as_u32_pair};
                let pos = self.core.fleet_settings.as_ref().and_then(|fs| fs.device_local("display.window.pos")).and_then(as_i32_pair);
                let size = self.core.fleet_settings.as_ref().and_then(|fs| fs.device_local("display.window.size")).and_then(as_u32_pair);
                if let (Some((x, y)), Some((w, h))) = (pos, size) {
                    if w > 0 && h > 0 {
                        self.pending_geometry_restore = Some((x, y, w, h));
                        crate::logf!("SETTINGS: restoring window geometry ({} , {}) {}x{} (one-shot)", x, y, w, h);
                    }
                }
            }
            // Armed even when nothing was stored: a device with no saved zoom must not have a LATER fleet merge start restoring one mid-session either.
            self.zoom_restored = true;
        }
    }

}

impl super::app_core::Core {
    /// Persist the settled window geometry as this DEVICE's two typed pairs — display.window.pos (t_i5 [x,y]) + .size (t_u5 [w,h]), fluor `window_rect` GLOBAL desktop units. Fed by the host's once-per-gesture settle hook (drag-move release / resize-drag end), so no dirty tracking exists. Device-local and UNLINKED like zoom: where a window sits is monitor ergonomics, never fleet-global — but still mirrored thru the fleet's device maps like every device setting.
    pub(super) fn save_window_geometry(&mut self, x: i32, y: i32, w: u32, h: u32) {
        if !self.ensure_fleet_settings() {
            return;
        }
        use vsf::types::Tensor;
        use vsf::VsfType;
        let now = vsf::eagle_time_oscillations();
        let fs = self.fleet_settings.as_mut().unwrap();
        let mut changed = false;
        for (k, v) in [
            ("display.window.pos", VsfType::t_i5(Tensor::new(vec![2], vec![x, y]))),
            ("display.window.size", VsfType::t_u5(Tensor::new(vec![2], vec![w, h]))),
        ] {
            if fs.linked(k) {
                fs.set_link(k, false, now);
            }
            changed |= fs.set(k, v, now);
        }
        if changed {
            crate::logf!("SETTINGS: display.window = ({},{}) {}x{} (device-local)", x, y, w, h);
            self.persist_and_push_settings();
        }
    }

    /// Persist the settled zoom as this DEVICE's `display.zoom` (docs/global-vault.md model: per-device value, so it's UNLINKED — zoom is monitor ergonomics, never fleet-global — but still mirrored thru the fleet's device maps like every device setting). f32 LE bytes: binary at rest.
    pub(super) fn save_zoom_setting(&mut self, ru: f32) {
        if !self.ensure_fleet_settings() {
            return;
        }
        let now = vsf::eagle_time_oscillations();
        let fs = self.fleet_settings.as_mut().unwrap();
        if fs.linked("display.zoom") {
            fs.set_link("display.zoom", false, now);
        }
        if fs.set("display.zoom", vsf::VsfType::f5(ru), now) {
            crate::logf!("SETTINGS: display.zoom = {} (device-local)", ru);
            self.persist_and_push_settings();
        }
    }

    /// The person chose a number base or a language here: kept as what the space holds from now, and written into the identity space off the UI thread (fgtw::prefs), whose settle carries it to fgtw.org and every sibling.
    /// With no session or fleet key (not signed in, or ferros's Photon, whose host says both) the choice lasts for this run and nothing is written.
    pub(super) fn set_pref(&mut self, want: crate::network::fgtw::alias::Prefs) {
        self.space_prefs.base = want.base.or(self.space_prefs.base);
        self.space_prefs.lang = want.lang.or(self.space_prefs.lang);
        let (Some(kp), Some(session), Some(fleet_key)) = (self.device_keypair.clone(), self.session.clone(), self.fleet_key_cached()) else { return };
        let me = kp.public.to_bytes();
        let wake = self.event_proxy.clone();
        std::thread::spawn(move || match crate::network::fgtw::alias::set_prefs(&session.identity_seed, &fleet_key, &me, want) {
            Ok(changed) => {
                crate::logf!("SETTINGS: the person's {} into the identity space ({})", if want.base.is_some() { "number base" } else { "language" }, if changed { "written" } else { "already held" });
                if let Some(w) = wake.as_ref() {
                    super::wake_ui(w);
                }
            }
            Err(e) => crate::logf!("SETTINGS: the choice did not reach the identity space ({})", e),
        });
    }

    /// The number base and language Photon's own fleet settings kept before both moved to the identity space, each with the stamp it was set at: `display.base` (the radix), a still older fleet's `display.dozenal` bool, and `display.lang` (the language's code as text).
    /// MIGRATION-EXPIRES: 2027-02-01. Read to move each into the space once (alias.rs seed_prefs) and to show it until the space has been read; nothing writes these keys any more.
    pub(super) fn legacy_display_prefs(&self) -> (Option<(u8, i64)>, Option<([u8; 3], i64)>) {
        use crate::storage::fleet_settings::{as_bool, as_text};
        let Some(fs) = self.fleet_settings.as_ref() else {
            return (None, None);
        };
        let base = fs
            .effective("display.base")
            .and_then(|v| v.as_u64())
            .and_then(crate::NumBase::from_radix)
            .zip(fs.effective_stamp("display.base"))
            .or_else(|| fs.effective("display.dozenal").and_then(as_bool).map(|d| if d { crate::NumBase::Dozenal } else { crate::NumBase::Arabic }).zip(fs.effective_stamp("display.dozenal")))
            .map(|(b, at)| (b as u8, at));
        let lang = fs.effective("display.lang").and_then(as_text).and_then(|c| crate::ui::lang::Lang::from_code(&c)).zip(fs.effective_stamp("display.lang")).map(|(l, at)| (l.iso(), at));
        (base, lang)
    }
}

impl PhotonApp {

    /// Commit the Fleet page's inline machine rename: write `fleet.name.<pkhex>` fleet-LINKED (default link state — a rename made anywhere shows on every device) and drop the box. Empty/whitespace = clear back to the deterministic two-word default (machine_name treats empty as unset).
    pub(super) fn commit_fleet_rename(&mut self) {
        let Some((pk, tb)) = self.fleet_rename.take() else {
            return;
        };
        self.change_focus(None);
        if !self.core.ensure_fleet_settings() {
            return;
        }
        let name: String = tb.chars.iter().collect::<String>().trim().to_string();
        let now = vsf::eagle_time_oscillations();
        let key = format!("fleet.name.{}", hex::encode(pk));
        let fs = self.core.fleet_settings.as_mut().unwrap();
        if fs.set(&key, vsf::VsfType::x(name.clone()), now) {
            crate::logf!("SETTINGS: {} = \"{}\" (machine name, fleet-linked)", key, name);
            self.core.persist_and_push_settings();
        }
    }

}

impl super::app_core::Core {
    /// A device keeps its name through a key move (Nick 2026-11-08: "the names got fucked"): the chain holds each key's plate, the hardware's public name, so a current member with no name of its own takes the name its plate wore under an earlier key.
    /// Writes only a missing name, fleet-linked like a rename, so a name the owner gives the new key is never overwritten; a key whose plate the chain never heard keeps its default until renamed.
    pub(super) fn carry_machine_names_by_plate(&mut self) {
        let Some(hp) = self.our_handle_proof() else {
            return;
        };
        let Some(chain) = crate::network::fgtw::fleet::held_chain(&hp) else {
            return;
        };
        let (Ok(plates), Ok(members)) = (chain.plates(), chain.fold()) else {
            return;
        };
        if !self.ensure_fleet_settings() {
            return;
        }
        let named = |fs: &crate::storage::fleet_settings::FleetSettings, dev: &[u8; 32]| match fs.effective(&format!("fleet.name.{}", hex::encode(dev))) {
            Some(vsf::VsfType::x(s)) if !s.trim().is_empty() => Some(s.clone()),
            _ => None,
        };
        let now = vsf::eagle_time_oscillations();
        let mut carried = false;
        for (dev, plate) in plates.iter().filter(|(d, _)| members.contains(d)) {
            let fs = self.fleet_settings.as_mut().unwrap();
            if named(fs, dev).is_some() {
                continue;
            }
            let Some(name) = plates.iter().filter(|(d, p)| p == plate && d != dev).find_map(|(d, _)| named(fs, d)) else {
                continue;
            };
            let key = format!("fleet.name.{}", hex::encode(dev));
            if fs.set(&key, vsf::VsfType::x(name.clone()), now) {
                crate::logf!("SETTINGS: device {} takes the name \"{}\" its hardware wore under an earlier key", crate::fp(dev), name);
                carried = true;
            }
        }
        // A key move from before plates were declared (the old key added the new, the new removed the old): the name follows the move the same way (owner 2026-12-01: the Pixel's name stayed on its pre-conversion key and the live Pixel read as a stranger).
        for (old, new) in crate::network::fgtw::fleet::key_moves(&chain).into_iter().filter(|(_, n)| members.contains(n)) {
            let fs = self.fleet_settings.as_mut().unwrap();
            if named(fs, &new).is_some() {
                continue;
            }
            let Some(name) = named(fs, &old) else {
                continue;
            };
            let key = format!("fleet.name.{}", hex::encode(new));
            if fs.set(&key, vsf::VsfType::x(name.clone()), now) {
                crate::logf!("SETTINGS: device {} takes the name \"{}\" from the key it replaced", crate::fp(&new), name);
                carried = true;
            }
        }
        if carried {
            self.persist_and_push_settings();
        }
    }
}

impl PhotonApp {

    /// The Vault page's space breakdown (Nick 2026-09-14, "sizes of each chat/contact, waves, etc"): per-conversation byte totals for the active filter, largest first. A pure in-memory walk over the row records — every attachment row carries its size in its content record, a wave card its envelope — so this touches no disk and runs on the UI thread at tap speed. What it counts is what the rows CLAIM, which is the honest per-conversation story; the engine's occupied number above it stays the ground truth for the whole vault.
    pub(super) fn compute_vault_breakdown(&mut self) {
        use crate::types::AttachKind;
        use super::VaultFilter;
        let filter = self.vault_filter;
        let mut rows: Vec<(String, u64, u64)> = Vec::new();
        for (ci, contact) in self.core.contacts.iter().enumerate() {
            let Some(conv) = self.core.conv_of(ci) else { continue };
            let mut bytes = 0u64;
            let mut count = 0u64;
            for m in &conv.messages {
                if m.deleted || m.is_control() {
                    continue;
                }
                let (sz, cat) = if let Some(f) = m.file.as_ref() {
                    let size = f.size;
                    // By role first: a wave's sound and envelope are the wave's, its kept video the beam's (neither carries a head with a kind).
                    if matches!(f.role, crate::types::AttachRole::WaveAudio | crate::types::AttachRole::WaveEnv) {
                        (size, VaultFilter::Waves)
                    } else if f.role == crate::types::AttachRole::BeamVideo {
                        (size, VaultFilter::Beams)
                    } else {
                        match m.attach.map(|a| a.kind) {
                            Some(AttachKind::Image) | Some(AttachKind::RawImage) => (size, VaultFilter::Pictures),
                            Some(AttachKind::Audio) => (size, VaultFilter::Songs),
                            _ => (size, VaultFilter::Files),
                        }
                    }
                } else if m.wave.is_some() {
                    (m.envelope.len() as u64, VaultFilter::Waves)
                } else {
                    ((m.content.len() + m.envelope.len() + m.preview.len()) as u64, VaultFilter::All)
                };
                let keep = match filter {
                    VaultFilter::All => true,
                    VaultFilter::Kept => m.star_osc > 0,
                    f => cat == f,
                };
                if keep {
                    bytes += sz;
                    count += 1;
                }
            }
            if bytes > 0 {
                rows.push((contact.display_name(), bytes, count));
            }
        }
        rows.sort_unstable_by(|a, b| b.1.cmp(&a.1));
        rows.truncate(12);
        self.vault_breakdown = Some(rows);
    }

    /// The stored calibration for the CURRENT route/mic as an engine snapshot — read here on the UI thread at wave start (the engine can't touch settings). None when no echo profile exists (the engine then runs reactive + learner).
    /// Snapshot the vault's stats on a worker; the drain lands it and repaints. Event-edged: page entry and the Refresh pill call this, nothing polls.
    pub(super) fn request_vault_stats(&mut self) {
        if self.vault_stats_rx.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            self.vault_stats_rx = Some(rx);
            let wake = self.core.event_proxy.clone();
            crate::log_err!(std::thread::Builder::new().name("vault-stats".into()).spawn(move || {
                crate::log_err!(tx.send(crate::storage::vault_stats_view()), "hand vault stats to the UI");
                if let Some(w) = wake {
                    wake_ui(&w);
                }
            }), "spawn the vault stats reader");
        }
    }

    pub(super) fn drain_vault_stats(&mut self) -> bool {
        let got = self.vault_stats_rx.as_ref().and_then(|rx| rx.try_recv().ok());
        match got {
            Some(view) => {
                self.vault_stats_rx = None;
                if let Some(v) = view {
                    self.vault_stats = Some(v);
                }
                self.core.mark_dirty();
                true
            }
            None => false,
        }
    }

}

impl super::app_core::Core {
    pub(super) fn cal_snapshot(&self) -> Option<crate::wave::engine::CalSnapshot> {
        let fs = self.fleet_settings.as_ref()?;
        // The VOICE profile belongs to the mic and is all the engine reads (2026-10-29, Nick's Mac and Josh's laptop opened every wave at the 8× default — the voiced level was looked up behind the speaker route's echo profile and never reached the engine whenever the route was unnamed or had no echo profile yet).
        let mic = crate::platform::audio::mic_id();
        let voiced = fs
            .device_local(&format!("audio.cal.voice.{mic}.voiced"))
            .and_then(crate::storage::fleet_settings::as_f32);
        let floor = fs
            .device_local(&format!("audio.cal.voice.{mic}.floor"))
            .and_then(crate::storage::fleet_settings::as_f32)
            .filter(|f| *f > 0.0);
        if voiced.is_none() && floor.is_none() {
            return None;
        }
        Some(crate::wave::engine::CalSnapshot { voiced, floor })
    }

    /// Blend one LEARNED profile into the stored one (the v-chirp probe and the in-wave learner both post thru this). Echo g rides learn::blend_g (asymmetric: duck-more fast, duck-less slow + solid-only); voice gain/floor ride a symmetric EMA with the same sample weighting. `<base>.n` carries the accumulated sample count.
    pub(super) fn store_learned_result(&mut self, lr: &crate::wave::calibrate::LearnedResult) {
        if !self.ensure_fleet_settings() {
            return;
        }
        let now = vsf::eagle_time_oscillations();
        let read_f32 = |fs: &crate::storage::fleet_settings::FleetSettings, k: &str| {
            fs.device_local(k).and_then(crate::storage::fleet_settings::as_f32)
        };
        let read_n = |fs: &crate::storage::fleet_settings::FleetSettings, k: &str| {
            fs.device_local(k).and_then(|v| v.as_u64()).unwrap_or(0) as f32
        };
        let conf = if lr.solid {
            crate::wave::learn::Confidence::Solid
        } else {
            crate::wave::learn::Confidence::Usable
        };
        let fields: Vec<(String, vsf::VsfType)> = match &lr.result {
            crate::wave::calibrate::CalResult::Echo(p) => {
                let base = format!("audio.cal.echo.{}", p.route_id);
                let fs = self.fleet_settings.as_ref().unwrap();
                let stored_g = read_f32(fs, &format!("{base}.g"));
                let stored_n = read_n(fs, &format!("{base}.n"));
                let (g, n) = match stored_g {
                    Some(g0) => crate::wave::learn::blend_g(g0, stored_n, p.g_norm, lr.windows as usize, conf),
                    None => (p.g_norm, lr.windows as f32),
                };
                crate::logf!(
                    "CAL: learned echo blended — route \"{}\" g {} (was {}) n {} delay {}ms",
                    p.route_id,
                    format!("{g:.4}"),
                    stored_g.map_or("none".into(), |v| format!("{v:.4}")),
                    format!("{n:.0}"),
                    p.delay_ms
                );
                let mut f = vec![
                    (format!("{base}.g"), vsf::VsfType::f5(g)),
                    (format!("{base}.delay"), vsf::VsfType::u(p.delay_ms as usize, false)),
                    (format!("{base}.n"), vsf::VsfType::u(n as usize, false)),
                ];
                if let Some(db) = p.cal_vol_db {
                    f.push((format!("{base}.vol"), vsf::VsfType::f5(db)));
                }
                f
            }
            crate::wave::calibrate::CalResult::Voice(p) => {
                let base = format!("audio.cal.voice.{}", p.mic_id);
                let fs = self.fleet_settings.as_ref().unwrap();
                // n restarts when no .voiced exists yet — the gain-era profiles left n=100 behind, which would give a first voiced write a fifth of the weight it earned.
                let stored_voiced = read_f32(fs, &format!("{base}.voiced")).filter(|v| *v > 0.0);
                let stored_n = if stored_voiced.is_some() { read_n(fs, &format!("{base}.n")) } else { 0.0 };
                let w = lr.windows as f32;
                // FLOOR-ONLY post (voiced 0 = the sentinel, 2026-09-15 "normalize on quiet"): a wave where nobody talked 3 s still measured its quiet — blend the floor, leave voiced and its count untouched.
                if p.voiced <= 0.0 {
                    let floor = match read_f32(fs, &format!("{base}.floor")).filter(|f| *f > 0.0) {
                        Some(f0) => f0 + (w / (w + stored_n + 20.0)) * (p.floor - f0),
                        None => p.floor,
                    };
                    crate::logf!(
                        "CAL: learned quiet — mic \"{}\" floor {} (floor-only post; the voiced profile is untouched)",
                        p.mic_id,
                        format!("{floor:.2}")
                    );
                    vec![(format!("{base}.floor"), vsf::VsfType::f5(floor))]
                } else {
                // RE-SEED on a gross mismatch (field 2026-09-15, the crackling wave): a measurement ≥2× off the store means the store is WRONG, not noisy — Nick's quiet-test-wave profile (45, n 100) met real speech at 165 and the inertial blend moved it to 65, leaving the next wave still ~21× hot. A wrong calibration is replaced, not nudged; the count restarts so the next waves own the evidence.
                let reseed = stored_voiced.is_some_and(|v0| v0 > 0.0 && (p.voiced >= v0 * 2.0 || p.voiced <= v0 * 0.5));
                let alpha = if reseed { 1.0 } else { w / (w + stored_n + 20.0) };
                let voiced = match stored_voiced {
                    Some(v0) => v0 + alpha * (p.voiced - v0),
                    None => p.voiced,
                };
                let floor = match read_f32(fs, &format!("{base}.floor")) {
                    Some(f0) => f0 + alpha * (p.floor - f0),
                    None => p.floor,
                };
                // The count caps at 40 (was 100 — Nick's profile had become immovable): a full wave still moves a settled store meaningfully, a short one still barely dents it.
                let n = if reseed { w.min(40.0) } else { (stored_n + w).min(40.0) };
                crate::logf!(
                    "CAL: learned voice {} — mic \"{}\" voiced {} floor {} n {} (the next wave's makeup denominator; fleet-synced device-local)",
                    if reseed { "RE-SEEDED (measurement ≥2x off the store)" } else { "blended" },
                    p.mic_id,
                    format!("{voiced:.1}"),
                    format!("{floor:.2}"),
                    format!("{n:.0}")
                );
                vec![
                    (format!("{base}.voiced"), vsf::VsfType::f5(voiced)),
                    (format!("{base}.floor"), vsf::VsfType::f5(floor)),
                    (format!("{base}.n"), vsf::VsfType::u(n as usize, false)),
                ]
                }
            }
        };
        let fs = self.fleet_settings.as_mut().unwrap();
        for (k, v) in fields {
            if fs.linked(&k) {
                fs.set_link(&k, false, now);
            }
            fs.set(&k, v, now);
        }
        self.persist_and_push_settings();
    }

    /// The Wave page's profile list: every mic this device has measured — (mic id, voiced, fine floor, waves of evidence). Read from this device's own entries (profiles are device-local); a voiced of 0 is the floor-only sentinel (or a forgotten profile) and lists with voice 0.
    pub(super) fn voice_profiles(&self) -> Vec<(String, f32, f32, u32)> {
        let Some(fs) = self.fleet_settings.as_ref() else { return Vec::new() };
        let Some(dev) = fs.devices.iter().find(|d| d.device_pubkey == fs.our_device) else { return Vec::new() };
        let mut mics: Vec<String> = dev
            .entries
            .iter()
            .filter_map(|e| e.key.strip_prefix("audio.cal.voice."))
            .filter_map(|rest| rest.rsplit_once('.').map(|(mic, _)| mic.to_string()))
            .collect();
        mics.sort();
        mics.dedup();
        mics.into_iter()
            .map(|mic| {
                let base = format!("audio.cal.voice.{mic}");
                let voiced = fs.device_local(&format!("{base}.voiced")).and_then(crate::storage::fleet_settings::as_f32).unwrap_or(0.0);
                let floor = fs.device_local(&format!("{base}.floor")).and_then(crate::storage::fleet_settings::as_f32).unwrap_or(0.0);
                let n = fs.device_local(&format!("{base}.n")).and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                (mic, voiced, floor, n)
            })
            .filter(|(_, v, f, _)| *v > 0.0 || *f > 0.0)
            .collect()
    }
}

impl PhotonApp {

    /// FORGET a mic's profile (the Wave page): voiced and floor to zero, the count to zero — the next wave measures from nothing (the engine's seed treats a zero voiced as absent, the blend restarts its count). Device-local writes.
    pub(super) fn forget_voice_profile(&mut self, mic: &str) {
        if !self.core.ensure_fleet_settings() {
            return;
        }
        let now = vsf::eagle_time_oscillations();
        let base = format!("audio.cal.voice.{mic}");
        let fs = self.core.fleet_settings.as_mut().unwrap();
        let mut changed = false;
        for (k, v) in [
            (format!("{base}.voiced"), vsf::VsfType::f5(0.0)),
            (format!("{base}.floor"), vsf::VsfType::f5(0.0)),
            (format!("{base}.n"), vsf::VsfType::u(0, false)),
        ] {
            if fs.linked(&k) {
                fs.set_link(&k, false, now);
            }
            changed |= fs.set(&k, v, now);
        }
        crate::logf!("CAL: profile forgotten — mic \"{}\" (the next wave measures from nothing)", mic);
        if changed {
            self.core.persist_and_push_settings();
        }
        self.wave_profiles = self.core.voice_profiles();
    }

}

impl super::app_core::Core {
    /// The earpiece trim (the Wave page): step by one stop, clamp, apply live, persist device-local (`audio.rx.trim`).
    pub(super) fn step_rx_trim(&mut self, delta: i32) {
        // WHY/PROOF: a stepper press at the end of its range stays at the end — the human's input held to the trim's range (the store re-checks it for synced values).
        let stops = (crate::platform::audio::rx_trim_stops() + delta).clamp(-crate::platform::audio::RX_TRIM_MAX_STOPS, crate::platform::audio::RX_TRIM_MAX_STOPS);
        crate::platform::audio::set_rx_trim_stops(stops);
        if self.ensure_fleet_settings() {
            let now = vsf::eagle_time_oscillations();
            let fs = self.fleet_settings.as_mut().unwrap();
            if fs.linked("audio.rx.trim") {
                fs.set_link("audio.rx.trim", false, now);
            }
            if fs.set("audio.rx.trim", vsf::VsfType::i(stops as isize), now) {
                crate::logf!("AUDIO: earpiece trim = {} stop(s) (device-local)", stops);
                self.persist_and_push_settings();
            }
        }
    }

    /// Persist the route pick and per-route volumes the platform reported (device-local — they describe THIS device's hardware).
    pub(super) fn drain_route_reports(&mut self) {
        let (pick, vols) = crate::platform::audio::take_route_reports();
        if pick.is_none() && vols.is_empty() {
            return;
        }
        if !self.ensure_fleet_settings() {
            return;
        }
        let now = vsf::eagle_time_oscillations();
        let fs = self.fleet_settings.as_mut().unwrap();
        let mut changed = false;
        let put = |fs: &mut crate::storage::fleet_settings::FleetSettings, key: String, v: vsf::VsfType| {
            if fs.linked(&key) {
                fs.set_link(&key, false, now);
            }
            fs.set(&key, v, now)
        };
        if let Some(r) = pick {
            changed |= put(fs, "audio.route".into(), vsf::VsfType::x(r));
        }
        for (k, idx) in vols {
            changed |= put(fs, format!("audio.vol.{k}"), vsf::VsfType::i(idx as isize));
        }
        if changed {
            self.persist_and_push_settings();
        }
    }
}

impl PhotonApp {

    /// Kick the measure-now ritual (the Wave page). No-op while a wave is live or one is already listening.
    pub(super) fn start_voice_measure(&mut self) {
        if self.core.active_wave.is_some() || self.wave_measure_rx.is_some() {
            return;
        }
        self.wave_measure_rx = crate::wave::measure::start(6);
        if self.wave_measure_rx.is_none() {
            crate::log("CAL: measure now — the audio session refused to open");
        }
    }

    /// Drain the ritual's verdict (the tick): the page flips from "listening…" to the number; the profile itself rides the ordinary learned-result drain.
    pub(super) fn drain_voice_measure(&mut self) -> bool {
        let Some(rx) = self.wave_measure_rx.as_ref() else { return false };
        match rx.try_recv() {
            Ok(m) => {
                self.wave_measured = Some(m);
                self.wave_measure_rx = None;
                self.core.drain_audio_cal();
                self.wave_profiles = self.core.voice_profiles();
                self.core.mark_dirty();
                true
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.wave_measure_rx = None;
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
        }
    }

}

impl super::app_core::Core {
    /// Drain measured profiles (v-chirp probe mid-wave, learner at teardown/route-swap) into stored settings — toast-free, silent bookkeeping.
    pub(super) fn drain_audio_cal(&mut self) {
        for lr in crate::wave::calibrate::take_learned() {
            self.store_learned_result(&lr);
        }
    }

    /// Set a setting from UI: writes the global (linked, the default) or our device map (unlinked), persists, and pushes to the fleet slot. Returns true if the value actually changed.
    pub(super) fn settings_set(&mut self, key: &str, value: vsf::VsfType) -> bool {
        if !self.ensure_fleet_settings() {
            return false;
        }
        let fs = self.fleet_settings.as_mut().unwrap();
        if !fs.set(key, value, vsf::eagle_time_oscillations()) {
            return false;
        }
        self.persist_and_push_settings();
        true
    }

    /// Encode a device's reaction-recency list as a TYPED VSF field — alternating x{glyph} e6{last_used_osc} value pairs, the same tagged-value discipline as the wire reference field. Never a separator-joined string with decimal stamps (the settings-value cousin of the forbidden `s{idx}_` shape).
    pub(super) fn encode_react_recent(stamps: &[(String, i64)]) -> Vec<u8> {
        use vsf::schema::section::FieldValue;
        let mut values = Vec::with_capacity(stamps.len() * 2);
        for (g, t) in stamps {
            values.push(vsf::VsfType::x(g.clone()));
            values.push(vsf::VsfType::e(vsf::EtType::e6(*t)));
        }
        FieldValue::new("recent", values).flatten()
    }

    /// Decode a reaction-recency blob — lenient: a malformed blob reads as empty (the strip falls back to defaults; the next stamp rewrites it whole).
    pub(super) fn decode_react_recent(bytes: &[u8]) -> Vec<(String, i64)> {
        let mut ptr = 0usize;
        let Ok(field) = vsf::file_format::VsfField::parse(bytes, &mut ptr) else {
            return Vec::new();
        };
        if field.name != "recent" {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut pending: Option<String> = None;
        for v in &field.values {
            match v {
                vsf::VsfType::x(g) => pending = Some(g.clone()),
                vsf::VsfType::e(vsf::EtType::e6(t)) => {
                    if let Some(g) = pending.take() {
                        out.push((g, *t));
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// Fleet-wide reaction RECENCY: each device keeps `glyph → last_used_osc` in its own single-writer key (`react.recent.<device>` — per-device because the settings layer is LWW per key: one shared key would drop concurrent stamps across devices, the `fleet.locked` race shape). The fleet view is the max stamp per glyph across keys. Recency, not tally, ON PURPOSE: all-time counts ossify (an old habit needs to be out-used to dethrone), while most-recent-first keeps the strip current and reshuffles the moment a new codepoint is used — the contacts list's float-to-top, derived from stamps because two devices' bare orders can't merge. Values are typed VSF (see encode_react_recent).
    pub(super) fn react_recency(&self) -> crate::linear_map::LinearMap<String, i64> {
        let mut out: crate::linear_map::LinearMap<String, i64> = crate::linear_map::LinearMap::new();
        let Some(fs) = self.fleet_settings.as_ref() else {
            return out;
        };
        for e in fs
            .global
            .iter()
            .filter(|e| !e.tombstone && e.key.starts_with("react.recent."))
        {
            let Some(bytes) = crate::storage::fleet_settings::as_bytes(&e.value) else {
                continue;
            };
            for (g, t) in Self::decode_react_recent(&bytes) {
                let e = out.entry(g).or_insert(t);
                *e = (*e).max(t);
            }
        }
        out
    }

    /// Stamp a just-used reaction NOW on OUR device's recency key (single-writer; see react_recency), pruning to the newest 24 so the blob stays bounded — an old one-off falls off the end instead of living forever. Rides the ordinary settings persist+push, so the order follows the fleet.
    pub(super) fn stamp_react_used(&mut self, glyph: &str) {
        let Some(pk) = self.device_keypair.as_ref().map(|kp| *kp.public.as_bytes()) else {
            return;
        };
        let key = format!("react.recent.{}", hex::encode(&pk[..8]));
        let mut stamps: Vec<(String, i64)> = self
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.effective(&key))
            .and_then(crate::storage::fleet_settings::as_bytes)
            .map(|b| super::app_core::Core::decode_react_recent(&b))
            .unwrap_or_default();
        let now = vsf::eagle_time_oscillations();
        match stamps.iter_mut().find(|(g, _)| g == glyph) {
            Some((_, t)) => *t = now,
            None => stamps.push((glyph.to_string(), now)),
        }
        stamps.sort_by_key(|(_, t)| std::cmp::Reverse(*t));
        stamps.truncate(24);
        let blob = super::app_core::Core::encode_react_recent(&stamps);
        self.settings_set(&key, vsf::VsfType::hR(blob));
    }

    /// The reaction strip, most-recent-first: defaults seeded at stamp zero (so unused ones hold the tail in default order — the sort is stable), every used glyph floats by its fleet-wide newest stamp, custom glyphs join the pool in sorted order for determinism.
    pub(super) fn ranked_reactions(&self) -> Vec<String> {
        let recency = self.react_recency();
        let mut pool: Vec<String> = DEFAULT_REACTIONS.iter().map(|s| s.to_string()).collect();
        let mut extras: Vec<String> = recency
            .keys()
            .filter(|g| !pool.iter().any(|p| p == *g) && !g.is_empty())
            .cloned()
            .collect();
        extras.sort();
        pool.extend(extras);
        pool.sort_by_key(|g| std::cmp::Reverse(recency.get(g).copied().unwrap_or(0)));
        pool
    }
}

impl PhotonApp {

    /// Flip a key's link on this device (unlink = set locally from now on; relink = follow the fleet). Persists + pushes on change.
    /// Not yet wired to a UI (the per-key link toggle is a designed settings-page control that hasn't landed) — kept as the API half so the storage layer's `set_link` has its app-side entry point.
    #[allow(dead_code)]
    /// Settings → Beam's keys (docs/beams.md "Settings"): per device by default, and one toggle links every one of them to the fleet (Nick 2026-10-26: "the device can maintain its own settings OR sync with the fleet").
    const BEAM_KEYS: [&'static str; 7] = ["beam.hdr", "beam.size_cap", "beam.fps_cap", "beam.quality", "beam.bitrate_cap", "beam.keep_detail", "beam.save_video"];

}

impl super::app_core::Core {
    /// Does this device follow the fleet for its beam settings? Only by choice: a device that never chose reads its own values (or the defaults), never another device's.
    pub(super) fn beam_follows_fleet(&self) -> bool {
        self.fleet_settings.as_ref().is_some_and(|fs| fs.device_local("beam.hdr").is_some() && fs.linked("beam.hdr"))
    }

    /// One beam key as this device should act on it: the fleet's value when following, else this device's own.
    fn beam_value(&self, key: &str) -> Option<vsf::VsfType> {
        let fs = self.fleet_settings.as_ref()?;
        if self.beam_follows_fleet() { fs.effective(key) } else { fs.device_local(key) }.cloned()
    }
}

impl PhotonApp {

    /// Settings → Beam into the senders (wave::beam_settings): every key read, anything outside the page's choices ignored, absent = the default. A cap is a number, or `u0(false)` for Auto (the link decides).
    pub(super) fn load_beam_settings(&mut self) {
        use crate::storage::fleet_settings::{as_bool, as_u32};
        use crate::wave::beam_settings::{BeamSettings, BITRATE_CAPS, FPS_CAPS, QUALITIES, SIZE_CAPS};
        let d = BeamSettings::DEFAULT;
        let cap = |v: Option<vsf::VsfType>, offered: &[u32]| v.as_ref().filter(|v| !matches!(v, vsf::VsfType::u0(_))).and_then(as_u32).filter(|n| offered.contains(n));
        let s = BeamSettings {
            hdr: self.core.beam_value("beam.hdr").as_ref().and_then(as_bool).unwrap_or(d.hdr),
            size_cap: cap(self.core.beam_value("beam.size_cap"), &SIZE_CAPS),
            tuning: crate::wave::beam_ladder::Tuning {
                fps_cap: cap(self.core.beam_value("beam.fps_cap"), &FPS_CAPS).unwrap_or(d.tuning.fps_cap),
                bpp_milli: cap(self.core.beam_value("beam.quality"), &QUALITIES).unwrap_or(d.tuning.bpp_milli),
                bitrate_cap: cap(self.core.beam_value("beam.bitrate_cap"), &BITRATE_CAPS),
                keep_detail: self.core.beam_value("beam.keep_detail").as_ref().and_then(as_bool).unwrap_or(d.tuning.keep_detail),
            },
            save_video: self.core.beam_value("beam.save_video").as_ref().and_then(as_bool).unwrap_or(d.save_video),
        };
        if let Some(cb) = self.settings_beam_save_check.as_mut() {
            cb.set_checked(s.save_video);
        }
        crate::wave::beam_settings::set(s);
        // Each camera's turns, this device's own keys only (`beam.turns.<camera name>`, never linked: a camera's mounting belongs to its machine).
        let turns: Vec<(String, u8)> = self
            .core
            .fleet_settings
            .as_ref()
            .map(|fs| fs.device_local_under(Self::BEAM_TURNS).into_iter().filter_map(|(cam, v)| v.as_u64().map(|t| (cam, (t & 3) as u8))).collect())
            .unwrap_or_default();
        crate::wave::beam_settings::set_turns(turns);
    }

    /// The per-camera turn keys' prefix.
    const BEAM_TURNS: &'static str = "beam.turns.";

    /// Turn the camera this device beams from by `q` quarter turns clockwise (Settings → Beam), kept on this device only.
    fn set_camera_turns(&mut self, q: u8) {
        let Some(cam) = crate::wave::beam_session::camera_name() else {
            return;
        };
        if !self.core.ensure_fleet_settings() {
            return;
        }
        let key = format!("{}{}", Self::BEAM_TURNS, cam);
        let now = vsf::eagle_time_oscillations();
        let fs = self.core.fleet_settings.as_mut().unwrap();
        if fs.linked(&key) {
            fs.set_link(&key, false, now);
        }
        if fs.set(&key, vsf::VsfType::u(q as usize, false), now) {
            crate::logf!("SETTINGS: {} = {} quarter turn(s) (device-local)", key, q);
            self.core.persist_and_push_settings();
        }
        self.load_beam_settings();
    }

    /// Write one beam key where this device keeps it (its own map, unless it follows the fleet), then retune the senders.
    pub(super) fn write_beam(&mut self, key: &str, value: vsf::VsfType) {
        if !self.core.ensure_fleet_settings() {
            return;
        }
        let follows = self.core.beam_follows_fleet();
        let now = vsf::eagle_time_oscillations();
        let fs = self.core.fleet_settings.as_mut().unwrap();
        if !follows && fs.linked(key) {
            fs.set_link(key, false, now);
        }
        if fs.set(key, value.clone(), now) {
            crate::logf!("SETTINGS: {} = {:?} ({})", key, value, if follows { "fleet" } else { "device-local" });
            self.core.persist_and_push_settings();
        }
        self.load_beam_settings();
    }

    /// Link every beam key to the fleet, or keep them on this device (each keeps its position as it changes over).
    fn set_beam_follow(&mut self, follow: bool) {
        if !self.core.ensure_fleet_settings() {
            return;
        }
        let now = vsf::eagle_time_oscillations();
        let fs = self.core.fleet_settings.as_mut().unwrap();
        let mut changed = false;
        for key in Self::BEAM_KEYS {
            // A key never written yet gets its own entry first, so "this device chose" is on record either way.
            if fs.device_local(key).is_none() {
                changed |= fs.set_link(key, false, now);
            }
            changed |= fs.set_link(key, follow, now);
        }
        if changed {
            crate::logf!("SETTINGS: beam.* {}", if follow { "follow the fleet" } else { "this device only" });
            self.core.persist_and_push_settings();
        }
        self.load_beam_settings();
    }

    /// A pill on the Beam page (slots as render.rs lays them out).
    pub(super) fn on_beam_pill(&mut self, slot: u16) {
        use crate::wave::beam_settings::{BITRATE_CAPS, FPS_CAPS, QUALITIES, SIZE_CAPS};
        use vsf::VsfType;
        let num = |n: u32| VsfType::u(n as usize, false);
        match slot {
            0 | 1 => self.set_beam_follow(slot == 1),
            2 | 3 => self.write_beam("beam.hdr", VsfType::u0(slot == 3)),
            4 => self.write_beam("beam.size_cap", VsfType::u0(false)),
            5..=8 => self.write_beam("beam.size_cap", num(SIZE_CAPS[(slot - 5) as usize])),
            9..=11 => self.write_beam("beam.fps_cap", num(FPS_CAPS[(slot - 9) as usize])),
            12..=14 => self.write_beam("beam.quality", num(QUALITIES[(slot - 12) as usize])),
            15 => self.write_beam("beam.bitrate_cap", VsfType::u0(false)),
            16..=19 => self.write_beam("beam.bitrate_cap", num(BITRATE_CAPS[(slot - 16) as usize])),
            20 | 21 => self.write_beam("beam.keep_detail", VsfType::u0(slot == 21)),
            22..=25 => self.set_camera_turns((slot - 22) as u8),
            26 => self.toggle_settings_preview(),
            27 => self.settings_next_camera(),
            28 => {
                crate::wave::beam_calibrate::request();
            }
            _ => {}
        }
        self.core.mark_dirty();
    }

    /// Build the You-page field boxes ONCE (HitId is a scarce u16 — never rebuild): the standard taxonomy, then any custom fields registered as `profile._custom.<id>` per-key entries (value = the verbatim label). Idempotent; values are loaded separately by [`Self::load_you_fields`]; expandable-field instances (addr2, email3, …) are appended by [`Self::sync_expandable_fields`].
    pub(super) fn build_you_fields(&mut self) {
        if !self.you_fields.is_empty() {
            return;
        }
        for &(id, label, tier) in STD_PROFILE_FIELDS {
            let tagged = EXPANDABLE_FIELDS.iter().any(|&(b, tag)| b == id && tag);
            let tb = Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.);
            let tag_tb = tagged.then(|| Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.));
            self.you_fields.push(ProfileField {
                field_id: id.to_string(),
                // Standard ids label thru the catalog; the table's English column stays the canonical docs mirror + fallback.
                label: profile_field_label(id).map(|c| c.into_owned()).unwrap_or_else(|| label.to_string()),
                tier,
                tb,
                tag_tb,
                share_cb: None,
            });
        }
        // Custom fields are PER-KEY entries (`profile._custom.<id>` = label) — no line/separator format, so a label legally holds tabs, newlines, anything: the bytes are the human's, verbatim.
        // They are card fields of the identity space, labelled `_custom.<id>` (card.rs card_fields; the fleet settings' copy is shown until the space has been read).
        let mut custom: Vec<(String, String)> = self.core.card_fields().into_iter().filter_map(|(label, text)| label.strip_prefix("_custom.").map(|id| (id.to_string(), text))).collect();
        custom.sort_by(|a, b| a.0.cmp(&b.0));
        for (id, label) in custom {
            if id.is_empty() || self.you_fields.iter().any(|f| f.field_id == id) {
                continue;
            }
            let tb = Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.);
            self.you_fields.push(ProfileField {
                field_id: id,
                label,
                tier: "custom",
                tb,
                tag_tb: None,
                share_cb: None,
            });
        }
    }

    /// Attach a default-share checkbox to every field that lacks one — except the display name, which is public and always shared (no box at all). Checked state loads from `share.<id>`; runs each frame on the You page so expansion/custom fields born after load get theirs too.
    pub(super) fn ensure_share_checkboxes(&mut self) {
        for pf in self.you_fields.iter_mut() {
            if pf.field_id == "name" || pf.share_cb.is_some() {
                continue;
            }
            let checked = self.core.card_default(&pf.field_id);
            pf.share_cb = Some(fluor::widgets::Checkbox::new(
                &mut self.hit_counter,
                "",
                0.,
                0.,
                1.,
                1.,
                12.,
                checked,
            ));
        }
    }

    /// The instances of an expandable base currently in `you_fields`, in order: index of the last one + how many there are. Instance ids are `base`, `base2`, `base3`, … (a bare-digit suffix — so `addr` matches `addr2` but never `addr_work` or a custom `address_notes`).
    pub(super) fn expandable_instances(&self, base: &str) -> (Option<usize>, usize) {
        let mut last = None;
        let mut count = 0;
        for (i, f) in self.you_fields.iter().enumerate() {
            let suffix = match f.field_id.strip_prefix(base) {
                Some(s) => s,
                None => continue,
            };
            if suffix.is_empty()
                || (!suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit()))
            {
                last = Some(i);
                count += 1;
            }
        }
        (last, count)
    }

    /// Keep every expandable base one-empty-instance ahead: whenever the LAST instance of addr/email/phone/… is non-empty, insert a fresh empty next instance right after it (Address 2, Email 3, …). Called from load and from the per-frame You layout pass, so the next slot appears AS you fill the previous — and never before. Singletons (SSN, passport, licence, …) aren't in [`EXPANDABLE_FIELDS`] and never expand. Returns true if a field was added (row plan changed).
    pub(super) fn sync_expandable_fields(&mut self) -> bool {
        let mut added = false;
        for &(base, tagged) in EXPANDABLE_FIELDS {
            let (last_idx, count) = self.expandable_instances(base);
            let Some(li) = last_idx else { continue };
            if self.you_fields[li].tb.chars.is_empty() {
                continue;
            }
            let n = count + 1;
            let id = format!("{base}{n}");
            if self.you_fields.iter().any(|f| f.field_id == id) {
                continue;
            }
            let (base_label, tier) = {
                let bf = &self.you_fields[li];
                (
                    // Catalog label for the base id (every expandable base is standard); the sibling box's label is the guard fallback.
                    profile_field_label(base)
                        .map(|c| c.into_owned())
                        .unwrap_or_else(|| bf.label.clone()),
                    bf.tier,
                )
            };
            let tb = Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.);
            let tag_tb = tagged.then(|| Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.));
            self.you_fields.insert(
                li + 1,
                ProfileField {
                    field_id: id,
                    label: format!("{base_label} {}", crate::fmt_num(n as u32)),
                    tier,
                    tb,
                    tag_tb,
                    share_cb: None,
                },
            );
            added = true;
        }
        added
    }

    /// Reload each field box (and its tag box) from its stored `profile.<id>` / `profile.<id>_label` value (building the boxes first if needed), so the You page shows the fleet-synced state on open. Stored expandable instances (addr2, email3, …) are materialised first so a value saved on a sibling device gets a box here. Only overwrites a box when the stored value differs, so an in-progress edit survives a stray reload. Flips `you_fields_loaded` so the per-frame layout pass stops reloading.
    pub(super) fn load_you_fields(&mut self, text: &mut fluor::text::TextRenderer) {
        self.core.ensure_fleet_settings();
        self.build_you_fields();
        // Materialise boxes for every STORED instance of each expandable base (up thru the last n with a value — gap-tolerant, a cleared middle instance keeps its box).
        for &(base, tagged) in EXPANDABLE_FIELDS {
            let stored_max = (2..=24)
                .filter(|n| !self.core.card_text(&format!("{base}{n}")).is_empty())
                .max()
                .unwrap_or(1);
            for n in 2..=stored_max {
                let id = format!("{base}{n}");
                if self.you_fields.iter().any(|f| f.field_id == id) {
                    continue;
                }
                let (li, _) = self.expandable_instances(base);
                let Some(li) = li else { continue };
                let base_label = profile_field_label(base)
                    .map(|c| c.into_owned())
                    .unwrap_or_else(|| base.to_string());
                let tier = self.you_fields[li].tier;
                let tb = Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.);
                let tag_tb =
                    tagged.then(|| Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.));
                self.you_fields.insert(
                    li + 1,
                    ProfileField {
                        field_id: id,
                        label: format!("{base_label} {}", crate::fmt_num(n as u32)),
                        tier,
                        tb,
                        tag_tb,
                        share_cb: None,
                    },
                );
            }
        }
        // Prefill every box (value + tag) from its stored setting. Gather first — insert_str needs `text` while `fleet_settings` reads borrow self.
        let stored: Vec<(String, Option<String>)> = self
            .you_fields
            .iter()
            .map(|f| {
                // The name is the space's "self", kept in the fleet settings as before; every other box is a card field.
                if f.field_id == "name" {
                    let name = self.core.fleet_settings.as_ref().and_then(|fs| fs.effective("profile.name")).and_then(crate::storage::fleet_settings::as_text).unwrap_or_default();
                    return (name, None);
                }
                (self.core.card_text(&f.field_id), f.tag_tb.as_ref().map(|_| self.core.card_text(&format!("{}_label", f.field_id))))
            })
            .collect();
        for (f, (val, tag_val)) in self.you_fields.iter_mut().zip(stored) {
            let cur: String = f.tb.chars.iter().collect();
            if cur != val {
                f.tb.clear();
                f.tb.insert_str(&val, text);
            }
            if let (Some(tag_tb), Some(tv)) = (f.tag_tb.as_mut(), tag_val) {
                let cur: String = tag_tb.chars.iter().collect();
                if cur != tv {
                    tag_tb.clear();
                    tag_tb.insert_str(&tv, text);
                }
            }
        }
        // A stored last-instance value immediately earns its empty successor.
        self.sync_expandable_fields();
        self.you_fields_loaded = true;
    }

    /// "Update" → write every field's current text (and tag) to its `profile.<id>` / `profile.<id>_label` setting and push the whole batch to the fleet ONCE (not one network push per field). Empty fields are saved as empty (a cleared value, legal). Reports what happened via the status toast.
    pub(super) fn save_you_profile(&mut self) {
        // A save may only clear what the human could SEE: boxes that were never loaded from settings are empty by accident of timing, and saving them writes fresh-stamped blanks that clear every populated field fleet-wide (field 2026-08-21: the display name wiped and the wipe propagated). Loaded-first is the invariant; the You page loads on entry, so a human's real save always passes.
        if !self.you_fields_loaded {
            crate::log("SETTINGS: profile save refused — fields not loaded from settings yet (a save now would clear values the human never saw)");
            return;
        }
        if !self.core.ensure_fleet_settings() {
            return;
        }
        let now = vsf::eagle_time_oscillations();
        // Snapshot (key, value) first so we don't hold a you_fields borrow across the fleet_settings mutation.
        let mut pairs: Vec<(String, vsf::VsfType)> = Vec::new();
        // Every box but the name is a card field of the identity space (card.rs): each whose text is not what is shown as held goes into the space in one batch.
        let mut card: Vec<crate::network::fgtw::card::Change> = Vec::new();
        for f in &self.you_fields {
            let v: String = f.tb.chars.iter().collect();
            // VERBATIM — the typed bytes ARE the value; no trim, ever.
            if f.field_id == "name" {
                pairs.push((format!("profile.{}", f.field_id), vsf::VsfType::x(v)));
                continue;
            }
            if self.core.card_text(&f.field_id) != v {
                card.push(crate::network::fgtw::card::Change::Field { label: f.field_id.clone(), text: v });
            }
            if let Some(tag_tb) = &f.tag_tb {
                let t: String = tag_tb.chars.iter().collect();
                let label = format!("{}_label", f.field_id);
                if self.core.card_text(&label) != t {
                    card.push(crate::network::fgtw::card::Change::Field { label, text: t });
                }
            }
        }
        let card_changed = !card.is_empty();
        self.core.set_card(card);
        let fs = self.core.fleet_settings.as_mut().unwrap();
        let mut changed = false;
        for (key, val) in pairs {
            // Don't create an empty entry for a field that was never filled and is still blank — only write blanks that CLEAR an existing value.
            let absent = fs
                .effective(&key)
                .and_then(crate::storage::fleet_settings::as_text)
                .map_or(true, |c| c.is_empty());
            let val_empty = matches!(&val, vsf::VsfType::x(s) if s.is_empty());
            if val_empty && absent {
                continue;
            }
            if fs.set(&key, val, now) {
                changed = true;
            }
        }
        if changed {
            self.core.persist_and_push_settings();
        }
        if changed || card_changed {
            // Friends learn the new name on their next ping cycle (the pong carries it).
            self.publish_profile_name();
            self.publish_avatar_pin();
            // The wall blob carries the preferred name beside the pixels (same pin) — republish it so (a) a friend fetching by pin gets the CURRENT name and (b) a future reinstall of our own fleet recovers it from the wall (the Theresa hole). Skipped when no avatar exists yet (nothing on the wall to carry it; the pong path still serves the name live).
            self.core.republish_wall_blob_with_name();
            self.core.say(tr(Msg::ProfileSaved).into_owned());
        } else {
            self.core.say(tr(Msg::NoChanges).into_owned());
        }
    }

}

impl super::app_core::Core {
    /// Re-upload the pin-keyed wall blob so its name slot matches the current `profile.name`. Off-thread; a missing local avatar or pin is a quiet skip (the blob can't exist without them).
    fn republish_wall_blob_with_name(&self) {
        let (Some(identity_seed), Some(storage), Some(kp), Some(hp)) = (
            self.messenger_root(),
            self.storage.clone(),
            self.device_keypair.clone(),
            self.our_handle_proof(),
        ) else {
            return;
        };
        let Some(pin) = self.ensure_avatar_pin_readonly() else {
            return;
        };
        let our_name = self
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.effective("profile.name"))
            .and_then(crate::storage::fleet_settings::as_text)
            .filter(|n| !n.is_empty());
        std::thread::spawn(move || {
            crate::platform::lower_this_thread();
            match crate::ui::avatar::upload_avatar_from_seed(
                &kp.secret,
                &identity_seed,
                &pin,
                &hp,
                our_name.as_deref(),
                &storage,
            ) {
                Ok(_) => crate::log("AVATAR: wall blob republished with the current preferred name"),
                Err(e) => crate::logf!("AVATAR: name republish skipped ({})", e),
            }
        });
    }
}

impl PhotonApp {

    /// "Add" → register the label typed in the add box as a custom field (label bytes VERBATIM; the id is an internal ascii slug, or a label-hash when the label has no ascii), append its box, and persist it as a `profile._custom.<id>` entry so it reloads next launch. No-op on an empty label or a duplicate id.
    pub(super) fn add_custom_field(&mut self) {
        let raw: String = match self.you_add_textbox.as_ref() {
            Some(tb) => tb.chars.iter().collect(),
            None => return,
        };
        // VERBATIM label — the human's bytes, whatever they are. Non-empty is the only validation.
        let label = raw;
        if label.is_empty() {
            return;
        }
        // Derive a field_id: an INTERNAL storage key, never displayed — ascii-slugged for key hygiene; a label with no ascii-alphanumeric content (whitespace, emoji, CJK…) keys by its hash instead of being refused.
        let mut id = String::new();
        let mut pending_us = false;
        for c in label.chars() {
            if c.is_ascii_alphanumeric() {
                if pending_us && !id.is_empty() {
                    id.push('_');
                }
                pending_us = false;
                id.push(c.to_ascii_lowercase());
            } else {
                pending_us = true;
            }
        }
        if id.is_empty() {
            id = hex::encode(&blake3::hash(label.as_bytes()).as_bytes()[..8]);
        }
        if self.you_fields.iter().any(|f| f.field_id == id) {
            self.core.say(tr(Msg::FieldExists).into_owned());
            if let Some(tb) = self.you_add_textbox.as_mut() {
                tb.clear();
            }
            return;
        }
        let tb = Textbox::with_depth(&mut self.hit_counter, 0., 0., 1., 1., 12.);
        self.you_fields.push(ProfileField {
            field_id: id,
            label: label.clone(),
            tier: "custom",
            tb,
            tag_tb: None,
            share_cb: None,
        });
        // Persist as its own per-key entry so the field survives a relaunch — no registry format for the label bytes to collide with.
        self.core.set_card(vec![crate::network::fgtw::card::Change::Field { label: format!("_custom.{}", self.you_fields.last().unwrap().field_id), text: label.clone() }]);
        if let Some(tb) = self.you_add_textbox.as_mut() {
            tb.clear();
        }
        self.core.say(tr(Msg::FieldAdded(&label)).into_owned());
    }

}

impl super::app_core::Core {
    pub(super) fn persist_and_push_settings(&mut self) {
        if let (Some(fs), Some(storage)) = (self.fleet_settings.as_ref(), self.storage.as_ref()) {
            if let Err(e) = crate::storage::fleet_settings::save_fleet_settings(fs, storage) {
                crate::logf!("SETTINGS: persist failed: {}", e);
            }
        }
        self.spawn_settings_push();
    }

    /// Push our settings layers to the fleet slot (off-thread, best-effort). Pull-merge-push: the slot's current state folds in first, so a concurrent sibling write converges by CRDT instead of being clobbered — same doctrine as push_roster's roster-preserving pull.
    pub(super) fn spawn_settings_push(&self) {
        use crate::network::fgtw::fleet;
        // The change goes straight to our devices; the slot write below is the backup (Nick 2026-11-07, fleet state lives on the fleet).
        self.fleet_state_push(None);
        let Some(fs) = self.fleet_settings.as_ref() else {
            return;
        };
        // The live ROSTER rides too — the mirror of the roster push carrying live settings: two pull-merge-push writers race, and a loser that carries every layer it holds can revert nothing it knows (the boot pin-mint vs reconcile race, field 2026-08-02).
        let ours = fgtw::fstate::FleetState {
            roster: self.current_roster(),
            global_settings: fs.global.clone(),
            device_settings: fs.devices.clone(),
        };
        let (Some(hp), Some(kp), Some(fleet_key)) = (
            self.our_handle_proof(),
            self.device_keypair.clone(),
            self.fleet_key_cached(),
        ) else {
            // TORCH the bail: this silent return ate every profile push made before the fleet key/hp settled — the worker slot sat at ONE global setting while the You page looked saved, and a nuked device restored to an empty profile (2026-07-26). The per-session re-push in tick retries once the keys exist.
            crate::log("SETTINGS: push skipped — hp/keypair/fleet key not ready yet (will re-push when settled)");
            return;
        };
        std::thread::spawn(move || {
            // Merged into the slot as last seen and written by compare-and-set; fgtw.org is read only when it answers that the slot moved (fleet::merge_into_slot).
            // Empty ours.roster merges to the slot's roster untouched (union), so settings pushes never disturb the roster.
            match fleet::merge_into_slot(&hp, &kp, &fleet_key, ours) {
                Ok(()) => crate::log("SETTINGS: pushed to the fleet slot"),
                Err(e) => crate::logf!("SETTINGS: push failed: {}", e),
            }
        });
    }

    /// Publish this device's contact roster to the fleet slot (off-thread, best-effort). No-op if we have no contacts to share or lack the key/membership. COALESCED: one push in flight at a time — a request landing mid-flight queues exactly one follow-up that re-snapshots the roster on the completion edge, so back-to-back launch edges (re-push, weave claims, keepalive stamps, pong adoptions, reconciles) become one or two round trips instead of a concurrent racer per edge.
    pub(super) fn spawn_roster_push(&mut self) {
        use crate::network::fgtw::fleet;
        // The change goes straight to our devices; the slot write below is the backup.
        self.fleet_state_push(None);
        if self.roster_push_rx.is_some() {
            self.roster_push_queued = true;
            return;
        }
        let entries = self.current_roster();
        if entries.is_empty() {
            return;
        }
        let (Some(hp), Some(kp), Some(fleet_key)) = (
            self.our_handle_proof(),
            self.device_keypair.clone(),
            self.fleet_key_cached(),
        ) else {
            return;
        };
        // Live settings ride along so a race-losing push can't revert them (the boot pin-mint vs reconcile race).
        let live = self
            .fleet_settings
            .as_ref()
            .map(|fs| (fs.global.clone(), fs.devices.clone()));
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        self.roster_push_rx = Some(rx);
        let wake = self.event_proxy.clone();
        std::thread::spawn(move || {
            if let Err(e) = fleet::push_roster_with_settings(&hp, &kp, &fleet_key, &entries, live) {
                crate::logf!("FLEET: roster push failed: {}", e);
            }
            // Success or failure, the slot is done being written — release it and let a queued follow-up (which re-snapshots) carry anything newer.
            crate::log_err!(tx.send(()), "release the roster push slot");
            if let Some(w) = wake.as_ref() {
                wake_ui(w);
            }
        });
    }
}

impl PhotonApp {
    /// Settings → Beam's Preview pill: the camera on the page, thru the grants gate (a refused camera opens its settings and says so), or off again.
    pub(super) fn toggle_settings_preview(&mut self) {
        if self.settings_preview {
            self.settings_preview = false;
            crate::wave::beam_session::preview_stop();
            crate::log("SETTINGS: camera preview stopped");
            self.core.mark_dirty();
            return;
        }
        if self.core.active_wave.is_some() || self.core.group_wave.is_some() {
            return;
        }
        if !self.core.settings_grant(crate::platform::grants::Need::Camera) {
            return;
        }
        self.settings_preview = true;
        crate::wave::beam_session::preview_start();
        crate::log("SETTINGS: camera preview started");
        self.core.mark_dirty();
    }

    /// Settings → Beam's Next camera pill: the next lens or device, the preview reopening on it.
    pub(super) fn settings_next_camera(&mut self) {
        #[cfg(target_os = "android")]
        {
            // wave_service_void logs its own failure.
            crate::platform::jni_android::wave_service_void("cycleBeamCamera");
        }
        #[cfg(not(target_os = "android"))]
        {
            let Some(next) = crate::wave::beam_session::next_desktop_camera() else {
                crate::log("SETTINGS: one camera — nothing to switch to");
                return;
            };
            crate::logf!("SETTINGS: camera → {}", crate::wave::beam_session::camera_name().unwrap_or_default());
            self.core.store_device_pick("beam.camera", &Some(next));
            if self.settings_preview {
                crate::wave::beam_session::preview_stop();
                crate::wave::beam_session::preview_start();
            }
        }
        self.core.mark_dirty();
    }

    /// Settings → Wave's Test pill: the microphone opened and metered on the page (nothing is sent anywhere), or closed again.
    pub(super) fn toggle_mic_test(&mut self) {
        if self.mic_test {
            self.stop_mic_test();
            return;
        }
        if self.core.active_wave.is_some() || self.core.group_wave.is_some() {
            return;
        }
        if !self.core.settings_grant(crate::platform::grants::Need::Mic) {
            return;
        }
        if crate::platform::audio::start() {
            self.mic_test = true;
            self.mic_levels.clear();
            crate::log("SETTINGS: microphone test started");
        } else {
            crate::log("SETTINGS: microphone test — no audio device opened");
        }
        self.core.mark_dirty();
    }

    fn stop_mic_test(&mut self) {
        if self.mic_test {
            self.mic_test = false;
            crate::platform::audio::stop();
            crate::log("SETTINGS: microphone test stopped");
            self.core.mark_dirty();
        }
    }

}

impl super::app_core::Core {
    /// A grant for a settings test: granted (or none on this platform) goes on; not yet asked raises the prompt (the next tap starts it); refused opens its settings and says so.
    fn settings_grant(&mut self, need: crate::platform::grants::Need) -> bool {
        use crate::platform::grants;
        use crate::platform::mic_permission::MicAccess;
        match grants::status(need) {
            MicAccess::Granted | MicAccess::Unknown => true,
            MicAccess::Undetermined => {
                grants::request(need);
                false
            }
            MicAccess::Denied => {
                grants::open_settings(need);
                self.say(tr(match need {
                    grants::Need::Mic => Msg::GrantMicOff,
                    grants::Need::Camera => Msg::GrantCameraOff,
                })
                .into_owned());
                false
            }
        }
    }
}

impl PhotonApp {

    /// The tests' edges on the tick: each stops when its page is left (for another page, the settings' root or another screen) or a wave takes the device, and the microphone test drains what it captured into its level ring (nothing else reads those frames while no wave runs).
    pub(super) fn settings_tests_tick(&mut self) {
        let wave = self.core.active_wave.is_some() || self.core.group_wave.is_some();
        if self.settings_preview && (wave || self.state != AppState::Settings(SettingsPage::Beam) || self.settings_root()) {
            self.settings_preview = false;
            // A wave placed from this page took the camera over (beam_session hands the preview to its sender); otherwise the preview closes.
            if !wave {
                crate::wave::beam_session::preview_stop();
            }
            self.core.mark_dirty();
        }
        if self.mic_test && (wave || self.state != AppState::Settings(SettingsPage::Wave) || self.settings_root()) {
            // A wave reuses the open session; only a page left closes it.
            if wave {
                self.mic_test = false;
            } else {
                self.stop_mic_test();
            }
        }
        if self.mic_test {
            for (_, _, frame) in crate::platform::audio::captured_frames() {
                let sum: u64 = frame.iter().map(|s| s.unsigned_abs() as u64).sum();
                // Every captured frame is FRAME_SAMPLES long (the capture path cuts them so), never empty.
                let mean = (sum / frame.len() as u64) as u32;
                if self.mic_levels.len() >= MIC_LEVEL_FRAMES {
                    self.mic_levels.pop_front();
                }
                self.mic_levels.push_back(mean);
            }
        }
    }
}

/// The waveform's length in 5 ms frames (about 1.3 s).
pub(super) const MIC_LEVEL_FRAMES: usize = 1 << 8;

/// THE TITLE ARC (ferros, a safe circle; the settings circle's grammar, ferros COMPOSITOR.md "Titles ride the circle"): the pages under the orb go round under a finger across the page, the open page's title centred under the orb and its neighbours riding the arc in from either side.
/// The settings there have a ROOT (owner 2026-11-20, on the Pro: the orb "prolly the top level so they aren't dropped to a page and then confused because back brings you to contacts again, which it should not, it should bring you to the root menu"): the orb opens the list of every page, a tap on one opens it, Back from a page comes back to the list and Back from the list leaves.
impl PhotonApp {
    /// Whether this screen's pages ride the title arc: the settings and the conversation panel, on a safe circle.
    pub(super) fn title_arc_screen(&self) -> bool {
        crate::ui::safe_circle().is_some() && matches!(self.state, AppState::Settings(_) | AppState::ConversationPanel(_))
    }

    /// Whether the settings' root is up: the list of every page, on a safe circle (ferros).
    pub(super) fn settings_root(&self) -> bool {
        self.settings_picker && self.title_arc_screen() && matches!(self.state, AppState::Settings(_))
    }

    /// Bring the settings' root up from a page: the list from its top, the pages at rest.
    pub(super) fn open_settings_root(&mut self) {
        self.settings_picker = true;
        self.settings_rail_scroll = 0.0;
        self.settings_turn = 0.0;
        self.turn_axis = 0;
        self.change_focus(None);
        self.dirty_from("the settings' root");
    }

    /// How deep the settings under the title arc stand (ArcLevel): the root, a page, or a view a page has open inside it (Diagnostics' log, and a record inspected in it).
    pub(super) fn arc_level(&self) -> ArcLevel {
        if self.settings_picker {
            ArcLevel::Root
        } else if !matches!(self.state, AppState::Settings(SettingsPage::Diagnostics)) || !self.diag_log_view {
            ArcLevel::Page
        } else if self.diag_log_inspect.is_some() {
            ArcLevel::Inner(2)
        } else {
            ArcLevel::Inner(1)
        }
    }

    /// Back on the settings under the title arc (`arc_back`): one level up, and false from the root, where Back leaves for the contacts (the caller's).
    pub(super) fn arc_step_back(&mut self) -> bool {
        match (self.arc_level(), arc_back(self.arc_level())) {
            (_, None) => return false,
            (_, Some(ArcLevel::Root)) => self.open_settings_root(),
            (ArcLevel::Inner(2), Some(_)) => {
                self.diag_log_inspect = None;
                self.diag_log_follow = true;
            }
            (_, Some(_)) => self.diag_log_close(),
        }
        self.dirty_from("Back on the settings");
        true
    }

    /// The pages the arc goes round on this screen, as their titles, and the open one's place among them; the settings' root names itself alone.
    pub(super) fn title_arc_pages(&self) -> Option<(Vec<String>, usize)> {
        match self.state {
            AppState::Settings(_) if self.settings_picker => Some((vec![tr(Msg::SettingsTitle).into_owned()], 0)),
            AppState::Settings(page) => {
                let pages = self.settings_pages();
                let at = pages.iter().position(|p| *p == page)?;
                Some((pages.iter().map(|p| tr(Msg::PageName(*p)).into_owned()).collect(), at))
            }
            AppState::ConversationPanel(page) => {
                let rail = self.core.conversation_rail();
                // A Person page sits under Bonds, as the rail lights Bonds while one is open.
                let at = rail.iter().position(|p| *p == page).or_else(|| rail.iter().position(|p| *p == crate::ui::state::ConversationPage::Bonds))?;
                Some((rail.iter().map(|p| tr(Msg::ConversationPageName(*p)).into_owned()).collect(), at))
            }
            _ => None,
        }
    }

    /// The settings page `step` places round from `page` (wrapping: the pages go round), the neighbour a turn brings in beside the open one.
    pub(super) fn settings_page_round(&self, page: SettingsPage, step: isize) -> SettingsPage {
        let pages = self.settings_pages();
        match pages.iter().position(|p| *p == page) {
            Some(at) => pages[(at as isize + step).rem_euclid(pages.len() as isize) as usize],
            None => page,
        }
    }

    /// Open the page `step` places round from the open one (wrapping: the pages go round).
    fn turn_page(&mut self, step: isize) {
        match self.state {
            AppState::Settings(page) => {
                let p = self.settings_page_round(page, step);
                self.open_settings_page(p);
            }
            AppState::ConversationPanel(_) => {
                let rail = self.core.conversation_rail();
                if let Some((_, at)) = self.title_arc_pages() {
                    let n = rail.len() as isize;
                    self.goto_conversation_page(rail[(at as isize + step).rem_euclid(n) as usize]);
                }
            }
            _ => {}
        }
    }

    /// The finger turning the pages moved the turn by `d` pixels: the body follows it 1:1, and past half a page the next page is the open one, the turn counted from it (ferros's settings, `drag_settings`).
    pub(super) fn turn_by(&mut self, d: f32, w: f32) {
        self.settings_turn += d;
        self.turn_frame_acc += d;
        while self.settings_turn > w * 0.5 {
            self.turn_page(1);
            self.settings_turn -= w;
        }
        while self.settings_turn < -w * 0.5 {
            self.turn_page(-1);
            self.settings_turn += w;
        }
        self.slide_dirty = true;
    }

    /// The finger lifted from a turn on a frame `w` pixels wide: the page its momentum rests nearest is the open one (`settle_step`), and the snap takes the rest of the way home.
    pub(super) fn settle_title_arc(&mut self, w: f32) {
        self.turn_axis = 0;
        let step = settle_step(self.settings_turn as i32, self.turn_recent, w as i32);
        if step != 0 {
            self.turn_page(step as isize);
            self.settings_turn -= (step * w as i32) as f32;
        }
        self.turn_recent = [0; 3];
        self.turn_frame_acc = 0.0;
        self.slide_dirty = true;
    }

    /// `frames` display frames of the turn's snap home (`snap_frames`), none while a finger holds it; returns whether it moved.
    pub(super) fn title_arc_tick(&mut self, frames: u32) -> bool {
        if self.press_held && self.turn_axis == 1 || self.settings_turn == 0.0 || frames == 0 {
            return false;
        }
        self.settings_turn = snap_frames(self.settings_turn as i32, frames) as f32;
        self.slide_dirty = true;
        true
    }

    /// The open page's title tapped: on the settings it brings their root up (its own title, "Settings", does nothing); on the conversation panel the picker of every page comes up over the body, or goes.
    pub(super) fn toggle_page_picker(&mut self) {
        if matches!(self.state, AppState::Settings(_)) {
            if !self.settings_picker {
                self.open_settings_root();
            }
            return;
        }
        self.settings_picker = !self.settings_picker;
        self.change_focus(None);
        self.dirty_from("the page picker");
    }
}

/// How deep the settings stand under the title arc (ferros): their root (the list of every page), a page, or a view a page has open inside it, `n` deep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ArcLevel {
    Root,
    Page,
    Inner(u8),
}

/// Where the orb opens the settings: their root under the title arc (owner 2026-11-20: landing on a page "wasn't obvious"), a page elsewhere, where the rail beside it names them all.
pub(super) fn orb_opens(arc: bool) -> ArcLevel {
    if arc { ArcLevel::Root } else { ArcLevel::Page }
}

/// Where Back goes from `level` under the title arc: one level up, a page's inner view to the view above it and the page to the root; from the root, out (None), to the contacts (owner 2026-11-20: Back from a page "should bring you to the root menu").
pub(super) fn arc_back(level: ArcLevel) -> Option<ArcLevel> {
    match level {
        ArcLevel::Root => None,
        ArcLevel::Page => Some(ArcLevel::Root),
        ArcLevel::Inner(1) => Some(ArcLevel::Page),
        ArcLevel::Inner(n) => Some(ArcLevel::Inner(n - 1)),
    }
}

/// THE SNAP (owner 2026-11-18: "we do half of the distance per frame and floor"): `frames` display frames of a turn `px` pixels from home, each frame keeping half of what is left, floored, so it lands on 0 exactly.
/// The halving is on the magnitude with the sign put back: an arithmetic shift of a negative floors away from zero (-1 >> 1 is -1) and would never land.
pub(super) fn snap_frames(px: i32, frames: u32) -> i32 {
    let mut px = px;
    for _ in 0..frames {
        if px == 0 {
            break;
        }
        px = (px.abs() >> 1) * px.signum();
    }
    px
}

/// Which page a turn lifted at `turn` pixels rests on, 1 the next, -1 the previous, 0 the open one, on a frame `w` wide, the finger's last three frames' movements `recent` (newest first) its speed (ferros's settings, `release_settings`, owner 2026-11-06: a quick swipe short of half a page still rolls on).
/// Losing a pixel a frame, a speed of m pixels a frame goes m + (m − 1) + … + 1 = m(m + 1)/2 further; the page is the one nearest where that rests, and never more than one away (owner 2026-11-08: "clamp it to one page, no doubles").
pub(super) fn settle_step(turn: i32, recent: [i32; 3], w: i32) -> i32 {
    let m = recent.iter().map(|d| d.abs()).max().unwrap_or(0);
    let last = recent.iter().find(|&&d| d != 0).copied().unwrap_or(0);
    let rest = turn + last.signum() * m * (m + 1) / 2;
    // Nearest page: past half a page each way (integer division truncates toward zero, so the half is added away from zero first); the sign alone keeps it to one page.
    ((rest + rest.signum() * w / 2) / w).signum()
}

/// Hand a release manifest our own poll just verified to the UI, to hold and pass on to the peers (network/peer_release.rs); one stamped ahead of now is not held.
fn hold_polled_release(tx: &std::sync::mpsc::Sender<UpdateEvent>, bytes: Vec<u8>, stamp: i64, rows: Vec<crate::network::updates::ManifestRow>) {
    let hash = *blake3::hash(&bytes).as_bytes();
    if let Some(rel) = crate::network::peer_release::held_from_poll(bytes, stamp, rows, vsf::eagle_time_oscillations()) {
        crate::log_err!(tx.send(UpdateEvent::ReleaseChecked { hash, from: None, result: Ok(rel) }), "hand a polled release manifest to the UI");
    }
}

/// Whether SELF is owed one of our own fields: `local` holds one newer than `settled` (what the identity space last said) with another value. A field SELF never held is owed only when it says something; an empty one would ask a settle that changes nothing.
fn self_owed_by(local: &[(fgtw::profile::Field, Vec<u8>, i64)], settled: &[(fgtw::profile::Field, Vec<u8>, i64)]) -> bool {
    local.iter().any(|(f, v, at)| settled.iter().find(|(sf, _, _)| sf == f).map_or(!v.is_empty(), |(_, sv, sat)| at > sat && v != sv))
}

#[cfg(test)]
mod self_tests {
    use super::self_owed_by;
    use fgtw::profile::Field;

    #[test]
    fn self_is_owed_only_a_newer_different_value() {
        let settled = vec![(Field::Name, b"Bloom".to_vec(), 100)];
        assert!(!self_owed_by(&[(Field::Name, b"Bloom".to_vec(), 100)], &settled), "what the space holds");
        assert!(self_owed_by(&[(Field::Name, b"Blossom".to_vec(), 200)], &settled), "an edit here");
        assert!(!self_owed_by(&[(Field::Name, b"Bud".to_vec(), 50)], &settled), "older than the space: the space's wins, nothing to carry");
        assert!(self_owed_by(&[(Field::AvatarPin, vec![7; 64], 10)], &settled), "a field the space never held");
        assert!(!self_owed_by(&[(Field::Name, Vec::new(), 10)], &[]), "an empty field the space never held changes nothing");
        assert!(self_owed_by(&[(Field::Name, Vec::new(), 200)], &settled), "a cleared name is a value");
    }
}

#[cfg(test)]
mod arc_tests {
    use super::{arc_back, orb_opens, settle_step, snap_frames, ArcLevel};
    use crate::ui::photon_app::driver::FrameClock;

    /// Under the title arc the orb opens the settings' root and Back climbs one level at a time: a record in the log to the log, the log to its page, a page to the root, the root out to the contacts; elsewhere the orb opens a page, as it always did.
    #[test]
    fn the_orb_opens_the_root_and_back_climbs_to_the_contacts() {
        assert_eq!(orb_opens(true), ArcLevel::Root);
        assert_eq!(orb_opens(false), ArcLevel::Page);
        assert_eq!(arc_back(ArcLevel::Inner(2)), Some(ArcLevel::Inner(1)));
        assert_eq!(arc_back(ArcLevel::Inner(1)), Some(ArcLevel::Page));
        assert_eq!(arc_back(ArcLevel::Page), Some(ArcLevel::Root));
        assert_eq!(arc_back(ArcLevel::Root), None, "from the root Back leaves for the contacts");
    }

    /// Lifted with no speed, a turn past half a page rests on the next page (or the one before) and one short of half comes back; a quick flick short of half rolls on, as ferros's settings do, never more than one page.
    #[test]
    fn a_turn_past_half_a_page_goes_on_and_short_of_half_comes_back() {
        let w = 1344;
        assert_eq!(settle_step(w / 2 + 1, [0; 3], w), 1);
        assert_eq!(settle_step(w / 2 - 1, [0; 3], w), 0);
        assert_eq!(settle_step(-(w / 2 + 1), [0; 3], w), -1);
        assert_eq!(settle_step(-(w / 2 - 1), [0; 3], w), 0);
        assert_eq!(settle_step(0, [0; 3], w), 0);
        // A flick at 40 pixels a frame from a fifth of a page coasts 820 more: past half, so on to the next.
        assert_eq!(settle_step(w / 5, [40, 38, 30], w), 1);
        // The same flick back the other way from the same place returns.
        assert_eq!(settle_step(w / 5, [-40, -38, -30], w), 0);
        // However hard the flick, one page.
        assert_eq!(settle_step(w / 2, [400, 400, 400], w), 1);
    }

    /// The snap keeps half of what is left each display frame, floored, and lands on 0 exactly in whole frames, from either side; a panel ticking every other frame (60 ticks a second on a 120 Hz panel, two frames a tick) lands in the same frames, half the ticks, as one ticking every frame.
    #[test]
    fn the_snap_lands_in_whole_frames_at_60_and_120_hz() {
        assert_eq!(snap_frames(100, 1), 50);
        assert_eq!(snap_frames(-100, 1), -50);
        assert_eq!(snap_frames(1, 1), 0, "the last pixel lands");
        assert_eq!(snap_frames(-1, 1), 0, "from below too, not stuck at -1");
        for px in [1344i32, 700, -537, 3] {
            // Frames to land: the bits of the distance, each frame dropping one.
            let bits = 32 - px.unsigned_abs().leading_zeros();
            assert_eq!(snap_frames(px, bits), 0, "{px} home in {bits} frames");
            assert_ne!(snap_frames(px, bits - 1), 0, "{px} not home a frame sooner");
            for tick_hz in [60f32, 120.] {
                let mut clock = FrameClock::default();
                let (mut at, mut frames, mut ticks) = (px, 0u32, 0u32);
                while at != 0 {
                    let n = clock.advance(1. / tick_hz, 120.);
                    // The same distance after these frames as after as many single frames.
                    let mut one_by_one = at;
                    for _ in 0..n {
                        one_by_one = snap_frames(one_by_one, 1);
                    }
                    at = snap_frames(at, n);
                    assert_eq!(at, one_by_one);
                    frames += n;
                    ticks += 1;
                }
                assert!(frames >= bits && frames <= bits + 1, "{px} at {tick_hz} Hz: home in {frames} frames, the snap's {bits} (a tick spanning two may pass one more)");
                // Half the ticks at 60 Hz, each passing two frames; a tick may fall a hair short of a whole frame in floating point and pass one fewer, its fraction carried.
                let want = if tick_hz == 120. { bits } else { (bits + 1) / 2 };
                assert!(ticks >= want && ticks <= want + 1, "{px} at {tick_hz} Hz: {ticks} ticks, about {want}");
            }
        }
    }
}
