//! Conversation + contact state — hints/orb/focus, conversation accessors, avatar sync and downloads, braid RX commit, chain syncs, history pages, and inbox drains.

use super::*;

/// The recency window behind the walk-away-gap fix (2026-08-18, Nick-approved): silent alert-duty discharge requires a POKE on this device (a press, a key press or a text commit — `last_poke`; never a hover, a scroll or a focus gain, Nick 2026-10-10) within this span, checked ONLY at the message-arrival edge (an Instant comparison — never a scheduled timer). The cost side, accepted: passively watching a conversation past this span without touching anything means an arriving message dings the fleet (the watcher's own banner stays suppressed by the attended+attention gate).
pub(super) const ATTENTION_RECENCY: std::time::Duration = std::time::Duration::from_secs(120);

impl PhotonApp {
    /// Apply a focus change: update `self.focused`, then walk the widget tree via `apply_focus_change` so the old + new widgets fire `set_focused(false/true)` and mark their caches dirty. Returns `true` if anything changed (caller decides whether to request a redraw — most callers do). Also drops a one-shot Android keyboard-show/hide request when focus enters or leaves a textbox; the Activity reads it via `FluorApp::wants_keyboard` after each touch and raises / dismisses the soft IME accordingly. Dismiss the standing hints (the desktop avatar prompt) and clear the transient search status. Called on any click or keystroke: hints are event-shown and interaction-cleared — never hover- or time-driven. The avatar prompt's dismissal is reset on each `Ready` entry.
    pub(super) fn clear_hints(&mut self) {
        self.hints_dismissed = true;
        self.search_status = None;
        // Toasts deliberately DON'T clear here (clicks and scrolls reach this path): the user may want to click around or zoom to READ the toast. Toasts clear on a keystroke/IME commit (clear_toast at those arms) or a screen change (the tick's discriminant watch) — still interaction-cleared, never time-based.
    }

    /// Clear the transient toast + its screen snapshot. Fired by plain keystrokes, IME commits, and the tick's screen-change watch — NEVER by clicks, scrolls, or zoom chords, so the toast survives the user zooming in to read it.
    pub(super) fn clear_toast(&mut self) {
        // A toast the core has said and the app has not taken yet is cleared with the one on screen, or it would show after the clear.
        self.core.events.retain(|e| !matches!(e, super::app_core::CoreEvent::Toast(_)));
        self.ready_toast = None;
        self.ready_toast_screen = None;
    }

    /// The launch screen follows the core's phase: its step while unattested, and the contacts once attested if the person was on the launch screen (anyone on another screen stays there).
    pub(super) fn show_phase(&mut self) {
        match &self.core.phase {
            super::app_core::Phase::Launch(step) => self.state = AppState::Launch(step.clone()),
            super::app_core::Phase::Attested => {
                if matches!(self.state, AppState::Launch(_)) {
                    self.state = AppState::Ready;
                }
            }
        }
    }

    /// A press or an answer handled by the app moves the attest to that step and shows it at once.
    pub(super) fn enter(&mut self, step: LaunchState) {
        self.core.phase = super::app_core::Phase::Launch(step);
        self.show_phase();
    }

    /// The attest is done, handled by the app: the phase and the screen move together.
    pub(super) fn attested_now(&mut self) {
        self.core.phase = super::app_core::Phase::Attested;
        self.show_phase();
    }

    /// EVENTS OUT (the core/view split, stage 2): take what the core has said since the last drain and show it. Called before anything reads the toast: the draw tick, the frame, the headless tick and the headless command that answers with it.
    pub(super) fn drain_core_events(&mut self) {
        for event in std::mem::take(&mut self.core.events) {
            match event {
                super::app_core::CoreEvent::Toast(words) => {
                    self.ready_toast = Some(words);
                    // The tick's screen watch names the screen this toast first shows on.
                    self.ready_toast_screen = None;
                }
                super::app_core::CoreEvent::SettingsLoaded => {
                    // Also syncs the render-edge dozenal mirror.
                    self.apply_settings_to_ui();
                    self.publish_profile_name();
                    self.publish_avatar_pin();
                }
            }
        }
    }

    /// Pixels of the screen bottom currently covered by the soft keyboard: Android's IME, or a keyboard the host composites over the frame (ferros, `on_keyboard_inset`); 0 elsewhere / closed. The surface NEVER resizes for the IME (adjustNothing — so the full-screen harmonic mean IS the scale, by construction, no pinning); bottom-anchored interactive strips (the conversation compose bar + message list) subtract this to ride above the keyboard.
    pub(super) fn ime_lift(&self) -> f32 {
        #[cfg(target_os = "android")]
        {
            // Edge to edge (2026-09-16): with no keyboard the gesture-nav bar is the bottom obstruction, and the compose box lifts above it exactly as it lifts above the keyboard; the keyboard's raw inset already covers the bar it sits on.
            crate::platform::jni_android::ime_inset_px().max(crate::platform::jni_android::bottom_inset_px()) as f32
        }
        // Elsewhere the rows a host's composited keyboard covers (ferros's system keyboard, `on_keyboard_inset`), 0 on a host that has none.
        #[cfg(not(target_os = "android"))]
        {
            self.keyboard_rows as f32
        }
    }

    /// The compose bar's lift off the frame's bottom: the keyboard's rows (`ime_lift`) and, on a safe circle (ferros), enough that the bar's lower corners stay inside the circle, clear of the helm's Back and Deck; softly the larger, so the bar never jumps between the two.
    /// `unit` is the layout unit; the bar spans `side .. w − side` (`compose_side`) and rests `COMPOSE_MARGIN` units above whatever it is lifted off.
    pub(super) fn bottom_lift(&self, buf_w: usize, buf_h: usize, unit: f32) -> f32 {
        let kb = self.ime_lift();
        match crate::ui::safe_circle() {
            Some(c) => {
                let margin = unit * COMPOSE_MARGIN;
                crate::ui::safe_layout::soft_max(kb + margin, crate::ui::safe_layout::bar_floor(&c, buf_h as f32, compose_side(buf_w, buf_h, unit), unit)) - margin
            }
            None => kb,
        }
    }

    /// Put the orb where the frame wants it: at the top of the safe circle, centred under the camera, on a host with one (ferros, `ui::safe_circle`); in the corner by the chrome's own rule elsewhere.
    /// Called at each resize, zoom included, and when the safe circle moves (the tick's watch).
    pub(super) fn place_orb(&mut self, ctx: &Context) {
        let place = crate::ui::safe_circle().map(|c| {
            let l = crate::ui::safe_layout::OrbLayout::compute(&c, ctx.viewport.width_px as f32, ctx.viewport.effective_span() / 32.);
            l.orb
        });
        if let Some(chrome) = self.chrome.as_mut() {
            chrome.set_orb_place(place);
        }
    }

    /// Point the top-left orb at the right subject: in a conversation it becomes the PEER's avatar with a ring in THEIR presence-tier colour (their online state, not ours); everywhere else it's the Photon brand orb with our own FGTW-connectivity ring. SIBLINGS count — a bridge conversation shows the target machine's gradient avatar and ITS tier ring, not the brand orb with our own ring (field 2026-09-04). Diffed on (contact, has-avatar) so the Icon rebuild only fires on a real change, not every frame.
    /// A rebuilt orb marks the chrome layer for its re-raster (setting `app_icon` alone marks nothing, so a picture that arrived at rest stayed off the orb until something else re-rastered the chrome; the Pro 2026-11-18) and returns true, so the tick asks for the frame that shows it.
    pub(super) fn update_orb(&mut self) -> bool {
        // THE WAVE ORB (Nick 2026-09-28): while an Active wave owns the screen, the orb is a solid disk in the path colour — no logo, no avatar (both avatars are already on screen). An icon-less orb renders as its ring colour, filled.
        let wave_pi = self
            .core
            .active_wave
            .as_ref()
            .filter(|w| w.phase == crate::wave::WavePhase::Active && !self.wave_minimized)
            .map(|w| self.core.contact_index_by_handle_hash(&w.peer_handle_hash));
        if let Some(pi) = wave_pi {
            let colour = self.core.wave_path_colour(pi);
            if self.orb_wave != Some(colour) {
                self.orb_wave = Some(colour);
                if let Some(chrome) = self.chrome.as_mut() {
                    chrome.app_icon = None;
                    chrome.set_orb_tint(fluor::host::chrome::OrbTint::Custom { ring: colour, brighten: false });
                    chrome.invalidate_chrome();
                    return true;
                }
            }
            return false;
        }
        if self.orb_wave.take().is_some() {
            // Leaving the wave: forget the last-built key so the normal orb rebuilds from scratch, brand orb included.
            self.orb_key = None;
            self.orb_contact = None;
            self.orb_self = None;
            if let Some(chrome) = self.chrome.as_mut() {
                chrome.app_icon = self.photon_orb.clone();
                chrome.set_orb_tint(orb_tint_for(self.shown_reachable));
                chrome.invalidate_chrome();
            }
        }
        let target: Option<usize> = match self.state {
            AppState::Conversation | AppState::ConversationPanel(_) => self.core.active_contact(),
            _ => None,
        };
        // The diff key must cover EVERYTHING the orb renders from, because this early-return is the only thing between a state change and a stale orb: contact, avatar presence, the avatar PIN (a new picture always rotates it, so pixel churn needs no hashing), and the ring colour + brighten flag (connection tier — validated_path and the relay flag mutate with no event of their own). Keying on (contact, has-avatar) alone left the ring and a re-picked avatar frozen until a screen change rebuilt the orb (field, 2026-08-05).
        let has_avatar = target.map_or(false, |ci| self.core.contacts[ci].avatar_pixels.is_some());
        // Computed before the chrome borrow pins `self`. A zero-remote conversation is on this machine: LAN ring, always bright.
        let orb_has_remote = target.is_some_and(|ci| self.core.has_remote(&self.core.contacts[ci]));
        // The orb brightens only while the pointer is on someone else's face (owner 2026-11-20: never for being online, which the ring already shows).
        let orb_hovered = self.chrome.as_ref().is_some_and(|c| c.app_icon_btn.hovered);
        let orb_key = target.map(|ci| {
            let c = &self.core.contacts[ci];
            (
                c.id,
                has_avatar,
                c.avatar_pin,
                self.core.row_ring_tier(c),
                orb_hovered,
            )
        });
        // On a safe circle (ferros) the orb outside a conversation is our own face once we are someone (before, the brand orb), the one under the camera that the Ready screen used to draw large: keyed on our picture (a sample of its bytes, so a new pick shows) or our gradient's seed.
        let orb_self = (target.is_none() && self.core.signed_in() && crate::ui::safe_circle().is_some()).then(|| self.own_face_key());
        if orb_key == self.orb_key && target.is_some() == self.orb_contact.is_some() && orb_self == self.orb_self {
            return false;
        }
        self.orb_key = orb_key;
        self.orb_self = orb_self;
        self.orb_contact = target.map(|ci| self.core.contacts[ci].id); // PROOF: `target` came from active_contact() this call
        self.orb_had_avatar = has_avatar;
        let own_seed = self.core.own_gradient_seed();
        let Some(chrome) = self.chrome.as_mut() else {
            return false;
        };
        chrome.invalidate_chrome();
        match target {
            Some(ci) => {
                let c = &self.core.contacts[ci];
                // VSF-RGB source (256² avatar, or the deterministic gradient placeholder) → α+darkness packed, exactly the brand orb's format, so the chrome renders it thru the identical pipeline.
                let (src, diam): (Vec<u8>, usize) = match c.avatar_pixels.as_ref() {
                    Some(px)
                        if px.len()
                            == crate::ui::avatar::AVATAR_SIZE
                                * crate::ui::avatar::AVATAR_SIZE
                                * 3 =>
                    {
                        (px.clone(), crate::ui::avatar::AVATAR_SIZE)
                    }
                    _ => {
                        let d = 64usize;
                        (
                            gradient_avatar_rgb(proof_gradient_seed(&c.handle_proof), d),
                            d,
                        )
                    }
                };
                let ring = super::row_ring_tier_in(&self.core.contacts, c, orb_has_remote);
                chrome.app_icon = Some(orb_icon_of(&src, diam));
                chrome.set_orb_tint(fluor::host::chrome::OrbTint::Custom {
                    ring,
                    brighten: orb_hovered,
                });
            }
            None => {
                chrome.app_icon = match orb_self {
                    Some(_) => {
                        let (src, diam) = match self.device_avatar_pixels.as_ref() {
                            Some(px) if px.len() == crate::ui::avatar::AVATAR_SIZE * crate::ui::avatar::AVATAR_SIZE * 3 => (px.clone(), crate::ui::avatar::AVATAR_SIZE),
                            _ => (gradient_avatar_rgb(own_seed, 64), 64),
                        };
                        Some(orb_icon_of(&src, diam))
                    }
                    None => self.photon_orb.clone(),
                };
                chrome.set_orb_tint(orb_tint_for(self.shown_reachable));
            }
        }
        true
    }

    /// What our own face on the orb is drawn from: a sample of our picture's bytes (any new pick changes it) or, with none, our gradient's seed.
    fn own_face_key(&self) -> u64 {
        match self.device_avatar_pixels.as_ref() {
            Some(px) => px.iter().step_by(px.len() / 64 + 1).fold(1u64, |h, &b| h.rotate_left(5) ^ b as u64),
            None => self.core.own_gradient_seed(),
        }
    }

    pub(super) fn change_focus(&mut self, new: Option<HitId>) -> bool {
        if new == self.focused {
            // No focus change — but a re-tap on the ALREADY-focused textbox must still re-raise the keyboard (dismissed by a back-press) and reset the IME buffer. Fire those one-shots and return; skip the focus-walk (nothing moved).
            if self.is_textbox(new) {
                self.pending_keyboard_request = Some(true);
                self.pending_input_reset = true;
                return true;
            }
            return false;
        }
        let old = self.focused;
        let was_textbox = self.is_textbox(old);
        let is_textbox = self.is_textbox(new);
        #[cfg(feature = "development")]
        crate::logf!(
            "FOCUS: {} -> {} (textbox {} -> {})",
            format!("{:?}", old),
            format!("{:?}", new),
            was_textbox,
            is_textbox
        );
        if is_textbox {
            // ANY focus landing on a textbox raises the soft keyboard — not only the off→on transition. Tapping a textbox that's already focused (keyboard was dismissed by a back-press) must re-raise it; the old transition-only guard left the box focused with no keyboard and no way up. Leaving a textbox still requests hide.
            self.pending_keyboard_request = Some(true);
            // Entering a textbox also restarts IME input, dropping any stale composing buffer the soft keyboard held from a DIFFERENT screen's textbox (Samsung predictive keyboards resurrect it — "type 'the', switch screens, tap a box, 'the' reappears"). One-shot; the Activity calls InputMethodManager.restartInput.
            self.pending_input_reset = true;
        } else if was_textbox {
            self.pending_keyboard_request = Some(false);
        }
        // SAVE-ON-BLUR for the You-page profile boxes (Nick 2026-09-02 — the Update button is gone): leaving any profile field/tag box writes the batch. save_you_profile diffs against the stored values, so a no-change blur costs nothing and fires no fleet push.
        if let Some(old_hit) = old {
            let leaving_you_field = self.you_fields.iter().any(|f| {
                f.tb.hit_id() == old_hit
                    || f.tag_tb.as_ref().is_some_and(|t| t.hit_id() == old_hit)
            });
            if leaving_you_field {
                self.save_you_profile();
            }
        }
        self.focused = new;
        widget::apply_focus_change(self, old, new);
        // A textbox focus EDGE re-rasters the full bg layer: the focus glow rays extend past the pill into the noise backdrop, and the dirty-gated bg cache never repaints under them on its own — a deselected box's glow lingered baked into the background (the contacts search box "un-deselectable" look). One noise re-raster per focus change, same cost precedent as a screen change.
        if was_textbox || is_textbox {
            if let Some(chrome) = self.chrome.as_mut() {
                chrome.invalidate_bg();
            }
            self.core.mark_dirty();
        }
        // Restart blink so the cursor lands solid on the newly-focused textbox instead of mid-cycle dark. `start` resets the phase to the start of the visible half whether the timer was already running or not.
        self.blink_timer.start(Instant::now());
        true
    }

    // ───────── CLUTCH ceremony machinery (extracted verbatim from the retired src/ui/app.rs; only field-access seams adapted: device_keypair/event_proxy are Option here, user_identity_seed → session.identity_seed, window_dirty → the returned changed bool) ─────────

}

impl super::app_core::Core {
    /// OUR party id when this device participates in a SIBLING ceremony (fleet weave): device-derived, since all our devices share one handle_hash. `None` only pre-init (device_keypair unset).
    pub(super) fn our_sibling_pid(&self) -> Option<[u8; 32]> {
        self.device_keypair
            .as_ref()
            .map(|kp| crate::crypto::clutch::sibling_party_id(kp.public.as_bytes()))
    }

    /// `&self` convenience over [`ceremony_parked_by`] for sites that aren't mid-mutable-walk.
    pub(super) fn ceremony_parked(&self, c: &crate::types::Contact) -> bool {
        let our_device = self.device_keypair.as_ref().map(|kp| *kp.public.as_bytes());
        ceremony_parked_by(c, our_device, &sibling_presence_snapshot(&self.contacts))
    }

    /// CLUTCH-gate trust for a `sender_pubkey` offering/KEMing/proving against the contact resolved by conversation-token. For a FRIEND that contact is asked `knows_device` (fold-respecting: first-met pre-fold, any current fleet member post-fold). For a SIBLING it's different in kind: a sibling contact only knows its OWN device, so `knows_device` on one sibling can NEVER recognize a DIFFERENT sibling's offer (the "untrusted/removed device — dropping" braid-in stall). The right question for a sibling target is "is the sender any device of OUR OWN fleet" — the sibling set is exactly our other devices, so accept a sender that is another of our siblings (or, defensively, our own device echoed back over the relay).
    pub(super) fn sender_trusted_for(
        &self,
        contact: &crate::types::Contact,
        sender_pubkey: &[u8; 32],
    ) -> bool {
        if contact.is_sibling {
            let our_device = self.device_keypair.as_ref().map(|kp| *kp.public.as_bytes());
            our_device == Some(*sender_pubkey)
                || self
                    .contacts
                    .iter()
                    .any(|c| c.is_sibling && c.device_key() == Some(*sender_pubkey))
        } else {
            contact.knows_device(sender_pubkey)
        }
    }

    /// OUR party id in a ceremony with `contact`: the identity PUBKEY for friends (the value they pin at first-met — never the seed, which must not travel or be stored anywhere but our own registers), the device-derived sibling pid for fleet siblings. Every slot lookup, conversation token, ceremony id, and chain index in a ceremony must use THIS, not `session.identity_seed` directly.
    pub(super) fn our_party_id(&self, contact: &crate::types::Contact) -> Option<[u8; 32]> {
        if contact.is_sibling {
            self.our_sibling_pid()
        } else {
            self.own_party_id()
        }
    }
}

impl PhotonApp {

    // (Chains-first paths — chat/ACK receive — resolve our party id INLINE: whichever of (identity seed, sibling pid) is a participant. A &self helper can't be called there while the chains are mutably borrowed.)

}

impl super::app_core::Core {
    /// Does this contact's conversation reach anyone besides us? THE question every keygen, presence, probe and offer gate actually asks — a zero-remote conversation has nothing to exchange, nobody to ping, and no offline state to show. `false` when the session isn't up, which every gate treats as "not yet".
    pub(super) fn has_remote(&self, c: &crate::types::Contact) -> bool {
        self.our_party_id(c)
            .is_some_and(|us| c.remote_count(&us) > 0)
    }

    /// Zero remote participants — the conversation lives entirely on this device (notes-to-self). NOT the complement of [`Self::has_remote`]: with no session both are `false`, so gates stay closed and display falls back to the peer rendering.
    pub(super) fn is_zero_remote(&self, c: &crate::types::Contact) -> bool {
        self.our_party_id(c)
            .is_some_and(|us| c.remote_count(&us) == 0)
    }

    /// A row's HONEST ring tier — the general rule for every row: the best connectivity tier over the devices this conversation has to reach. For a friend row that is the friend (their own row's classification); for the self/notes row it is the fleet SIBLINGS — same classifier, different counterparty set, so a dead sync partner shows as a grey ring instead of a hardcoded always-LAN lie (the 13-vs-0 notes divergence was invisible precisely because self always rendered "connected"). No siblings = single-device fleet: the row lives here alone, nearest possible = LAN.
    pub(super) fn row_ring_tier(&self, c: &crate::types::Contact) -> u32 {
        super::row_ring_tier_in(&self.contacts, c, self.has_remote(c))
    }

    /// The conversation `self.contacts[ci]` stands for, if it has materialized. `None` before the session is up or before anything touched it.
    pub(super) fn conv_of(&self, ci: usize) -> Option<&crate::types::Conversation> {
        let c = self.contacts.get(ci)?;
        let id = c.conversation(&self.our_party_id(c)?).id();
        self.conversations.iter().find(|v| v.id() == id)
    }

    /// The contact row the active conversation is with — RESOLVED from the id, never stored. `None` when nothing is open or the participant left the roster, which is an honest answer where a stale index was a lie.
    /// The row holding contact `id` now, by linear search over tens of contacts.
    /// Anything that outlives the call that found a contact — a queued send, a worker's reply, a selection, an open viewer — carries the [`ContactId`], never the index: an index names whichever row sits there when the job runs, and a removal in between points it at the NEXT contact.
    pub(super) fn ci_of(&self, id: &ContactId) -> Option<usize> {
        self.contacts.iter().position(|c| c.id == *id)
    }

    /// A conversation by id — no vault load (an open conversation always exists in memory).
    pub(super) fn conv_by_id(&self, id: crate::types::ConversationId) -> Option<&crate::types::Conversation> {
        self.conversations.iter().find(|v| v.id() == id)
    }

    /// A conversation by id, mutable — no vault load.
    pub(super) fn conv_by_id_mut(&mut self, id: crate::types::ConversationId) -> Option<&mut crate::types::Conversation> {
        self.conversations.iter_mut().find(|v| v.id() == id)
    }

    /// The contact a conversation is the two-member (or one-member) conversation OF, while those still ride their contact (docs/conversations.md §7 retires the split); `None` for a roster-backed conversation.
    pub(super) fn pair_contact_of(&self, id: crate::types::ConversationId) -> Option<usize> {
        if self.conv_by_id(id).is_some_and(|v| v.is_molecule()) {
            return None;
        }
        (0..self.contacts.len()).find(|&ci| {
            let c = &self.contacts[ci];
            self.our_party_id(c).is_some_and(|us| c.conversation(&us).id() == id)
        })
    }

    /// The roster a roster-backed conversation stands on, by its id.
    pub(super) fn roster_id_of(&self, id: crate::types::ConversationId) -> Option<crate::types::molecule::MoleculeId> {
        self.conv_by_id(id).filter(|v| v.is_molecule()).map(|_| crate::types::molecule::MoleculeId(*id.as_bytes()))
    }

    /// Send a row in ANY conversation (docs/conversations.md): a text, a reply, an edit, a reaction — the one door the row actions use, whatever the size.
    pub(super) fn send_in_conversation(&mut self, id: crate::types::ConversationId, body: &str, reference: Option<(crate::types::RefKind, i64)>) -> bool {
        self.send_row(id, body, reference, None, Vec::new())
    }

    /// Send a hidden control row (a delete marker) in ANY conversation: it lands as our own hidden row first (re-ACK durability), then rides to every other member.
    pub(super) fn send_control_in_conversation(&mut self, id: crate::types::ConversationId, control: crate::types::RowControl, eagle_time: i64) -> bool {
        if let Some(gid) = self.roster_id_of(id) {
            let Some(our_pid) = self.own_party_id() else {
                return false;
            };
            let mut row = crate::types::ChatMessage::control(control.clone(), true, eagle_time);
            row.author = Some(our_pid);
            if let Some(conv) = self.conv_by_id_mut(id) {
                conv.insert_message_sorted(row);
            }
            self.persist_conversation_async(id);
            let wire = crate::network::message_package::MoleculeWire { from: our_pid, woven_authors: Vec::new(), blob: None, wrap: None, deliver: None, answer: None };
            return self.molecule_transmit(gid, "", eagle_time, None, None, Some(&wire), Some(&control));
        }
        match self.pair_contact_of(id) {
            Some(ci) => self.send_control(ci, control, eagle_time),
            None => false,
        }
    }

    /// Re-fire one of our own rows on the wire at its ORIGINAL stamp, in any conversation (identity preserved — every member dedups and re-ACKs, so this is always safe). Returns whether it went out.
    pub(super) fn retransmit_row(&mut self, id: crate::types::ConversationId, ts: i64) -> bool {
        let Some(row) = self.conv_by_id(id).and_then(|v| v.messages.iter().find(|m| m.is_outgoing && m.timestamp == ts).cloned()) else {
            return false;
        };
        if let Some(gid) = self.roster_id_of(id) {
            let Some(our_pid) = self.own_party_id() else {
                return false;
            };
            let wire = crate::network::message_package::MoleculeWire { from: our_pid, woven_authors: Vec::new(), blob: None, wrap: None, deliver: None, answer: None };
            return self.molecule_transmit(gid, &row.content, ts, row.reference, None, Some(&wire), row.control.as_ref());
        }
        let Some(ci) = self.pair_contact_of(id) else {
            return false;
        };
        let bw = self.bridge_wire_for_row(ci, ts);
        self.chain_transmit(ci, &row.content, ts, row.reference, bw.as_ref())
    }

    /// One local edit to rows already held (a star, a fetch hint, a tombstone): persist the conversation and carry the rows to our siblings.
    pub(super) fn persist_and_push_rows(&mut self, id: crate::types::ConversationId, rows: &[crate::types::ChatMessage]) {
        self.persist_conversation_async(id);
        if !rows.is_empty() {
            self.push_conversation_rows_to_siblings(id, rows, None);
        }
    }

    pub(super) fn active_contact(&self) -> Option<usize> {
        let id = self.active_conversation?;
        (0..self.contacts.len()).find(|&ci| {
            let c = &self.contacts[ci];
            self.our_party_id(c)
                .is_some_and(|us| c.conversation(&us).id() == id)
        })
    }

    /// The GROUP the active conversation is, as an index into `molecule_rosters` — `None` when the open conversation is a friendship (or nothing is open).
    pub(super) fn active_molecule(&self) -> Option<usize> {
        let id = self.active_conversation?;
        if !self.conversations.iter().any(|v| v.id() == id && v.is_molecule()) {
            return None;
        }
        self.molecule_rosters.iter().position(|(g, _)| g.0 == *id.as_bytes())
    }
}

impl PhotonApp {

    /// Open a group conversation (docs/molecules.md §10.5) — the same reset `open_conversation_with` does for a contact, keyed on the group's stable id.
    pub(super) fn open_molecule_conversation(&mut self, gi: usize) {
        if let Some(gid) = self.core.molecule_rosters.get(gi).map(|(g, _)| *g) {
            self.open_conversation(crate::types::FriendshipId::from_bytes(gid.0));
        }
    }

}

impl super::app_core::Core {
    /// The open conversation's header (docs/conversations.md Phase 2): one view at any size, computed before the chrome borrow.
    /// Does any other standing member of this group sit online on a validated DIRECT path (not the relay)? A group wave needs one, as a pair's does (Nick 2026-11-01: "we should have a missing or greyed out beam/wave if we do not have a direct connection regardless").
    /// A member we never friended has no validated path we can see, so only friends count.
    pub(super) fn molecule_direct_path(&self, gi: usize) -> bool {
        let Some((_, roster)) = self.molecule_rosters.get(gi) else {
            return false;
        };
        let us = self.own_party_id();
        roster.standing().into_iter().filter(|p| Some(*p) != us).any(|p| {
            self.contacts.iter().any(|c| !c.is_sibling && c.handle_hash == p && c.is_online && c.validated_path.is_some_and(|(a, _)| a != crate::network::status::RELAY_ADDR))
        })
    }

    pub(super) fn conv_header(&self) -> Option<super::ConvHeader> {
        let id = self.active_conversation?;
        if let Some(gid) = self.roster_id_of(id) {
            let roster = &self.molecule_rosters.iter().find(|(g, _)| *g == gid)?.1;
            let us = self.own_party_id();
            let others: Vec<[u8; 32]> = roster.standing().into_iter().filter(|p| Some(*p) != us).collect();
            let members: Vec<&crate::types::Contact> = others.iter().filter_map(|p| self.contacts.iter().find(|c| !c.is_sibling && c.handle_hash == *p)).collect();
            let standing = self.molecule_locals.iter().find(|(g, _)| *g == gid).map(|(_, l)| l.phase).unwrap_or_default() == crate::storage::molecule::MoleculePhase::Standing;
            let title = roster.display_title();
            // The ring: the best tier over the members we can see (a stranger's presence is never granted).
            let tier = members.iter().map(|c| super::contact_conn_tier(c)).min().unwrap_or(super::ConnTier::Offline);
            return Some(super::ConvHeader {
                ci: None,
                conv_id: id,
                remote: others.len(),
                has_real_name: !title.is_empty(),
                title,
                seed: gid.0,
                colour_party: Some(gid.0),
                woven: standing,
                owner_woven: false,
                superseded: false,
                ended: false,
                clutch_complete: true,
                clutch_line: String::new(),
                roster: true,
                sibling: false,
                device_key: None,
                ring: super::ring_colour_of(tier),
                online: members.iter().any(|c| c.is_online),
            });
        }
        let ci = self.pair_contact_of(id)?;
        let c = &self.contacts[ci];
        let us = self.our_party_id(c)?;
        let remote = c.remote_count(&us);
        Some(super::ConvHeader {
            ci: Some(ci),
            conv_id: id,
            remote,
            title: super::contact_visible_name(c, self.session.as_ref().map(|se| &se.identity_seed), self.fleet_settings.as_ref()),
            has_real_name: c.has_real_name(),
            seed: c.handle_proof,
            colour_party: (remote > 0).then_some(c.handle_hash),
            woven: c.chain_woven,
            owner_woven: c.owner_woven,
            superseded: c.identity_superseded,
            ended: c.identity_ended,
            clutch_complete: c.clutch_state == crate::types::ClutchState::Complete,
            clutch_line: super::contact_status_line(c, self.device_keypair.as_ref().map(|kp| *kp.public.as_bytes()), self.session.as_ref().map(|se| &se.identity_seed), self.contacts.iter().any(|s| s.is_sibling), self.fleet_settings.as_ref()),
            roster: false,
            sibling: c.is_sibling,
            device_key: c.device_key(),
            ring: super::row_ring_tier_in(&self.contacts, c, remote > 0),
            online: c.is_online,
        })
    }
}

impl PhotonApp {

    /// Open the conversation this contact row stands for.
    /// ENTER a group's conversation: the screen, the scroll chrome, the unread clear — the group-row tap and a notification tap both land here.
    pub(super) fn enter_molecule(&mut self, gi: usize) {
        if let Some(gid) = self.core.molecule_rosters.get(gi).map(|(g, _)| *g) {
            self.enter_conversation(crate::types::FriendshipId::from_bytes(gid.0));
        }
    }

    /// ENTER a pair's conversation with contact `ci`: the screen, unread clear, a fresh presence probe and the header avatar — the People tap and a notification tap both land here.
    pub(super) fn enter_pair_conversation(&mut self, ci: usize) {
        if let Some(id) = self.core.contacts.get(ci).and_then(|c| self.core.our_party_id(c).map(|us| c.conversation(&us).id())) {
            self.enter_conversation(id);
        }
    }

    /// ENTER any conversation by its id, at any size (a notification tap): a roster-backed one as a group, a pair's thru its contact. Returns whether one was found.
    pub(super) fn enter_conversation_id(&mut self, id: crate::types::ConversationId) -> bool {
        self.enter_conversation(id)
    }

}

impl super::app_core::Core {
    /// Materialize a conversation we hold by id: a group's from its roster, a contact's pair conversation (loading its rows). False = no such conversation.
    pub(super) fn ensure_conversation(&mut self, id: crate::types::ConversationId) -> bool {
        if self.conv_by_id(id).is_some() {
            return true;
        }
        if let Some((gid, roster)) = self.molecule_rosters.iter().find(|(g, _)| g.0 == *id.as_bytes()) {
            let c = crate::types::Conversation::new_molecule(*gid, roster.standing());
            self.conversations.push(c);
            return true;
        }
        match self.pair_contact_of(id) {
            Some(ci) => self.conv_mut_of(ci).is_some(),
            None => false,
        }
    }
}

impl PhotonApp {

    /// OPEN a conversation, any size (docs/conversations.md Phase 2): it becomes the active one — the compose bar (and any armed reply/edit/react) travels with the conversation it was typed in, the stream filter, a waveform scrub and the manual selection belong to the screen they were made on (Nick 2026-10-01: a selection left pointing at another conversation's row left the new one with NO strip at all), a wave playing in the one we leave stops — and the open is the fleet-wide claim edge.
    pub(super) fn open_conversation(&mut self, id: crate::types::ConversationId) -> bool {
        if !self.core.ensure_conversation(id) {
            return false;
        }
        self.wave_playback = None;
        self.wave_playback_hash = None;
        self.set_active_conversation(Some(id));
        self.conv_filter = ChatFilter::All;
        self.wave_scrub = None;
        self.selected_msg = None;
        self.selected_msg_copied = None;
        self.strip_dismissed = None;
        // The open IS the fleet-wide claim edge: this device is now the conversation's active clearer, and every sibling learns it before the next message can ding them.
        self.core.broadcast_focus_claim(true);
        true
    }

    /// ENTER a conversation, any size: open it on the conversation screen, clear its unread, and wake the presence of everyone in it we hold a contact for — the ping (with the one-second verdict for a conversation with one person), their avatar fetch.
    pub(super) fn enter_conversation(&mut self, id: crate::types::ConversationId) -> bool {
        if !self.open_conversation(id) {
            return false;
        }
        self.state = AppState::Conversation;
        self.conv_topbar_off = 0.0;
        self.conv_blind_h = [0.0; 3];
        self.conv_blind_edge = f32::MAX;
        // Opening the conversation is the interaction that clears unread (ring + float drop away on the next list frame).
        self.core.clear_unread_of(id);
        self.change_focus(None);
        let people = self.core.people_of(id);
        for &ci in &people {
            // Looking at someone is the clearest signal their presence matters now: the backoff collapses, the ping is due at once.
            self.core.contacts[ci].ping_backoff = 0;
            self.core.contacts[ci].last_pinged = None;
            self.core.ping_contact(ci);
            // Their picture (once a session): the vault, their device, fgtw.org last.
            self.core.want_avatar_peers_first(ci);
        }
        if let [ci] = people[..] {
            self.presence_probe = Some((self.core.contacts[ci].id, std::time::Instant::now()));
        }
        self.core.mark_dirty();
        true
    }

}

impl super::app_core::Core {
    /// Everyone in a conversation we hold a contact for, any size, ourselves left out — a pair's one friend, a group's friended members, our siblings in our fleet's own, nobody in an atom we are alone in.
    pub(super) fn people_of(&self, id: crate::types::ConversationId) -> Vec<usize> {
        let us = self.our_pid_in(id);
        self.members_of(id).iter().filter(|p| Some(**p) != us).filter_map(|p| self.contacts.iter().position(|c| c.handle_hash == *p)).collect()
    }
}

impl PhotonApp {

    pub(super) fn open_conversation_with(&mut self, ci: usize) {
        if let Some(id) = self.core.contacts.get(ci).and_then(|c| self.core.our_party_id(c).map(|us| c.conversation(&us).id())) {
            self.open_conversation(id);
        }
    }

}

impl super::app_core::Core {
    /// Broadcast our ACTIVE-CLEARER claim (`active = true`) or its retraction for the OPEN conversation (notification design 2026-07-23). One frame to every sibling on the edge — open/focus-gain claims, close/focus-loss retracts — plus local adoption first, so our own ding gate agrees with what the fleet is about to hear. Newest osc wins everywhere: a claim from a device the user just sat down at displaces the old holder even if that window still sits OS-focused. Sibling/self screens never claim (their rows never ding). No-op pre-attest or with no conversation open.
    pub(super) fn broadcast_focus_claim(&mut self, active: bool) {
        let Some(kp) = self.device_keypair.clone() else {
            return;
        };
        // Any conversation that dings can be claimed (docs/conversations.md Phase 2 — a group claims by its own token now): never our fleet's terminal, never one with nobody else in it (its rows never ding).
        let token = (|| {
            let id = self.active_conversation?;
            if self.pair_contact_of(id).is_some_and(|ci| self.contacts[ci].is_sibling) {
                return None;
            }
            let us = self.our_pid_in(id)?;
            if !self.members_of(id).iter().any(|p| *p != us) {
                return None;
            }
            self.conversation_token_of(id)
        })();
        let Some(token) = token else { return };
        // Lamport bump over BOTH slots: a fresh claim must outrank whatever claim AND attention osc the fleet has seen, or a clock-skewed sibling's stale slot could outrank the human's actual fingers forever (receivers require strictly-newer).
        let floor = self
            .fleet_focus_claim
            .map(|(_, _, c)| c)
            .into_iter()
            .chain(self.fleet_attention.map(|(_, c)| c))
            .max();
        let osc = floor.map_or(vsf::eagle_time_oscillations(), |f| {
            vsf::eagle_time_oscillations().max(f + 1)
        });
        let our_dev = *kp.public.as_bytes();
        if active {
            self.fleet_focus_claim = Some((token, our_dev, osc));
            // A claim IS attention — opening/refocusing a conversation is human input HERE. One frame moves both slots (siblings adopt the same on receipt), which also kills the attn/claim wire-reorder race.
            self.set_fleet_attention(Some((our_dev, osc)));
        } else if self
            .fleet_focus_claim
            .map_or(false, |(t, d, _)| t == token && d == our_dev)
        {
            self.fleet_focus_claim = None;
        }
        if let Ok(frame) = crate::network::fgtw::protocol::build_focus_vsf(
            &token,
            osc,
            active,
            kp.public.as_bytes(),
            kp.secret.as_bytes(),
        ) {
            self.dispatch_frame_to_siblings(frame);
        }
    }

    /// The ONE mutation point for the fleet-attention slot — mirrors "is it ours" into the desktop banner-gate atomic so the notify path (callable from any thread) never reads stale attention. Miss a mutation site and a focused-but-abandoned desktop stays silent; route everything here.
    pub(super) fn set_fleet_attention(&mut self, v: Option<([u8; 32], i64)>) {
        self.fleet_attention = v;
        #[cfg(not(target_os = "android"))]
        crate::platform::desktop_notify::set_attention_ours(self.attention_is_ours());
    }

    /// Do WE hold fleet attention? `None` (bootstrap/single-device) and pre-attest default TRUE — the legacy behavior: a lone device is always its own human's attention.
    pub(super) fn attention_is_ours(&self) -> bool {
        match (self.fleet_attention, self.device_keypair.as_ref()) {
            (Some((d, _)), Some(kp)) => d == *kp.public.as_bytes(),
            _ => true,
        }
    }
}

impl PhotonApp {

    /// Qualifying human input landed HERE while another device held the ball — take it. Adopt with a Lamport bump (max(now, seen+1)): local input supersedes ANY seen osc, so a clock-skewed sibling can never hold attention against the human's actual fingers. Broadcast one `attn` frame; holders emit nothing on further input (the transition edge is the only frame source). Then the housekeeping the gain implies: if a conversation is open+attended here, deterministically re-claim the clearer role (never trust a stale claim slot to spring back) and clear the away-period unread badge.
    pub(super) fn take_fleet_attention(&mut self) -> bool {
        if self.core.attention_is_ours() && self.core.fleet_attention.is_some() {
            return false;
        }
        let Some(kp) = self.core.device_keypair.clone() else {
            return false;
        };
        let our_dev = *kp.public.as_bytes();
        let osc = self
            .core
            .fleet_attention
            .map_or(vsf::eagle_time_oscillations(), |(_, seen)| {
                vsf::eagle_time_oscillations().max(seen + 1)
            });
        let stolen_from = self.core.fleet_attention.map(|(d, _)| d);
        self.core.set_fleet_attention(Some((our_dev, osc)));
        if stolen_from.is_some() {
            crate::logf!("ATTN: took the ball (osc {})", osc);
        }
        if let Ok(frame) = crate::network::fgtw::protocol::build_attention_vsf(
            osc,
            kp.public.as_bytes(),
            kp.secret.as_bytes(),
        ) {
            self.core.dispatch_frame_to_siblings(frame);
        }
        // Attention-gain housekeeping: resume the clearer role if we're looking at a conversation right now.
        if self.core.active_conversation.is_some()
            && matches!(
                self.state,
                AppState::Conversation | AppState::ConversationPanel(_)
            )
            && crate::platform::attended_here()
        {
            self.core.broadcast_focus_claim(true);
            if let Some(id) = self.core.active_conversation {
                self.core.clear_unread_of(id);
            }
        }
        true
    }

}

impl super::app_core::Core {
    /// Sibling link-up heal: re-send our attention and active-clearer claim with their STORED oscs — never minted fresh. A reconnecting sibling may believe stale holders; these frames displace that by ordinary LWW. Critically, an *abandoned* device reconnecting must LOSE this exchange (the human's newer state at other devices outranks its stored oscs) — minting fresh here would yank the ball back to an empty chair.
    pub(super) fn reannounce_attention_state(&mut self) {
        let Some(kp) = self.device_keypair.clone() else {
            return;
        };
        let our_dev = *kp.public.as_bytes();
        if let Some((d, osc)) = self.fleet_attention {
            if d == our_dev {
                if let Ok(frame) = crate::network::fgtw::protocol::build_attention_vsf(
                    osc,
                    kp.public.as_bytes(),
                    kp.secret.as_bytes(),
                ) {
                    self.dispatch_frame_to_siblings(frame);
                }
            }
        }
        if let Some((tok, d, osc)) = self.fleet_focus_claim {
            if d == our_dev {
                if let Ok(frame) = crate::network::fgtw::protocol::build_focus_vsf(
                    &tok,
                    osc,
                    true,
                    kp.public.as_bytes(),
                    kp.secret.as_bytes(),
                ) {
                    self.dispatch_frame_to_siblings(frame);
                }
            }
        }
    }

    /// The open conversation itself, if it has materialized.
    pub(super) fn active_conv_mut(&mut self) -> Option<&mut crate::types::Conversation> {
        let id = self.active_conversation?;
        self.conversations.iter_mut().find(|v| v.id() == id)
    }

    /// Can THIS device write the braid for `contacts[ci]` itself — replicated chains with a live lane root (per-device lanes)? This is the capability every non-owner device gains from chain replication; the owner's local Complete+woven shape is checked beside it at each gate.
    pub(super) fn lane_transmit_capable(&self, ci: usize) -> bool {
        let Some(c) = self.contacts.get(ci) else {
            return false;
        };
        if c.is_sibling {
            return false;
        }
        c.friendship_id.map_or(false, |fid| {
            self.friendship_chains
                .iter()
                .any(|(id, ch)| *id == fid && ch.lane_capable())
        })
    }

    /// Can the open conversation dispatch from THIS device — a locally-woven chain, zero remote participants (loopback), a replicated chain this device writes on its own lane (per-device lanes), or COMPOSE-ANYWHERE (history + a fleet to forward thru)? THE one definition: the focus walk and the render both call it, where two hand-mirrored copies used to drift ("textbox appears but can't type", desktop 2026-07-26). A truly fresh un-clutched contact still answers false (nothing anywhere can transmit yet).
    pub(super) fn compose_ready(&self) -> bool {
        // A GROUP composes once this device holds the root and stands (docs/molecules.md §10.1: Standing or Catching up — a held row waits for the wrap; Joining/Left never compose).
        if let Some(gi) = self.active_molecule() {
            let gid = self.molecule_rosters[gi].0;
            let fid = crate::types::FriendshipId::from_bytes(gid.0);
            let phase = self.molecule_locals.iter().find(|(g, _)| *g == gid).map(|(_, l)| l.phase).unwrap_or_default();
            // On the alias alone the group's keys are held for reading only: nothing here sends in it (transmit_core), and no sibling forwards a group row, so no compose box.
            return !self.alias_alone() && matches!(phase, crate::storage::molecule::MoleculePhase::Standing | crate::storage::molecule::MoleculePhase::CatchingUp) && self.friendship_chains.iter().any(|(id, c)| *id == fid && c.lane_capable());
        }
        let Some(ci) = self.active_contact() else {
            return false;
        };
        let c = &self.contacts[ci];
        let has_history = self.conv_of(ci).is_some_and(|v| !v.messages.is_empty());
        let can_fleet_forward =
            !c.is_sibling && has_history && self.contacts.iter().any(|s| s.is_sibling);
        // A Complete SIBLING is always composable — it is EXACTLY what chain_transmit accepts for a sibling (lane_capable is false for siblings by construction, so Complete is the whole gate there). Without this, compose_ready collapsed to `chain_woven` alone for a sibling, and that runtime seal flag resets on restart — so a bridge conversation (a per-sibling contact) had NO compose box until a re-seal probe happened to land, and commands typed into the void vanished (field 2026-08-21, the bridge conversation that ate every command). The self/notes row stays covered by is_zero_remote; this covers the per-device sibling conversations the bridge opens.
        let sibling_sendable = c.is_sibling
            && c.clutch_state == crate::types::ClutchState::Complete
            && c.friendship_id.is_some();
        self.is_zero_remote(c)
            || c.chain_woven
            || self.lane_transmit_capable(ci)
            || can_fleet_forward
            || sibling_sendable
    }

    /// The conversation for `self.contacts[ci]`, materialized on first touch — so no caller ever branches on "does it exist yet". `None` only before the session is up.
    /// Materialize LOADS the durable table right here (load-before-use): the old empty materialize was the 2026-08-21 erasure's opening move — a receive could touch the conversation before the boot loader reached it, and the persist that followed carried only the fresh rows. One vault read, once per conversation lifetime; a failed load leaves it un-hydrated and the persist gate holds every write until a load succeeds.
    pub(super) fn conv_mut_of(&mut self, ci: usize) -> Option<&mut crate::types::Conversation> {
        let c = self.contacts.get(ci)?;
        let mut fresh = c.conversation(&self.our_party_id(c)?);
        let id = fresh.id();
        if let Some(pos) = self.conversations.iter().position(|v| v.id() == id) {
            return self.conversations.get_mut(pos);
        }
        if let Some(storage) = self.storage.as_ref() {
            if let Err(e) = crate::storage::contacts::load_messages(&mut fresh, storage) {
                crate::logf!(
                    "STORAGE: materialize could not hydrate conversation {}: {} (stays un-hydrated; persists refused until a load succeeds)",
                    hex::encode(&id.as_bytes()[..4]),
                    e
                );
            }
        }
        self.conversations.push(fresh);
        self.conversations.last_mut()
    }

    /// Recompute the shared sync-records (last-received-time per conversation) from `friendship_chains` and publish them to the checker, for message retransmit.
    pub fn update_sync_records(&mut self) {
        use crate::network::fgtw::protocol::SyncRecord;

        let mut records = Vec::new();
        for (fid, chains) in &self.friendship_chains {
            // A group JOIN PLACEHOLDER holds no era yet: its all-zero root would advertise one fake era for every group we are joining, and each member would try to heal it.
            if chains.molecule && chains.awaiting_root() {
                continue;
            }
            // Max last_received across all lanes — kept for legacy peers as the single-tip fallback. Per-lane heads below are the precise version.
            let max_time = chains
                .last_received_times()
                .iter()
                .filter_map(|t| *t)
                .fold(0i64, |acc, t| if t > acc { t } else { acc });

            // Publish a record for EVERY conversation, even one we've received nothing in yet (tip 0): its absence used to hide our head from a peer whose given-up pending needed exactly that head to revive. The peer reads tip 0 / no lane head as "send from the anchor".
            let lane_heads = chains.lane_heads();

            // Anti-entropy digest over the conversation's rows: an ORDER-DEPENDENT rolling hash sorted by eagle_time (Conversation::anti_entropy_digest — the single source of truth, cached). Order matters: a mismatch means the peer is MISSING or has REORDERED a message, which the old order-free XOR fold hid. Digests equal ⇒ same messages in the same sequence; the pong receiver full-walks recovery on mismatch.
            // The conversation shares the friendship's id (both derive from the sorted participant set), so look it up by fid directly — a disjoint-field borrow that doesn't fight the &friendship_chains loop.
            // A conversation whose rows are still loading after Ready (rows_load.rs) advertises (0, zero) like a legacy peer, which no receiver compares: its head alone would read as a deficit to every peer. Its load edge republishes the real digest.
            let (row_count, row_digest) = self
                .conversations
                .iter_mut()
                .find(|v| v.id() == *fid && !v.rows_pending)
                .map(|v| v.anti_entropy_digest())
                .unwrap_or((0, [0u8; 32]));
            records.push(SyncRecord {
                conversation_token: chains.conversation_token,
                last_received_osc: max_time,
                row_count,
                row_digest,
                lane_heads,
                era_index: chains.era_index,
                era_tag: chains.era_tag().unwrap_or(0),
            });
        }

        // Update the shared provider
        let mut provider = self.sync_records.lock().unwrap();
        *provider = records;
    }

    /// Flag-day edge (docs/lanes.md): a keyed contact whose chains are GONE — a pre-v8 blob the loader rejected — can never speak again on its own, because Complete contacts are invisible to the keygen queue and nothing else re-keys unprompted. Reset the ceremony so the ordinary machinery mints fresh v8 chains; §4.2 parking keeps a fleet from racing itself, and the peer accepts the offer as a routine re-key whatever build it runs. Zero-remote conversations have no ceremony and are untouched.
    pub(super) fn reclutch_chainless_contacts(&mut self, why: &str) {
        let why = &format!("keyed but holds no chains — {why}");
        for ci in 0..self.contacts.len() {
            let c = &self.contacts[ci];
            // Complete-and-chainless is the flag-day shape; Pending-and-chainless qualifies too when the pair COMPLETED a ceremony in some earlier life (the persisted completion prefix says so) — that is a device the first sweep build reset on BOTH sides, mid-storm, and a fresh add never has the prefix so it is never touched.
            let ever_completed = c.completed_their_hqc_prefix.is_some();
            let sweepable = match c.clutch_state {
                crate::types::ClutchState::Complete => true,
                crate::types::ClutchState::Pending => ever_completed,
                _ => false,
            };
            if !sweepable || !self.has_remote(c) {
                continue;
            }
            // Only a contact still NAMING a friendship whose chains are gone is the flag-day shape. One with no friendship id is already in its re-key posture — this sweep or an earlier one put it there (field v104, 2026-09-26: the resume-load and attest-load sweeps ran two seconds apart, the second threw away the round the first had started, the peer had already answered the first offer, and the pair wedged on mismatched ceremony ids).
            // A friend re-clutches only when NEITHER its bond nor its conversation's keys are held: a held conversation whose bond is not split yet is ensure_bonds' business (docs/conversations.md §7), never a re-key.
            let held = |fid: crate::types::FriendshipId| self.friendship_chains.iter().any(|(id, _)| *id == fid);
            let missing = match c.friendship_id {
                Some(fid) => !held(fid) && (c.is_sibling || self.bond_chains_id(c).is_none_or(|b| !held(b))),
                None => false,
            };
            if !missing {
                continue;
            }
            self.repose_clutch_round(ci, why);
        }
    }

    /// Put one contact's key exchange into its deterministic re-key POSTURE, discarding whatever round it held: the lower key initiates (Pending, the keygen queue mints a fresh offer), the higher waits (Complete without keys, the peer's offer lands thru the "peer lost their chains, accept re-key" path).
    /// ONE deterministic initiator per pair, or both sides reset simultaneously and cross offers forever — observed live (a field phone, 2026-08-02): 573KB offers ping-ponging between siblings every few seconds with ceremony_id mismatches, the continuous keygen/expand churn starving the phone's main thread into "Photon isn't responding". Lower key initiates (siblings compare device pubkeys, friends compare identity pids).
    pub(super) fn repose_clutch_round(&mut self, ci: usize, why: &str) {
        let Some(c) = self.contacts.get(ci) else { return };
        let we_initiate = if c.is_sibling {
            self.device_keypair
                .as_ref()
                .zip(c.device_key()).is_some_and(|(kp, k)| *kp.public.as_bytes() < k)
        } else {
            self.our_party_id(c).is_some_and(|us| us < c.handle_hash)
        };
        // A friend's re-key is the BOND's (docs/conversations.md §7): a conversation whose keys we hold stays named — only a sibling's (or a friend's whose conversation keys are gone too) id is cleared.
        let keep_conversation = !c.is_sibling && c.friendship_id.is_some_and(|f| self.friendship_chains.iter().any(|(id, _)| *id == f));
        let c = &mut self.contacts[ci]; // PROOF: `get(ci)` returned Some above and nothing between shrinks the list
        crate::logf!(
            "LANE: {} — {} ({})",
            crate::fp(&c.handle_proof).as_str(),
            if we_initiate { "re-clutch (we initiate)" } else { "awaiting their offer (they initiate)" },
            why
        );
        // Whatever round either posture holds is DISCARDED — a storm-era round left in place blocks the keygen queue (it only picks keyless contacts) while its offer keeps re-sending, which IS the churn.
        if let Some(ref mut keys) = c.clutch_our_keypairs {
            keys.zeroize();
        }
        c.discard_clutch_round();
        c.ceremony_mismatch_streak = 0;
        c.clutch_state = if we_initiate {
            crate::types::ClutchState::Pending
        } else {
            crate::types::ClutchState::Complete
        };
        c.chain_woven = false;
        c.probe_sent = false;
        c.their_probe_seen = false;
        c.chain_advanced_by_ack = false;
        if !keep_conversation {
            c.friendship_id = None;
        }
        if let Some(storage) = self.storage.as_ref() {
            crate::log_err!(crate::storage::contacts::save_contact(&self.contacts[ci], storage), "the contact save after the CLUTCH reset");
        }
    }

    /// The CEREMONY BREAKER (field v104, 2026-09-26: a sibling pair re-sent at each other every ~3 s for 40 minutes on ceremony_id mismatches — each held a ceremony id derived from offers the other had already replaced, "same keys" made each re-send its stale KEM response, and a mismatch was silently skipped, so nothing ever broke the tie). A contact that has seen [`CEREMONY_MISMATCH_LIMIT`] mismatches in a row gets its round thrown away and its deterministic posture re-taken: the initiator mints a fresh offer, the other side meets it as new keys and accepts.
    pub(super) fn break_wedged_ceremonies(&mut self) {
        let wedged: Vec<usize> = (0..self.contacts.len()).filter(|&ci| self.contacts[ci].ceremony_mismatch_streak >= CEREMONY_MISMATCH_LIMIT).collect();
        for ci in wedged {
            // A friendship with LIVE CHAINS keeps them (field 2026-09-28, Emma: the breaker's repose nulled friendship_id mid heavy-weave, stranding a healthy era — the phone then refused every weave offer as "no era" and messaging stopped both ways). Only the stuck round goes; the contact stays Complete on its chains, and any re-key it still owes re-arms on its own edge.
            let has_chains = self.bond_chains_id(&self.contacts[ci]).is_some_and(|f| self.friendship_chains.iter().any(|(id, _)| *id == f));
            if has_chains {
                let c = &mut self.contacts[ci];
                crate::logf!("CLUTCH: {} — ceremony wedged on repeated ceremony_id mismatches; round discarded, chains kept", crate::fp(&c.handle_proof));
                if let Some(ref mut keys) = c.clutch_our_keypairs {
                    keys.zeroize();
                }
                c.discard_clutch_round();
                c.ceremony_mismatch_streak = 0;
                c.era_prior_claim = None;
                c.clutch_state = crate::types::ClutchState::Complete;
                if let Some(storage) = self.storage.as_ref() {
                    crate::log_err!(crate::storage::contacts::save_contact(&self.contacts[ci], storage), "the contact save after the wedged round discard");
                }
            } else {
                self.repose_clutch_round(ci, "ceremony wedged on repeated ceremony_id mismatches — round discarded, re-keying from the deterministic posture");
            }
        }
    }
}

impl PhotonApp {

    /// Spawn at most ONE CLUTCH keygen, for the first Pending contact that needs keypairs, but only if no keygen is already running. McEliece keygen is heavy; running several in parallel (e.g. after a multi-contact cloud merge on launch) starves the UI thread. Serializing to one-at-a-time keeps the app responsive — each completion frees the slot and `tick()` calls this again to start the next. Returns true if a keygen was spawned.
    pub(super) fn spawn_next_pending_keygen(&mut self) -> bool {
        if !self.core.signed_in() {
            return false;
        }
        // A pickup scan, not a latency path: at every vsync it recomputed the ceremony owners 117 times a second on an idle phone (0.4 ms a tick, 2026-09-10 profile). Four times a second is more than a keygen's own seconds-long cadence needs.
        let now = std::time::Instant::now();
        if self.core.last_keygen_pickup.is_some_and(|t| now.duration_since(t) < std::time::Duration::from_millis(250)) {
            return false;
        }
        self.core.last_keygen_pickup = Some(now);
        // The computed owner is derived state (never persisted): re-derive it here so a freshly loaded roster reads right before any pickup, and every later edge keeps it current. Cheap (one scan), logs only on change.
        self.core.recompute_ceremony_owners("keygen pickup");
        // A lockout re-key owed to a friend already online goes from this scan, one at a time (era.rs).
        self.lockout_rekey_step("keygen pickup");
        // One keygen at a time.
        if self.core.contacts.iter().any(|c| c.clutch_keygen_in_progress) {
            return false;
        }
        // Eagle-time gate on re-key: a round whose keys read `None` but that STARTED recently is not a failure to re-key — it's a transient loss (a resume that hadn't restored yet, an in-flight round). Re-keying it mints a divergent round the peer never agreed to; instead wait, and only re-key once the round is genuinely stale. A contact that never started a round (`clutch_round_started == None`) is the legitimate initial-keygen case and fires immediately.
        let now = vsf::eagle_time_oscillations();
        let our_device = self.core.device_keypair.as_ref().map(|kp| *kp.public.as_bytes());
        // §4.2 one-CLUTCH-per-friendship: a friend claimed by ANOTHER of our devices PARKS here — its ceremony is the fleet's ceremony (see ceremony_parked_by for the full rules incl. the woven guard and the probed-before-takeover boot-race fix). An owner that is PROBED-offline is presence-driven takeover: the contact re-enters the queue and the pickup below re-claims it. Sibling weaves are per-device-pair by design — never parked.
        let siblings = sibling_presence_snapshot(&self.core.contacts);
        // HEAVY WEAVE PICKUP (stage 4): a friendship armed by a fleet shrink (or a repair verdict) re-keys with the old roots woven in once the cached fleet epoch has moved past the rotation — the round resets with the era-prior claim set, and the ordinary Pending scan below picks it up. Owner only; one at a time like every keygen.
        let epoch_now = self.core.fleet_epoch.map(|(e, _)| e).unwrap_or(0);
        // An armed weave that this scan will not take says why, once per reason (2026-12-23: a repair armed a fresh channel for a friend and nothing ever picked it up, with no line to say which condition held it).
        let mut waits: Vec<([u8; 32], &'static str)> = Vec::new();
        for c in self.core.contacts.iter().filter(|c| !c.is_sibling && c.era_weave_due > 0) {
            let held = if !(epoch_now >= c.era_weave_due || c.era_weave_due == 1) {
                Some("the fleet epoch has not reached the one it is due at")
            } else if c.clutch_state != crate::types::ClutchState::Complete {
                Some("a round is still open with them")
            } else if c.clutch_keygen_in_progress {
                Some("a keygen for them is running")
            } else if !c.consent_mutual {
                Some("they have not added us back")
            } else if c.locked_out {
                Some("they are locked out")
            } else if ceremony_parked_by(c, our_device, &siblings) {
                Some("another device of ours owns their ceremony")
            } else {
                None
            };
            if let Some(why) = held {
                waits.push((c.handle_proof, why));
            }
        }
        for mark in waits {
            if !self.core.weave_held_said.contains(&mark) {
                self.core.weave_held_said.retain(|(hp, _)| *hp != mark.0);
                self.core.weave_held_said.push(mark);
                crate::logf!("ERA: the heavy weave armed for {} waits: {}", crate::fp(&mark.0), mark.1);
            }
        }
        if let Some(i) = self.core.contacts.iter().position(|c| {
            !c.is_sibling
                && c.era_weave_due > 0
                && (epoch_now >= c.era_weave_due || c.era_weave_due == 1)
                && c.clutch_state == crate::types::ClutchState::Complete
                && !c.clutch_keygen_in_progress
                && c.consent_mutual
                && !c.locked_out
                && !ceremony_parked_by(c, our_device, &siblings)
        }) {
            // A heavy weave re-keys the BOND (docs/conversations.md §7): its claim names the bond's era.
            let claim = self
                .core.bond_chains_id(&self.core.contacts[i])
                .and_then(|f| self.core.friendship_chains.iter().find(|(id, _)| *id == f))
                .and_then(|(_, ch)| ch.era_tag().map(|t| (t, ch.era_index)));
            let c = &mut self.core.contacts[i];
            match claim {
                Some((tag, idx)) => {
                    c.discard_clutch_round();
                    c.era_prior_claim = Some((tag, idx));
                    crate::logf!("ERA: heavy weave armed for {} from era#{} ({:08x}) — a full CLUTCH with the prior woven in (due at epoch {}, now {})", crate::fp(&c.handle_proof), idx, tag, c.era_weave_due, epoch_now);
                }
                None => crate::logf!("ERA: heavy weave for {} has no era to weave from — dropped", crate::fp(&c.handle_proof)),
            }
            c.era_weave_due = 0;
            if let Some(storage) = self.core.storage.as_ref() {
                crate::log_err!(crate::storage::contacts::save_contact(&self.core.contacts[i], storage), "the contact save after arming the heavy weave");
            }
        }
        // FLEET-FIRST REJOIN (the re-clutch storm fix): while ANY fleet sibling still lacks a presence VERDICT (pong or 3-timeout — an evidence edge, never a timer), FRIEND keygens hold. A wiped device's restored contacts arrive Pending+keyless and the old code fired ceremonies at every friend within milliseconds — seconds before chain replication from an online sibling would have flipped them all Complete with no ceremony at all. Once every sibling is probed: online siblings ⇒ chains arrive and adoption drains the queue; all-offline ⇒ this is the identity's only live device and clutching is legitimately ours. Sibling PAIR-WEAVES are exempt — they are the very channel the chains replicate over.
        // Only siblings the CURRENT fold vouches for may hold the gate (2026-09-01, the ocean-phone ghost): a stale-era or keyless sibling row can never be probed — no address, no pong, no timeout verdict — and one such corpse held 8-9 friend keygens hostage on two devices. The fold is the membership authority; when we hold one, an un-folded sibling's probe status is meaningless. Empty fold (pre-first-adopt) keeps the old behaviour — fail toward holding, never toward a re-clutch storm.
        let fold = &self.core.registry_converged_fold;
        let sibling_probe_pending = self.core.contacts.iter().any(|s| {
            s.is_sibling
                && !s.locked_out
                && !s.presence_probed
                && (fold.is_empty() || s.device_key().is_some_and(|k| fold.contains(&k)))
        });
        // A conversation with no remote participants has nothing to exchange, so it never enters the queue. (This replaces a comparison against the raw identity SEED that could never match a pid — self was excluded from keygen only because something else forced its state Complete.)
        // A REPAIR WEAVE (era_prior_claim set by the heavy-weave pickup) bypasses the fleet-first hold: the hold protects a fresh device's rejoin from re-clutching friends whose chains are about to replicate, while a weave is the owner repairing a friendship the fleet already agreed it holds nothing newer for. Desktop 2026-09-10 03:16: the Esme repair sat Pending behind a sibling whose pongs arrive unmatched and never make a verdict.
        let next_idx = self.core.contacts.iter().position(|c| {
            self.core.has_remote(c)
                && (c.is_sibling || !sibling_probe_pending || c.era_prior_claim.is_some())
                && c.clutch_state == crate::types::ClutchState::Pending
                // THE CONSENT GATE, here too (Jeff's log 2026-10-01): this queue picked a Pending friend thirty-five milliseconds after the add and the keygen result sent the full 548 KB offer, before anyone had added us back — the gate at the wire only guards the pong-driven re-send. A friend's keygen waits for mutuality (their knock, or their offer as evidence); a sibling needs no consent.
                && (c.is_sibling || c.consent_mutual)
                // NO FRIEND CEREMONY WITHOUT A SESSION (ferros Pro 2026-11-17: a keygen and a 560 KB offer to every friend in the roster it was handed, McEliece on the UI's cores the whole time): Photon on the alias alone holds its friends' lanes thru its siblings until the friend CLUTCH on the alias lands (PHOTON.md group 0); its siblings still weave.
                && (c.is_sibling || self.core.session.is_some())
                && c.clutch_our_keypairs.is_none()
                && !c.clutch_keygen_in_progress
                && !c.locked_out
                && !c.clutch_yielded
                && c.clutch_round_started
                    .map_or(true, |t| now - t >= CLUTCH_ROUND_TTL_OSC)
                && !self.core.sibling_awaits_list(c)
                && !ceremony_parked_by(c, our_device, &siblings)
        });
        if next_idx.is_none() && sibling_probe_pending && !self.core.keygen_fleet_gate_holding {
            // Only worth a line when the gate is actually holding candidates back.
            let held = self
                .core
                .contacts
                .iter()
                .filter(|c| {
                    !c.is_sibling
                        && self.core.has_remote(c)
                        && c.clutch_state == crate::types::ClutchState::Pending
                        && c.clutch_our_keypairs.is_none()
                })
                .count();
            if held > 0 {
                crate::logf!("CLUTCH: fleet-first — holding {} friend keygen(s) until every sibling is probed (chains may replicate instead)", held);
                self.core.keygen_fleet_gate_holding = true;
            }
        }
        if !sibling_probe_pending && self.core.keygen_fleet_gate_holding {
            self.core.keygen_fleet_gate_holding = false;
            crate::log("CLUTCH: fleet-first gate released — every sibling probed");
        }
        if let Some(i) = next_idx {
            // Party id per contact: identity seed for friends, device-derived pid for fleet siblings.
            let Some(our_pid) = self.core.our_party_id(&self.core.contacts[i]) else {
                return false;
            };
            // Ownership is COMPUTED (era.rs recompute_ceremony_owners, on the presence/fold edges): a friend reaches this pickup only when this device is its owner (ceremony_parked_by above), so there is nothing to claim and nothing to push — the claim-on-pickup and its roster LWW race retired 2026-09-08.
            let c = &mut self.core.contacts[i];
            c.clutch_keygen_in_progress = true;
            let (cid, their_hh) = (c.id.clone(), c.handle_hash);
            crate::log("CLUTCH: spawning keygen for Pending contact (serialized, one at a time)");
            let progress = self.core.spawn_clutch_keygen(cid, our_pid, their_hh);
            self.core.contacts[i].clutch_keygen_progress = Some(progress);
            true
        } else {
            false
        }
    }

}

impl super::app_core::Core {
    /// Sync this device's own avatar with FGTW, newest-wins (off-thread). Call on attest success (handle_proof fresh). Replaces the old one-way "always upload": a blind upload would clobber a NEWER FGTW copy (e.g. one this same identity set on another device) with our stale local one. `sync_avatar_bidirectional_from_seed` compares the local cache's eagle-time creation stamp to the server copy's and uploads only if we're newer, downloads + re-caches if the server is. When the server wins, the freshly-cached avatar is delivered back over `avatar_dl_tx` with an EMPTY handle so the drain installs it as `device_avatar_pixels`. No-op without keypair / proof / session / storage.
    pub(super) fn spawn_avatar_sync(&self) {
        let (Some(kp), Some(session), Some(storage)) = (
            self.device_keypair.as_ref(),
            self.session.as_ref(),
            self.storage.as_ref().map(Arc::clone),
        ) else {
            return;
        };
        let Some(handle_proof) = self.our_handle_proof() else {
            return;
        };
        // The fleet-synced avatar pin (random key ‖ lookup) for the legacy wall copy; absent = no wall copy to sync. The scoped fleet-key slot needs no pin. RETIRE photon 0.133: the pin and the wall.
        let avatar_pin = self.ensure_avatar_pin_readonly();
        let secret = kp.secret.clone();
        let identity_seed = session.identity_seed;
        // Our current preferred name rides the wall blob beside the pixels (same pin) — read it here so the upload half can publish it; the download half symmetrically RECOVERS it (the reinstall heal: fstate lost the name but the wall copy still carries it).
        let our_name = self
            .fleet_settings
            .as_ref()
            .and_then(|fs| fs.effective("profile.name"))
            .and_then(crate::storage::fleet_settings::as_text)
            .filter(|n| !n.is_empty());
        let tx = self.avatar_dl_tx.clone();
        #[cfg(not(target_os = "android"))]
        let proxy = self.event_proxy.clone();
        // Our own avatar syncs across our devices thru the fleet-key scoped slot, trusting only our own devices (avatar_scoped::sync_own); the legacy wall runs only when no signed copy exists there yet, and is fed whenever we publish, for pre-envelope readers. Convert in place follows (docs/scoped-blobs.md).
        let scoped_readers = self.scoped_avatar_readers();
        let own_devices = self.own_fleet_devices();
        let fleet_key = self.fleet_key_cached();
        let upgrade_kp = kp.clone();
        std::thread::spawn(move || {
            use crate::ui::avatar::AvatarSyncResult;
            use crate::ui::avatar_scoped::OwnSync;
            let own = crate::ui::avatar_scoped::sync_own(fleet_key, &identity_seed, &own_devices, &scoped_readers, &upgrade_kp, &handle_proof, &storage);
            match own {
                OwnSync::Adopted => {
                    crate::log("Avatar: a sibling's newer avatar adopted from our scoped slot (startup sync)");
                    if let Some(pixels) = crate::ui::avatar::load_cached_avatar_from_seed(&identity_seed, &storage).map(|(_, p)| p) {
                        crate::log_err!(tx.send(crate::ui::avatar::AvatarDownloadResult { owner: None, pixels: Some(pixels), name: None }), "the adopted own avatar to the UI thread");
                        #[cfg(not(target_os = "android"))]
                        if let Some(p) = proxy.as_ref() {
                            super::wake_ui(p);
                        }
                    }
                }
                OwnSync::Published => {
                    crate::log("Avatar: ours is newest — published to our scoped slot (startup sync)");
                    // RETIRE photon 0.133: the wall copy, kept current for pre-envelope readers.
                    if let Some(pin) = avatar_pin {
                        if let Err(e) = crate::ui::avatar::upload_avatar_from_seed(&secret, &identity_seed, &pin, &handle_proof, our_name.as_deref(), &storage) {
                            crate::logf!("Avatar: legacy wall upload failed: {}", e);
                        }
                    }
                }
                OwnSync::Current => crate::log("Avatar: scoped slot already holds our avatar"),
                OwnSync::Absent => {}
            }
            // RETIRE photon 0.133: the legacy wall sync, only while no signed scoped copy exists (running it beside the slot would bounce versions between the two).
            if let (OwnSync::Absent, Some(avatar_pin)) = (&own, avatar_pin) {
                let result = crate::ui::avatar::sync_avatar_bidirectional_from_seed(
                    &secret,
                    &identity_seed,
                    &avatar_pin,
                    Some(&handle_proof),
                    our_name.as_deref(),
                    &storage,
                );
                match result {
                    AvatarSyncResult::ServerNewer(recovered_name) => {
                        // FGTW had a newer copy — it's now re-cached; load it and push to the UI, with any name the wall blob carried (the drain writes it into fstate when local profile.name is blank).
                        crate::log("Avatar: FGTW copy newer — adopted it (startup sync)");
                        let pixels =
                            crate::ui::avatar::load_cached_avatar_from_seed(&identity_seed, &storage)
                                .map(|(_, p)| p);
                        if pixels.is_some() || recovered_name.is_some() {
                            crate::log_err!(tx.send(crate::ui::avatar::AvatarDownloadResult {
                                owner: None, // self
                                pixels,
                                name: recovered_name,
                            }), "the FGTW own avatar to the UI thread");
                            #[cfg(not(target_os = "android"))]
                            if let Some(p) = proxy.as_ref() {
                                super::wake_ui(p);
                            }
                        }
                    }
                    AvatarSyncResult::LocalNewer => {
                        crate::log("Avatar: local newer — published to FGTW (startup sync)")
                    }
                    AvatarSyncResult::InSync => crate::log("Avatar: already in sync with FGTW"),
                    AvatarSyncResult::ServerEmpty | AvatarSyncResult::NoLocalAvatar => {
                        crate::log("Avatar: nothing to sync (startup)")
                    }
                    AvatarSyncResult::Error(e) => {
                        crate::logf!("Avatar: startup FGTW sync skipped/failed: {}", e)
                    }
                }
            }
            let purpose = crate::ui::avatar_scoped::avatar_purpose(&crate::crypto::clutch::identity_party_id(&identity_seed));
            crate::ui::avatar_scoped::upgrade_in_place(
                &purpose,
                &scoped_readers,
                crate::ui::avatar::own_avatar_av1_from_seed(&identity_seed, &storage),
                &upgrade_kp,
                &handle_proof,
                &storage,
            );
        });
    }

    /// Kick a background download of `handle`'s avatar from FGTW (once per session per handle). The fetch + decode runs off the UI thread (FGTW round-trip + dav1d decode); the result is delivered over `avatar_dl_tx` and installed by the drain in `check_status_updates`. No-op if storage isn't ready yet or we've already started a download for this handle this session. This is the peer Send a direct P2P AvatarRequest to a MUTUAL (CLUTCH Complete) peer, once per session per peer. The peer's `AvatarResponse` arrives via the status drain and installs on the matching contact. This is the "a friend's avatar comes from the friend" path; if no response lands within the fallback window the sweep escalates to FGTW. `sent_at` (eagle-time) is recorded so the sweep can time the fallback. No-op without a status checker (the pending marker is only set once the request is actually handed off, so a checker that arrives later still triggers the request).
    pub(super) fn spawn_avatar_request_p2p(
        &mut self,
        peer_addr: std::net::SocketAddr,
        recipient_pubkey: [u8; 32],
        sent_at: i64,
    ) {
        let Some(checker) = self.status_checker.as_ref() else {
            return;
        };
        self.avatar_req_pending.insert(recipient_pubkey, sent_at);
        checker.send_avatar_request(crate::network::status::AvatarRequestSend {
            peer_addr,
            recipient_pubkey,
        });
    }
}

impl PhotonApp {

    /// Scroll the open conversation so the row at `target_ts` sits centered — the reply-reference tap's jump. Reuses the render's own wrap cache (line counts per visible row) and mirrors its height math exactly thru the SHARED helpers (chat_row_visible / build_react_over), so the landing can't drift from what the renderer draws. A stale cache (different conversation / no render yet) or a missing target no-ops — the tap just does nothing rather than jumping wrong.
    pub(super) fn scroll_to_message(&mut self, id: crate::types::ConversationId, target_ts: i64) {
        let Some(conv) = self.core.conv_by_id(id) else {
            return;
        };
        let raw: &[crate::types::ChatMessage] = &conv.messages;
        let targets = RowTargets::of(raw);
        let visible: Vec<&crate::types::ChatMessage> =
            raw.iter().filter(|m| chat_row_visible(&targets, m, self.conv_filter)).collect();
        let Some((_, wrap_lines, _)) = self.msg_wrap.as_ref() else {
            return;
        };
        if wrap_lines.len() != visible.len()
            || self.msg_wrap.as_ref().is_some_and(|(k, _, _)| k.0 != Some(id))
        {
            return; // cache is for another conversation/row set — a jump from stale math lands wrong, so don't
        }
        let react_over = build_react_over(raw);
        // The same per-row metrics the render walk uses. line_h/intra derive from msg_size, which derives from unit — recover the pair from the stored view scale via the ratio the render fixes (line_h = msg_size*1.6, intra = msg_size*1.25); msg_size itself rides the wrap cache key as bits.
        let Some((key, _, _)) = self.msg_wrap.as_ref() else {
            return;
        };
        let msg_size = f32::from_bits(key.4);
        let line_h = msg_size * 1.6;
        let intra = msg_size * 1.25;
        let sel_key = self
            .selected_msg
            .filter(|(sid, _, _)| Some(*sid) == self.core.active_conversation)
            .map(|(_, ts, out)| (ts, out));
        let mut dist_from_bottom = 0.0f32;
        let mut found: Option<f32> = None;
        for (vi, m) in visible.iter().enumerate().rev() {
            let lines_n = wrap_lines.get(vi).map(|l| l.len()).unwrap_or(1).max(1); // WHY/PROOF: an empty bubble (a picture row, a retracted reaction) wraps to no lines but still occupies one
            let mut block = line_h + (lines_n as f32 - 1.0) * intra;
            if matches!(m.reference, Some((crate::types::RefKind::Reply, _))) {
                block += intra;
            }
            if row_has_reaction(&react_over, m.timestamp) {
                block += intra;
            }
            // A live wave's card carries its waveform band (the render reserves the same two lines).
            if m.wave.is_some_and(|w| w.outcome.was_live()) {
                block += 2.0 * intra;
            }
            if sel_key.is_some_and(|(ts, out)| m.timestamp == ts && m.is_outgoing == out) {
                block += line_h * 3.0; // the open details strip occupies its slot
            }
            if m.timestamp == target_ts {
                found = Some(dist_from_bottom + block * 0.5);
                break;
            }
            dist_from_bottom += block;
        }
        let Some(center_dist) = found else {
            return; // target not in the visible stream (never synced here)
        };
        // WHY/PROOF: centring a row near either end of the stream asks for a scroll past the content; the view stops at its ends, which is what the clamp to [0, max] is.
        let scroll = (center_dist - self.msg_view_h * 0.5).clamp(0.0, self.msg_max_scroll);
        if let Some(v) = self.core.conv_by_id_mut(id) {
            v.scroll_offset = scroll;
        }
        self.core.mark_dirty();
    }

}

impl super::app_core::Core {
    /// Zero this contact's unread counter — called at every site where their conversation becomes the active view (contact tap, panel back/Esc re-entry). Persists only on an actual change (off-thread, coalesced), so the common already-read path costs nothing. Interaction-cleared by doctrine: this is the ONLY way the counter ever goes down.
    /// Merge a sibling page's rows into a GROUP conversation (docs/molecules.md step 6): identity = (timestamp, content, file); flags upgrade monotonically (delivered, deleted, notified true-wins; reference/marks/author fill in once); new rows insert with their flags verbatim. Returns the rows that changed or landed (for persist + onward gossip).
    /// `member` = (us, the member who served it) for a page from a member of the conversation rather than one of our own devices (docs/conversations.md Phase 2): its rows speak from THAT member's side, so a row is ours when its author is us and incoming otherwise, and that member's own flags — delivered as they saw it, notified, starred — are theirs, never adopted. `None` = our own device's page, merged verbatim (its flags are ours).
    pub(super) fn merge_molecule_page_rows(&mut self, conv_pos: usize, rows: &[crate::network::history_pages::HistoryRow], member: Option<([u8; 32], [u8; 32])>) -> Vec<crate::types::ChatMessage> {
        let conv = &mut self.conversations[conv_pos];
        let mut fresh = Vec::new();
        for row in rows {
            if row.control.is_some() || crate::types::row_control::is_legacy_prefixed(&row.content) {
                continue;
            }
            // Whose row and which way, from our side. A member's page names every group row's author (molecules.md §5); one that names none is that member's own when outgoing to them, and otherwise unknowable — skipped.
            let (outgoing, author) = match member {
                None => (row.sender_outgoing, row.author),
                Some((us, from)) => match row.author {
                    Some(a) => (a == us, Some(a)),
                    None if row.sender_outgoing => (false, Some(from)),
                    None => continue,
                },
            };
            let own_flags = member.is_none();
            if let Some(existing) = conv.messages.iter_mut().find(|m| m.timestamp == row.timestamp && m.content == row.content && match (&m.file, &row.file) { (Some(a), Some(b)) => a.same_identity(b), (None, None) => true, _ => false }) {
                let mut upgraded = false;
                if own_flags && row.delivered && !existing.delivered && existing.is_outgoing == outgoing {
                    existing.delivered = true;
                    upgraded = true;
                }
                if row.deleted && !existing.deleted {
                    existing.deleted = true;
                    upgraded = true;
                }
                if own_flags && row.notified && !existing.notified {
                    existing.notified = true;
                }
                if existing.author.is_none() && author.is_some() {
                    existing.author = author;
                    upgraded = true;
                }
                if existing.reference.is_none() {
                    if let Some(r) = row.reference.and_then(|(k, t)| crate::types::RefKind::from_wire(k).map(|k| (k, t))) {
                        existing.reference = Some(r);
                        upgraded = true;
                    }
                }
                if existing.marks.is_empty() && !row.marks.is_empty() {
                    let v = crate::types::valid_marks(&existing.content, &row.marks);
                    if !v.is_empty() {
                        existing.marks = v;
                        upgraded = true;
                    }
                }
                // WHY/PROOF: `row.star_osc` is a peer's history-page column — `i64::MIN.abs()` wraps negative and would lose every comparison; unsigned_abs is exact, as in the other star merges.
                if own_flags && existing.star_osc.unsigned_abs() < row.star_osc.unsigned_abs() {
                    existing.star_osc = row.star_osc;
                    upgraded = true;
                }
                if crate::types::merge_delivered_to(&mut existing.delivered_to, &row.delivered_to) {
                    upgraded = true;
                }
                if upgraded {
                    fresh.push(existing.clone());
                }
                continue;
            }
            let mut m = crate::types::ChatMessage::new_with_timestamp(row.content.clone(), outgoing, row.timestamp);
            m.author = author;
            m.deleted = row.deleted;
            if own_flags {
                m.delivered = row.delivered;
                m.notified = row.notified;
                m.star_osc = row.star_osc;
            } else {
                // A member's page is recovered history, never a fresh arrival — it lands discharged, as a friend's walk page does.
                m.notified = true;
            }
            m.delivered_to = row.delivered_to.clone();
            m.reference = row.reference.and_then(|(k, t)| crate::types::RefKind::from_wire(k).map(|k| (k, t)));
            m.marks = crate::types::valid_marks(&m.content, &row.marks);
            m.preview = row.preview.clone();
            m.file = row.file.clone();
            if let Some((k, w, h, ph)) = row.attach {
                m.attach = crate::types::AttachKind::from_wire(k).map(|kind| crate::types::AttachMeta { kind, dims: (w > 0 && h > 0).then_some((w, h)), preview_hash: ph });
            }
            conv.insert_message_sorted(m.clone());
            fresh.push(m);
        }
        fresh
    }
}

impl PhotonApp {

    /// The row the details strip is FOR — the same resolution the render uses for `sel_key` (field 2026-09-15, "the play button shows but does nothing until I tap something else"): the explicit selection, else the NEWEST visible row of the open conversation, whose strip shows unasked (unless the user dismissed it). Every pill dispatch reads this, never `selected_msg` alone — a strip that is painted must answer.
    pub(super) fn strip_target(&self) -> Option<(crate::types::ConversationId, i64, bool)> {
        if let Some(sel) = self.selected_msg {
            return Some(sel);
        }
        let id = self.core.active_conversation?;
        let raw: &[crate::types::ChatMessage] = &self.core.conv_by_id(id)?.messages;
        let targets = RowTargets::of(raw);
        let newest = raw.iter().rev().find(|m| chat_row_visible(&targets, m, self.conv_filter)).map(|m| (id, m.timestamp, m.is_outgoing))?;
        if self.strip_dismissed == Some(newest) {
            return None;
        }
        Some(newest)
    }

}

impl super::app_core::Core {
    /// The contacts box read as a handle (Nick 2026-11-09: "if you typed their handle in and if it's an exact match it shows up in your people list"): the party id the typed text derives to, byte-exact as handles are.
    /// A contact whose name does not contain the text still answers to its handle; the handle itself is never stored, only compared through the party id it derives to.
    /// One BLAKE3 and one Ed25519 key derivation per call: no proof, no network.
    pub(super) fn typed_handle_party(text: &str) -> Option<[u8; 32]> {
        if text.is_empty() {
            return None;
        }
        Some(crate::crypto::clutch::identity_party_id(&crate::storage::contacts::derive_identity_seed(text)))
    }

    pub(super) fn clear_unread(&mut self, ci: usize) {
        if let Some(id) = self.conv_mut_of(ci).map(|v| v.id()) {
            self.clear_unread_of(id);
        }
    }

    /// The rows the contacts list draws with the magenta unread ring (render.rs `RowView`): a non-sibling contact's own conversation, a group not left, an invitation not yet answered, each named by a key prefix for the log.
    /// The taskbar and tray orb ring exactly when one of these does, so a conversation the list never shows cannot hold the orb lit (2026-11-08: the orb stayed magenta with nothing unread on screen). Lazy, so the tick's check builds no names.
    #[cfg(not(any(target_os = "android", target_os = "ferros")))]
    pub(super) fn unread_rows(&self) -> impl Iterator<Item = String> + '_ {
        let us = self.own_party_id();
        let contacts = self.contacts.iter().filter(move |c| !c.is_sibling && us.is_some_and(|us| super::dm_conversation(&self.conversations, &us, c).is_some_and(|v| v.unread_count > 0))).map(|c| format!("contact {}", crate::fp(&c.handle_hash)));
        let groups = self
            .molecule_rosters
            .iter()
            .filter(|(g, _)| !self.molecule_is_left(g) && self.conversations.iter().any(|v| v.id().as_bytes() == &g.0 && v.unread_count > 0))
            .map(|(g, _)| format!("group {}", hex::encode(&g.0[..4])));
        let offers = self.bond_offers.iter().filter(|o| !o.accepted).map(|o| format!("invitation {}", hex::encode(&o.molecule_id.0[..4])));
        contacts.chain(groups).chain(offers)
    }

    /// Clear a conversation's unread, any size, and persist its state.
    pub(super) fn clear_unread_of(&mut self, id: crate::types::ConversationId) {
        if let Some(pos) = self.conversations.iter().position(|v| v.id() == id && v.unread_count > 0) {
            self.conversations[pos].unread_count = 0;
            self.persist_conv_state_async(pos);
        }
    }

    /// A REPLY READS (Nick 2026-10-28: "when I send someone a photon or a pigeon, all my other devices show an unread status for that conversation"): a row our fleet wrote after the newest photon from anyone else proves the human read the conversation where they wrote it, so the unread left here from that photon clears.
    /// Any source counts — a sibling's push, a walk page, a member's page — because the proof is the stamp order, not who carried the row.
    pub(super) fn clear_unread_on_reply(&mut self, conv_pos: usize, fresh: &[ChatMessage]) {
        let conv = &self.conversations[conv_pos];
        if conv.unread_count == 0 {
            return;
        }
        let Some(reply) = fresh.iter().filter(|m| m.is_outgoing && !m.is_control()).map(|m| m.timestamp).max() else {
            return;
        };
        let newest_in = conv.messages.iter().filter(|m| !m.is_outgoing && !m.is_control()).map(|m| m.timestamp).max();
        if newest_in.is_none_or(|t| reply > t) {
            crate::logf!("UNREAD: our fleet replied in {} after its newest incoming photon — read elsewhere, cleared", hex::encode(&conv.id().as_bytes()[..4]));
            let id = conv.id();
            self.clear_unread_of(id);
        }
    }

    /// A friend's picture when we look at them (their conversation or panel opens): the copy this vault holds, else their device over the mesh, and fgtw.org only for a friend we cannot reach (owner 2026-11-29: peers first). The tick's sweep falls to fgtw.org once the device has not answered for AVATAR_P2P_FALLBACK_OSC.
    pub(super) fn want_avatar_peers_first(&mut self, ci: usize) {
        let Some(c) = self.contacts.get(ci) else { return };
        if c.avatar_pixels.is_some() {
            return;
        }
        let cached = self.storage.as_ref().is_some_and(|s| crate::ui::avatar::has_cached_avatar_from_seed(&c.handle_hash, s));
        let direct = (!cached && c.is_mutual()).then(|| c.race_addrs().zip(c.device_key())).flatten();
        if let Some(((addr, _alt), dev)) = direct {
            if !self.alias_alone() {
                if self.avatar_req_pending.get(&dev).is_none() {
                    self.spawn_avatar_request_p2p(addr, dev, vsf::eagle_time_oscillations());
                }
                return;
            }
        }
        self.spawn_avatar_download(ci);
    }

    pub(super) fn spawn_avatar_download(&mut self, ci: usize) {
        self.spawn_avatar_download_with(ci, false);
    }

    /// The avatar fetch, `fresh` after the friend's pin changed: then the new source is tried FIRST and the copy already held here is the fallback, overwritten only by a replacement that decoded (2026-11-17: the pin change deleted the held copy before anything replaced it, and avatars vanished on every device at the next restart).
    pub(super) fn spawn_avatar_download_with(&mut self, ci: usize, fresh: bool) {
        let Some(c) = self.contacts.get(ci) else {
            return;
        };
        let (hp, party_id, avatar_pin) = (c.handle_proof, c.handle_hash, c.avatar_pin);
        // The publisher's own devices: a scoped avatar is honoured only when they signed it (avatar_scoped::fetch_pinned).
        let publisher_devices = c.answerable_pubkeys();
        // Their device, whose scoped slot we share: with none known yet there is no one to fetch from, but the copy this vault already holds is still read (and our own devices are asked when it holds none).
        // Until 2026-11-21 a contact with no device key read nothing at all, so a face held in the vault never showed (ferros, whose contacts come as the person's people, drew every row's ring empty).
        // MIGRATION-EXPIRES: 2027-02-01 for the scoped slot and the wall as a friend's source. A friend whose carried document we hold hands us their picture in it (card.rs show_avatar keeps it where this reads), so nothing is fetched for them: the copy held here is read, and our own devices are asked when it holds none.
        let their_device = c.device_key().filter(|_| c.card_claim.is_none());
        // One try a session for each way: the local read alone, then the whole fetch once a device is known.
        if self.avatar_dl_started.contains(&hp) || (their_device.is_none() && self.avatar_local_started.contains(&hp)) {
            return;
        }
        let Some(storage) = self.storage.as_ref().map(Arc::clone) else {
            return;
        };
        if their_device.is_some() {
            self.avatar_dl_started.insert(hp);
        } else {
            self.avatar_local_started.insert(hp);
        }
        let ours = self.device_keypair.as_ref().map(|kp| *kp.public.as_bytes());
        let tx = self.avatar_dl_tx.clone();
        #[cfg(not(target_os = "android"))]
        let proxy = self.event_proxy.clone();
        std::thread::spawn(move || {
            // The scoped-blob reader key: the CLUTCH pair secret we share with this friend's device. It addresses AND opens our private slot, so no pin has to be announced to us at all — we simply look where only the two of us can look.
            // Read here, off the UI thread (a vault read; until 2026-11-21 the sweep made it on the UI thread every tick for a contact with neither this key nor a pin).
            let scoped_kek = ours.zip(their_device).and_then(|(ours, theirs)| crate::storage::fanout_pairs::load(&ours, &theirs, storage.as_ref()));
            // LOCAL-FIRST, always: the sweep's LocalCached plan promises "never touches the network", but the scoped-slot read used to run before any cache look — every boot re-fetched every scoped avatar, and an offline boot showed placeholders for faces sitting in the vault (Nick, 2026-08-12). The one party-id cache slot holds either form — raw AV1 (scoped write-thru below) or the pin-sealed VSF (the pinned path's own cache) — and each decode rejects the other form cleanly, so try both before any network. The pin-rotation sweep evicts this slot, which is what keeps a changed avatar from being served stale.
            let cached = storage
                .read_addr(&crate::storage::vault_key("avatar", &party_id))
                .ok()
                .flatten();
            // The friend's PREFERRED NAME rides the pinned VSF beside the pixels (same pin) — collected wherever we decode that form so the drain can adopt it into published_name.
            let (held_px, mut peer_name) = cached.as_ref().map(|bytes| crate::ui::avatar::decode_held(bytes, &avatar_pin)).unwrap_or((None, None));
            // Scoped blob (docs/scoped-blobs.md): our private slot names the ciphertext and carries its key; only a signed, publisher-pinned, non-rollback object is accepted (avatar_scoped::fetch_pinned).
            let scoped = || {
                scoped_kek
                    .and_then(|kek| {
                        // THEIR avatar, so the purpose carries THEIR pid — the friend is the publisher of the blob we are reading.
                        let raw = crate::ui::avatar_scoped::fetch_pinned(
                            &kek,
                            &crate::ui::avatar_scoped::avatar_purpose(&party_id),
                            &publisher_devices,
                            &storage,
                        )?;
                        let (_, px) = crate::ui::avatar_scoped::decode_avatar_plaintext(&raw)?;
                        // Write-thru so the next boot is local (the vault encrypts at rest; the raw-AV1 form is what the cache read above tries first).
                        if let Err(e) = storage
                            .write_addr(&crate::storage::vault_key("avatar", &party_id), &raw)
                        {
                            crate::logf!("AVATAR: scoped cache write failed: {}", e);
                        }
                        crate::log("AVATAR: fetched from our scoped slot");
                        Some(px)
                    })
                // No network fallback to the legacy pin: an old-form avatar is read only from our own vault (the cache read above). The pin-sealed wall copy can be written by anyone who holds the pin, which is every friend, and the host is assumed hostile.
            };
            // Local first, as always; after a pin change the new source first, the held copy kept as the fallback (and kept in the vault, which only a decoded replacement overwrites).
            let pixels = if fresh { scoped().or(held_px) } else { held_px.or_else(scoped) };
            if fresh && pixels.is_some() {
                crate::log("AVATAR: the pin changed; showing the newest copy at hand (the held one stays until a replacement decodes)");
            }
            crate::log_err!(tx.send(crate::ui::avatar::AvatarDownloadResult {
                owner: Some(hp),
                pixels,
                name: peer_name.take(),
            }), "the fetched avatar to the UI thread");
            #[cfg(not(target_os = "android"))]
            if let Some(p) = proxy.as_ref() {
                super::wake_ui(p);
            }
        });
    }

    /// The key a friend's avatar travels under between this device and sibling `device`: the pair key for an alias sibling (alias_seal_key), else one from the fleet key both hold.
    fn sibling_avatar_key(&self, device: &[u8; 32]) -> Option<[u8; 32]> {
        self.alias_seal_key(device, b"avatar_give")
            .or_else(|| self.fleet_key_cached().map(|k| blake3::derive_key("photon 2026-11-17 a friend's avatar between siblings", &k)))
    }

    /// A FRIEND'S AVATAR FROM OUR OWN DEVICES (the owner 2026-11-17: "it's literally bittorrent"): this device has no picture for friend `hp`, so it asks each of our siblings for theirs, once a session. Only ever among one person's own devices: a friend's picture is never handed to anyone that friend did not share it with.
    pub(super) fn want_avatar_from_siblings(&mut self, hp: [u8; 32]) {
        if self.avatar_want_sent.contains(&hp) {
            return;
        }
        let (Some(who), Some(our_hp), Some(secret)) = (
            self.contacts.iter().find(|c| !c.is_sibling && c.handle_proof == hp).map(|c| c.handle_hash),
            self.our_handle_proof(),
            self.device_keypair.as_ref().map(|kp| *kp.secret.as_bytes()),
        ) else {
            return;
        };
        let sibs: Vec<[u8; 32]> = self.contacts.iter().filter(|c| c.is_sibling && !c.locked_out).filter_map(|c| c.device_key()).filter(|d| self.sibling_avatar_key(d).is_some()).collect();
        if sibs.is_empty() {
            return;
        }
        let Ok(frame) = crate::network::fgtw::protocol::build_avatar_want_vsf(&our_hp, &who, &secret) else {
            return;
        };
        self.avatar_want_sent.insert(hp);
        crate::logf!("AVATAR: no picture held for {}; asking {} sibling(s) for theirs", crate::fp(&hp), sibs.len());
        for d in sibs {
            self.dispatch_frame_to_sibling(frame.clone(), Some(d));
        }
    }

    /// A sibling asks for our copy of friend `who`'s avatar: read it off the UI thread and answer it sealed for that sibling alone; nothing held, no answer.
    pub(super) fn answer_avatar_want(&mut self, who: [u8; 32], sender: [u8; 32]) {
        // Our OWN picture is asked for under our own party id (want_own_avatar_from_siblings): a sibling of ours that holds none.
        let own = self.own_party_id() == Some(who);
        if !own && !self.contacts.iter().any(|c| !c.is_sibling && c.handle_hash == who) {
            return;
        }
        let root = self.messenger_root();
        let (Some(key), Some(our_hp), Some(secret), Some(storage), Some(checker)) = (
            self.sibling_avatar_key(&sender),
            self.our_handle_proof(),
            self.device_keypair.as_ref().map(|kp| *kp.secret.as_bytes()),
            self.storage.clone(),
            self.status_checker.as_ref(),
        ) else {
            return;
        };
        let Some(sib) = self.contacts.iter().find(|c| c.is_sibling && !c.locked_out && c.knows_device(&sender)) else {
            return;
        };
        let unspecified = std::net::SocketAddr::from(([0, 0, 0, 0], 0));
        let (primary, alt, relay_to) = match sib.race_addrs() {
            Some((p, a)) => (p, a, relay_unless_direct_trusted(sib, crate::network::udp::get_local_ip())),
            None => (unspecified, None, sib.relay_device_list()),
        };
        let dispatch = checker.history_dispatch();
        queue_job(&self.seal_job_tx, move || {
            // Ours: the AV1 out of our root-keyed vault copy at the stamp it was saved under, which the asker keeps as is.
            let held = match (own, root) {
                (true, Some(root)) => crate::ui::avatar::own_avatar_av1_from_seed(&root, &storage).and_then(|av1| {
                    let stamp = crate::ui::avatar::get_local_avatar_timestamp_from_seed(&root, &storage).unwrap_or_else(vsf::eagle_time_oscillations);
                    crate::ui::avatar::own_avatar_for_sibling(av1, stamp).ok()
                }),
                (true, None) => None,
                (false, _) => storage.read_addr(&crate::storage::vault_key("avatar", &who)).ok().flatten(),
            };
            let Some(bytes) = held else {
                return;
            };
            let frame = kete::encrypt_bytes(&bytes, &key).map_err(|e| e.to_string()).and_then(|sealed| crate::network::fgtw::protocol::build_avatar_give_vsf(&our_hp, &who, &sealed, &secret));
            match frame {
                Ok(vsf_bytes) => {
                    crate::logf!("AVATAR: our copy of {}'s picture to sibling {}", hex::encode(&who[..4]), crate::fp(&sender));
                    crate::log_err!(dispatch.send(crate::network::status::HistorySendRequest { peer_addr: primary, alt_addr: alt, recipient_pubkey: sender, relay_to, vsf_bytes, tag: None }), "send a friend's avatar to a sibling");
                }
                Err(e) => crate::logf!("AVATAR: the answer to a sibling's ask did not build ({})", e),
            }
        });
    }
}

impl PhotonApp {

    /// OUR OWN PICTURE FROM OUR OWN DEVICES (the Pro 2026-11-18 showed no face of its person): a Photon holding none asks its siblings under our own party id, each sibling that can answer once per coming online (OwnAvatarAsk).
    /// Second pass, 2026-11-18: the ask is owed to each sibling once per coming online, not once a session, so one that was up but could not answer yet (an older build, a vault still opening) is asked again on its next online edge.
    /// The only other sources are fgtw.org's (the fleet-key slot and the pin-addressed wall); on ferros there is neither fgtw.org nor a fleet key, so this is the way in, and everywhere else it is the first rung (the owner 2026-11-18: the bootstrap is the last).
    /// Photon on the alias alone also asks when it holds a picture and the stamp moves (a sibling picked a new one): its fleet-state adoption cannot pull one from fgtw.org as a member's does, and the answer is kept only when newer than ours.
    /// True when the ask went out.
    pub(super) fn want_own_avatar_from_siblings(&mut self) -> bool {
        let Some(pid) = self.core.own_party_id() else {
            return false;
        };
        let ts = match self.core.fleet_settings.as_ref().and_then(|fs| fs.effective("profile.avatar_ts")) {
            Some(vsf::VsfType::e(vsf::types::EtType::e6(t))) => Some(*t),
            _ => None,
        };
        if self.device_avatar_pixels.is_some() && !self.core.alias_alone() {
            return false;
        }
        let (Some(our_hp), Some(secret)) = (self.core.our_handle_proof(), self.core.device_keypair.as_ref().map(|kp| *kp.secret.as_bytes())) else {
            return false;
        };
        let online: Vec<[u8; 32]> = self.core.contacts.iter().filter(|c| c.is_sibling && !c.locked_out && c.is_online).filter_map(|c| c.device_key()).filter(|d| self.core.sibling_avatar_key(d).is_some()).collect();
        let sibs = self.own_avatar_asked.targets(ts, self.device_avatar_pixels.is_some(), &online);
        if sibs.is_empty() {
            return false;
        }
        let Ok(frame) = crate::network::fgtw::protocol::build_avatar_want_vsf(&our_hp, &pid, &secret) else {
            return false;
        };
        self.own_avatar_asked.asked(ts, &sibs);
        crate::logf!("AVATAR: no picture of our own held here; asking {} sibling(s) for theirs", sibs.len());
        for d in sibs {
            self.core.dispatch_frame_to_sibling(frame.clone(), Some(d));
        }
        true
    }

}

impl super::app_core::Core {
    /// A sibling's copy of our OWN picture: opened and kept here at the stamp the sibling saved it under (unless ours is as new), then shown as our face, off the UI thread.
    fn take_own_avatar_give(&mut self, sealed: Vec<u8>, key: [u8; 32]) {
        let (Some(root), Some(storage)) = (self.messenger_root(), self.storage.clone()) else {
            return;
        };
        let tx = self.avatar_dl_tx.clone();
        let wake = self.event_proxy.clone();
        queue_job(&self.seal_job_tx, move || {
            let Some((av1, stamp)) = kete::decrypt_bytes(&sealed, &key).ok().and_then(|doc| crate::ui::avatar::own_avatar_from_sibling(&doc)) else {
                return crate::log("AVATAR: a sibling's copy of our own picture did not open or read — dropped");
            };
            if crate::ui::avatar::get_local_avatar_timestamp_from_seed(&root, &storage).is_some_and(|l| l >= stamp) {
                return crate::log("AVATAR: a sibling's copy of our own picture is no newer than ours — kept ours");
            }
            if let Err(e) = crate::ui::avatar::save_avatar_from_seed_at(&av1, &root, &storage, stamp) {
                return crate::logf!("AVATAR: keeping a sibling's copy of our own picture failed ({})", e);
            }
            let pixels = crate::ui::avatar::load_cached_avatar_from_seed(&root, &storage).map(|(_, px)| px);
            crate::log("AVATAR: our own picture from a sibling — kept and shown");
            crate::log_err!(tx.send(crate::ui::avatar::AvatarDownloadResult { owner: None, pixels, name: None }), "our own avatar from a sibling to the UI");
            if let Some(w) = wake {
                super::wake_ui(&w);
            }
        });
    }

    /// A sibling's copy of friend `who`'s avatar: opened, decoded (either form the cache holds) and kept here off the UI thread, then shown as any fetched avatar is.
    pub(super) fn take_avatar_give(&mut self, who: [u8; 32], sealed: Vec<u8>, sender: [u8; 32]) {
        let Some(key) = self.sibling_avatar_key(&sender) else {
            return;
        };
        if self.own_party_id() == Some(who) {
            return self.take_own_avatar_give(sealed, key);
        }
        let Some((hp, pin)) = self.contacts.iter().find(|c| !c.is_sibling && c.handle_hash == who).map(|c| (c.handle_proof, c.avatar_pin)) else {
            return;
        };
        let Some(storage) = self.storage.clone() else {
            return;
        };
        let tx = self.avatar_dl_tx.clone();
        let wake = self.event_proxy.clone();
        queue_job(&self.seal_job_tx, move || {
            let Ok(bytes) = kete::decrypt_bytes(&sealed, &key) else {
                return crate::logf!("AVATAR: a sibling's copy of {}'s picture did not open — dropped", hex::encode(&who[..4]));
            };
            let pixels = crate::ui::avatar_scoped::decode_avatar_plaintext(&bytes).map(|(_, px)| px).or_else(|| {
                (pin != [0u8; 64])
                    .then(|| {
                        let mut k = [0u8; 32];
                        k.copy_from_slice(&pin[..32]);
                        crate::ui::avatar::load_avatar_from_bytes_with_key(&bytes, &k).map(|(_, px)| px)
                    })
                    .flatten()
            });
            let Some(px) = pixels else {
                return crate::logf!("AVATAR: a sibling's copy of {}'s picture does not decode here — dropped", hex::encode(&who[..4]));
            };
            crate::log_err!(storage.write_addr(&crate::storage::vault_key("avatar", &who), &bytes), "keep a sibling's copy of a friend's avatar");
            crate::logf!("AVATAR: {}'s picture from a sibling — kept and shown", hex::encode(&who[..4]));
            crate::log_err!(tx.send(crate::ui::avatar::AvatarDownloadResult { owner: Some(hp), pixels: Some(px), name: None }), "a sibling's avatar to the UI");
            if let Some(w) = wake {
                super::wake_ui(&w);
            }
        });
    }
}

impl PhotonApp {

    /// Drain finished braid decrypts and commit each — the other half of the ChatMessage arm.
    pub(super) fn drain_braid_rx(&mut self) {
        while let Ok(d) = self.core.braid_rx_rx.try_recv() {
            self.commit_braid_rx(d);
        }
    }

    /// The commit half of a received chat frame, after its braid decrypt finished on a worker: re-resolve everything against CURRENT state, CAS the lane position, then run the exact post-decrypt pipeline the arm ran inline — parse (fork detector), strand resolve (hold), advance, gap-buffer replay, durable-ACK enqueue, row insert, notify, seal. Every early-out just drops the frame: the sender's retransmit ladder re-enters it thru the arm's full gates, so a drop is never a loss.
    pub(super) fn commit_braid_rx(&mut self, d: BraidRxDecrypted) {
        let BraidRxDecrypted {
            conversation_token,
            lane,
            prev_msg_hp,
            timestamp,
            sender_addr,
            sender_pubkey,
            plaintext,
        } = d;
        let Some(our_handle_hash) = self.core.own_party_id()
        else {
            return;
        };
        let our_sibling_pid = self.core.our_sibling_pid();
        let Some(our_device_pubkey) = self.core.device_keypair.as_ref().map(|kp| *kp.public.as_bytes())
        else {
            return;
        };
        // Deferrals out of the `chains` borrow — the same discipline the arm loop used, locally scoped and acted on in the tail below.
        let mut ack_enqueue: Option<(FriendshipChains, AckRequest)> = None;
        let mut fork_sibling_reset: Option<usize> = None;
        let mut fork_friend_rekey: Option<usize> = None;
        // A two-member CONVERSATION whose keys diverged (docs/conversations.md §7): its era is re-delivered whole over the bond — a re-CLUTCH re-keys only the bond.
        let mut fork_conversation: Option<crate::types::FriendshipId> = None;
        // A garbage streak on a device that does not own the ceremony: the evidence goes to the owner (bonds.rs `ask_owner`), never only a wait.
        let mut fork_ask_owner: Option<crate::types::FriendshipId> = None;
        let mut sibling_push: Option<(Option<usize>, ChatMessage)> = None;
        // A friend deleted their group offer (their undo of an invite we declined): the offer row's eagle time, so the parked offer is forgotten after the borrow.
        let mut offer_undone: Option<(usize, i64)> = None;
        // Wave signal deferred past the `chains` borrow — the state machine takes &mut self (docs/waves.md).
        let mut wave_signal_evt: Option<(usize, crate::wave::signal::WaveSignal, Option<[u8; 32]>, i64)> = None;
        // The same for a wave row in a MOLECULE (docs/group-waves.md): (the group, the sending member's contact, the device that signed the frame, signal, pre-advance lane key, row stamp).
        let mut group_wave_evt: Option<(crate::types::molecule::MoleculeId, [u8; 32], Option<usize>, [u8; 32], crate::wave::signal::WaveSignal, Option<[u8; 32]>, i64)> = None;
        // Era-ratchet row landed: (contact idx, signal, the package's KEM material, row eagle time) — dispatched after the borrow ends.
        let mut era_signal_evt: Option<(usize, crate::crypto::era::EraSignal, Option<crate::crypto::era::EraKemWire>, i64)> = None;
        // Group control row landed (docs/molecules.md §4): (sender contact idx, conversation pos, signal, the package's roster blob, row eagle time) — dispatched after the borrow ends, same discipline as the era signal.
        let mut molecule_signal_evt: Option<(Option<usize>, usize, crate::types::molecule::MoleculeSignal, Option<crate::network::message_package::MoleculeWire>, Option<crate::crypto::era::EraKemWire>, i64)> = None;
        // The 256-row cadence edge (crypto/era.rs): the contact whose peer-row count just crossed a multiple of the cadence.
        // (contact, the chains id, is a bond, is a group) — the cadence edge acts by the chains' kind (docs/conversations.md §7).
        let mut cadence_ci: Option<(Option<usize>, crate::types::FriendshipId, bool, bool)> = None;
        let mut recv_seal_idx: Option<usize> = None;
        let mut persist_ci: Option<usize> = None;
        // A GROUP row persists by its conversation id, never by the sender's contact (whose own conversation is a different table) — docs/molecules.md step 4.
        let mut persist_molecule_conv: Option<crate::types::ConversationId> = None;
        // BRIDGE host: a TYPED command arrived as an ordinary sibling message — run it + reply AFTER the chains borrow ends (needs &mut self). Deferred like sibling_push; the i64 is the command row's eagle_time (what the streamed output frames target). A Stop press defers likewise.
        #[cfg(all(unix, not(target_os = "android")))]
        let mut bridge_run: Option<(usize, String, i64, Option<Vec<u8>>)> = None;
        // A bridge PIGEON announcement (the operator dropped a file): open its spool once, on first receipt only, like a command.
        let mut bridge_pigeon: Option<(usize, crate::network::message_package::BridgePigeon)> = None;
        #[cfg(all(unix, not(target_os = "android")))]
        let mut bridge_ctl: Option<(usize, u64, i64)> = None;
        // Non-host builds: a typed command to answer with a "no shell here" final (deferred past the conv borrow).
        #[cfg(not(all(unix, not(target_os = "android"))))]
        let mut bridge_refuse: Option<(usize, i64)> = None;
        let mut conv_state_pos: Option<usize> = None;
        let mut replays: Vec<crate::network::status::StatusUpdate> = Vec::new();
        let mut need_sync = false;
        'commit: {
            let Some((_, chains)) = self
                .core
                .friendship_chains
                .iter_mut()
                .find(|(_, c)| c.conversation_token == conversation_token)
            else {
                crate::logf!(
                    "CHAT: decrypted frame's friendship vanished (token {}...) — dropped",
                    hex::encode(&conversation_token[..8])
                );
                break 'commit;
            };
            // Party-id seam, re-run: our participant id is the identity PARTY id (friends) or the sibling pid (siblings) — whichever the chain actually holds. The UNSHADOWED identity pid is kept for the conversation resolution below, which must NOT follow the chains' expression of us.
            let identity_hh = our_handle_hash;
            // TOTAL identity resolution — no silent exits. The normal path: one of our pids is a participant, the other participant is a known contact. EITHER half can be stale-era (a pre-flag-day ceremony's expression of us, OR a contact whose key has since migrated) — and the frame still DECRYPTED, because lanes key on wire labels, not participants: the crypto is fine, only the naming is stale. Breaking silently on any half was the field's decrypts-forever-never-ACKs loop (2026-08-11: one device re-decrypted the same retransmitted frame every ~15s for six-plus HOURS — no row, no ACK, no persist, nothing in its log). The fallback resolves the peer by matching participants against the contact list; only a set matching NO known contact drops, loudly.
            // ONE ATTRIBUTION at any size (molecules::member_by_device), re-run against current state: a roster conversation's standing member by their fold (the contact rides along only when we friended them), a pair's other participant (whose contact must exist).
            let in_set = |p: &[u8; 32]| chains.participants().contains(p);
            let us = if chains.molecule || in_set(&identity_hh) {
                Some(identity_hh)
            } else {
                our_sibling_pid.filter(in_set)
            };
            let normal = us.and_then(|us| {
                super::molecules::member_by_device(&self.core.contacts, &self.core.molecule_peers, &self.core.molecule_rosters, chains, &us, &sender_pubkey.key)
                    .filter(|(_, ci)| chains.molecule || ci.is_some())
                    .map(|(party, ci)| (us, party, ci))
            });
            let (our_handle_hash, from_handle_hash, contact_idx) = {
                match normal {
                    Some(resolved) => resolved,
                    None if chains.molecule => {
                        crate::logf!("MOLECULE: decrypted frame's signer is no standing member's device — dropped (token {}...)", hex::encode(&conversation_token[..8]));
                        break 'commit;
                    }
                    None => {
                        let Some((idx, them)) = chains.participants().iter().find_map(|p| {
                            self.core.contacts
                                .iter()
                                .position(|c| !c.is_sibling && c.handle_hash == *p)
                                .map(|idx| (idx, *p))
                        }) else {
                            crate::logf!("CHAT: SHADOW SEAM — stale-era participant set matches NO known contact; frame dropped (token {}...)", hex::encode(&conversation_token[..8]));
                            break 'commit;
                        };
                        crate::logf!("CHAT: SHADOW SEAM — stale-era participant set ({} half); peer resolved by contact match ({}) — this blob should re-key", if us.is_some() { "their" } else { "our" }, crate::fp(&self.core.contacts[idx].handle_proof));
                        // The chains' "us" is whatever the set holds beside them — kept only for the relationship-digest calls below, which must use the CHAINS' expression to stay comparable with the peer's.
                        let stale_us = chains
                            .participants()
                            .iter()
                            .find(|p| **p != them)
                            .copied()
                            .unwrap_or(them);
                        (stale_us, them, Some(idx))
                    }
                }
            };
            // AUTH re-check: a refusal or lockout landing while the worker ran must still block the commit.
            if contact_idx.is_some_and(|ci| !self.core.contacts[ci].knows_device(&sender_pubkey.key) || self.core.contacts[ci].locked_out) {
                crate::logf!("CHAT: decrypted frame's signer lost trust mid-flight — dropped");
                break 'commit;
            }
            // Where this frame's ACK goes, any size (molecules::ack_target): the very device that signed it (that lane's pending lives there), every device of the member on the relay.
            let (ack_recipient, ack_relay) = super::molecules::ack_target(&self.core.contacts, &self.core.molecule_peers, &from_handle_hash, contact_idx, &sender_pubkey.key);
            // CAS: the lane must be EXACTLY where dispatch saw it. The expected prev still verifying proves no advance, no era swap, no adopt moved the lane while the worker ran — which also proves the decrypt's salt inputs were current, so a parse failure below IS fork evidence. Any mismatch means this plaintext came from dead state: drop it and never feed it to the fork detector; is_duplicate covers the raced-copy case (two UDP copies of one frame both dispatched pre-mark, the first committed).
            if chains.chain(&lane).is_none()
                || chains.verify_chain_link(&lane, &prev_msg_hp).is_err()
            {
                crate::logf!("CHAT: braid decrypt landed on moved lane state (era adopt / fork) — dropped; a live frame re-enters clean thru the arm");
                break 'commit;
            }
            // DUPLICATE STAMP (eagle_time <= last received on this lane) that nonetheless LINKED our current head (the CAS above proved it): a RE-ENCRYPT of an old row at its original stamp — a sender that re-encrypted after missing our ACK, or a re-serve. The sender's chain has PROVABLY advanced onto this frame's hash, so we must follow it: the chain mutations below run for this frame too (salt, mixing, advance, head, gap drain — minus the contiguous-tip mark, whose stamp is already covered), then the branch at the commit snapshot re-ACKs from THIS copy's plaintext (the stateless lost-ACK heal, Nick's "hidden anchor") and stops before any row/UI/bridge semantics — dedup proved we hold the content. The old early-exit here re-ACKed WITHOUT following, which forked the lane permanently: our head stayed at the original while every successor linked the re-encrypt's — "expected prev X, got Y" buffering forever (field 2026-08-23: bridge outputs #2 and #3 never displayed, wedged behind a re-encrypted output #1).
            let is_dup_frame = chains.is_duplicate(&lane, timestamp);
            // The conversation this frame lands in — resolved THRU THE CONTACT, the same derivation the loader, the persist snapshot, the page server, and the census all use. It used to materialize from chains.participants(): whenever the chains' expression of OUR half differs from the contact path's pid (a stale-era ceremony's participant set), that minted a SHADOW conversation — live rows accumulated in an object no loader fills and no persist snapshot reads, so they rendered all session and DIED at restart (field, 2026-08-11: a device advertised 92 rows from RAM while its disk table held 7). The chains stay crypto truth; the CONTACT is conversation truth. A GROUP resolves by its stable id — minted, never derived.
            let conv_pos = if chains.molecule {
                persist_molecule_conv = Some(chains.friendship_id);
                match self.core.conversations.iter().position(|v| v.id().as_bytes() == chains.friendship_id.as_bytes()) {
                    Some(p) => p,
                    None => {
                        let gid = crate::types::molecule::MoleculeId(*chains.friendship_id.as_bytes());
                        self.core.conversations.push(crate::types::Conversation::new_molecule(gid, chains.participants().iter().copied()));
                        self.core.conversations.len() - 1
                    }
                }
            } else if chains.bond {
                // A BOND's frames land in its hidden conversation (docs/conversations.md §7) — control rows only, kept for re-ACK durability, never listed.
                persist_molecule_conv = Some(chains.friendship_id);
                match self.core.conversations.iter().position(|v| v.id() == chains.friendship_id) {
                    Some(p) => p,
                    None => {
                        let bc = crate::types::Conversation::new_bond(crate::types::friendship::BondId(chains.friendship_id.0), chains.participants().iter().copied());
                        // Unhydrated: the boot loaders and ensure_bonds create every bond's conversation, so this is the rare miss — the persist path's late-hydration rescue reads the disk rows before anything writes over them.
                        self.core.conversations.push(bc);
                        self.core.conversations.len() - 1
                    }
                }
            } else {
                // A pair always resolved its contact.
                let Some(ci) = contact_idx else { break 'commit };
                let conv_our_pid = if self.core.contacts[ci].is_sibling {
                    match our_sibling_pid {
                        Some(p) => p,
                        None => break 'commit,
                    }
                } else {
                    identity_hh
                };
                let derived = self.core.contacts[ci].conversation(&conv_our_pid);
                let chains_id =
                    crate::types::Conversation::new(chains.participants().iter().copied()).id();
                if chains_id != derived.id() {
                    crate::logf!("CHAT: SHADOW SEAM — chains derive conversation {} but the contact derives {}; rows land in the contact's (the chains carry a stale-era participant set)", hex::encode(&chains_id.as_bytes()[..4]), hex::encode(&derived.id().as_bytes()[..4]));
                }
                match self
                    .core
                    .conversations
                    .iter()
                    .position(|v| v.id() == derived.id())
                {
                    Some(p) => p,
                    None => {
                        self.core.conversations.push(derived);
                        self.core.conversations.len() - 1
                    }
                }
            };
            // THE MESSAGE PACKAGE: one verified framed document — body, incorporated hp, woven times, the typed reference — parsed by name (message_package.rs). A failed parse is the fork detector's evidence exactly as the old bare-field parse was: the CAS above proved the decrypt inputs were current, so garbage here means divergent key material (or a version-skewed peer, which the same repair ladder converges).
            let pkg = match crate::network::message_package::parse_message_package(&plaintext) {
                Ok(p) => p,
                Err(e) => {
                    crate::logf!("CHAT: message package parse error: {}", e);
                    // SINGLE-WRITER LANE FORK — the loud error lanes.md promised: this lane has exactly ONE writer by enforced discipline, so garbage past chain-link verify means one writer's history decrypts two ways — an invariant break (key divergence under one label), never normal operation. Era stragglers are the one honest cause, and the convergence ladder below absorbs those; anything that escalates PAST it deserves this line in both fleets' logs, naming the lane.
                    crate::logf!(
                        "LANE FORK (single-writer!): lane {} pos {} era-genesis {} — garbage decrypt past verify; convergence gets first crack, escalation follows the streak",
                        hex::encode(&lane[..4]),
                        chains.lane_position(&lane).unwrap_or(0),
                        chains.genesis_osc
                    );
                    // FORK DETECTOR — now the SOLE fork evidence (gaps became pure transport; strand-miss holds instead of forking). A frame that passed signature + chain-link verify but decrypted to garbage means the two sides hold different key material at this position. Every non-fork cause is handled upstream, so re-key is the escalation, but CONVERGENCE GETS FIRST CRACK: the commonest real cause is a stale era (the peer re-keyed, we still hold old chains) — collapsing the ping backoff below forces a prompt head exchange, so the owner's chain-sync / era-supersede can adopt the new era before the streak escalates. A genuine fork keeps failing past that; era stragglers and stale-era holders converge and never reach re-key.
                    // Siblings repair via the fleet-key chain_reset at 2; FRIENDS re-key at 3 (no shared key to rebuild from, but a fresh ceremony is always legal: our new-keys offer hits their Complete-rekey path, history rows survive, recovery backfills after the re-weave). A re-key resets chain_woven, so the UI already surfaces it as "establishing the secure channel". Observed live: a woven pair forked mid-conversation — one side decrypted one message as garbage and every later one buffered "ahead" forever, greying every send (2026-07-25).
                    // Fresh-weave grace: LATE relay copies of a superseded era's frames straggle in for a minute after a re-key, and three of them re-keyed a 16-second-old weave (live pair, 2026-08-07). A just-woven chain cannot have forked — one writer per lane — so garbage inside the grace is stragglers, not evidence; a real fork keeps failing past it.
                    // RETIRED LANE, NOT A FORK: the signer has written to us on a NEWER lane since this one (it rotated: a wedge heal, or a sibling's lane the fleet moved on from), so whatever straggles in on the old label — a relay's late copy, a re-serve from before the rotation — says nothing about the friendship's keys. Logged and dropped; the streak does not move.
                    let signer_moved_on = self
                        .core
                        .latest_lane_by_signer
                        .get(&(chains.friendship_id.0, sender_pubkey.key))
                        .map(|latest| *latest != lane)
                        .unwrap_or(false);
                    // A MOLECULE's garbage is about the molecule's shared root, not about a pairwise friendship with whichever member signed: a pairwise re-key (or sibling chain reset) with that member cannot repair it and would churn a working friendship. The era owner's refresh is the molecule's repair (docs/molecules.md §6); here it is logged and held.
                    let is_molecule = chains.molecule;
                    let era_grace_active = chains.genesis_osc > 0
                        // WHY/PROOF: `genesis_osc` can arrive with chains adopted over fleet chain-sync — another device's stamp — so an absurd value reads as long past the grace, not wrapped into it.
                        && vsf::eagle_time_oscillations().saturating_sub(chains.genesis_osc)
                            < 120 * vsf::OSCILLATIONS_PER_SECOND as i64;
                    if signer_moved_on {
                        crate::logf!("LANE: garbage on lane {} from a signer that has moved to a newer lane — a retired lane's straggler, not fork evidence", hex::encode(&lane[..4]));
                    } else if is_molecule {
                        crate::logf!("MOLECULE: garbage decrypt past verify on lane {} — held for the era owner's refresh, no pairwise re-key", hex::encode(&lane[..4]));
                    } else if let Some(contact) = contact_idx.and_then(|ci| self.core.contacts.get_mut(ci)) {
                        // WHY: a u8 counting garbage decrypts — frames the PEER (or anyone on the wire) sends.
                        // PROOF: a flood passes 255; a wrap would drop the streak under the re-key threshold and the fork would go unanswered.
                        contact.chain_fail_streak = contact.chain_fail_streak.saturating_add(1);
                        // CONVERGE BEFORE RE-KEY: collapse the presence backoff on every garbage hit so the next sweep pings immediately — the pong carries heads and the fleet chain-sync rides the same edge, letting a stale-era holder adopt the peer's current era instead of destroying it with a re-key.
                        contact.ping_backoff = 0;
                        contact.last_pinged = None;
                        if contact.chain_fail_streak >= 2 && contact.is_sibling {
                            crate::logf!("CHAIN FORK SUSPECTED: {} — {} consecutive garbage decrypts past chain-link verify — initiating sibling chain reset", crate::fp(&contact.handle_proof), contact.chain_fail_streak);
                            fork_sibling_reset = contact_idx;
                        } else if contact.chain_fail_streak >= 3
                            && !contact.is_sibling
                            && era_grace_active
                        {
                            crate::logf!("CHAIN FORK: garbage streak on a freshly-woven chain — era stragglers, holding the re-key");
                            contact.chain_fail_streak = 0;
                        } else if contact.chain_fail_streak >= 3
                            && !contact.is_sibling
                            && contact.ceremony_owner.is_some()
                            && contact.ceremony_owner != Some(our_device_pubkey)
                        {
                            // Mirror of the gap-streak rule: a non-owner's garbage streak is stale-era evidence about ITSELF, not the friendship — only the ceremony owner may re-key (§4.2), everyone else waits for the owner's chain-sync.
                            // A wait alone never ended (2026-11-12, Brittany's 22:10 lane: the desktop waited on a chain-sync that could not fix a lane both fleets held at one era): the owner is told, and acts as it would on its own garbage.
                            crate::logf!("CHAIN FORK: garbage streak but this device does not own the ceremony — stale era suspected, asking the owner to act and awaiting sibling chain-sync");
                            contact.chain_fail_streak = 0;
                            fork_ask_owner = Some(chains.friendship_id);
                        } else if contact.chain_fail_streak >= 3 && !contact.is_sibling {
                            crate::logf!("CHAIN FORK SUSPECTED: {} — {} consecutive garbage decrypts past chain-link verify — initiating friend re-key", crate::fp(&contact.handle_proof), contact.chain_fail_streak);
                            if chains.bond {
                                fork_friend_rekey = contact_idx;
                            } else {
                                fork_conversation = Some(chains.friendship_id);
                            }
                        }
                    }
                    break 'commit;
                }
            };
            // A clean decrypt+parse clears the fork detector, and records this lane as the signer's current one (see `latest_lane_by_signer`).
            if let Some(contact) = contact_idx.and_then(|ci| self.core.contacts.get_mut(ci)) {
                contact.chain_fail_streak = 0;
            }
            self.core.latest_lane_by_signer
                .insert((chains.friendship_id.0, sender_pubkey.key), lane);
            // An EMPTY body is legal now (a reaction retract) — the package parse itself is the validity gate.
            let message_text = pkg.body;
            // The frame's typed kind and attachment identity (flag day 2026-09-24) — and the ONE identity both sides salt and advance with: the text for a text row, the canonical fields for a typed row (`ident_typed`, the sender computed the same).
            let wire_control = pkg.control.clone();
            let wire_file = pkg.file.clone();
            let message_ident = crate::types::row_control::ident_typed(&message_text, wire_control.as_ref(), wire_file.as_ref());
            let incorporated_hp = pkg.incorporated_hp;
            let woven_times = pkg.woven_times;
            let wire_reference: Option<(crate::types::RefKind, i64)> = pkg
                .reference
                .and_then(|(k, t)| crate::types::RefKind::from_wire(k).map(|k| (k, t)));
            let bridge_wire = pkg.bridge;
            let mut pkg_era_kem = pkg.era_kem;
            let pkg_group = pkg.molecule;
            // GROUP attribution must AGREE with the transport verdict (docs/molecules.md §3): the signer proved standing membership as from_handle_hash; a package claiming another party is spoofed attribution, refused before any row exists.
            if chains.molecule {
                match pkg_group.as_ref() {
                    Some(g) if g.from == from_handle_hash => {}
                    Some(g) => {
                        crate::logf!("MOLECULE: attribution mismatch — signer resolves {} but the package claims {}; dropped", crate::fp(&from_handle_hash), crate::fp(&g.from));
                        break 'commit;
                    }
                    None => {
                        crate::log("MOLECULE: frame without attribution — dropped");
                        break 'commit;
                    }
                }
            }

            // Hidden chain-weave probe: a reserved-marker message that proves the ratchet works but must show NO chat bubble. Everything else on the receive path (chain advance, set_last_plaintext, mark_received, ACK send) still runs so the sender's chain advances and dedup works — only the UI is suppressed.
            let is_chain_probe = matches!(wire_control, Some(crate::types::RowControl::Probe));
            // An EDIT or REACTION row lands as an ordinary message (row, ACK, sync) but must not ALERT — the target bubble repaints; a chime/unread/scroll-jump for it would read as a new message that isn't there. (Whether a reaction should ding is a one-gate flip if the field wants it.)
            let is_edit_row = matches!(
                wire_reference,
                Some((
                    crate::types::RefKind::Edit | crate::types::RefKind::React,
                    _
                ))
            );

            crate::logf!(
                "CHAT: Decrypted message from {} ({}, {} chars, incorporated_hp={}...)",
                crate::fp(&from_handle_hash),
                if is_chain_probe {
                    "chain-weave probe"
                } else {
                    "text"
                },
                message_text.chars().count(),
                hex::encode(&incorporated_hp[..8])
            );

            // Compute plaintext hash for ACK
            let plaintext_hash = *blake3::hash(&plaintext).as_bytes();

            // Derive this message's hash pointer (for bidirectional tracking)
            use crate::types::friendship::derive_msg_hp;
            let msg_hp = derive_msg_hp(&prev_msg_hp, &plaintext_hash, timestamp);

            // The braid: resolve each woven eagle_time to its message content. The peer wove messages IT received — i.e. messages WE authored — so we resolve against our OUTGOING rows (is_outgoing == true). Both sides hold identical `content` for any such message → identical strands → the chains advance in lockstep. Sort by eagle_time so framing matches the sender's (which also sorted). A single device can't emit two messages at the same 704ps tick, so eagle_time is unique within our stream; the adversarial same-tick collision is not handled here (would need a content_hash tiebreak carried on the wire) — left as a known guard gap.
            // HOLD ON A STRAND MISS, NEVER SKIP: a woven row we don't hold yet (a sibling composed it and its replication hasn't landed) must NOT be silently dropped — a short strand vector changes strand_count in derive_fresh_link, so our advance diverges from the sender's and the lane forks permanently (silent, surfaced only as later garbage). Resolve strands FIRST, before any chain mutation; if any is missing, make zero mutations, don't ACK, collapse backoff so sibling replication catches us up, and let the sender's retransmit replay this frame once the row lands.
            let mut strand_miss: Option<i64> = None;
            // The braid the sender wove this frame with: its lane's era decides (a retired era's straggler keeps its own).
            let braid = chains.braid_for_label(&lane);
            let woven_strands: Vec<Vec<u8>> = {
                let mut times = woven_times.clone();
                times.sort_unstable();
                let mut strands = Vec::with_capacity(times.len());
                for t in times {
                    if let Some(m) = self.core.conversations[conv_pos]
                        .messages
                        .iter()
                        .find(|m| m.is_outgoing && m.timestamp == t)
                    {
                        strands.push(crate::crypto::chain::strand_bytes(braid, t, m.ident_bytes()));
                    } else {
                        strand_miss = Some(t);
                        break;
                    }
                }
                strands
            };
            if let Some(t) = strand_miss {
                crate::logf!("LANE: braid strand miss from {} — no outgoing row at eagle_time {} yet; holding this frame (no advance, no ACK)", crate::fp(&from_handle_hash), t);
                if let Some(c) = contact_idx.map(|ci| &mut self.core.contacts[ci]) {
                    c.ping_backoff = 0;
                    c.last_pinged = None;
                }
                // A strand miss IS row-lack evidence, and the SENDER provably holds the missing row (they just wove it — it's one of OUR OWN messages, held by them as an incoming row). Sibling replication heals a fleet that has the row somewhere, but a device that LOST its history — maybe with no siblings at all — can only get it back from the FRIEND. Arm the full history walk right here: the pages carry our outgoing rows home (original stamps, delivered flags), the retransmitted frame then resolves its strands on replay, and the hold releases. Waiting on sibling replication alone left one device re-decrypting the same frame every ~15s for six-plus hours (2026-08-11), its walk never arming because every digest-record path had its own silent gate.
                let conv = &mut self.core.conversations[conv_pos];
                if conv.history_recovery.as_ref().map_or(true, |r| r.complete) {
                    crate::logf!("LANE: strand miss arms the history walk — the friend holds our missing row(s)");
                    conv.history_recovery = Some(crate::types::HistoryRecovery {
                        oldest_recovered_osc: i64::MAX,
                        complete: false,
                        in_flight: None,
                        next_request_osc: 0,
                        urgent: true,
                        was_complete_before: false,
                        decrypt_fail_streak: 0,
                    expire_streak: 0,
                    pending_alert: Vec::new(),
                        parked_key_fp: None,
                    });
                }
                break 'commit;
            }
            // The receive half of the sender's CHAIN WEAVE line: the same frame's woven rows as this side resolved them, fingerprints only.
            crate::logf!("CHAIN WEAVE (recv): {} lane {}... eagle_time {} wove {}", hex::encode(&chains.friendship_id.as_bytes()[..4]), hex::encode(&lane[..4]), timestamp, super::messaging::weave_fingerprints(&woven_times, &woven_strands));
            let strand_refs: Vec<&[u8]> = woven_strands.iter().map(|s| s.as_slice()).collect();

            // Update the lane's last_plaintext for the next message's salt — the x-text ONLY (must match what the sender stored: salt source is text, never the full payload/pad).
            // Keyed by LANE LABEL: the pre-lane call here passed the party id, which no lane label ever equals, so the write no-opped and the salt stayed empty while the sender's moved — every second message on a lane garbage-decrypted (field, 2026-08-07).
            chains.set_last_plaintext(&lane, message_ident.clone());

            // Update bidirectional entropy state (derive weave hash from full message context)
            chains.update_received_for_mixing(timestamp, msg_hp, &plaintext);

            // WAVE BASKET CAPTURE (docs/waves.md): the lane key THIS frame decrypted under, taken pre-advance — for a wave-offer row it is the doomed egg of the wave-key basket (the advance below destroys it, which is exactly why it's forward-secret). A cheap copy on every frame; only the wave-signal arm reads it.
            let rx_lane_key_pre_advance = chains.current_key(&lane).copied();

            // Advance their chain with the braid strands. our_plaintext = the decrypted x-text ONLY (must match the sender's process_ack, which advances with the stored salt-text — never the full payload/pad).
            let message_text_bytes = message_ident.clone();
            let eagle_time_for_advance = vsf::EagleTime::from_oscillations(timestamp);
            chains.advance(
                &lane,
                &eagle_time_for_advance,
                &message_text_bytes,
                &strand_refs,
            );

            // Mark as received for deduplication (protects against UDP duplicates). NOT for a duplicate-stamp re-encrypt: the tip already covers its eagle_time, and writing the older stamp would REGRESS the contiguous tip — falsely advertising the rows above it as un-received (pong sync records), inviting pointless re-serves.
            if !is_dup_frame {
                chains.mark_received(&lane, timestamp);
                // A current-era frame from the peer spends one row of the retired era's straggler window; the window's end is the retire edge (never a timer).
                if chains.lane_is_writable(&lane) && chains.note_current_era_frame() {
                    let r = chains.retired_era().map_or(0, |r| r.era_index);
                    if chains.drop_retired_era() {
                        crate::logf!("ERA: retired era #{} dropped — {} current-era frames seen, keys zeroized, lanes removed", r, crate::types::friendship::RETIRED_ERA_GRACE_ROWS);
                    }
                }
                // CADENCE EDGE (decision 5): every LIGHT_RATCHET_CADENCE_ROWS peer rows on one era, the owner proposes a light ratchet. A multiple (not ==) so a held edge (not owner, peer not capable) fires again a window later instead of never.
                if chains.lane_is_writable(&lane) && chains.rows_since_ratchet > 0 && chains.rows_since_ratchet % crate::crypto::era::LIGHT_RATCHET_CADENCE_ROWS == 0 && chains.pending_era().is_none() {
                    cadence_ci = Some((contact_idx, chains.friendship_id, chains.bond, chains.molecule));
                }
            }

            // Update hash chain state for next message verification
            chains.update_received_hash(&lane, msg_hp);
            crate::logf!(
                "CHAT: Updated hash chain for {} - msg_hp={}...",
                crate::fp(&from_handle_hash),
                hex::encode(&msg_hp[..8])
            );

            // Layer 1 gap-buffer drain: this message's msg_hp is now our last_received_hash, so any buffered message that was waiting on THIS as its predecessor is now contiguous. Replay them (front of the queue) so they're processed in order immediately — and each can cascade to fill the next gap when IT advances.
            let ready = chains.take_buffered_for(&msg_hp);
            if !ready.is_empty() {
                crate::logf!(
                    "CHAT: gap filled — replaying {} buffered message(s) after msg_hp={}...",
                    ready.len(),
                    hex::encode(&msg_hp[..8])
                );
                // A fill proves the pipeline is healthy — the no-fill counter starts over.
                if let Some(ci) = contact_idx {
                    self.core.contacts[ci].gap_streak = (0, 0);
                }
                for buf in ready {
                    replays.push(crate::network::status::StatusUpdate::ChatMessage {
                        conversation_token,
                        lane: buf.sender_handle_hash,
                        prev_msg_hp: buf.prev_msg_hp,
                        ciphertext: buf.ciphertext,
                        timestamp: buf.eagle_time,
                        sender_addr: buf.sender_addr,
                        // A buffered frame was already routed to its lane; the label resolves it, no tag needed.
                        era: None,
                        // (buf.sender_addr is SocketAddr; matches the variant field)
                        sender_pubkey: crate::types::DevicePubkey::from_bytes(buf.sender_pubkey),
                        raw: Vec::new(),
                        relayed_by: None,
                    });
                }
            }

            // CRASH SAFETY, kept — relocated: disk is still the commit point and the ACK is still gated on it, but the write rides the chains writer and the ACK FIRES FROM IT after the write lands (durable-then-signal; the sync encrypt+IO here billed the render thread per received frame). The snapshot is taken NOW — at the advance — so nothing a later arm does to this chain rides along uncommitted. A failed write withholds the ACK: the sender retransmits and we re-process, the exact old skip-ACK semantics.
            let chains_commit_snapshot = chains.clone();
            // Flag to update sync records after borrow ends
            need_sync = true;

            // A duplicate-stamp re-encrypt ends HERE: the chain state followed the sender (the snapshot above carries the adopted head, and the gap drain just released any successors that were wedged on it), and the re-ACK carries THIS copy's plaintext hash so it matches the sender's fresh pending. No row insert, no bubble, no bridge execution — we hold the content already.
            // ... but only a row we HOLD is "already held". A stamp at or below the lane's high-water mark also describes a row that waited for an era cutover and went out behind newer-stamped control rows (the group's wrap and records): it links the head all the same, and was dropped here although it was never stored, so the receiver never showed it while the sender saw it delivered (local --group-wave, alice's first row to bob). With no incoming row at that stamp the frame is a new row: it goes on to the normal path below, and the high-water mark still does not move backwards (mark_received above is skipped for it).
            let row_held = self.core.conversations[conv_pos].messages.iter().any(|m| m.timestamp == timestamp && !m.is_outgoing);
            if is_dup_frame && row_held {
                let recipient_pubkey = ack_recipient;
                let relay_to = ack_relay.clone();
                ack_enqueue = Some((
                    chains_commit_snapshot.clone(),
                    AckRequest {
                        peer_addr: sender_addr,
                        recipient_pubkey,
                        conversation_token,
                        acked_eagle_time: timestamp,
                        plaintext_hash,
                        relay_to,
                    },
                ));
                crate::logf!(
                    "CHAT: duplicate stamp at eagle_time {} linked the head — followed the re-encrypt (head now {}...), re-ACKing; content already held",
                    timestamp,
                    hex::encode(&msg_hp[..8])
                );
                break 'commit;
            }

            // Add message to contact's message list and persist — UNLESS this is the hidden chain-weave probe, which advances/ACKs the chain but must never surface a bubble or chime. For the probe we flip `their_probe_seen` (their TX / our RX proven), PERSIST a hidden row, and try to seal the chain.
            // WAVE SIGNALING (docs/waves.md): an offer/answer/hangup rides the lane as a hidden control row — persist it (re-ACK durable, the probe pattern), push it to our siblings (ring/stop fan-out), and hand it to the state machine WITH the pre-advance lane key (the basket's doomed egg, meaningful for offers).
            // ERA RATCHET ROW (crypto/era.rs, plan §3): Init / Resp / Nudge — persist a HIDDEN row with its ack_hash (re-ACK durability, the probe pattern), NEVER push it to siblings (the era itself replicates by chain-sync), and hand it to on_era_signal after the borrow ends with the package's typed KEM material.
            if let Some(crate::types::RowControl::Era(sig)) = wire_control.clone() {
                let era_row = ChatMessage::control(crate::types::RowControl::Era(sig.clone()), false, timestamp)
                    .with_ack_hash(plaintext_hash);
                self.core.conversations[conv_pos].insert_message_sorted(era_row);
                persist_ci = contact_idx;
                // Era rows belong to the BOND (docs/conversations.md §7): one arriving on a conversation is an older build's light ratchet — kept as a hidden row for its ACK, never applied (conversation eras are minted and delivered over the bond; the era-mismatch heal converges the two sides).
                if let Some(ci) = contact_idx.filter(|&ci| chains.bond || self.core.contacts.get(ci).is_some_and(|c| c.is_sibling)) {
                    era_signal_evt = Some((ci, sig, pkg_era_kem.take(), timestamp));
                } else {
                    crate::logf!("ERA: an era row on conversation {} (an older build's ratchet) — kept for its ACK, not applied; conversation eras ride the bond", hex::encode(&chains.friendship_id.as_bytes()[..4]));
                }
            } else if let Some(crate::types::RowControl::Molecule(sig)) = wire_control.clone() {
                // Group control row (docs/molecules.md §4): an INVITE rides a friendship conversation, RECORDS ride the group's own — both land as hidden rows (ACK durability, the probe pattern) and dispatch after the borrow.
                let row = ChatMessage::control(crate::types::RowControl::Molecule(sig), false, timestamp)
                    .with_ack_hash(plaintext_hash);
                self.core.conversations[conv_pos].insert_message_sorted(row);
                persist_ci = contact_idx;
                // The whole typed group wire goes to the handler (the invite's secrets live ONLY there — the row inserted above is the bare kind marker).
                molecule_signal_evt = Some((contact_idx, conv_pos, sig, pkg_group.clone(), pkg_era_kem.take(), timestamp));
            } else if let Some(crate::types::RowControl::Wave(sig)) = wire_control.clone() {
                let sig_row = ChatMessage::control(crate::types::RowControl::Wave(sig), false, timestamp)
                    .with_ack_hash(plaintext_hash);
                self.core.conversations[conv_pos].insert_message_sorted(sig_row.clone());
                persist_ci = contact_idx;
                sibling_push = Some((contact_idx, sig_row));
                if self.core.conversations[conv_pos].is_molecule() {
                    let gid = crate::types::molecule::MoleculeId(*self.core.conversations[conv_pos].id().as_bytes());
                    group_wave_evt = Some((gid, from_handle_hash, contact_idx, sender_pubkey.key, sig, rx_lane_key_pre_advance, timestamp));
                } else {
                    recv_seal_idx = contact_idx;
                    if let Some(ci) = contact_idx {
                        wave_signal_evt = Some((ci, sig, rx_lane_key_pre_advance, timestamp));
                    }
                }
            } else
            // Hidden DELETE marker: the friend tombstoned a message — apply it here, persist a HIDDEN marker row for re-ACK durability (the probe pattern), and gossip the tombstoned row to our siblings. No bubble, no chime, no notify.
            // AUTHORSHIP PROPAGATES, EXPERIENCE DOESN'T (Nick 2026-09-14): a friend's marker may tombstone ONLY rows THEY authored (incoming here) and never a wave — their delete can't reach into our words or our archive of a shared wave.
            if let Some(crate::types::RowControl::Delete { target: target_ts }) = wire_control.clone() {
                {
                    let conv = &mut self.core.conversations[conv_pos];
                    let mut tombstoned: Option<ChatMessage> = None;
                    // The one control row a friend may delete is their group OFFER: their undo of an invite we declined (or that they withdrew) — the card goes, and the parked offer with it, below.
                    if let Some(m) = conv.messages.iter_mut().find(|m| {
                        m.timestamp == target_ts
                            && !m.is_outgoing
                            && m.wave.is_none()
                            && (!m.is_control() || super::is_bond_offer_row(m))
                            // In a conversation of more than two, the marker reaches only rows its own sender wrote — one member can never tombstone another's words (a pair's incoming rows are all the friend's already).
                            && m.author.is_none_or(|a| a == from_handle_hash)
                    }) {
                        if !m.deleted {
                            m.deleted = true;
                            if super::is_bond_offer_row(m) {
                                if let Some(ci) = contact_idx {
                                    offer_undone = Some((ci, target_ts));
                                }
                            }
                            tombstoned = Some(m.clone());
                        }
                    }
                    // The marker row itself (hidden, ack_hash-bearing) — a lost ACK re-ACKs from it.
                    let marker_row = ChatMessage::control(crate::types::RowControl::Delete { target: target_ts }, false, timestamp)
                        .with_ack_hash(plaintext_hash);
                    conv.insert_message_sorted(marker_row);
                    persist_ci = contact_idx;
                    if let Some(row) = tombstoned {
                        if let Some(names) = row.file.as_ref().map(|f| f.stored_names()) {
                            // Off-thread like the local delete (2026-09-12): a chunked blob's shred is many vault commits the UI thread doesn't owe; every name a copy can rest under goes (`AttachRef::stored_names`).
                            queue_job(&self.core.attach_job_tx, move || names.iter().for_each(crate::storage::blob_delete));
                        }
                        crate::logf!(
                            "CHAT: friend deleted a message (ts {}) — tombstone applied + gossiped",
                            target_ts
                        );
                        sibling_push = Some((contact_idx, row));
                    } else {
                        crate::logf!("CHAT: friend delete marker for ts {} — no matching live row (already tombstoned or never held)", target_ts);
                    }
                    self.core.mark_dirty();
                }
                recv_seal_idx = contact_idx;
            } else if wire_control.is_none() && crate::types::row_control::is_legacy_prefixed(&message_text) {
                // A PRE-FLAG-DAY PEER (2026-09-24): its control and attachment rows still hide their kind in the text. The chain advanced and the frame ACKs like any other (the braid ingredient is the same bytes both sides), but nothing is shown, stored or rung — no backwards compatibility.
                crate::logf!("CHAT: pre-flag-day row from {} (kind hidden in its text) — ACKed, not shown; that device needs this build", crate::fp(&from_handle_hash));
            } else if is_chain_probe {
                if let Some(contact) = contact_idx.and_then(|ci| self.core.contacts.get_mut(ci)) {
                    contact.their_probe_seen = true;
                    // Attribute the probe to the ceremony whose chain just decrypted it, so a completion landing microseconds later can tell "the peer's probe for THIS ceremony" from "a stale seal for the chain we just replaced".
                    contact.their_probe_ceremony = contact.ceremony_id;
                }
                // Persist the probe as a HIDDEN rarangi row carrying its ack_hash: without a row the duplicate handler has nothing to re-ACK from, so a probe whose ACK was lost froze the sender's chain at the pre-probe position forever — the sibling weave fork of 2026-07-23. Every UI/history/preview path filters control rows, so the row never surfaces; it exists purely as the durable dedup + re-ACK record. No chime, no sibling push (probes stay device-pair-local).
                let probe_row = ChatMessage::control(crate::types::RowControl::Probe, false, timestamp).with_ack_hash(plaintext_hash);
                self.core.conversations[conv_pos].insert_message_sorted(probe_row);
                persist_ci = contact_idx;
                crate::log("CHAIN-PROBE: received peer's chain-weave probe — RX chain proven");
                recv_seal_idx = contact_idx;
            } else if contact_idx.is_some() || chains.molecule {
                // Snapshot the facts the gates below need, so the &mut contact borrow ends here (the claim check walks self.core.contacts).
                let (contact_is_sibling, sender_name) = match contact_idx.and_then(|ci| self.core.contacts.get_mut(ci)) {
                    Some(contact) => {
                        // Any real received message means the chain is demonstrably working end-to-end in at least the RX direction — belt-and-suspenders toward woven.
                        contact.their_probe_seen = true;
                        contact.their_probe_ceremony = contact.ceremony_id;
                        // A real message that DECRYPTED and advanced the chain is DEFINITIVE proof the ratchet works — stronger than the hidden probe ever was. Seal here unconditionally on a Complete contact, WITHOUT waiting for chain_advanced_by_ack. That flag is runtime-only and resets on reload, so a chain that completed but never sealed before a restart (probe lost, or the seal raced) reloaded chain_woven=false with no way back: the compose box stayed hidden, so no outgoing message could ever set chain_advanced_by_ack, so it could never seal — a functional chain locked out of composing forever (observed after a peer's re-attest, 2026-07-25). Receiving a decryptable message breaks that deadlock.
                        if !contact.chain_woven && contact.clutch_state == crate::types::ClutchState::Complete {
                            contact.chain_advanced_by_ack = true;
                        }
                        (contact.is_sibling, contact.display_name())
                    }
                    // A group member we never friended: the name their member record grants (the same one the author line shows).
                    None => {
                        let gid = crate::types::molecule::MoleculeId(*chains.friendship_id.as_bytes());
                        let granted = self.core.molecule_rosters.iter().find(|(g, _)| *g == gid).and_then(|(_, r)| r.members.get(&from_handle_hash)).map(|m| m.name.clone()).unwrap_or_default();
                        (false, granted)
                    }
                };
                // BRIDGE host capture, TYPED (2026-08-23): a row runs as a command iff it carries RefKind::BridgeCmd — the mark rides the wire's reference field, never the content (the old any-plain-sibling-row-executes gate with its stripped `$ ` prefix was content-as-trigger, the exact class the typed-reference rework exists to kill). A bare untyped sibling row still runs for ONE transition era, loudly, so a not-yet-updated client keeps its bridge until the fleet converges. Promotion to an actual run stays gated on is_new_row below — a re-served/duplicate/history-backfilled command must never re-execute (Nick 2026-08-22).
                // A BridgeReset row (the peer opened the bridge) drops our shell for them; a BridgeCtl row is the operator's Stop press (signal number in the typed bsig field) — both hidden control rows, never commands.
                #[cfg(all(unix, not(target_os = "android")))]
                let bridge_reset = contact_is_sibling
                    && matches!(wire_reference, Some((crate::types::RefKind::BridgeReset, _)));
                #[cfg(all(unix, not(target_os = "android")))]
                let bridge_sig: Option<(u64, i64)> = if let (true, Some((crate::types::RefKind::BridgeCtl, t))) =
                    (contact_is_sibling, wire_reference)
                {
                    // Carry the ctl's TARGET too: an interrupt that finds nothing in flight must still ANSWER (the operator pressed Stop and deserves a verdict either way — field 2026-08-26, "not sure it stopped and no way to tell").
                    Some((bridge_wire.as_ref().and_then(|b| b.sig).unwrap_or(2), t))
                } else {
                    None
                };
                #[cfg(all(unix, not(target_os = "android")))]
                let bridge_cmd_candidate: Option<String> = if contact_is_sibling && !is_chain_probe
                {
                    match wire_reference {
                        Some((crate::types::RefKind::BridgeCmd, _)) => {
                            (!message_text.trim().is_empty()).then(|| message_text.clone())
                        }
                        // An UNTYPED row never runs, whatever its text says. The transition arm that ran any plain sibling row (stripping a `$ ` prefix when present) is gone (2026-09-25, AGENT.md "Text Carries Only Human Words"): execution keyed on text is a lever an attacker pulls with a crafted message, and only `RefKind::BridgeCmd` — a typed field the sender's build sets deliberately — names a command.
                        None => None,
                        // Reply/edit/react rows in a sibling conversation are annotations, not commands — the old gate ran them, which was its own quiet bug.
                        Some(_) => None,
                    }
                } else {
                    None
                };
                // Use actual eagle_time and sorted insert for correct chronological order
                let mut msg = ChatMessage::new_with_timestamp(
                    message_text,
                    false,     // is_outgoing = false (received)
                    timestamp, // Use message's actual eagle_time, not current time
                )
                // Persist the ACK hash so a later duplicate (our ACK was lost) can be re-ACKed from storage — keeps the sender's chain from stalling.
                .with_ack_hash(plaintext_hash);
                // The attachment's typed identity lands on the row (the body is empty on an attachment row).
                msg.file = wire_file.clone();
                // The wire's typed reference lands ON THE ROW — without this the sender saw its own reply hint (the send path stamps its row) while the receiver's copy arrived bare (field, 2026-08-09: "responses don't show the hinted message on the receive side").
                msg.reference = wire_reference;
                // GROUP attribution lands on the row (docs/molecules.md §5) — the verified sender party id (the agreement check above already refused a mismatch). Pairwise rows stay authorless.
                if chains.molecule {
                    msg.author = pkg_group.as_ref().map(|g| g.from);
                }
                // The wire's typed marks land too — validated against the body (the receiver renders ONLY explicit marks, never a regex of its own).
                msg.marks = crate::types::valid_marks(&msg.content, &pkg
                    .marks
                    .iter()
                    .map(|(k, st, ln, d)| crate::types::MessageMark { kind: *k, start: *st, len: *ln, dest: d.clone() })
                    .collect::<Vec<_>>());
                // The wire's typed attachment fields land only on an attachment row (the typed file identity; a stray field on a text row is ignored). The kind is the peer's claim until our own install re-sniffs the bytes (drain_attach_installed reconciles).
                if let Some(a) = pkg.attach.as_ref() {
                    if msg.file.is_some() {
                        msg.attach = Some(crate::types::AttachMeta {
                            kind: crate::types::AttachKind::from_wire(a.kind).unwrap_or(crate::types::AttachKind::Unknown),
                            dims: (a.w > 0 && a.h > 0).then_some((a.w, a.h)),
                            preview_hash: a.preview_hash,
                        });
                        if a.preview.len() <= crate::types::MICRO_PREVIEW_MAX_BYTES {
                            msg.preview = a.preview.clone();
                        }
                    }
                }

                // Unread gate: is the user plausibly looking at THIS conversation right now? "Looking" = this contact's conversation (or its contact-scoped panel) is the active view AND, on desktop, the window is visible + focused. Event-shown, interaction-cleared doctrine: the counter only ever moves on a message landing or the user opening the conversation — no timers anywhere. Computed BEFORE the insert so the fleet alert-duty flag can ride the row into the sibling push.
                let conversation_open = matches!(
                    self.state,
                    AppState::Conversation | AppState::ConversationPanel(_)
                ) && self.core.active_conversation
                    == Some(self.core.conversations[conv_pos].id());
                // A MUTED group (docs/molecules.md D12, this device only) never dings and never bumps the unread ring.
                let molecule_muted = persist_molecule_conv.map_or(false, |id| self.core.molecule_muted(&crate::types::molecule::MoleculeId(*id.as_bytes())));
                // RECENCY GUARD (2026-08-18, Nick-approved): silent discharge additionally requires the human to have TOUCHED this device recently. The walk-away gap — leaving a screen parked on a conversation — produces no input edge anywhere in the fleet, so a parked-but-attended window would otherwise silently swallow every arriving message (monotone notified=true rides the sibling push; unrecoverable). NOT a scheduled timer: an Instant comparison evaluated only at this message-arrival edge — the arriving message is the clock.
                // The clock is `last_poke`, not `last_interaction` (Nick 2026-10-10): the mouse crossing a still-focused window renewed the old clock, so the desktop counted itself as looking for two minutes after every hover and the phone stayed silent. Only a press, a key press or a text commit counts.
                let fresh = self
                    .last_poke
                    .map_or(false, |t| t.elapsed() <= ATTENTION_RECENCY);
                // "Looking" = this conversation is the active view, the platform says a human plausibly sees it (desktop: window visible+focused; Android: Activity foregrounded — either alone is not looking), we hold FLEET ATTENTION, and the touch is recent. Attention: the human's newest input is the only trustworthy evidence of which device they're at — a focused-but-abandoned screen must not discharge alert duty while they're demonstrably elsewhere.
                let looking = conversation_open
                    && crate::platform::attended_here()
                    && self.core.attention_is_ours()
                    && fresh;
                // FLEET layer (notification design 2026-07-23): a LIVE sibling claim on this conversation means THAT device is watching — it discharges the duty; we stay silent. The claim must be another device's (ours is implied by `looking`), its holder must still be present (the offline verdict voids ghosts), AND the holder must also hold fleet attention — a claim whose device the human walked away from suppresses nobody.
                let claimed_elsewhere = self.core.fleet_focus_claim.map_or(false, |(tok, dev, _)| {
                    tok == conversation_token
                        && self
                            .core
                            .device_keypair
                            .as_ref()
                            .map_or(false, |kp| *kp.public.as_bytes() != dev)
                        && self.core.fleet_attention.map_or(true, |(ad, _)| ad == dev)
                        && self.core.contacts.iter().any(|c| {
                            c.is_sibling && !c.locked_out && c.knows_device(&dev) && c.is_online
                        })
                });
                // BACKFILL, NOT NEWS (Emma's new phone, 2026-10-21: eight chirps for photons 81 days old): a friend re-serves rows we lack at their ORIGINAL stamps over the live path, so a device missing history rang once per old row, oldest first.
                // The author's own lane is in order (a held frame blocks everything behind it), so a row older than one we already hold from the same author is recovery, never a first sighting — the newer row already carried the alert duty.
                // A genuinely late photon (a strand miss holding it for hours) still rings: nothing newer on its lane can land ahead of it.
                // The one miss: a late row from one friend device while a newer one from another of their devices already landed — that conversation already rang for the newer row.
                let behind_held = !contact_is_sibling
                    && self.core.conversations[conv_pos]
                        .messages
                        .iter()
                        .any(|m| !m.is_outgoing && m.author == msg.author && m.timestamp > msg.timestamp);
                // Exactly-once duty: `looking` = we are the clearer (discharge silently); a fresh live ding also discharges. Either way the flag is set BEFORE the insert + sibling push, so every forwarded copy arrives pre-discharged and no other device re-dings.
                let will_ding = !contact_is_sibling
                    && !looking
                    && !claimed_elsewhere
                    && !is_edit_row
                    && !molecule_muted
                    && !behind_held;
                if behind_held {
                    crate::log("NOTIFY: backfilled row behind a held one from the same author — silent");
                }
                if looking || will_ding || behind_held {
                    msg.notified = true;
                }
                // NO AUTO-SELECT (Nick 2026-10-01, superseding the 2026-09-12 quick-reply self-select): a fresh message never steals a selection the user made by tapping — they are mid-reply or mid-playback on that row. With nothing selected, the newest row's strip is already up unasked (the sel_key / strip_target fallback), and a dismissed strip is keyed to the row that was dismissed, so the new row shows its own.
                // STALE-HOLDER BALL DROP: our claim stands on this conversation but we are NOT its live clearer anymore (walked away past the recency window, attention stolen, or a missed blur edge). The arriving message is the edge that discovers it — retract NOW, so every sibling whose independently-received copy sat suppressed under our claim gets the retraction and its drop-sweep chirps. Without this, one lost frame (or the walk itself) leaves our claim muting the fleet with no bound.
                if !looking && !is_edit_row {
                    if let (Some(kp), Some((t, d, cur))) =
                        (self.core.device_keypair.clone(), self.core.fleet_focus_claim)
                    {
                        if t == conversation_token && d == *kp.public.as_bytes() {
                            crate::log(
                                "FOCUS: stale holder — dropping the ball at the message edge",
                            );
                            self.core.fleet_focus_claim = None;
                            // Built directly for THIS token (not via broadcast_focus_claim, which derives from the OPEN view and would no-op on a lingering claim). Lamport-bumped so the retraction outranks the claim at every sibling regardless of clock skew.
                            let osc = vsf::eagle_time_oscillations().max(cur + 1);
                            if let Ok(frame) = crate::network::fgtw::protocol::build_focus_vsf(
                                &conversation_token,
                                osc,
                                false,
                                kp.public.as_bytes(),
                                kp.secret.as_bytes(),
                            ) {
                                self.core.dispatch_frame_to_siblings(frame);
                            }
                        }
                    }
                }
                let conv = &mut self.core.conversations[conv_pos];
                // NEW row vs a re-delivery of one we already hold — same (timestamp, content) identity the insert's dedup uses. A re-served/dual-path duplicate must never bump unread or ding: a sender stuck in a re-serve loop rang the receiver every cycle forever (field 2026-08-21, "constant dings"), and every ring inflated the unread count for a message the human already had.
                let is_new_row = !conv
                    .messages
                    .iter()
                    .any(|m| m.timestamp == msg.timestamp && m.content == msg.content);
                // BRIDGE client half (2026-08-23): streamed output REPLACES its row in place — one bubble per command, newest snapshot wins by seq — and every frame's typed locus feeds the strip above the compose box. A stale/duplicate partial is swallowed (never a second bubble); the final stamps the exit code, which ends the in-flight state and resets the Stop escalation.
                let mut bridge_replaced = false;
                if contact_is_sibling {
                    if let Some((crate::types::RefKind::BridgeOut, t)) = wire_reference {
                        if let Some(bw) = bridge_wire.as_ref() {
                            if bw.host.is_some() || bw.cwd.is_some() {
                                if let Some(dev) =
                                    contact_idx.and_then(|ci| self.core.contacts.get(ci)).and_then(|c| c.device_key())
                                {
                                    self.core.bridge_locus = Some((
                                        dev,
                                        bw.host.clone().unwrap_or_default(),
                                        bw.cwd.clone().unwrap_or_default(),
                                    ));
                                }
                            }
                        }
                        // ONE bubble per command, keyed by the TYPED reference alone — never by the wire extras. The host's lane-rotation re-serve rebuilds frames without the BridgeWire (chain_transmit(.., None)), and the old seq-required gate let exactly those rebuilds fall thru to insert_message_sorted: the duplicate full-output bubble of field 2026-08-26 (git pull arrived twice). Any inbound row targeting t now lands on t's row or is swallowed; a missing seq is treated as a final-ish snapshot that may fill an unfinished row but never regress a finished one.
                        let seq = bridge_wire.as_ref().and_then(|b| b.seq);
                        let exit = bridge_wire.as_ref().and_then(|b| b.exit);
                        let is_delta = bridge_wire.as_ref().map_or(false, |b| b.delta);
                        if let Some(row) = conv.messages.iter_mut().find(|m| {
                            !m.is_outgoing
                                && m.reference == Some((crate::types::RefKind::BridgeOut, t))
                        }) {
                            let newer = match seq {
                                Some(s) => s > row.bridge_seq,
                                None => row.bridge_exit.is_none(),
                            };
                            if newer {
                                if is_delta {
                                    // DELTA frame (Nick 2026-09-03): the frame carries only what's NEW — append, never replace. The chain's hash links already delivered these in order; the seq guard above swallows re-serves/duplicates so a frame can never append twice.
                                    row.content.push_str(&msg.content);
                                    // Display bound: a monster transcript falls off the FRONT like a real terminal's scrollback (char-boundary-safe — the ⛅️✨🌎 lesson).
                                    const BRIDGE_ROW_MAX: usize = 65536;
                                    if row.content.len() > BRIDGE_ROW_MAX {
                                        let mut cut = row.content.len() - BRIDGE_ROW_MAX;
                                        while cut < row.content.len() && !row.content.is_char_boundary(cut) {
                                            cut += 1;
                                        }
                                        row.content.drain(..cut);
                                    }
                                } else {
                                    // Legacy whole-snapshot frame (pre-v82 host): replace, exactly as before.
                                    row.content = msg.content.clone();
                                }
                                if let Some(s) = seq {
                                    row.bridge_seq = s;
                                }
                            }
                            // The exit lands whether or not the frame counted as newer (field 2026-09-20: a final judged "not newer" left the prompt held until Stop). An exit can never regress a finished row, and an unfinished row with an exit in hand has no reason to keep the operator waiting.
                            if row.bridge_exit.is_none() {
                                row.bridge_exit = exit;
                            }
                            bridge_replaced = true;
                        } else {
                            msg.bridge_seq = seq.unwrap_or(0);
                            msg.bridge_exit = exit;
                        }
                        if exit.is_some() && self.core.bridge_int.map_or(false, |(t0, _)| t0 == t) {
                            self.core.bridge_int = None;
                        }
                    }
                }
                if !bridge_replaced {
                    conv.insert_message_sorted(msg.clone());
                }
                if !is_edit_row && is_new_row && !bridge_replaced {
                    conv.scroll_offset = 0.0; // Scroll to show new message (an edit repaints in place; a bridge snapshot grows in place — never yank the reader)
                }
                if bridge_replaced {
                    // A bridge frame mutates an EXISTING row's content in place, which the wrap cache can't see — its key is (conversation, row counts, width, font size), so the count-preserving append/replace left stale wrapped lines on screen until a resize changed the width bits (field 2026-09-03: "the stream of text only updates when you resize the window"). Drop the cache like every edit path does; the next frame re-wraps.
                    self.msg_wrap = None;
                }
                self.core.scene_dirty = true;
                super::RedrawAsk::here().note(&mut self.core.redraw_why, &mut self.core.frame_why);
                // Promote a captured bridge command to an actual run ONLY on first receipt — a re-serve/duplicate/history-backfill must never re-execute (Nick 2026-08-22). A reset likewise fires once; a Stop press signals inline (bridge_interrupt_host bypasses the executor queue by design).
                if is_new_row && contact_is_sibling {
                    if let (Some((crate::types::RefKind::BridgePigeon, _)), Some(p)) = (wire_reference, bridge_wire.as_ref().and_then(|b| b.pigeon.clone())) {
                        bridge_pigeon = contact_idx.map(|ci| (ci, p));
                    }
                }
                #[cfg(all(unix, not(target_os = "android")))]
                if is_new_row {
                    if bridge_reset {
                        bridge_run = contact_idx.map(|ci| (ci, String::new(), 0, None)); // sentinel: empty cmd = reset (handled at the drain site)
                    } else if let Some((sig, t)) = bridge_sig {
                        bridge_ctl = contact_idx.map(|ci| (ci, sig, t));
                    } else if let Some(cmd) = bridge_cmd_candidate {
                        bridge_run = contact_idx.map(|ci| (ci, cmd, msg.timestamp, bridge_wire.as_ref().and_then(|b| b.root.clone())));
                    }
                }
                // NON-HOST platforms (Android/Windows) REFUSE a typed command instead of swallowing it: from the client a silent host is indistinguishable from a hung one (field 2026-08-26). Only TYPED BridgeCmd refuses — a legacy bare row toward a phone is just a note.
                #[cfg(not(all(unix, not(target_os = "android"))))]
                if is_new_row
                    && contact_is_sibling
                    && matches!(wire_reference, Some((crate::types::RefKind::BridgeCmd, _)))
                {
                    bridge_refuse = contact_idx.map(|ci| (ci, msg.timestamp));
                }

                // Persist (async — see persist_hashes)
                persist_ci = contact_idx;

                // A friend's attachment row: its device pushes the blob right behind it, so that push is this device's answer and nobody else is asked meanwhile (no push window to wait out).
                if !contact_is_sibling && is_new_row {
                    if let Some(h) = msg.file.as_ref().map(|f| f.addr()) {
                        self.core.attach_expect_pushes.push((h, conv.id(), sender_pubkey.key));
                    }
                }
                // A sibling holding the live clearer claim is where the human reads it — the unread ring here would outlive that reading (nothing tells this device), so it is never raised.
                if !contact_is_sibling && !looking && !claimed_elsewhere && !is_edit_row && is_new_row && !molecule_muted && !behind_held {
                    // A real friend message landed while nobody was looking — bump the persistent unread counter (contacts-list inner ring + float-to-top; cleared at conversation-open). Written after the loop via the coalescing conv-state writer.
                    conv.unread_count += 1;
                    conv_state_pos = Some(conv_pos);
                }

                // System notification, POST-DECRYPT: real sender display name + message text BY DESIGN — hiding content on the lock screen is the OS's job, and the pre-decrypt RX worker no longer notifies at all (it over-dinged on probes and sibling fleet-sync frames it couldn't tell apart). RUST is the one suppression decision now: `will_ding` (not looking, no live sibling clearer, real friend row) gates the wave — the fleet-wide half of the 2026-07-23 design on top of the local `looking` gate. Desktop's notify keeps its own visual gate (no toast while attended) + both dedup on msg_hp.
                if will_ding && is_new_row {
                    // The notification chirp seeds from the RELATIONSHIP DIGEST — the same value the desktop in-app chirp and the contact's colours use — so one sender sounds the same on EVERY device. It seeded from the pinned device key before, which differs per device (each pins its own first-met device) and per platform: "messages from one sender sound different on each device".
                    // The notification body is what the bubble says — an attachment row's text is its typed identity rendered, never raw row bytes.
                    let notify_body = super::display_content(&msg);
                    #[cfg(target_os = "android")]
                    {
                        let chirp_seed =
                            relationship_digest(&from_handle_hash, &our_handle_hash);
                        crate::platform::jni_android::notify_new_message(
                            &msg_hp,
                            &chirp_seed,
                            &sender_name,
                            &notify_body,
                            Some(*conv.id().as_bytes()),
                        );
                    }
                    #[cfg(not(target_os = "android"))]
                    crate::platform::desktop_notify::notify_new_message(
                        &msg_hp,
                        &sender_name,
                        &notify_body,
                        Some(*conv.id().as_bytes()),
                    );
                }

                // Live fleet propagation: the friend only delivered this to the device in hand — our other devices hear it from us (pushed after the `chains` borrow ends, below).
                sibling_push = Some((contact_idx, msg));

                // Per-contact notification chime: the sender's relationship digest → deterministic modal bell (chirp crate) — the SAME digest that colours their handle and messages, so ears and eyes agree. The handle TEXT never touches the session store by design; the pre-PoW hashes are the canonical identity material. Synthesis (~a second of f64 modal math) + playback run on a detached thread so the receive loop never blocks; desktop-only (Android gets platform notifications).
                // Only ding for a real human message from a friend: a chain-weave probe (hidden ceremony frame) and a sibling/fleet-sync frame (our own devices propagating a conversation) both arrive as ChatMessages, and neither is something a person sent us — so neither should ring. And only when NOT looking at this conversation (`!looking`): watching the message land IS the alert; the chirp is for everyone else's messages (the user ask: "ding when I get a message from anyone and I'm not in a conversation with them"). The old unconditional chirp over-dinged in-conversation.
                #[cfg(not(any(target_os = "android", target_os = "ferros")))]
                if !is_chain_probe && will_ding && crate::platform::notify_prefs::chime() {
                    let digest = relationship_digest(&from_handle_hash, &our_handle_hash);
                    std::thread::spawn(move || {
                        chirp::Chirp::from_hash(digest)
                            .play_blocking_at(crate::wave::chirp_gain())
                            .unwrap_or_else(|e| crate::logf!("CHIME: {}", e));
                    });
                }
                // A real inbound message proves both directions once ACKed, but even the RX half alone can seal if our TX was already ACK-confirmed.
                recv_seal_idx = contact_idx;
            }

            // *** THEN the ACK — attached to the commit snapshot above; the chains writer fires it only after the write lands. If we crash before that, no ACK ever left: the sender resends, we dedup. *** Get recipient pubkey for relay fallback
            let recipient_pubkey = ack_recipient;
            // The re-ACK source is the per-message ack_hash persisted on the stored ChatMessage (see the duplicate handler above + with_ack_hash below), which heals a lost ACK for ANY message — not just the most recent. ACK always rides the relay alongside any direct leg — see the re-ACK site above for the field-observed one-directional case this closes.
            let relay_to = ack_relay;
            ack_enqueue = Some((
                chains_commit_snapshot,
                AckRequest {
                    peer_addr: sender_addr,
                    recipient_pubkey,
                    conversation_token,
                    acked_eagle_time: timestamp,
                    plaintext_hash,
                    relay_to,
                },
            ));
            crate::logf!(
                "CHAT: ACK to {} (eagle_time {}, hash {}...) queued behind the durable chains write",
                crate::fp(&from_handle_hash),
                timestamp,
                hex::encode(&plaintext_hash[..8])
            );
        }
        // The tail — everything the arm ran after the `chains` borrow ended or after the loop, direct calls now.
        if let Some((ci, sig, rx_key, ts)) = wave_signal_evt {
            self.on_wave_signal(ci, sig, rx_key, ts, false, false);
        }
        if let Some((gid, party, ci, device, sig, rx_key, ts)) = group_wave_evt {
            self.on_group_wave_signal(gid, party, ci, device, sig, rx_key, ts);
        }
        if let Some((ci, sig, kem, ts)) = era_signal_evt {
            self.on_era_signal(ci, sig, kem, ts);
        }
        if let Some((ci, cp, sig, wire, kem, ts)) = molecule_signal_evt {
            self.on_molecule_signal(ci, cp, sig, wire, kem, ts);
        }
        if let Some((ci, fid, is_bond, is_group)) = cadence_ci {
            let us = self.core.own_party_id();
            if is_group {
                // GROUP cadence (docs/molecules.md §10.4): the lowest standing party id mints, on one device of its fleet; everyone else lets the edge pass.
                let gid = crate::types::molecule::MoleculeId(*fid.as_bytes());
                let lowest = self.core.molecule_rosters.iter().find(|(g, _)| *g == gid).and_then(|(_, r)| r.standing().first().copied());
                if us.is_some() && us == lowest && self.core.fleet_device_acts(None) {
                    crate::logf!("MOLECULE: cadence reached in {} — minting the next era", hex::encode(&gid.0[..4]));
                    self.core.mint_molecule_era(gid, None);
                }
            } else if let Some(ci) = ci.filter(|&ci| is_bond || self.core.contacts.get(ci).is_some_and(|c| c.is_sibling)) {
                // A BOND (a sibling's chains included) ratchets itself (era.rs).
                self.core.repair_dispatch(ci, super::era::RepairTrigger::CadenceReached);
            } else if us.is_some_and(|us| ci.and_then(|ci| self.core.contacts.get(ci)).is_some_and(|c| us < c.handle_hash)) {
                // A two-member CONVERSATION's next era is minted and delivered over the bond (docs/conversations.md §0) — by the lower party, so the two sides never race.
                self.core.mint_pair_era(fid, "cadence");
            }
        }
        if let Some((snapshot, req)) = ack_enqueue {
            let dispatch = self.core.status_checker.as_ref().map(|c| c.ack_dispatch());
            let actions = match dispatch {
                Some(d) => vec![ChainsPostDurable::Ack(d, req)],
                None => Vec::new(),
            };
            self.core.persist_chains_then(snapshot, actions);
        }
        if let Some(id) = persist_molecule_conv {
            self.core.persist_conversation_async(id);
        } else if let Some(ci) = persist_ci {
            self.core.persist_messages_async(ci);
        }
        if let Some(pos) = conv_state_pos {
            self.core.persist_conv_state_async(pos);
        }
        // The friend undid their group offer: forget the parked offer it carried (the card is already tombstoned above).
        if let Some((ci, row_osc)) = offer_undone {
            let sponsor = self.core.contacts.get(ci).map(|c| c.handle_hash);
            if let Some(gid) = self.core.bond_offers.iter().find(|o| Some(o.sponsor) == sponsor && o.row_osc == row_osc).map(|o| o.molecule_id) {
                crate::logf!("MOLECULE: offer {} undone by its sponsor — forgotten here", hex::encode(&gid.0[..4]));
                self.core.forget_offer(Some(ci), gid, row_osc);
            }
        }
        if let Some((idx, m)) = sibling_push {
            match persist_molecule_conv {
                // A GROUP row rides its own token to our siblings (docs/molecules.md step 6), never the sender's friendship token.
                Some(id) => {
                    let gid = crate::types::molecule::MoleculeId(*id.as_bytes());
                    self.core.push_conversation_rows_to_siblings(crate::types::FriendshipId::from_bytes(gid.0), std::slice::from_ref(&m), None);
                }
                None => {
                    if let Some(idx) = idx {
                        self.core.push_rows_to_siblings(idx, std::slice::from_ref(&m), None);
                    }
                }
            }
        }
        if let Some(idx) = recv_seal_idx {
            self.core.seal_chain_if_ready(idx);
            // ACK-ADVANCE FLUSH, receive-edge twin: a commit can free a window slot (dedup) and always proves the pipeline moves — release any held row now. No-op when nothing is held.
            self.core.resend_held_messages(idx);
        }
        if let Some(idx) = fork_sibling_reset {
            self.core.initiate_sibling_chain_reset(idx);
        }
        if let Some(conv) = fork_conversation {
            self.core.redeliver_pair_era(conv, "garbage decrypts");
        }
        if let Some(fid) = fork_ask_owner {
            // The fleet first, as before (a stale era here is caught up by chain-sync), and the owner hears the garbage.
            self.core.pull_era_from_fleet(fid);
            self.core.ask_owner(fid, crate::network::fgtw::protocol::OwnerAsk { friend_tag: None, fork: true });
        }
        if let Some(idx) = fork_friend_rekey {
            self.core.initiate_friend_rekey(idx);
        }
        if need_sync {
            self.core.update_sync_records();
        }
        if !replays.is_empty() {
            self.core.chat_replay_queue.extend(replays);
        }
        // BRIDGE host: dispatch the captured command (or a reset) LAST, past every borrow. The command's own bubble + ACK are already committed above, so the operator's row brightens (reached the terminal) before the reply lands. An empty cmd is the reset sentinel — the peer opened the bridge; drop our shell so their first command starts fresh. A Stop press signals the in-flight job's process group directly (never thru the executor queue — a busy worker must not delay its own interrupt).
        if let Some((ci, p)) = bridge_pigeon {
            self.core.on_pigeon_announced(ci, p);
        }
        #[cfg(all(unix, not(target_os = "android")))]
        if let Some((ci, cmd, ts, root)) = bridge_run {
            if cmd.is_empty() {
                self.reset_bridge_shell(ci);
            } else {
                self.run_bridge_command_chat(ci, &cmd, ts, root);
            }
        }
        #[cfg(all(unix, not(target_os = "android")))]
        if let Some((ci, sig, t)) = bridge_ctl {
            self.bridge_interrupt_host(ci, sig, t);
        }
        #[cfg(not(all(unix, not(target_os = "android"))))]
        if let Some((ci, t)) = bridge_refuse {
            let wire = crate::network::message_package::BridgeWire {
                exit: Some(-1),
                ..Default::default()
            };
            crate::log("BRIDGE: typed command received but this platform can't host a shell — refusing loudly");
            self.core.send_chain_message(
                ci,
                "(no shell on this device — this platform can't host the bridge yet)",
                false,
                Some((crate::types::RefKind::BridgeOut, t)),
                Some(wire),
            );
        }
    }

}

impl super::app_core::Core {
    /// Adopt sibling chain_sync blobs the open workers finished — the commit half of the ChainSyncReceived arm. The sender gate re-runs here: a lockout landing while the worker ran must still block the adopt.
    pub(super) fn drain_chain_syncs(&mut self) {
        while let Ok(opened) = self.chain_sync_opened_rx.try_recv() {
            let ChainSyncOpened {
                conversation_token,
                sender_pubkey,
                incoming,
            } = opened;
            if !self
                .contacts
                .iter()
                .any(|c| c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key))
            {
                crate::log(
                    "CHAIN-SYNC: opened frame's sender lost fold trust mid-flight — dropped",
                );
                continue;
            }
            let fid = incoming.friendship_id;
            // Pre-adopt lane positions — the echo kill below stamps only what the ADOPT moved.
            let pre_positions: crate::linear_map::LinearMap<[u8; 32], u64> = self
                .friendship_chains
                .iter()
                .find(|(id, _)| *id == fid)
                .map(|(_, c)| c.lane_summary().into_iter().collect())
                .unwrap_or_default();
            // LANE-WISE adopt (docs/lanes.md): a lane merges iff its position is strictly greater — replacing whole-blob newest-wins, whose fork window was two devices clobbering each other's live lanes and pendings. A fresh device takes the whole copy SANITIZED (the sender's minted label, pendings and send tip stripped — adopting those would make this device write on the sender's lane). Echo dies naturally: a sibling merging our pushed union finds no greater positions and stays silent.
            // Arrival at DEBUG: without it a healthy no-op receive and a frame that never arrived are indistinguishable — the exact ambiguity that stalled the 2026-08-21 era-wedge diagnosis (324 pushes logged, zero receive-side lines of any kind).
            crate::logf_at!(
                crate::LogLevel::Debug,
                "CHAIN-SYNC: frame from {} for fid {} (incoming genesis {})",
                crate::fp(&sender_pubkey.key),
                crate::fp(&fid.0),
                incoming.genesis_osc
            );
            let mut incoming = incoming;
            let mut era_moved = false;
            // A GROUP blob carries its roster (docs/molecules.md step 6) — merged after the adopt, whatever the lane math decides.
            let molecule_roster: Option<Vec<u8>> = incoming.molecule.then(|| incoming.molecule_roster().to_vec());
            // A friendship with someone we booted is never re-adopted from a sibling that has not yet applied the boot (checked here, before the chains borrow).
            let left_group = incoming.molecule && self.molecule_is_left(&crate::types::molecule::MoleculeId(*fid.as_bytes()));
            let booted_orphan = incoming.participants().iter().any(|p| self.is_booted_party(p))
                && !self.contacts.iter().any(|c| c.friendship_id == Some(fid));
            // THE FRIEND DECIDES WHICH ERA IS LIVE (2026-11-01, Nick's fleet and Emma): the eras the friend's own devices last advertised for this friendship (peer_era_seen, from their pongs) — read before the chains borrow.
            let friend_tags: Vec<u32> = if incoming.molecule {
                Vec::new()
            } else {
                self.peer_era_seen.iter().filter(|((f, dev), _)| *f == fid && self.contacts.iter().any(|c| !c.is_sibling && c.knows_device(dev))).map(|(_, (_, tag))| *tag).collect()
            };
            let adopted = match self.friendship_chains.iter_mut().find(|(id, _)| *id == fid) {
                // AN ERA THE FRIEND IS NOT ON NEVER REPLACES ONE THEY ARE ON (2026-11-01): a stale-booted phone completed a ceremony the friend never confirmed, pushed it, and the desktop and Mac adopted it by genesis order — discarding the era the friend was actually using; every frame both ways was dropped from then on.
                // The friend's advertisement outranks the order: seen on the incoming era and not on ours, it is adopted whatever its genesis (a stale device catching up to the live era); seen on ours and not on the incoming, it is refused. With no evidence either way the order below decides, as before.
                Some((_, local)) if local.differs_in_era_from(&incoming) && friend_era_verdict(local.era_tag(), incoming.era_tag(), &friend_tags) == Some(false) => {
                    crate::logf!(
                        "CHAIN-SYNC: era REFUSED for fid {} — the friend is on ours ({:08x}), not on the incoming ({:08x}) from {}",
                        crate::fp(&fid.0),
                        local.era_tag().unwrap_or(0),
                        incoming.era_tag().unwrap_or(0),
                        crate::fp(&sender_pubkey.key)
                    );
                    false
                }
                Some((_, local)) if local.differs_in_era_from(&incoming) && friend_era_verdict(local.era_tag(), incoming.era_tag(), &friend_tags) == Some(true) && !crate::network::time_base::from_the_future(incoming.genesis_osc) => {
                    incoming.sanitize_replicated();
                    *local = incoming;
                    era_moved = true;
                    crate::logf!("CHAIN-SYNC: adopted the era the friend is on for fid {} — ours was one they are not on", crate::fp(&fid.0));
                    true
                }
                // ERA SUPERSEDE before any lane math: a re-key mints a NEW lane_root, and the lane-wise merge below adopts a root only where one is absent — so a sibling holding the old era would keep dead chains forever, deriving garbage lanes for every new-era label it meets. Two blobs under one friendship with DIFFERENT roots are different eras, and eras replace wholesale: the newer GENESIS wins (era_superseded_by), sanitized like any replicated copy. Losing the race one round just means our next push carries the newer era back.
                Some((_, local)) if local.differs_in_era_from(&incoming) => {
                    // A genesis dated past our known time never supersedes — it would otherwise win the era comparison against every honest era for as long as the lie lasts. Filtered here at ingest, not inside the pure comparison, so the type stays clock-free.
                    if local.era_superseded_by(&incoming) && !crate::network::time_base::from_the_future(incoming.genesis_osc) {
                        incoming.sanitize_replicated();
                        *local = incoming;
                        era_moved = true;
                        crate::logf!("CHAIN-SYNC: superseded chain era for fid {} — re-keyed root adopted wholesale", crate::fp(&fid.0));
                        true
                    } else {
                        // The refusal is LOAD-BEARING evidence, always loud: two live eras under one friendship (a §4.2 competing-ceremony survivor, or a stale device that out-raced the heal) show up ONLY here — both genesis stamps named so the next log convicts which side holds the elder era.
                        crate::logf!(
                            "CHAIN-SYNC: era REFUSED for fid {} — ours genesis {} vs incoming {} from {} (elder era kept; if this repeats forever, two live eras exist)",
                            crate::fp(&fid.0),
                            local.genesis_osc,
                            incoming.genesis_osc,
                            crate::fp(&sender_pubkey.key)
                        );
                        false
                    }
                }
                Some((_, local)) => local.merge_lanes_from(&incoming),
                // A friendship with someone we booted is never re-adopted from a sibling that has not yet applied the boot: it would leave an orphan chain, and a live chain is the first step back to a live contact.
                // A sibling's JOIN PLACEHOLDER is no group yet: its wrap goes to that device's own bundle, and the keys reach us by this same sync once it lands.
                None if incoming.molecule && incoming.awaiting_root() => false,
                // A group our fleet left: the leaver still holds its root until the leave row's first ACK, and a push in that window must not hand the keys back to a device that already let them go.
                None if left_group => false,
                None if booted_orphan => {
                    crate::logf!("BOOT: chain-sync for booted friendship {} refused", crate::fp(&fid.0));
                    false
                }
                None => {
                    incoming.sanitize_replicated();
                    self.friendship_chains.push((fid, incoming));
                    true
                }
            };
            // THE SERVE IS THE ANSWER (2026-09-10): while our era_pull for this token is open, a sibling's push either moved our era (the pull is answered — clear it) or did not (that sibling holds nothing newer for us — it counts as its miss). Without this a sibling that served our own era back left the pull "in flight" for the rest of the session.
            if self.era_pull_sent.contains_key(&conversation_token) {
                if era_moved {
                    self.era_pull_sent.remove(&conversation_token);
                    self.chain_pull_misses.remove(&conversation_token);
                    crate::log("ERA: era_pull answered — a sibling's push moved our era");
                } else {
                    self.era_pull_miss_from(conversation_token, sender_pubkey.key);
                }
            }
            if let Some(bytes) = molecule_roster.as_ref() {
                let gid = crate::types::molecule::MoleculeId(*fid.as_bytes());
                self.adopt_replicated_molecule(gid, bytes);
                // A sibling's group blob may carry a roster edge with no lane movement; the roster merge above is the whole adopt in that case.
                // Chains that landed or moved are the edge a frame held for them waits on (it beat the sync, or named an era this push brought).
                if adopted {
                    self.release_molecule_frames(gid);
                }
            }
            if !adopted {
                continue;
            }
            // A replicated BOND (docs/conversations.md §7) completes the friend's ceremony on this device too, but never names their conversation: friendship_id stays the conversation's.
            let adopted_bond = self.friendship_chains.iter().find(|(id, _)| *id == fid).is_some_and(|(_, c)| c.bond);
            // WIRE THE CONTACT AT THE CHAINS (per-device lanes): the adopt used to leave contact.friendship_id unset on every non-owner device — the chains sat adopted in RAM while chain_transmit bailed at "no friendship chain" and boot never re-loaded them (the vault load walks contact-referenced fids only). With the id wired and persisted, this device is transmit-capable on its own lane from the first replicated frame.
            if let Some(our_pid) = self.own_party_id()
            {
                let other = self
                    .friendship_chains
                    .iter()
                    .find(|(id, _)| *id == fid)
                    .and_then(|(_, c)| c.participants().iter().find(|p| **p != our_pid).copied());
                if let Some(other) = other {
                    if let Some(c) = self
                        .contacts
                        .iter_mut()
                        .find(|c| !c.is_sibling && c.handle_hash == other)
                    {
                        if c.friendship_id.is_none() && !adopted_bond {
                            c.friendship_id = Some(fid);
                            crate::logf!("CHAIN-SYNC: wired {} to its replicated chains — this device transmits on its own lane now", crate::fp(&c.handle_proof).as_str());
                            if let Some(storage) = self.storage.as_ref() {
                                crate::log_err!(crate::storage::contacts::save_contact(c, storage), "the contact save after wiring replicated chains");
                            }
                        }
                    }
                }
            }
            // ECHO KILL (the chain_pushed_osc field doc promised this): a lane the ADOPT moved is already fleet-known — the ORIGIN pushed it at every sibling itself (relay copies cover the offline ones) — so stamp it pushed at its adopted position. Without the stamp the next replication sweep read "position > pushed" and re-broadcast every adopted lane, one redundant fleet-wide push per adopt. Lanes the adopt did NOT move keep their stamps, so a local advance that raced the adopt still pushes — and the coarse mutated_osc stamp is deliberately NOT recorded here for the same reason (the sweep's empty-changed pass records it safely once nothing per-lane is due).
            let fid_bytes = *fid.as_bytes();
            let post_positions: Vec<([u8; 32], u64)> = self
                .friendship_chains
                .iter()
                .find(|(id, _)| *id == fid)
                .map(|(_, c)| c.lane_summary())
                .unwrap_or_default();
            for (label, pos) in post_positions {
                if pre_positions.get(&label).copied().unwrap_or(0) < pos {
                    let mut key = [0u8; 64];
                    key[..32].copy_from_slice(&fid_bytes);
                    key[32..].copy_from_slice(&label);
                    self.lane_pushed_pos.insert(key, pos);
                }
            }
            // Persist the adopted lanes off-thread (coalesced): a chain-sync adopt is idempotent — a delayed/lost write just re-adopts from the sibling's next push, never a fork, so it is not a commit point.
            self.persist_chains_async(&fid);
            // Wire the contact: a device that never ran this ceremony gains the chain here — flip it sendable (Complete + woven; the owner proved the ratchet end-to-end before the state ever replicated).
            if let Some(ci) = self.contact_idx_for_conversation_token(&conversation_token) {
                let contact = &mut self.contacts[ci];
                // A RE-KEY ROUND IS OPEN on this device (field 2026-09-10, the desktop vs Esme): a sibling's push of the era we ALREADY hold used to flip the contact Complete mid-round, and the round's completion then refused to land ("already produced its eggs") — the peer completed alone and moved era, we never followed. Same-era replication changes nothing about the round: leave it Pending. A push that MOVED our era is the fleet finishing the same re-key: our round is redundant, discard it and take the result.
                // era_prior_claim: the heavy-weave pickup has reset the contact Pending and is waiting on keygen (fleet-first holds friend keygens until every sibling is probed) — a flip here loses the weave before it starts (desktop 03:07/03:13, 2026-09-10).
                let round_open = contact.clutch_state != crate::types::ClutchState::Complete
                    && (contact.clutch_our_keypairs.is_some() || contact.clutch_keygen_in_progress || contact.ceremony_id.is_some() || contact.clutch_offer_sent || !contact.clutch_slots.is_empty() || contact.era_prior_claim.is_some());
                if round_open && !era_moved {
                    if !adopted_bond {
                        contact.friendship_id = Some(fid);
                    }
                    crate::logf!(
                        "CHAIN-SYNC: caught up chain for {} — a re-key round is open here and the era did not move; the round stays Pending so its completion lands",
                        crate::fp(&self.contacts[ci].handle_proof)
                    );
                    continue;
                }
                if round_open && era_moved {
                    crate::logf!(
                        "CHAIN-SYNC: the fleet finished the re-key for {} (era moved by a sibling's push) — our open round is redundant, discarded",
                        crate::fp(&contact.handle_proof)
                    );
                    contact.discard_clutch_round();
                }
                let newly_enabled = (!adopted_bond && contact.friendship_id != Some(fid))
                    || contact.clutch_state != crate::types::ClutchState::Complete;
                if !adopted_bond {
                    contact.friendship_id = Some(fid);
                }
                if newly_enabled {
                    contact.clutch_state = crate::types::ClutchState::Complete;
                    contact.chain_woven = true;
                    // A completion adopted by replication is the other instance winning — the yield served its purpose.
                    contact.clutch_yielded = false;
                    if let Some(storage) = self.storage.as_ref() {
                        crate::log_err!(crate::storage::contacts::save_contact(&self.contacts[ci], storage), "the contact save after adopting a replicated chain");
                    }
                    crate::logf!(
                        "CHAIN-SYNC: adopted chain for {} — this device can now transmit directly",
                        crate::fp(&self.contacts[ci].handle_proof)
                    );
                } else {
                    crate::logf!(
                        "CHAIN-SYNC: caught up chain for {} (sibling was ahead)",
                        crate::fp(&self.contacts[ci].handle_proof)
                    );
                }
            } else {
                crate::log("CHAIN-SYNC: adopted chain state for a conversation with no matching contact yet (roster lag) — chain parked under its fid");
            }
            self.mark_dirty();
        }
    }
}

impl PhotonApp {

    /// Merge history pages the decrypt workers finished — the commit half of the HistoryPageReceived arm. Runs with full &mut self (no checker borrow pinning it), so the deferral vecs the in-loop arm needed become direct calls. ALL trust/rid gating happens here against CURRENT state: contact indexes, sibling trust, and the in-flight cursor can shift between dispatch and the worker finishing, so nothing decided at dispatch time is trusted for the merge.
    pub(super) fn drain_history_pages(&mut self) {
        while let Ok(opened) = self.core.hist_opened_rx.try_recv() {
            // A page for a conversation whose rows are still loading after Ready (rows_load.rs) merges on its load edge: against the head alone, every stored row it carries would read as fresh, ring and count unread.
            if let Some(id) = self.core.rows_pending_for_page(&opened.conversation_token) {
                self.core.hold_page_for_rows(id, opened);
                continue;
            }
            let HistPageOpened {
                conversation_token,
                request_id,
                sender_pubkey,
                page,
                open_key_fp,
            } = opened;
            let from_sibling = self
                .core
                .contacts
                .iter()
                .any(|c| c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key));
            let Some(our_pid) = self.core.own_party_id()
            else {
                continue;
            };
            // A GROUP page from a sibling (docs/molecules.md step 6): rows merge into the group conversation verbatim (same identity, their flags are ours); no contact stands behind the token, so the contact-scoped extras (chirp, attach fetch, wave signals) are skipped here.
            // …or from a MEMBER of the group, friend or not (docs/conversations.md Phase 2): the same merge, its rows re-expressed from our side (merge_molecule_page_rows' member view), our fleet's own records and wave rows taken from siblings alone.
            let group = self.core.molecule_rosters.iter().find(|(g, _)| g.token() == conversation_token).map(|(g, _)| *g);
            let member_from = if from_sibling { None } else { group.and_then(|gid| super::molecules::group_member_of(&self.core.contacts, &self.core.molecule_peers, &self.core.molecule_rosters, &gid, &sender_pubkey.key)).map(|(p, _)| p) };
            let target = group.map(|g| (crate::types::FriendshipId::from_bytes(g.0), Some(g)));
            if from_sibling || member_from.is_some() {
                if let Some((fid, group)) = target {
                    // A page WE asked for (the walk's own request) moves the walk; a live push never fast-forwards it.
                    let rid_matches = self.core.hist_rid_map.remove(&request_id).is_some();
                    if let Some(page) = page {
                        // Records one of our devices handed over directly (our own leave, made there): merged like a replicated roster, so this device leaves too even if the group's keys never synced to it.
                        if let Some(gid) = group.filter(|_| from_sibling) {
                            let records: Vec<Vec<u8>> = page.rows.iter().filter(|r| !r.gpl.is_empty() && matches!(r.control, Some(crate::types::RowControl::Molecule(crate::types::molecule::MoleculeSignal::Records)))).map(|r| r.gpl.clone()).collect();
                            for blob in records {
                                self.core.adopt_replicated_molecule(gid, &blob);
                            }
                        }
                        let conv_pos = match self.core.conversations.iter().position(|v| v.id() == fid) {
                            Some(p) => p,
                            None => {
                                let Some(gid) = group else { continue };
                                self.core.conversations.push(crate::types::Conversation::new_molecule(gid, std::iter::empty()));
                                self.core.conversations.len() - 1
                            }
                        };
                        // Our fleet's wave rows in this group (docs/group-waves.md): a sibling's join stops this device's ring for the same wave.
                        let fleet_waves: Vec<(crate::wave::signal::WaveSignal, i64)> = page.rows.iter().filter(|r| group.is_some() && from_sibling && r.sender_outgoing).filter_map(|r| r.control.as_ref().and_then(|c| c.wave()).copied().map(|s| (s, r.timestamp))).collect();
                        for (sig, ts) in fleet_waves {
                            self.on_group_wave_merge(sig, ts);
                        }
                        // A wave row our fleet minted (a decline, a reject, a wave lived on another device) ends this device's ring for the same offer.
                        for ts in page.rows.iter().filter(|r| group.is_some() && from_sibling && r.wave.is_some()).map(|r| r.timestamp) {
                            self.core.on_group_wave_row_merged(ts);
                        }
                        let fresh = self.core.merge_molecule_page_rows(conv_pos, &page.rows, member_from.map(|m| (our_pid, m)));
                        // The catch-up summary, any size: a sibling batch nobody flagged alerts once, a finished walk flushes its batch.
                        let flagged = group.is_some() && self.core.catch_up_alert(conv_pos, &fresh, from_sibling);
                        self.core.clear_unread_on_reply(conv_pos, &fresh);
                        // The panel's history line moves from syncing to complete, once (a frame for it, as for new rows).
                        let mut completed = false;
                        // Cursor + completion, the pair walk's rule (molecules walk since docs/conversations.md Phase 2).
                        if rid_matches {
                            let conv = &mut self.core.conversations[conv_pos];
                            if !page.more {
                                conv.peer_ahead = false;
                            }
                            if let Some(rec) = conv.history_recovery.as_mut() {
                                rec.in_flight = None;
                                rec.decrypt_fail_streak = 0;
                                rec.parked_key_fp = None;
                                rec.expire_streak = 0;
                                if page.oldest_osc < rec.oldest_recovered_osc {
                                    rec.oldest_recovered_osc = page.oldest_osc;
                                }
                                if !page.more || (rec.was_complete_before && fresh.is_empty()) {
                                    completed = !rec.complete;
                                    rec.complete = true;
                                }
                            }
                        }
                        if flagged && fresh.is_empty() {
                            self.core.persist_conversation_async(fid);
                        }
                        if !fresh.is_empty() {
                            self.core.persist_conversation_async(fid);
                            self.core.push_conversation_rows_to_siblings(fid, &fresh, Some(sender_pubkey.key));
                        }
                        // A frame for new rows the screen shows and the completion edge; a page that held nothing new, or only rows above the screen, asks for none (`ask_frame_for_rows`).
                        let drawn: Vec<i64> = fresh.iter().map(|m| m.timestamp).collect();
                        self.ask_frame_for_rows(conv_pos, &drawn, completed);
                    }
                    continue;
                }
            }
            // Same sender routing the arm used for the key choice, re-run for the merge target: sibling pages land on the token's contact; friend pages land on the chains' other participant.
            let contact_idx = if from_sibling {
                self.core.contact_idx_for_conversation_token(&conversation_token)
            } else {
                self.core.friendship_chains
                    .iter()
                    .find(|(_, c)| c.conversation_token == conversation_token)
                    .and_then(|(_, c)| c.participants().iter().find(|p| **p != our_pid).copied())
                    .and_then(|other| self.core.contacts.iter().position(|c| c.handle_hash == other))
            };
            let Some(idx) = contact_idx else {
                crate::logf!(
                    "HISTORY: opened page from {} DROPPED — token resolves to no contact",
                    crate::fp(&sender_pubkey.key)
                );
                continue;
            };
            // DECRYPT FAILURE (page: None): the page arrived but the key doesn't open it — a key/era divergence with the sender, not transport. Count it; at the threshold, PARK the walk under the failing key's fingerprint. The park releases itself the moment the conversation's key CHANGES (re-key completed, era adopted) — sweep-side comparison, no timer. Without this, expiry re-requested the same undecryptable 17KB page forever (field 2026-08-21: 161 pages/35min, both fleets, feeding the render storm).
            let Some(page) = page else {
                self.core.hist_rid_map.remove(&request_id);
                let cid = self.core.contacts[idx].conversation(&our_pid).id();
                if let Some(rec) = self
                    .core
                    .conversations
                    .iter_mut()
                    .find(|v| v.id() == cid)
                    .and_then(|v| v.history_recovery.as_mut())
                {
                    rec.in_flight = None;
                    rec.expire_streak = 0; // the page ARRIVED — transport is alive; only the decrypt failed
                    rec.decrypt_fail_streak += 1; // u32, one per undecryptable page; parked at 4
                    if rec.decrypt_fail_streak >= 4 && rec.parked_key_fp.is_none() {
                        rec.parked_key_fp = Some(open_key_fp);
                        crate::logf!(
                            "HISTORY: walk PARKED for {} — {} consecutive pages undecryptable under key#{}; resumes when the key changes",
                            crate::fp(&sender_pubkey.key),
                            rec.decrypt_fail_streak,
                            hex::encode(open_key_fp)
                        );
                    }
                }
                continue;
            };
            // rid must match a request WE minted — a page we didn't ask for (or asked for long ago) is dropped. A friend page must match; a sibling page without a matching rid is the live push — merge it, but leave the cursor alone.
            // The rid registry is consulted FIRST and is authoritative: the token-resolved conversation's in_flight alone starved recovery when two contact rows resolved the same peer (the rid lived on the other row's conversation — field, 2026-08-10, every Emma page dropped for days of walk rounds).
            // An answered rid stays registered, marked with the device whose page it took: every page is served twice by design (PT plus the relay copy), and a friend with several devices can answer one ask from more than one (2026-10-21: 126 twins from Jeff's phone dropped on the MacBook, 40 on Emma's new phone).
            let answered = self.core.hist_rid_map.get(&request_id).map(|(_, _, by)| *by);
            // The twin of a page already taken from this same sender carries the same bytes: nothing to merge.
            if answered == Some(Some(sender_pubkey.key)) {
                continue;
            }
            let in_flight_match = {
                let cid = self.core.contacts[idx].conversation(&our_pid).id();
                self.core.conversations
                    .iter()
                    .find(|v| v.id() == cid)
                    .and_then(|v| v.history_recovery.as_ref())
                    .and_then(|r| r.in_flight.as_ref())
                    .is_some_and(|(rid, _, _)| *rid == request_id)
            };
            // Only the FIRST answer to an ask drives the cursor; another device's answer to the same ask merges its rows and leaves the walk where the first answer put it.
            let rid_matches = answered == Some(None) || (answered.is_none() && in_flight_match);
            if let Some((_, _, by)) = self.core.hist_rid_map.get_mut(&request_id) {
                by.get_or_insert(sender_pubkey.key);
            }
            if !(answered.is_some() || in_flight_match || from_sibling) {
                crate::logf!("HISTORY: page from {} DROPPED — rid unmatched and sender is not a fold-trusted sibling", crate::fp(&sender_pubkey.key));
                continue;
            }
            // AN INVITATION ONE OF OUR DEVICES RECEIVED: it carries the sponsor's snapshot, and this device parks it too — the sponsor's offer reaches whichever of our devices answers first, and the fleet ACK stops it from ever being re-sent to the rest (Nick's Pixel 2026-10-25 dropped its copy mid-decrypt and never saw the invitation).
            // …and an invite OUR fleet sent (an outgoing Offer row): the ledger of outstanding invites is the fleet's, so any of our devices re-offers it on the invitee's online edge (2026-11-19).
            if from_sibling {
                let invites: Vec<(crate::types::molecule::MoleculeId, i64, bool)> = page.rows.iter().filter_map(super::molecules::invite_of_row).collect();
                for (gid, ts, ended) in invites {
                    self.core.adopt_fleet_invite(idx, gid, ts, ended);
                }
                let offers: Vec<(i64, Vec<u8>)> = page.rows.iter().filter(|r| !r.sender_outgoing && !r.gpl.is_empty() && matches!(r.control, Some(crate::types::RowControl::Molecule(crate::types::molecule::MoleculeSignal::Offer)))).map(|r| (r.timestamp, r.gpl.clone())).collect();
                for (ts, blob) in offers {
                    self.core.park_fleet_offer(idx, blob, ts);
                }
            }
            let conv_pos = {
                let derived = self.core.contacts[idx].conversation(&our_pid);
                match self
                    .core
                    .conversations
                    .iter()
                    .position(|v| v.id() == derived.id())
                {
                    Some(p) => p,
                    None => {
                        self.core.conversations.push(derived);
                        self.core.conversations.len() - 1
                    }
                }
            };
            let merged = merge_pair_page_rows(&mut self.core.conversations[conv_pos], &page.rows, from_sibling);
            for names in merged.shred {
                // Off-thread like the local delete (2026-09-12): a chunked blob's shred is many vault commits the UI thread doesn't owe; every name a copy can rest under goes (`AttachRef::stored_names`).
                queue_job(&self.core.attach_job_tx, move || names.iter().for_each(crate::storage::blob_delete));
            }
            let PairPageMerge { fresh, answer_back, known_undelivered, mut drawn, .. } = merged;
            let mut completed = false;
            {
                let conv = &mut self.core.conversations[conv_pos];

                // Cursor + completion — only for a page we ASKED for; a live push must not fast-forward a walk that never ran. Early-stop: if history was already complete before this (re-)kickoff and the page brought nothing new, we're still complete — a routine re-key on an intact pair stops after one page instead of re-walking years.
                if rid_matches {
                    // A page the peer calls LAST is the only proof the hole is closed, so it is what clears the sticky divergence evidence and lets sweeps early-stop again.
                    if !page.more {
                        conv.peer_ahead = false;
                    }
                    if let Some(rec) = conv.history_recovery.as_mut() {
                        rec.in_flight = None;
                        // A page that OPENS clears the divergence evidence — the failing key era is behind us. The transport streak clears too: the route answered.
                        rec.decrypt_fail_streak = 0;
                        rec.parked_key_fp = None;
                        rec.expire_streak = 0;
                        if page.oldest_osc < rec.oldest_recovered_osc {
                            rec.oldest_recovered_osc = page.oldest_osc;
                        }
                        if !page.more || (rec.was_complete_before && fresh.is_empty()) {
                            // The conversation panel's history line moves from syncing to complete, once.
                            completed = !rec.complete;
                            rec.complete = true;
                        }
                    }
                }
                crate::logf!(
                    "HISTORY: merged page ({} new of {} rows, more={}, complete={})",
                    fresh.len(),
                    page.rows.len(),
                    page.more,
                    conv.history_recovery.as_ref().is_some_and(|r| r.complete)
                );
            }
            // The catch-up summary for a sibling batch, and the flush for a walk this page finished, whoever sent it (catch_up_alert); our fleet's own terminal never alerts.
            if !self.core.contacts[idx].is_sibling {
                self.core.catch_up_alert(conv_pos, &fresh, from_sibling);
                self.core.clear_unread_on_reply(conv_pos, &fresh);
            }
            // The row's frame still waiting in the gap buffer is ACKed now that its content is held (Brittany 2026-11-13, 01:39: she held the photon 0.3 s after it was sent, and every sender device gave it up as undelivered).
            self.core.ack_rows_waiting_in_gap(idx, &conversation_token, &fresh);
            // A LIVE PHOTON THAT CAME BY HISTORY (2026-11-01, Emma's Pixel: screen off, Nick's photon five seconds later, nothing): it arrived ahead of its chain, waited in the gap buffer, and the history walk delivered its row — where every friend row lands already flagged as recovered, so it never rang. A row the gap buffer saw arrive live rings as a live one does, unless this conversation is being looked at.
            if !from_sibling {
                let conv_id = self.core.conversations[conv_pos].id();
                let live: Vec<i64> = fresh.iter().filter(|m| !m.is_outgoing && self.core.live_gap_rows.contains(&(conv_id, m.timestamp))).map(|m| m.timestamp).collect();
                if !live.is_empty() {
                    self.core.live_gap_rows.retain(|(c, t)| !(*c == conv_id && live.contains(t)));
                    if self.looking_at(conv_pos) {
                        crate::logf!("NOTIFY: {} live photon(s) came by history while this conversation is open — silent", live.len());
                    } else {
                        crate::logf!("NOTIFY: {} live photon(s) came by history (they arrived ahead of their chain) — ringing as live", live.len());
                        self.core.summary_chirp_and_flag(conv_pos, &live);
                    }
                }
            }
            // WAVE signals via sibling merge are STOP edges ONLY (docs/waves.md): our sibling's answer/decline row stops this device's ring; replayed catch-up signals correctly ring nothing (a ring requires the DIRECT offer decrypt — which is also what kills the stale-offer-rings-days-later class).
            if from_sibling {
                // A sibling's REJECT (a wave row with outcome Rejected) stops this device's ring for that offer; a FETCH HINT makes this device hold the recording now.
                let rejects: Vec<i64> = fresh.iter().filter(|m| m.wave.is_some_and(|w| w.outcome == crate::types::WaveOutcome::Rejected)).map(|m| m.timestamp).collect();
                for ts in rejects {
                    self.on_sibling_reject(ts);
                }
                // REPLICATION BY DEFAULT (Nick 2026-09-10): a sibling's kept recording is fetched the moment its row lands here, unless this device opted out (waves.hold off — a watch).
                // Presence from the cache only (the UI thread makes no vault call): a hash nobody has probed yet queues its probe, and replicate_sweep arms it on the answer's edge.
                {
                    let recs: Vec<[u8; 32]> = fresh
                        .iter()
                        .filter(|m| !m.deleted && m.is_wave_recording() && self.core.keep_wants(m))
                        .filter_map(|m| m.file.as_ref().map(|f| f.addr()))
                        .filter(|h| self.recording_wanted(h) && crate::storage::blob_present_known(h) == Some(false))
                        .collect();
                    for h in recs {
                        crate::logf!("WAVE: sibling's recording {}… — fetching (waves held on this device)", hex::encode(&h[..4]));
                        self.core.attach_fetch(idx, &h);
                    }
                }
                let hints: Vec<i64> = fresh.iter().filter_map(|m| match m.reference { Some((crate::types::RefKind::FetchHint, t)) => Some(t), _ => None }).collect();
                for t in hints {
                    let hash = self.core.conv_of(idx).and_then(|v| v.messages.iter().find(|m| m.timestamp == t && !m.deleted).and_then(|m| m.file.as_ref().map(|f| f.addr())));
                    if let Some(h) = hash {
                        if crate::storage::blob_present_known(&h) != Some(true) {
                            crate::logf!("WAVE: fetch hint from a sibling — fetching recording {}…", hex::encode(&h[..4]));
                            self.core.attach_fetch(idx, &h);
                        }
                    }
                }
                let sigs: Vec<(crate::wave::signal::WaveSignal, i64, bool)> = fresh
                    .iter()
                    .filter_map(|m| m.wave_signal().map(|s| (*s, m.timestamp, m.is_outgoing)))
                    .collect();
                for (sig, ts, out) in sigs {
                    self.on_wave_signal(idx, sig, None, ts, true, out);
                }
            }
            // Persist the cursor off-thread (coalesced 13-byte record; the rows ride the coalescing message writer below).
            self.core.persist_conv_state_async(conv_pos);
            if !fresh.is_empty() {
                self.core.persist_messages_async(idx);
                // Gossip hop: anything genuinely fresh re-pushes to the OTHER online siblings (never back at the sender), so a message crosses the whole fleet even when only one device can reach its origin. Zero-fresh pages stop the echo.
                self.core.push_rows_to_siblings(idx, &fresh, Some(sender_pubkey.key));
            }
            // FLEET-FORWARD DRAIN (compose anywhere): outgoing UNDELIVERED rows arriving from a SIBLING are messages another device composed and forwarded — if THIS device can write the braid (locally woven, or lane-capable on replicated chains: per-device lanes), transmit them with their ORIGINAL timestamps (one row identity fleet-wide, so the friend's dedup + the delivered upgrade all cohere; a retransmit after a crash is re-ACKed harmlessly from the friend's stored ack_hash). Only FRESH rows drain — known rows were transmitted before or sit in the retransmit machinery. The origin usually transmits itself now; this drain is the DEAD-ORIGIN backstop (battery died between compose and delivery — the rows replicated, the origin's lane went silent, and this device re-serves them on ITS lane; the friend dedups the brief both-alive overlap).
            // ANSWER-BACK: the one live delivered push was lost and nothing else re-tells the origin (Nick's MacBook 2026-10-20: "re-serving 4 undelivered forward(s) for fd9bd0cc" ×42).
            // Pushed to every sibling, sender included: its merge upgrades monotonically, a sibling already holding the tick no-ops, so the echo ends in one hop.
            if !answer_back.is_empty() {
                crate::logf!("FLEET-HIST: {} re-served row(s) already delivered here — answering the delivered tick back", answer_back.len());
                self.core.push_rows_to_siblings(idx, &answer_back, None);
            }
            // Never on the alias alone: replicated chains make it look able to write the braid, but it sends a friend nothing itself (transmit_core); the sibling that forwarded the rows carries them.
            if from_sibling && !self.core.alias_alone() && (self.core.contacts[idx].chain_woven || self.core.lane_transmit_capable(idx)) {
                // KNOWN rows drain too when re-served undelivered with no live pending here: they reached us before we could transmit, and the fresh-only rule stranded them.
                let pending: crate::linear_map::SortedSet<i64> = self.core.contacts[idx]
                    .friendship_id
                    .and_then(|fid| self.core.friendship_chains.iter().find(|(id, _)| *id == fid))
                    .map(|(_, ch)| ch.pending_messages.iter().map(|m| m.eagle_time).collect())
                    .unwrap_or_default();
                let fwd: Vec<(String, i64, Option<(crate::types::RefKind, i64)>)> = fresh
                    .iter()
                    .chain(known_undelivered.iter().filter(|m| !pending.contains(&m.timestamp)))
                    // Never a WAVE row (2026-10-29, Nick's MacBook waving Josh): a wave belongs to the device that placed it — its offer's lane key is half the media secret, so a copy re-encrypted on THIS device's lane rang the friend first, left them a different key, and every media packet failed to open both ways. The origin sends its own; a wave's end row is minted by each fleet.
                    .filter(|m| m.is_outgoing && !m.delivered && m.wave_signal().is_none() && m.wave.is_none())
                    .map(|m| (m.content.clone(), m.timestamp, m.reference))
                    .collect();
                for (text, ts, re_ref) in fwd {
                    let bw = self.core.bridge_wire_for_row(idx, ts);
                    if self.core.chain_transmit(idx, &text, ts, re_ref, bw.as_ref()) {
                        crate::log("CHAT: fleet-forwarded row transmitted on the local chain");
                        // A row sent from here shows its sending state.
                        drawn.push(ts);
                    }
                }
            }
            // A frame only for a page that changed what the screen shows (`PairPageMerge::drawn`, held to the last frame by `ask_frame_for_rows`); the wave and alert paths above ask for their own.
            // Until 2026-11-22 every page with a new row was a whole frame, though a sibling back-filling a long conversation lands its rows far above the screen (the Pro idle in Jeff's: a 68-119 ms frame each second).
            self.ask_frame_for_rows(conv_pos, &drawn, completed);
        }
    }

    /// Is the human looking at this conversation on this device right now — the live alert's `looking` (the receive path): open here, the platform says it is seen, this device holds fleet attention, and it was touched recently.
    pub(super) fn looking_at(&self, conv_pos: usize) -> bool {
        let open = matches!(self.state, AppState::Conversation | AppState::ConversationPanel(_)) && self.core.active_conversation == self.core.conversations.get(conv_pos).map(|c| c.id());
        open && crate::platform::attended_here() && self.core.attention_is_ours() && self.last_poke.is_some_and(|t| t.elapsed() <= ATTENTION_RECENCY)
    }

    /// The frame a change to rows of the conversation at `conv_pos` asks for: its rows changed at the stamps `rows`, and its history line when `history_line` moved.
    /// On the open conversation the list lays out from its newest row up and its offset counts from there, so a row older than every row the last frame laid out (`ConvView`) sits wholly above the screen: nothing on it moves, and no frame is drawn.
    /// The ceiling that frame measured is then a floor of the true one (`msg_max_floor`), for the next frame to measure.
    /// A row landing among the rows on the screen moves the rows above it and nothing below, so the list from its top to the bottom of the newer row it lands under is owed a frame alone (`ring_damage`).
    /// A row at or after the newest walked (the strip's row and the rows below the screen), a row a walked row points at, or a list the walk read to its first row is a whole frame.
    /// The contacts list draws a conversation by its newest row alone, and the open conversation's panel counts its rows and shows its history line.
    pub(super) fn ask_frame_for_rows(&mut self, conv_pos: usize, rows: &[i64], history_line: bool) {
        let id = self.core.conversations[conv_pos].id();
        let open = self.core.active_conversation == Some(id);
        let whole = match (self.state.clone(), rows.iter().max().copied()) {
            (AppState::ConversationPanel(_), _) => open && (history_line || !rows.is_empty()),
            (_, None) => false,
            // Another conversation's rows are not on this one's screen (its unread and its alert ask for their own frames); the wave screen is drawn whole.
            (AppState::Conversation, _) if !open => self.wave_screen(),
            (AppState::Conversation, Some(newest)) => {
                // What the rows did to the screen the last frame drew: None when they changed the whole of it, Some(None) when nothing on it, Some(the box) when the rows of that box alone.
                let moved: Option<Option<PixelRect>> = self.conv_view.as_ref().filter(|v| v.id == id && !v.reached_first && !rows.iter().any(|t| v.refs.contains(t))).and_then(|v| {
                    // The walk laid out one row at least (the render keeps no view of an empty one), newest first.
                    let top = v.walked.last().expect("a view holds a row").0;
                    if newest >= v.walked[0].0 {
                        None
                    } else if newest < top {
                        Some(None)
                    } else {
                        // The oldest walked row newer than every changed row: the rows from its band's bottom down keep their pixels.
                        // It sits below a walked row no newer than `newest`, whose band reaches the screen, so its own bottom is inside the list.
                        let under = v.walked.iter().take_while(|(t, _)| *t > newest).last().expect("the newest walked row is newer");
                        Some(Some(PixelRect::new(v.list.x0, v.list.y0, v.list.x1, under.1 as usize)))
                    }
                });
                match moved {
                    None => true,
                    Some(None) => {
                        self.msg_max_floor = true;
                        false
                    }
                    Some(Some(r)) => {
                        if !self.ring_damage.contains(&r) {
                            self.ring_damage.push(r);
                        }
                        self.core.note_redraw();
                        false
                    }
                }
            }
            (AppState::Ready, Some(_)) => {
                let newest = self.core.conversations[conv_pos].messages.iter().filter(|m| !m.is_control() && !m.deleted).map(|m| m.timestamp).max();
                rows.iter().any(|t| newest.is_none_or(|n| *t >= n))
            }
            _ => true,
        };
        if whole {
            self.core.mark_dirty();
        }
    }

}

impl super::app_core::Core {
    /// Who a conversation's alert speaks as, any size: a pair's friend by name and relationship digest, a group by its title and its id — so one conversation sounds the same on every device.
    fn alert_voice(&self, id: crate::types::ConversationId) -> (String, [u8; 32]) {
        let us = self.own_party_id().unwrap_or([0u8; 32]);
        if let Some(ci) = self.pair_contact_of(id) {
            return (self.contacts[ci].display_name(), relationship_digest(&self.contacts[ci].handle_hash, &us));
        }
        let title = self.roster_id_of(id).and_then(|gid| self.molecule_rosters.iter().find(|(g, _)| *g == gid)).map(|(_, r)| r.display_title()).unwrap_or_else(|| tr(Msg::ConversationTitle).into_owned());
        (title, relationship_digest(id.as_bytes(), &us))
    }

    /// ONE summary chirp for a batch of undischarged rows, then flag them notified, in any conversation. The shared mechanics behind the sibling-merge catch-up and the claim drop-sweep — never a per-row storm. No-ops on an empty batch. (The digest excludes flags, so flagging live rows needs no invalidation.)
    pub(super) fn summary_chirp_and_flag(&mut self, conv_pos: usize, undischarged: &[i64]) {
        if undischarged.is_empty() {
            return;
        }
        let Some(id) = self.conversations.get(conv_pos).map(|v| v.id()) else {
            return;
        };
        // A muted group discharges silently, as its live rows do.
        let muted = self.roster_id_of(id).is_some_and(|gid| self.molecule_muted(&gid));
        // The chirp seed voices the Android alert; desktop notifications have no chirp.
        #[cfg(target_os = "android")]
        let (sender_name, chirp_seed) = self.alert_voice(id);
        #[cfg(not(target_os = "android"))]
        let (sender_name, _) = self.alert_voice(id);
        crate::logf!("NOTIFY: batch of {} undischarged row(s) from {} — one summary alert", undischarged.len(), sender_name);
        let summary = tr(Msg::NewMessages(undischarged.len())).into_owned();
        let batch_hp = *blake3::hash(&undischarged[0].to_le_bytes()).as_bytes();
        #[cfg(target_os = "android")]
        if !muted {
            crate::platform::jni_android::notify_new_message(&batch_hp, &chirp_seed, &sender_name, &summary, Some(*id.as_bytes()));
        }
        #[cfg(not(target_os = "android"))]
        {
            if !muted {
                crate::platform::desktop_notify::notify_new_message(&batch_hp, &sender_name, &summary, Some(*id.as_bytes()));
            }
        }
        if let Some(conv) = self.conversations.get_mut(conv_pos) {
            for m in conv.messages.iter_mut() {
                if undischarged.contains(&m.timestamp) {
                    m.notified = true;
                }
            }
        }
    }

    /// CATCH-UP SUMMARY (2026-07-23 design), any size: a sibling batch carrying rows NOBODY flagged means the whole fleet was offline when they landed — alert duty was never discharged. ONE summary chirp for the batch, then flag every one; rows arriving pre-flagged stay silent.
    /// ONE ALERT PER CATCH-UP, NOT PER PAGE (field 2026-09-24): while the walk is still running the rows ride UNFLAGGED in the walk's pending alert, so a walk that dies mid-way re-collects them next time; the summary fires on the page that finishes the walk, whoever sent it.
    /// A live sibling push carries no walk, so it falls thru to the immediate alert.
    /// Returns whether rows were flagged (the caller persists them).
    pub(super) fn catch_up_alert(&mut self, conv_pos: usize, fresh: &[crate::types::ChatMessage], from_sibling: bool) -> bool {
        let undischarged: Vec<i64> = if from_sibling { fresh.iter().filter(|m| !m.notified && !m.is_outgoing && !m.is_control()).map(|m| m.timestamp).collect() } else { Vec::new() };
        let mid_walk = self.conversations[conv_pos].history_recovery.as_ref().is_some_and(|r| !r.complete);
        if mid_walk {
            if let Some(rec) = self.conversations[conv_pos].history_recovery.as_mut() {
                rec.pending_alert.extend(undischarged);
            }
            return false;
        }
        let mut batch = self.conversations[conv_pos].history_recovery.as_mut().map(|r| std::mem::take(&mut r.pending_alert)).unwrap_or_default();
        batch.extend(undischarged);
        batch.sort_unstable();
        batch.dedup();
        self.summary_chirp_and_flag(conv_pos, &batch);
        !batch.is_empty()
    }

    /// DROP-SWEEP: when a focus claim drops (retraction received, holder's presence void, or the ball stolen from the claim holder), any rows THIS device suppressed while honoring that claim are still undischarged — chirp them ONCE and flag, in any conversation the token names. The scan is bounded below by the claim's own osc (suppression-by-claim can only have happened while the claim stood; an unbounded scan would summary-ding ancient anomalies). No-ops when nothing was suppressed — the steady state.
    pub(super) fn sweep_undischarged(&mut self, conversation_token: [u8; 32], min_osc: i64) {
        let Some(conv_id) = self.conversation_for_token(&conversation_token) else {
            return;
        };
        if self.pair_contact_of(conv_id).is_some_and(|ci| self.contacts[ci].is_sibling) {
            return;
        }
        let Some(conv_pos) = self.conversations.iter().position(|c| c.id() == conv_id) else {
            return;
        };
        let undischarged: Vec<i64> = self.conversations[conv_pos].messages.iter().filter(|m| !m.notified && !m.is_outgoing && m.timestamp >= min_osc && !m.is_control()).map(|m| m.timestamp).collect();
        if undischarged.is_empty() {
            return;
        }
        crate::logf!("NOTIFY: claim dropped with {} suppressed row(s) in the crossing window — sweeping", undischarged.len());
        self.summary_chirp_and_flag(conv_pos, &undischarged);
        self.persist_conversation_async(conv_id);
    }
}

impl PhotonApp {

    pub(super) fn drain_avatar_downloads(&mut self) {
        let mut wanted_from_siblings: Vec<[u8; 32]> = Vec::new();
        while let Ok(result) = self.core.avatar_dl_rx.try_recv() {
            // PREFERRED-NAME adoption first (independent of pixels — a blob can carry a name while the picture fails to decode). Self: the wall blob is the reinstall heal — write the recovered name into fstate iff local profile.name is BLANK (a set name always outranks the recovered copy; never clobber). Contact: the name came sealed under the pin THEY handed us, so adopt it into published_name like the pong slot does.
            if let Some(name) = result.name.clone().filter(|n| !n.is_empty()) {
                match result.owner {
                    None => {
                        let blank = self
                            .core
                            .fleet_settings
                            .as_ref()
                            .and_then(|fs| fs.effective("profile.name"))
                            .and_then(crate::storage::fleet_settings::as_text)
                            .map_or(true, |n| n.is_empty());
                        // A signed record of our name in the fleet settings is newer testimony than the wall blob's unsigned slot: the blob only heals a fleet that holds neither.
                        let signed = self.core.fleet_settings.as_ref().and_then(|fs| fs.effective(super::app_core::Core::own_record_key(fgtw::profile::Field::Name))).is_some();
                        if blank && !signed {
                            crate::logf!("Avatar: preferred name recovered from the wall blob (\"{}\") — restoring into fstate", name);
                            self.core.settings_set("profile.name", vsf::VsfType::x(name));
                            self.publish_profile_name();
                            self.core.mark_dirty();
                        }
                    }
                    Some(owner_hp) => {
                        if let Some(pos) = self
                            .core
                            .contacts
                            .iter()
                            .position(|c| !c.is_sibling && c.handle_proof == owner_hp)
                        {
                            // The blob's name slot is unsigned and as old as the last upload, so it never overwrites a name its owner signed (FLOWS.md "Profile" P1).
                            if self.core.contacts[pos].published_name != name && !self.core.contacts[pos].holds_record(fgtw::profile::Field::Name) {
                                self.core.contacts[pos].published_name = name;
                                self.core.contacts[pos].published_name_dirty = true;
                                self.core.mark_dirty();
                            }
                        }
                    }
                }
            }
            let Some(vsf_rgb) = result.pixels else {
                // A friend's picture found nowhere here: our own devices may still hold it (want_avatar_from_siblings, once a session).
                if let Some(hp) = result.owner {
                    wanted_from_siblings.push(hp);
                }
                // Own-avatar decode failed (poisoned vault bytes) — arm the FGTW recovery the old synchronous load fired inline. Only the boot decode worker sends owner-None with no pixels (the recover worker sends success only), so this can't loop.
                if result.owner.is_none() && result.name.is_none() {
                    if let Some(seed) = self.core.messenger_root() {
                        self.core.self_avatar_recover_pending = Some(seed);
                    }
                }
                continue;
            };
            let display = crate::ui::colour_convert::vsf_rgb_to_bt2020(&vsf_rgb);
            // `owner: None` = our OWN avatar (boot vault decode, or recovered from FGTW after a local clear). Install it as the device avatar and invalidate the scaled cache so the Ready screen repaints it.
            let Some(owner_hp) = result.owner else {
                self.device_avatar_pixels = Some(display);
                self.own_avatar_row = None;
                self.device_avatar_scaled = None;
                self.device_avatar_scaled_diameter = 0;
                // The picture is drawn on the Ready screen (and on ferros the orb, which update_orb rebuilds from it): a frame is owed.
                self.core.mark_dirty();
                crate::log("Avatar: own avatar installed (async vault load / recovery)");
                continue;
            };
            if let Some(contact) = self
                .core
                .contacts
                .iter_mut()
                .find(|c| !c.is_sibling && c.handle_proof == owner_hp)
            {
                contact.avatar_pixels = Some(display);
                contact.avatar_scaled = None; // force rebuild at the current diameter on next render
                contact.avatar_scaled_diameter = 0;
                // The row draws it: a frame is owed.
                self.core.scene_dirty = true;
                super::RedrawAsk::here().note(&mut self.core.redraw_why, &mut self.core.frame_why);
                // An install changes what the vault holds — drop the sweep's remembered probes (one re-probe each, rare edge).
                self.avatar_probe_cache.clear();
                // And what the faces value holds of this friend (front.rs).
                self.faces_dirty = true;
                // And the copies scaled for the groups' pies.
                self.pie_faces.clear();
                crate::logf!(
                    "Avatar: installed peer avatar for {}",
                    crate::fp(&contact.handle_proof)
                );
            }
        }
        for hp in wanted_from_siblings {
            self.core.want_avatar_from_siblings(hp);
        }
    }

}

impl super::app_core::Core {
    /// Drain the nunc-time clock verdict. A consensus offset beyond ±`CLOCK_OFF_THRESHOLD_SECS` raises the amber "clock off" banner (`clock_off`); within threshold clears it. An `Unavailable` result (we couldn't reach consensus) is NOT an anomaly — we leave the banner as-is rather than claiming the clock is fine. This is warn-only: the system clock is never corrected.
    pub(super) fn drain_clock_check(&mut self) {
        /// How far off the system clock must be before we warn, in oscillations (30 s — well past ordinary NTP jitter and nunc's own half-width, so the banner means a real problem). The BANNER is about the human's clock; photon's own ordering no longer depends on it.
        const CLOCK_OFF_THRESHOLD_OSC: i64 = 30 * crate::OSC_PER_SEC;

        while let Ok(result) = self.clock_check_rx.try_recv() {
            match result {
                crate::network::ClockCheckResult::Ok {
                    offset_osc,
                    confidence_osc,
                    local_osc,
                    sources_used,
                    sources_queried,
                    exchanges,
                } => {
                    let ms = |o: i64| o * 1000 / crate::OSC_PER_SEC;
                    crate::logf!(
                        "Clock: nunc consensus offset = {} ms (±{} ms, {}/{} sources)",
                        ms(offset_osc),
                        ms(confidence_osc),
                        sources_used,
                        sources_queried
                    );
                    // THE load-bearing use (Nick's mandate, 2026-09-03): the verdict becomes photon's time base, so message stamps are comparable across devices whatever each OS clock believes. Never corrects the system clock — that belongs to the human.
                    // The precise exchanges feed TrueClock's fit (offset AND rate); a draw with none (HTTPS only) falls back to the consensus as one wide exchange. A live wave never sees a step — the fit slews (docs/lock.md §4.3).
                    if exchanges.is_empty() {
                        crate::network::time_base::adopt(offset_osc, confidence_osc, local_osc);
                    } else {
                        crate::network::time_base::feed(&exchanges, self.active_wave.is_some());
                    }
                    self.clock_consensus = Some((offset_osc, confidence_osc));
                    // WHY/PROOF: `offset_osc` is the time servers' consensus — `i64::MIN.abs()` wraps negative and would hide the banner; unsigned_abs is exact.
                    self.clock_off = if offset_osc.unsigned_abs() > CLOCK_OFF_THRESHOLD_OSC as u64 {
                        crate::logf!("Clock: system clock off by {} ms — raising banner (warn only, not corrected)", ms(offset_osc));
                        Some(offset_osc)
                    } else {
                        None
                    };
                }
                crate::network::ClockCheckResult::Unavailable(why) => {
                    crate::logf!("Clock: consensus unavailable ({}) — banner unchanged", why);
                }
            }
        }
    }

    /// Kick a one-shot fleet-inbox drain off-thread (blocking HTTPS). Pulls this identity's pending worker-observed events (bind-attempt alerts) and posts them over `inbox_check_tx`; `drain_fleet_inbox` surfaces them on a later tick. No-op without a handle_proof + device key (not yet attested).
    pub(super) fn spawn_inbox_drain(&self) {
        // The fleet's inbox is fleet work (bind-attempt alerts for the fleet's members): Photon on the alias alone is no member, and on ferros the identity service holds that inbox ("INBOX: drain failed: no fgtw.org from ferros", 2026-11-14).
        if self.photon_keys.as_ref().is_some_and(|k| k.legacy_seed.is_none()) {
            return;
        }
        if let (Some(hp), Some(kp), tx) = (
            self.our_handle_proof(),
            self.device_keypair.clone(),
            self.inbox_check_tx.clone(),
        ) {
            std::thread::spawn(move || {
                match crate::network::fgtw::inbox_drain_blocking(&kp, &hp) {
                    Ok(events) if !events.is_empty() => {
                        crate::log_err!(tx.send(events), "the inbox events to the UI thread");
                    }
                    Ok(_) => {}
                    Err(e) => crate::logf!("INBOX: drain failed: {}", e),
                }
            });
        }
    }

    /// Drain any pulled fleet-inbox events and surface them as an event-shown notice (interaction-cleared, never timed). A `bind_attempt` renders "someone tried to enrol one of your devices"; if the attempted-into handle_proof matches a known contact, name it — that's the case that distinguishes an insider or your own fumble from an anonymous thief (docs/fleet-inbox.md).
    pub(super) fn drain_fleet_inbox(&mut self) {
        // Collect first so the rx borrow is released before we touch self.contacts / self.ready_toast.
        let batches: Vec<Vec<crate::network::fgtw::FleetInboxEvent>> =
            self.inbox_check_rx.try_iter().collect();
        for events in batches {
            let mut bind_attempts = 0usize;
            let mut named: Option<String> = None;
            for ev in &events {
                crate::logf!(
                    "INBOX: {} — device {} attempted-by {}",
                    ev.kind,
                    crate::fp(&ev.device),
                    crate::fp(&ev.attempted_by)
                );
                if ev.kind == "bind_attempt" {
                    bind_attempts += 1;
                    if named.is_none() {
                        named = self
                            .contacts
                            .iter()
                            .find(|c| c.handle_proof == ev.attempted_by)
                            .map(|c| c.display_name());
                    }
                }
            }
            if bind_attempts > 0 {
                self.say(
                    tr(Msg::EnrolAttempts { n: bind_attempts, fleet_owner: named.as_deref() })
                        .into_owned(),
                );
            }
        }
    }

    /// Recover the device's OWN avatar from the wall after a local clear (the vault load returned nothing). Needs the PIN — that is what addresses and decrypts the published copy — so it no-ops until settings carry one, and the tick retries. Off-thread (blocking FGTW round-trip); the result comes back over avatar_dl_tx with an EMPTY handle, which drain_avatar_downloads routes into device_avatar_pixels.
    pub(super) fn spawn_self_avatar_recover(&self, identity_seed: [u8; 32]) -> bool {
        let Some(storage) = self.storage.as_ref().map(Arc::clone) else {
            return false;
        };
        // First our fleet-key scoped slot, signed by one of our own devices; then (RETIRE photon 0.133) the pin-addressed wall copy.
        let (fleet_key, pin) = (self.fleet_key_cached(), self.ensure_avatar_pin_readonly());
        if fleet_key.is_none() && pin.is_none() {
            return false;
        }
        let own_devices = self.own_fleet_devices();
        let tx = self.avatar_dl_tx.clone();
        #[cfg(not(target_os = "android"))]
        let proxy = self.event_proxy.clone();
        std::thread::spawn(move || {
            let scoped = fleet_key.and_then(|fk| crate::ui::avatar_scoped::recover_own(fk, &identity_seed, &own_devices, &storage));
            let (pixels, name) = match (scoped, pin) {
                (Some(px), _) => (Some(px), None),
                (None, Some(pin)) => crate::ui::avatar::recover_own_avatar_from_wall(&identity_seed, &pin, &storage),
                (None, None) => (None, None),
            };
            if pixels.is_some() || name.is_some() {
                crate::log_err!(tx.send(crate::ui::avatar::AvatarDownloadResult {
                    owner: None, // self
                    pixels,
                    name,
                }), "the recovered own avatar to the UI thread");
                #[cfg(not(target_os = "android"))]
                if let Some(p) = proxy.as_ref() {
                    super::wake_ui(p);
                }
            }
        });
        true
    }

    /// ACK every friend row in `rows` whose frame is still waiting in this conversation's gap buffer: the row's content is held now (a history page, a sibling's page), so the sender may stop retrying it.
    /// The ACK carries a stand-in hash (`stand_in_ack_hash`), which never equals the frame's own hash, so the sender clears that one row and implies nothing about any other (process_ack_by).
    /// The frame itself stays buffered so the lane can still follow it when its predecessor lands.
    pub(super) fn ack_rows_waiting_in_gap(&mut self, ci: usize, token: &[u8; 32], rows: &[crate::types::ChatMessage]) {
        let Some(chains) = self.friendship_chains.iter().find(|(_, c)| c.conversation_token == *token).map(|(_, c)| c) else {
            return;
        };
        let mut acks: Vec<AckRequest> = Vec::new();
        let relay_to = self.contacts.get(ci).map(|c| c.relay_device_list()).unwrap_or_default();
        for m in rows.iter().filter(|m| !m.is_outgoing) {
            let stand_in = stand_in_ack_hash(m);
            for (addr, device) in chains.gap_waiting_for(m.timestamp) {
                acks.push(AckRequest { peer_addr: addr, recipient_pubkey: device, conversation_token: *token, acked_eagle_time: m.timestamp, plaintext_hash: stand_in, relay_to: relay_to.clone() });
            }
        }
        let Some(checker) = self.status_checker.as_ref() else {
            return;
        };
        for a in acks {
            crate::logf!("CHAT: ACKed eagle_time {} to device {} with a stand-in hash — its row arrived by page while the frame waits in the gap buffer", a.acked_eagle_time, crate::fp(&a.recipient_pubkey));
            checker.send_ack(a);
        }
    }
}

/// The stand-in an ACK carries for a row we hold but did not place from this frame (it came by a page): a hash of the row's ONE typed identity (`ident_typed`), never of the text's own bytes.
/// It can never equal the frame's hash (that one covers the random pad), so the sender reads it as "row held, this frame not placed": it clears that one row and implies nothing about any other (process_ack_by).
pub(super) fn stand_in_ack_hash(m: &crate::types::ChatMessage) -> [u8; 32] {
    *blake3::hash(&m.ident_bytes()).as_bytes()
}

/// Which era the friend is on, between ours and a sibling's pushed one (2026-11-01, Nick's fleet and Emma): `Some(true)` adopt the incoming, `Some(false)` refuse it, `None` no evidence either way (the era order decides).
/// The friend's own devices' advertisements are the evidence: an era they are on outranks one they are not, whatever the genesis says.
fn friend_era_verdict(ours: Option<u32>, incoming: Option<u32>, friend: &[u32]) -> Option<bool> {
    let on = |t: Option<u32>| t.is_some_and(|t| friend.contains(&t));
    match (on(ours), on(incoming)) {
        (true, false) => Some(false),
        (false, true) => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::friend_era_verdict;

    /// The 2026-11-01 split: Emma on 43e74c1d, the desktop on it too, the phone pushing an era she never confirmed — refused; the phone, behind, takes hers whatever its genesis; no word from her leaves it to the order.
    #[test]
    fn the_friend_s_era_outranks_the_order() {
        let emma = [0x43e7_4c1d];
        assert_eq!(friend_era_verdict(Some(0x43e7_4c1d), Some(0xd01a_68b6), &emma), Some(false));
        assert_eq!(friend_era_verdict(Some(0x80dc_4dcf), Some(0x43e7_4c1d), &emma), Some(true));
        assert_eq!(friend_era_verdict(Some(0x80dc_4dcf), Some(0xd01a_68b6), &emma), None);
        assert_eq!(friend_era_verdict(Some(0x43e7_4c1d), Some(0xd01a_68b6), &[]), None);
        assert_eq!(friend_era_verdict(Some(0x43e7_4c1d), Some(0xd01a_68b6), &[0x43e7_4c1d, 0xd01a_68b6]), None, "a friend on both (two of its devices split) gives no evidence");
    }
}

/// A `diam`-square VSF RGB face (a 256² avatar, or a gradient placeholder) as the orb's icon: α+darkness packed, exactly the brand orb's format, so the chrome renders it thru the identical pipeline.
fn orb_icon_of(src: &[u8], diam: usize) -> fluor::host::icon::Icon {
    let pixels: Vec<u32> = src.chunks_exact(3).map(|p| 0xFF00_0000 | (((255 - p[0]) as u32) << 16) | (((255 - p[1]) as u32) << 8) | ((255 - p[2]) as u32)).collect();
    fluor::host::icon::Icon { width: diam as u32, height: diam as u32, pixels }
}

/// The compose bar's rest above whatever it is lifted off (the frame's bottom, the keyboard, the safe circle's floor), in layout units: the layout pass and the render share it.
pub(super) const COMPOSE_MARGIN: f32 = 0.8;

impl super::app_core::Core {
    /// Our gradient's seed, from our public handle proof: the session's on the desktop and Android, PhotonKeys' on ferros, where there is no session; 0 before either.
    fn own_gradient_seed(&self) -> u64 {
        self.session.as_ref().map(|s| s.handle_proof).or(self.photon_keys.as_ref().map(|k| k.handle_proof)).map(|p| proof_gradient_seed(&p)).unwrap_or(0)
    }
}

/// The compose bar's size: its resting (one-line) height, its text's size, its side margin, and how tall it may grow as lines are typed.
/// It scales with the unit like everything else, at every zoom and on every host: the bar a 1.8-unit strip in the page's font, never shrunk for room; when room runs short the message list gives up its space and scrolls.
/// On a safe circle (ferros) the box is the bar's own height, its text sized from the unit (`bar_h / ONE_LINE`), where elsewhere it takes the page's font (the launch box's, which outgrows the unit at 400%: there it stood three times the bar's height and left the list no room with the keyboard up).
/// The side margin is the unit off a safe circle; on one (ferros) it is the margin at 100% at every zoom (`compose_side`), so the bar spans the width less the same margin as at 100%. Growth stops at a third of the frame, and on a safe circle at half the room the list has between the name under the orb and the bar's floor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ComposeFit {
    pub bar_h: f32,
    pub font: f32,
    pub side: f32,
    pub grow_to: f32,
}

impl ComposeFit {
    /// For a frame `buf_w × buf_h`, the layout unit `unit` (ReadyLayout's), the span unit `span_unit` (`span · ru / 32`, the orb's), the bar's lift off the bottom `lift` (`bottom_lift`) and the page's font `font`.
    pub fn compute(buf_w: usize, buf_h: usize, unit: f32, span_unit: f32, lift: f32, font: f32) -> Self {
        let h = buf_h as f32;
        let fit = ComposeFit { bar_h: unit * 1.8, font, side: compose_side(buf_w, buf_h, unit), grow_to: h / 3. };
        match crate::ui::safe_circle() {
            None => fit,
            Some(c) => {
                let orb = crate::ui::safe_layout::OrbLayout::compute(&c, buf_w as f32, span_unit);
                // The list's room: from its top (render: under the name hung from the orb) to the bar's bottom.
                let free = (h - lift - unit * COMPOSE_MARGIN) - (orb.orb_bottom() + unit * 1.25);
                ComposeFit { font: fit.bar_h / ONE_LINE, grow_to: free / 2., ..fit }
            }
        }
    }
}

/// fluor's MultiTextbox at one line: a row of 1.4 fonts and 0.45 of padding above and below.
const ONE_LINE: f32 = 1.4 + 2. * 0.45;

/// The compose bar's side margin: the unit off a safe circle; on one (ferros) the unit at 100% whatever the zoom, so the bar is as wide at 400% as at 100%.
pub(super) fn compose_side(buf_w: usize, buf_h: usize, unit: f32) -> f32 {
    match crate::ui::safe_circle() {
        Some(_) => crate::ui::ready_layout::ReadyLayout::compute(buf_w, buf_h, 1.).unit_height,
        None => unit,
    }
}

/// Who has been asked for our own picture (want_own_avatar_from_siblings), and at which fleet `profile.avatar_ts`.
/// With no picture held, each sibling that can answer is asked once per coming online: one dropped from the online set is forgotten, so its next online edge asks it again (an ask once a session went unanswered on the Pro 2026-11-18 and was never repeated).
/// With a picture held (Photon on the alias alone), only a moved stamp asks, and then every sibling online.
#[derive(Default)]
pub(super) struct OwnAvatarAsk {
    /// The stamp the asks below were made at; None = never asked.
    stamp: Option<Option<i64>>,
    /// The siblings asked at that stamp and online ever since.
    devices: Vec<[u8; 32]>,
}

impl OwnAvatarAsk {
    /// The siblings to ask now, of `online` (those online that can answer), at stamp `ts`, `holding` a picture or not.
    pub(super) fn targets(&mut self, ts: Option<i64>, holding: bool, online: &[[u8; 32]]) -> Vec<[u8; 32]> {
        if self.stamp != Some(ts) {
            return online.to_vec();
        }
        if holding {
            return Vec::new();
        }
        self.devices.retain(|d| online.contains(d));
        online.iter().filter(|d| !self.devices.contains(d)).copied().collect()
    }

    /// Note that `sibs` were asked at stamp `ts`.
    pub(super) fn asked(&mut self, ts: Option<i64>, sibs: &[[u8; 32]]) {
        if self.stamp != Some(ts) {
            self.stamp = Some(ts);
            self.devices.clear();
        }
        self.devices.extend_from_slice(sibs);
    }
}

/// What one history page did to a pair conversation's rows (`merge_pair_page_rows`).
pub(super) struct PairPageMerge {
    /// Rows the page brought that were new here, and rows it upgraded (persisted and gossiped by the caller).
    pub(super) fresh: Vec<crate::types::ChatMessage>,
    /// A sibling re-served these as undelivered while we hold them delivered: answered back, or the origin re-serves them every backstop forever.
    pub(super) answer_back: Vec<crate::types::ChatMessage>,
    /// A sibling re-served these and we hold them undelivered too: drain candidates beyond the fresh rows.
    pub(super) known_undelivered: Vec<crate::types::ChatMessage>,
    /// The stored names of each file row the page tombstoned, for the caller to shred off the UI thread.
    pub(super) shred: Vec<Vec<[u8; 32]>>,
    /// The stamps of the rows that draw differently now: a row new or upgraded, or our own row newly held by a sibling (its delivery ladder).
    /// A page that held nothing new (the history walk's every page from a sibling that already gave us all of it) changes nothing drawn and asks for no frame (the Pro 2026-11-21: one whole frame per such page).
    /// A page of rows older than the screen's changes nothing drawn either: `ask_frame_for_rows` holds these stamps to what the last frame showed.
    pub(super) drawn: Vec<i64>,
}

/// Merge a history page's rows into a pair conversation, to OUR perspective.
pub(super) fn merge_pair_page_rows(conv: &mut crate::types::Conversation, rows: &[crate::network::history_pages::HistoryRow], from_sibling: bool) -> PairPageMerge {
    let mut fresh: Vec<crate::types::ChatMessage> = Vec::new();
    let mut answer_back: Vec<crate::types::ChatMessage> = Vec::new();
    let mut known_undelivered: Vec<crate::types::ChatMessage> = Vec::new();
    let mut shred: Vec<Vec<[u8; 32]>> = Vec::new();
    let mut replicated: Vec<i64> = Vec::new();
    // Merge to OUR perspective: friend pages flip direction (their outgoing = our incoming); sibling pages ride verbatim (same identity, their flags ARE ours). Friend-recovered outgoing is delivered by definition (the friend has it); dedup on (timestamp, content) against what we already hold.
    // Index existing rows ONCE by (timestamp, identity-hash) — each row is an O(1) lookup; inserts are deferred so the indices stay valid thru the upgrade pass.
    let row_hash = |ident: &[u8]| -> u64 {
        u64::from_le_bytes(
            blake3::hash(ident).as_bytes()[..8]
                .try_into()
                .unwrap(),
        )
    };
    let mut existing_idx: crate::linear_map::SortedMap<(i64, u64), usize> =
        crate::linear_map::SortedMap::with_capacity(conv.messages.len());
    for (i, m) in conv.messages.iter().enumerate() {
        existing_idx
            .entry((m.timestamp, row_hash(&m.ident_bytes())))
            .or_insert(i);
    }
    let mut to_insert: Vec<crate::types::ChatMessage> = Vec::new();
    let mut tombstoned_in_merge = false;
    for row in rows {
        // Control rows cross ONLY between our own devices, and only the kinds that are fleet business (a wave signal stops our other devices' rings); a friend's page never carries one.
        if row.control.as_ref().is_some_and(|c| !from_sibling || c.wave().is_none()) || crate::types::row_control::is_legacy_prefixed(&row.content) {
            continue;
        }
        let row_ident = crate::types::row_control::ident_typed(&row.content, row.control.as_ref(), row.file.as_ref());
        let (is_outgoing, delivered, recovered) = if from_sibling {
            (row.sender_outgoing, row.delivered, false)
        } else {
            (!row.sender_outgoing, !row.sender_outgoing, true)
        };
        // O(1) existence check; the exact content compare confirms the hit (guards the astronomically-rare 8-byte-hash + exact-timestamp collision).
        let hit = existing_idx
            .get(&(row.timestamp, row_hash(&row_ident)))
            .copied()
            .filter(|&i| conv.messages[i].ident_bytes() == row_ident);
        if let Some(i) = hit {
            // Delivered AND deleted are monotonic (true wins): a copy that saw the ACK — or the tombstone — upgrades ours. Upgraded rows ride `fresh` (persist + gossip) but are NOT re-inserted.
            let existing = &mut conv.messages[i];
            let mut upgraded = false;
            if delivered && !existing.delivered && existing.is_outgoing == is_outgoing {
                existing.delivered = true;
                upgraded = true;
            }
            // REPLICATED edge: a fold-trusted sibling page carrying our own outgoing row back is proof the sibling holds it durably. Runtime state — no gossip/persist churn (delivered outranks it).
            if from_sibling && existing.is_outgoing && is_outgoing {
                // Drawn: the row's delivery ladder moves from sending to replicated, once.
                if !existing.replicated {
                    existing.replicated = true;
                    replicated.push(existing.timestamp);
                }
            }
            if from_sibling && existing.is_outgoing && is_outgoing && !delivered {
                if existing.delivered {
                    answer_back.push(existing.clone());
                } else {
                    known_undelivered.push(existing.clone());
                }
            }
            if row.deleted && !existing.deleted {
                existing.deleted = true;
                tombstoned_in_merge = true; // drops a row from the syncable set (inserts self-invalidate; this upgrade path doesn't)
                if let Some(names) = existing.file.as_ref().map(|f| f.stored_names()) {
                    // Off-thread like the local delete (2026-09-12), by the caller: a chunked blob's shred is many vault commits the UI thread doesn't owe; every name a copy can rest under goes (`AttachRef::stored_names`).
                    shred.push(names);
                }
                upgraded = true;
            }
            // Reference is origin-written row identity — a copy that arrived thru a pre-feature route regains it here (monotonic, never un-set).
            if existing.reference.is_none() {
                if let Some(r) = row.reference.and_then(|(k, t)| {
                    crate::types::RefKind::from_wire(k).map(|k| (k, t))
                }) {
                    existing.reference = Some(r);
                    upgraded = true;
                }
            }
            // Marks upgrade: a page carrying link marks enriches a plain copy of the same row (content is the identity, so validation against ours is validation against theirs).
            if existing.marks.is_empty() && !row.marks.is_empty() {
                let v = crate::types::valid_marks(&existing.content, &row.marks);
                if !v.is_empty() {
                    existing.marks = v;
                    upgraded = true;
                }
            }
            // Wave fields fold by rank / max / adopt-once — the same rule the live insert path applies.
            {
                let before = (existing.wave, existing.envelope.len());
                crate::types::merge_wave_fields(
                    existing,
                    row.wave.and_then(|(o, s)| crate::types::WaveOutcome::from_wire(o).map(|outcome| crate::types::WaveInfo { outcome, secs: s, beam: row.wave_beam })),
                    &row.envelope,
                );
                if (existing.wave, existing.envelope.len()) != before {
                    upgraded = true;
                }
            }
            // Attachment fields adopt-once: a page carrying the typed kind / preview enriches a copy that lacks them (content is the identity).
            if existing.attach.is_none() {
                if let Some((k, w, h, ph)) = row.attach {
                    if let Some(kind) = crate::types::AttachKind::from_wire(k) {
                        existing.attach = Some(crate::types::AttachMeta { kind, dims: (w > 0 && h > 0).then_some((w, h)), preview_hash: ph });
                        upgraded = true;
                    }
                }
            } else if let (Some(a), Some((_, _, _, Some(ph)))) = (existing.attach.as_mut(), row.attach) {
                if a.preview_hash.is_none() {
                    a.preview_hash = Some(ph);
                    upgraded = true;
                }
            }
            if existing.preview.is_empty() && !row.preview.is_empty() && row.preview.len() <= crate::types::MICRO_PREVIEW_MAX_BYTES {
                existing.preview = row.preview.clone();
                upgraded = true;
            }
            if row.star_osc.unsigned_abs() > existing.star_osc.unsigned_abs() {
                existing.star_osc = row.star_osc;
                upgraded = true;
            }
            // Who holds our row is OUR fleet's knowledge: only a sibling's page carries it (a friend's page describes their copy).
            if from_sibling && crate::types::merge_delivered_to(&mut existing.delivered_to, &row.delivered_to) {
                upgraded = true;
            }
            if existing.author.is_none() && row.author.is_some() {
                existing.author = row.author;
                upgraded = true;
            }
            if upgraded {
                fresh.push(existing.clone());
            }
            continue;
        }
        to_insert.push(crate::types::ChatMessage {
            star_osc: row.star_osc,
            author: row.author,
            content: row.content.clone(),
            timestamp: row.timestamp,
            is_outgoing,
            delivered,
            ack_hash: None,
            recovered,
            // Sibling pages carry OUR fleet's discharged-alert flag; a FRIEND page's flag is THEIR fleet's state — recovered history is always silent here (the catch-up summary in the sibling drain is the one place an unnotified batch may ding once).
            notified: if from_sibling { row.notified } else { true },
            deleted: row.deleted,
            
            reference: row
                .reference
                .and_then(|(k, t)| crate::types::RefKind::from_wire(k).map(|k| (k, t))),
            replicated: from_sibling && row.sender_outgoing,
            marks: crate::types::valid_marks(&row.content, &row.marks),
            wave: row.wave.and_then(|(o, s)| crate::types::WaveOutcome::from_wire(o).map(|outcome| crate::types::WaveInfo { outcome, secs: s, beam: row.wave_beam })),
            envelope: row.envelope.clone(),
            attach: row.attach.and_then(|(k, w, h, ph)| crate::types::AttachKind::from_wire(k).map(|kind| crate::types::AttachMeta { kind, dims: (w > 0 && h > 0).then_some((w, h)), preview_hash: ph })),
            preview: if row.preview.len() <= crate::types::MICRO_PREVIEW_MAX_BYTES { row.preview.clone() } else { Vec::new() },
            bridge_seq: 0,
            bridge_exit: None,
            control: row.control.clone(),
            file: row.file.clone(),
            head_name: String::new(),
            delivered_to: if from_sibling { row.delivered_to.clone() } else { Vec::new() },
        });
    }
    // Deferred inserts (they'd shift indices the map holds); insert_message_sorted dedups again defensively, so a page carrying two identical rows still lands one.
    for msg in to_insert {
        // A BLANK TWIN of a file row we hold folds away inside the insert — it is not a new row, so it neither counts nor rides a push (Nick's MacBook 2026-10-20: a sibling's page re-served one every sweep, 268 "1 new" merges each pushed straight back).
        let folds = msg.is_bare()
            && conv
                .messages
                .iter()
                .any(|m| m.timestamp == msg.timestamp && m.is_outgoing == msg.is_outgoing && m.file.is_some());
        conv.insert_message_sorted(msg.clone());
        if !folds {
            fresh.push(msg);
        }
    }
    // A tombstone flip on an existing row doesn't pass thru insert_message_sorted, so invalidate the digest for that case (inserts already self-invalidated).
    if tombstoned_in_merge {
        conv.invalidate_digest();
    }
    let drawn: Vec<i64> = fresh.iter().map(|m| m.timestamp).chain(replicated).collect();
    PairPageMerge { fresh, answer_back, known_undelivered, shred, drawn }
}

#[cfg(test)]
mod own_avatar_ask_tests {
    use super::OwnAvatarAsk;

    /// With no picture held, a sibling is asked when it is first online, not again while it stays online, and again after it went offline and came back; one that comes online later is asked on its own edge.
    #[test]
    fn each_online_edge_asks_again_until_a_picture_is_held() {
        let (a, b) = ([1u8; 32], [2u8; 32]);
        let mut ask = OwnAvatarAsk::default();
        assert!(ask.targets(None, false, &[]).is_empty(), "nobody online, nobody asked");
        assert_eq!(ask.targets(None, false, &[a]), vec![a]);
        ask.asked(None, &[a]);
        assert!(ask.targets(None, false, &[a]).is_empty(), "still online: not asked twice");
        assert_eq!(ask.targets(None, false, &[a, b]), vec![b], "a new sibling online is asked on its own edge");
        ask.asked(None, &[b]);
        assert!(ask.targets(None, false, &[b]).is_empty(), "a goes offline");
        assert_eq!(ask.targets(None, false, &[a, b]), vec![a], "a's next online edge asks it again");
        ask.asked(None, &[a]);
        assert!(ask.targets(None, false, &[]).is_empty() && ask.targets(None, false, &[a, b]) == vec![a, b], "both dropped and back: both asked");
    }

    /// With a picture held (the alias alone), only a moved stamp asks, and then every sibling online.
    #[test]
    fn a_held_picture_asks_only_when_the_stamp_moves() {
        let (a, b) = ([1u8; 32], [2u8; 32]);
        let mut ask = OwnAvatarAsk::default();
        assert_eq!(ask.targets(Some(5), true, &[a]), vec![a], "the first ask at a stamp");
        ask.asked(Some(5), &[a]);
        assert!(ask.targets(Some(5), true, &[a, b]).is_empty(), "same stamp, a picture held: no ask on an online edge");
        assert_eq!(ask.targets(Some(9), true, &[a, b]), vec![a, b], "the stamp moved: everyone online");
        ask.asked(Some(9), &[a, b]);
        assert!(ask.targets(Some(9), true, &[a, b]).is_empty());
    }
}

#[cfg(test)]
mod pair_page_merge_tests {
    use super::*;
    use crate::network::history_pages::HistoryRow;
    use crate::types::{ChatMessage, Conversation};

    /// A pair conversation holding one row of ours (delivered, and held by a sibling) and one of theirs.
    fn held() -> Conversation {
        let mut conv = Conversation::new([[1u8; 32], [2u8; 32]]);
        let mut ours = ChatMessage::new_with_timestamp("ours".to_string(), true, 1 << 20);
        ours.delivered = true;
        ours.replicated = true;
        conv.insert_message_sorted(ours);
        conv.insert_message_sorted(ChatMessage::new_with_timestamp("theirs".to_string(), false, (1 << 20) + 1));
        conv
    }

    fn page_of(conv: &Conversation) -> Vec<HistoryRow> {
        conv.messages.iter().map(HistoryRow::from_message).collect()
    }

    /// A sibling's page of rows this device holds just as it holds them changes nothing drawn: the history walk's every such page asks for no frame (the Pro 2026-11-21, a whole frame for each "0 new of 50 rows").
    #[test]
    fn a_page_of_held_rows_draws_nothing() {
        let mut conv = held();
        let rows = page_of(&conv);
        for _ in 0..2 {
            let m = merge_pair_page_rows(&mut conv, &rows, true);
            assert!(m.fresh.is_empty());
            assert!(m.drawn.is_empty(), "nothing on the screen moved");
        }
        assert_eq!(conv.messages.len(), 2);
    }

    /// A page with a row this device lacks draws once; the same page again draws nothing.
    #[test]
    fn a_new_row_draws_once() {
        let mut conv = held();
        let mut rows = page_of(&conv);
        rows.push(HistoryRow::from_message(&ChatMessage::new_with_timestamp("new".to_string(), false, (1 << 20) + 2)));
        let m = merge_pair_page_rows(&mut conv, &rows, true);
        assert!(!m.drawn.is_empty());
        assert_eq!(m.fresh.len(), 1);
        let m = merge_pair_page_rows(&mut conv, &rows, true);
        assert!(m.drawn.is_empty(), "the row is held now");
        assert!(m.fresh.is_empty());
        assert_eq!(conv.messages.len(), 3);
    }

    /// Our own row coming back on a sibling's page moves its delivery ladder to replicated once (drawn); the next page carrying it changes nothing.
    #[test]
    fn our_row_held_by_a_sibling_draws_once() {
        let mut conv = Conversation::new([[1u8; 32], [2u8; 32]]);
        conv.insert_message_sorted(ChatMessage::new_with_timestamp("sending".to_string(), true, 1 << 20));
        let rows = page_of(&conv);
        let m = merge_pair_page_rows(&mut conv, &rows, true);
        assert!(!m.drawn.is_empty(), "sending became replicated");
        assert!(m.fresh.is_empty(), "replicated is runtime state, never gossiped");
        assert_eq!(m.known_undelivered.len(), 1);
        let m = merge_pair_page_rows(&mut conv, &rows, true);
        assert!(m.drawn.is_empty());
    }
}
