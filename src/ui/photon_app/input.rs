//! Input plumbing and device hygiene — cross-thread `send_event`, widget layout, clipboard chords, textbox registry/press/drag, bracket chords, dev wipe, and device-reuse cleanup.

use super::*;

impl super::app_core::Core {
    /// Send a [`PhotonEvent`] thru the event-loop proxy. Returns `false` if the proxy hasn't been set yet (host hasn't called `set_event_proxy`) or if the event loop has closed. Background tasks clone the proxy once at startup and call this; UI-thread code should mutate state directly + return `true` from `tick` or `on_event` instead of going thru the proxy.
    #[allow(dead_code)] // Wired for background tasks to push events onto the UI thread; no caller yet.
    pub fn send_event(&self, event: PhotonEvent) -> bool {
        match &self.event_proxy {
            Some(proxy) => proxy.send(event).is_ok(),
            None => false,
        }
    }
}

impl PhotonApp {

    /// How far below the attest block the launch screen draws something the soft keyboard must not cover, in pixels: the permanence warning under the button while it asks for the handle a second time (`LaunchState::Confirm`), else 0. Added to the keyboard's rows for `LaunchLayout::lifted`, so the block rides high enough that the warning's last line clears the keys too (ferros, 2026-11-12: the system keyboard covered the warning's last three lines, the ones that say what minting means). The same line metrics as render's permanence block.
    pub(super) fn launch_lift_below(&self, buf_w: usize, buf_h: usize, ru: f32) -> f32 {
        if self.ime_lift() <= 0.0 || self.launch_add_mode || !matches!(self.state, AppState::Launch(LaunchState::Confirm)) {
            return 0.0;
        }
        let block = LaunchLayout::compute(buf_w, buf_h, ru).attest_block;
        let attest = AttestBlockLayout::compute(block);
        let tb_h = (attest.textbox.y1 - attest.textbox.y0) as f32;
        let line_h = (tb_h * 0.45).min(buf_w as f32 / 22.0);
        let lines = tr(Msg::PermanenceWarning).lines().count() as f32;
        let bottom = attest.attest.y1 as f32 + line_h * (1.6 + 1.35 * lines);
        // WHY the comparison: a warning that ends inside the block needs nothing more, and its negative extent would lower the block's own lift into the keys.
        if bottom > block.y1 as f32 { bottom - block.y1 as f32 } else { 0.0 }
    }

    /// Recompute the launch-screen widget geometry from the current viewport. Called from `init` once after construction and from `on_resize` on every viewport/zoom change. Font size and stroke ride `effective_span()` (= span × ru) so widgets grow/shrink with Ctrl+/Ctrl-/Ctrl+scroll zoom in lockstep with chrome.
    pub(super) fn update_widget_layout(&mut self, ctx: &mut Context) {
        let buf_w = ctx.viewport.width_px as usize;
        let buf_h = ctx.viewport.height_px as usize;
        // Launch form squishes above the soft keyboard (ime_lift = keyboard px, 0 on desktop/closed); the 0.4 floor keeps a monster keyboard from crushing the form to nothing. The IME-inset watch in tick() re-runs this layout on every inset change.
        let ime_lift = self.ime_lift();
        let layout = LaunchLayout::compute(buf_w, buf_h, ctx.viewport.ru).lifted(ime_lift + self.launch_lift_below(buf_w, buf_h, ctx.viewport.ru), buf_h);
        let attest = AttestBlockLayout::compute(layout.attest_block);
        // Font size = textbox-slot height × 0.75. Derived from the pill so the text-to-pill ratio stays constant at any viewport — span/24 sized text via the harmonic-mean span which scales differently from pill_h (pill_h is linear in viewport_h, span is biased toward the narrower dim), so on a tall narrow phone the pill grew faster than the text and a soft-keyboard show/hide jumped the ratio. Pill-derived sizing keeps padding around the text proportional, so descenders + ascenders never crowd the squircle edge. Same scalar drives the attest button and the resting ∞ so they read as a matched set.
        let textbox_h = (attest.textbox.y1 as f32) - (attest.textbox.y0 as f32);
        let font_size = textbox_h * 0.75;

        if let Some(tb) = self.textbox.as_mut() {
            let (cx, cy, w, h) = rect_center_dims(attest.textbox);
            tb.set_rect(cx, cy, w, h);
            tb.set_font_size(font_size, ctx.text);
        }
        if let Some(btn) = self.attest_btn.as_mut() {
            let (cx, cy, w, h) = rect_center_dims(attest.attest);
            btn.set_rect(cx, cy, w, h);
            btn.set_font_size(font_size);
        }

        // Contacts-page widgets: textbox takes the full ReadyLayout textbox slot; the plus button is OVERLAID inside the textbox's right edge. Button size = 7/8 textbox height, inset from the right by 1/16 of the textbox height. Same font_size as the launch widgets so zoom feels consistent across screens.
        let ready_layout = ReadyLayout::compute(buf_w, buf_h, ctx.viewport.ru);
        let slot = ready_layout.textbox;
        let slot_x0 = slot.x0 as f32;
        let slot_y0 = slot.y0 as f32;
        let slot_w = (slot.x1 - slot.x0) as f32;
        let slot_h = (slot.y1 - slot.y0) as f32;
        // The search box + overlaid plus button scroll with the user section, so subtract the SAME `contacts_scroll` the render pass uses. Both passes read it from `self`, so the rendered content (drawn at this rect) and the hit-stamp (which follows the rect) move together; offsetting the rect moves visual + hit area as one.
        let tb_cx = slot_x0 + slot_w * 0.5;
        // On a safe circle (ferros) the box stays put under the orb and the list scrolls beneath it (owner 2026-11-20: "search | add textbox should stay up top").
        let block_scroll = if crate::ui::safe_circle().is_some() { 0.0 } else { self.contacts_scroll as f32 };
        let tb_cy = slot_y0 + slot_h * 0.5 - block_scroll;
        let plus_size = slot_h * 7.0 / 8.0;
        let plus_inset = slot_h / 16.0;
        let plus_cx = slot_x0 + slot_w - plus_inset - plus_size * 0.5;
        let plus_cy = tb_cy;
        if let Some(tb) = self.contacts_textbox.as_mut() {
            tb.set_rect(tb_cx, tb_cy, slot_w, slot_h);
            tb.set_font_size(font_size, ctx.text);
            // The overlaid + button's footprint (size + its inset from the pill edge) is excluded from the text area so a long search string never slides under it.
            tb.set_right_inset(plus_size + plus_inset);
        }
        if let Some(btn) = self.contacts_plus_btn.as_mut() {
            btn.set_rect(plus_cx, plus_cy, plus_size, plus_size);
            btn.set_font_size(font_size);
        }

        // Conversation compose box: a full-width strip lifted off the bottom edge by `compose_margin`. Geometry must match the render block's `compose_h`/`compose_margin`/`compose_cy`, where `unit` is ReadyLayout's span-based harmonic unit (same as the contacts screen — no hardcoded pixels). The send button is OVERLAID inside the box's right edge, exactly like the contacts-screen `+` search button (7/8 of the box height, inset 1/16 from the right).
        let unit = ReadyLayout::compute(buf_w, buf_h, ctx.viewport.ru).unit_height;
        let compose_margin = unit * super::conversation::COMPOSE_MARGIN;
        let compose_cx = buf_w as f32 * 0.5;
        let lift = self.bottom_lift(buf_w, buf_h, unit);
        let fit = super::conversation::ComposeFit::compute(buf_w, buf_h, unit, ctx.viewport.effective_span() / 32., lift, font_size);
        let compose_w = buf_w as f32 - fit.side * 2.0;
        let compose_h = fit.bar_h;
        self.compose_bar_h = compose_h;
        // `bottom_lift` rides the anchor so the compose bar (and its overlaid send button) sits above the soft keyboard, and inside a safe circle (ferros) — same term the render's list_bottom subtracts.
        let compose_cy = buf_h as f32 - lift - compose_margin - compose_h * 0.5;
        if let Some(tb) = self.message_textbox.as_mut() {
            tb.set_font_size(fit.font, ctx.text);
            // Exclude the overlaid send button's footprint (7/8-height square + 1/16 inset, matching the button block below) so typing never runs under the arrow.
            tb.set_right_inset(compose_h * 7.0 / 8.0 + compose_h / 16.0);
            // Bottom-anchored growth: the box's bottom edge stays where the single-line bar sat; extra lines grow UPWARD into the list, capped at a third of the screen (the field ruling: line COUNT varies wildly with zoom, screen fraction doesn't).
            let bottom_y = compose_cy + compose_h * 0.5;
            tb.set_layout(
                compose_cx,
                bottom_y,
                compose_w,
                fit.grow_to,
                ctx.text,
            );
        }
        let link_visible = self.compose_link_available();
        if let Some(btn) = self.message_send_btn.as_mut() {
            let send_size = compose_h * 7.0 / 8.0;
            let send_inset = compose_h / 16.0;
            let box_right = compose_cx + compose_w * 0.5;
            let send_cx = box_right - send_inset - send_size * 0.5;
            btn.set_rect(send_cx, compose_cy, send_size, send_size);
            btn.set_font_size(fit.font);
            // The link button sits one slot left of send, same size; the text area yields to both while it shows.
            if let Some(lb) = self.compose_link_btn.as_mut() {
                lb.set_rect(send_cx - send_size - send_inset, compose_cy, send_size, send_size);
                lb.set_font_size(fit.font * 0.9);
            }
            // The paperclip sits one slot further left than whatever is beside send (the link button when it shows), and the text yields to every slot in use.
            let slots = if link_visible { 3.0 } else { 2.0 };
            if let Some(ab) = self.compose_attach_btn.as_mut() {
                ab.set_rect(send_cx - (send_size + send_inset) * (slots - 1.0), compose_cy, send_size, send_size);
                ab.set_font_size(fit.font * 0.9);
            }
            if let Some(tb) = self.message_textbox.as_mut() {
                tb.set_right_inset((send_size + send_inset) * slots);
            }
        }

        // Settings panel (STUB): position the stateful widgets on the selected page. Content-body rows give each control a slot; a control's rect is a portion of its row so the label can sit beside / above it. Only the active page's widgets are repositioned — the others keep their placeholder geometry off-screen, and `visit` gates them out anyway.
        if let AppState::Settings(page) = self.state {
            let layout = SettingsLayout::compute(&ctx.viewport);
            let settings_content_scroll = self.settings_content_scroll;
            // Controls ride the same unit as the page text (zoom + shape aware) — these were the "don't change scale" elements.
            let ctrl_font = layout.unit * 0.58;
            let ctrl_h = layout.unit;
            match page {
                SettingsPage::Appearance => {
                    // Rows: [0]=title [1]=Theme label [2]=Theme dropdown [3]=Party colours [4]=Zoom label [5]=Zoom slider [6]=Calibration.
                    let rows = layout
                        .content_scrolled(8, settings_content_scroll)
                        .split_v([1.0; 8]);
                    if let Some(dd) = self.settings_theme_dropdown.as_mut() {
                        let r = rows[2].center_h(0.7);
                        dd.set_rect(r.center_x(), r.center_y(), r.w, ctrl_h);
                        dd.set_font_size(ctrl_font);
                    }
                    if let Some(sl) = self.settings_zoom_slider.as_mut() {
                        let r = rows[5].center_h(0.8);
                        sl.set_rect(r.center_x(), r.center_y(), r.w, ctrl_h);
                    }
                }
                SettingsPage::Recovery => {
                    // Widgets are positioned INLINE by the render arm's Flow now (the About-checkbox pattern) — fixed rows here fought the flowed layout.
                }
                SettingsPage::Security => {
                    // Widgets are positioned INLINE by the render arm's Flow now (the About-checkbox pattern) — fixed rows here fought the flowed layout.
                }
                SettingsPage::Notifications => {
                    // Widgets are positioned INLINE by the render arm's Flow now (the About-checkbox pattern) — fixed rows here fought the flowed layout. Presence stays COMMENTED OUT (Nick 2026-09-01); field + dispatch compiled for a one-line restore.
                }
                SettingsPage::Updates => {
                    // Widgets are positioned INLINE by the render arm's Flow now (2026-09-09) — fixed rows here fought the flowed layout.
                }
                SettingsPage::You => {
                    // First visit (or a re-entry): build the field boxes if needed + reload each from its stored value, so the form reflects the fleet-synced state.
                    if !self.you_fields_loaded {
                        self.load_you_fields(ctx.text);
                    }
                    // Expansion check each frame: filling the last Address/Email/Phone/… reveals its empty successor as you type (event-driven off the box content — no timers).
                    self.sync_expandable_fields();
                    // Every field except the always-shared display name carries its default-share checkbox; late-born fields (expansion, custom add) get theirs here.
                    self.ensure_share_checkboxes();
                    // Position every box using the SAME row plan + row rects the render pass draws thru, so a box sits exactly under its label.
                    let plan = you_rows_plan(&self.you_fields);
                    for (i, row) in plan.iter().enumerate() {
                        let r = you_row_rect(&layout, settings_content_scroll, i);
                        match row {
                            YouRow::FieldLabel(idx) => {
                                // Label line: the tag box (a phone's home / work / custom) sits at the RIGHT end; the label draws left-centred (render arm).
                                let pf = &mut self.you_fields[*idx];
                                if let Some(tag) = pf.tag_tb.as_mut() {
                                    let tag_w = r.w * 0.30;
                                    let tagr = fluor::region::Region::new(r.right() - tag_w, r.y, tag_w, r.h);
                                    tag.set_rect(tagr.center_x(), tagr.center_y(), tagr.w, ctrl_h * 1.1);
                                    tag.set_font_size(ctrl_font * 0.9, ctx.text);
                                }
                            }
                            YouRow::FieldBox(idx) => {
                                // Value line (Nick 2026-09-10): the box runs the pane's width with the default-share checkbox TOUCHING its right end, both lifted a hair off the hairline under the row.
                                let pf = &mut self.you_fields[*idx];
                                let cy = r.y + r.h * 0.44;
                                let cb_w = if pf.share_cb.is_some() { ctrl_h * 1.1 } else { 0.0 };
                                let box_w = (r.w - cb_w).max(ctrl_h);
                                pf.tb.set_rect(r.x + box_w * 0.5, cy, box_w, ctrl_h * 1.2);
                                pf.tb.set_font_size(ctrl_font, ctx.text);
                                if let Some(cb) = pf.share_cb.as_mut() {
                                    // Top-aligned with the box (Nick 2026-09-10): the checkbox's drawn side is min(1.3 × font, height), smaller than ctrl_h — so the centre is placed from ITS side, font set first.
                                    let box_top = cy - ctrl_h * 0.6;
                                    cb.set_font_size(ctrl_font);
                                    cb.set_rect(r.x + box_w + cb_w * 0.5, cy, ctrl_h, ctrl_h);
                                    let side = cb.box_side();
                                    cb.set_rect(r.x + box_w + cb_w * 0.5, box_top + side * 0.5, ctrl_h, ctrl_h);
                                }
                            }
                            YouRow::AddInput => {
                                let boxr = fluor::region::Region::new(r.x, r.y, r.w, r.h).center_h(0.92);
                                if let Some(tb) = self.you_add_textbox.as_mut() {
                                    tb.set_rect(
                                        boxr.center_x(),
                                        boxr.center_y(),
                                        boxr.w,
                                        ctrl_h * 1.2,
                                    );
                                    tb.set_font_size(ctrl_font, ctx.text);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                SettingsPage::Diagnostics => {
                    // Widgets are positioned INLINE by the render arm's Flow now (2026-09-09) — fixed rows here fought the flowed layout.
                }
                _ => {}
            }
        }
    }

    /// NEW ATOM (docs/molecules.md §0): the typed name founds an atom — you alone in it — invites the friends picked in the member picker, and opens it.
    /// Every atom has a name (Nick 2026-10-27: "we said no empty atom names … could be a line return, tab, space, something"): byte-precise, never trimmed, and an empty box founds nothing — Enter included, as the hidden plus already says.
    pub(super) fn submit_new_atom(&mut self) {
        let title: String = self.contacts_textbox.as_ref().map(|tb| tb.chars.iter().collect::<String>()).unwrap_or_default();
        if title.is_empty() {
            return;
        }
        let from_genesis = self.core.molecule_default_from_genesis();
        if let Some(gid) = self.core.found_atom_alone(&title, from_genesis) {
            // The friends picked while naming are invited as it is founded (Nick 2026-10-27: "so that way they can invite people when they create, not just on the settings screen after") — each joins by their own consent, as from the Bonds page.
            for party in std::mem::take(&mut self.atom_picks) {
                if let Some(ci) = self.core.contacts.iter().position(|c| c.handle_hash == party && !c.is_sibling) {
                    self.core.send_bond_offer(gid, ci);
                }
            }
            self.atom_naming = false;
            if let Some(tb) = self.contacts_textbox.as_mut() {
                tb.clear();
            }
            self.change_focus(None);
            if let Some(gi) = self.core.molecule_rosters.len().checked_sub(1) { // WHY/PROOF: there may be no group yet — then there is nothing to open, not a wrapped index
                self.open_molecule_conversation(gi);
                self.state = AppState::Conversation;
                self.conv_topbar_off = 0.0;
                self.conv_blind_h = [0.0; 3];
                self.conv_blind_edge = f32::MAX;
            }
            self.core.mark_dirty();
        }
    }

    /// Submit the contacts-page textbox contents as an FGTW handle search. Called from Enter in `contacts_textbox` and from clicking `contacts_plus_btn`. Bails on empty input, on no `HandleQuery` available (init failure path), and on a search for the user's own attested handle (would just find their own device — no point). Successful Found results land in `tick()`'s drain loop and append to `self.core.contacts`. Persistence + UI transition into a search-in-flight visual state (the rotating-hourglass plus button) ride in subsequent slices.
    pub(super) fn submit_add_friend(&mut self) {
        let handle: String = match self.contacts_textbox.as_ref() {
            Some(tb) => tb.chars.iter().collect(),
            None => return,
        };
        self.submit_add_friend_text(handle);
    }

    /// The add path proper, over the handle as a string: the GUI hands it the contacts textbox, the headless daemon (headless_api.rs) the typed command. The outcome lands as `ready_toast` (refused at once) or, when the search answers, `search_status`.
    pub(super) fn submit_add_friend_text(&mut self, handle: String) {
        if handle.is_empty() {
            return;
        }

        let typed_pid = crate::crypto::clutch::identity_party_id(
            &crate::types::Handle::to_identity_seed(&handle),
        );
        if self.core.contacts.iter().any(|c| c.handle_hash == typed_pid) {
            crate::log("add-friend: handle already in contacts");
            // Feedback instead of a silent no-op — the whole reason the search "looked broken". Callers request the redraw.
            self.core.say(tr(Msg::AlreadyInContacts).into_owned());
            return;
        }
        // OUR OWN HANDLE: we are no contact of ours ("I should be able to unfriend myself"), and our atoms are found under Atoms like any other — the add box says so instead of a silent no-op.
        let is_self = self.core.session.as_ref().map_or(false, |s| {
            crate::storage::contacts::derive_identity_seed(&handle) == s.identity_seed
        });
        if is_self {
            crate::log("add-friend: our own handle — no contact of ours");
            self.core.say(tr(Msg::ThatsYou).into_owned());
            return;
        }

        // OFF-GRID add (docs/offgrid.md open house): the registry is unreachable (the relay pipe's liveness flag is the offline proxy — both are fgtw.org), so the registry's job is done by proximity instead. Arm the open house (group + cleartext creds in the TXT beacon — a deliberate, mode-gated act) and derive the handle's proof off-thread; the peer's pt_disc beacon matching that proof CREATES the contact with the beacon's device key + address, and the ceremony rides the group.
        if !crate::network::wfd::relay_reachable() {
            // No handle in the log: who is listened for is said by the proof's fingerprint once it is derived (status.rs).
            crate::log("add-friend: OFF-GRID — open house armed, listening for the person typed, nearby");
            let (tx, rx) = std::sync::mpsc::channel();
            let h = handle.clone();
            std::thread::spawn(move || {
                // ~1s memory-hard PoW (ihi::handle_to_proof) — never on the UI thread.
                let hp = crate::types::Handle::username_to_handle_proof(&h);
                crate::log_err!(tx.send((h, hp)), "the off-grid handle proof to the UI thread");
            });
            self.woods_add_rx = Some(rx);
            crate::network::wfd::start_open_house();
            self.search_status = Some((
                tr(Msg::OffGridListening).into_owned(),
                *theme::SEARCH_FOUND_COLOUR,
            ));
            if let Some(tb) = self.contacts_textbox.as_mut() {
                tb.clear();
            }
            self.change_focus(None);
            return;
        }

        if let Some(hq) = self.core.handle_query.as_ref() {
            crate::log("add-friend: searching FGTW");
            hq.search(handle);
            // Enter the search-in-flight visual state: rotating hourglass over the plus button, last result cleared. Defocus the textbox so further typing doesn't mutate the handle being searched.
            self.core.add_in_flight = true;
            self.search_status = None;
            self.change_focus(None);
        }
    }

    /// Set the clipboard thru the app's long-lived handle, recreating it once on failure. LONG-LIVED is the fix (field 2026-09-02, "fifty copies, two land"): X11/Wayland clipboards are ownership-based — the selection is served only while the arboard instance lives, so the old create-set-drop pattern surrendered ownership microseconds after every copy and the text survived only when a clipboard manager happened to snatch it first. Loud on every outcome so a field log can convict the next failure mode instead of guessing.
    /// No clipboard on ferros yet: the copy is refused and the paste is empty.
    #[cfg(target_os = "ferros")]
    pub(super) fn clipboard_set(&mut self, _s: String) -> bool {
        false
    }

    #[cfg(target_os = "ferros")]
    pub(super) fn clipboard_get(&mut self) -> Option<String> {
        None
    }

    #[cfg(not(any(target_os = "android", target_os = "ferros")))]
    pub(super) fn clipboard_set(&mut self, s: String) -> bool {
        let n = s.len();
        for attempt in 0..2u8 {
            if self.clipboard.is_none() {
                match arboard::Clipboard::new() {
                    Ok(c) => self.clipboard = Some(c),
                    Err(e) => {
                        crate::logf!("clipboard: no OS handle: {}", e);
                        break;
                    }
                }
            }
            let Some(clip) = self.clipboard.as_mut() else { break };
            match clip.set_text(s.clone()) {
                Ok(()) => {
                    crate::logf!("clipboard: copied {} byte(s)", n);
                    return true;
                }
                Err(e) => {
                    crate::logf!("clipboard: set failed (attempt {}): {} — recreating the handle", attempt, e);
                    self.clipboard = None;
                }
            }
        }
        crate::log("clipboard: copy FAILED");
        false
    }

    /// Read the clipboard thru the same long-lived handle (one recreate on failure, same law as `clipboard_set`).
    #[cfg(not(any(target_os = "android", target_os = "ferros")))]
    pub(super) fn clipboard_get(&mut self) -> Option<String> {
        for _ in 0..2u8 {
            if self.clipboard.is_none() {
                self.clipboard = arboard::Clipboard::new().ok();
            }
            let clip = self.clipboard.as_mut()?;
            match clip.get_text() {
                Ok(s) => return Some(s),
                Err(_) => self.clipboard = None,
            }
        }
        None
    }

    /// Copy `s` to the OS clipboard. Desktop rides the long-lived arboard handle (`clipboard_set`); Android has no clipboard JNI yet (returns false — a ClipboardManager bridge is a follow-up). Returns true on success.
    pub(super) fn copy_to_clipboard(&mut self, s: &str) -> bool {
        #[cfg(not(target_os = "android"))]
        {
            return self.clipboard_set(s.to_string());
        }
        #[cfg(target_os = "android")]
        {
            // Poll-bridge to Kotlin (same one-shot pattern as pending_apk_install): the Choreographer frame callback drains this into ClipboardManager.setPrimaryClip; Android 13+ shows the system "copied" overlay on its own.
            self.pending_clipboard_copy = Some(s.to_string());
            return true;
        }
    }

    /// Clipboard chord handler (desktop only). `op` is the lowercased character — "c" copy, "x" cut, "v" paste — acting on whichever textbox holds focus (launch handle or contacts search). Returns `Handled` when a textbox owned the focus, `Pass` otherwise (so the chord doesn't get eaten on a non-text screen). Copy/cut read `selected_text`; cut only deletes after the OS `set_text` succeeds, so a clipboard failure never silently destroys the selection. Paste inserts the clipboard string at the cursor (replacing any selection via `insert_str`). A launch-textbox edit clears a stale `Error` back to `Fresh`; the cursor blink reset is the caller's job.
    #[cfg(not(target_os = "android"))]
    pub(super) fn clipboard_chord(
        &mut self,
        op: &str,
        text: &mut fluor::text::TextRenderer,
    ) -> EventResponse {
        // Resolve focus thru the ONE textbox registry (`textbox_by_hit_mut`) — the old hand-list covered only the launch + contacts boxes, so Ctrl/Cmd+V silently no-oped in the compose box and every panel field (exactly the per-concern hand-list the registry doctrine forbids). Any focused textbox is a clipboard target; focus elsewhere (button, avatar, nothing) passes thru.
        let Some(focus) = self.focused else {
            return EventResponse::Pass;
        };
        // Captured BEFORE the registry's &mut self borrow: launch-error clearing + the AddDevice words filter both read state the borrow would lock.
        let on_launch = self
            .textbox
            .as_ref()
            .map(|t| Some(t.hit_id()) == self.focused)
            .unwrap_or(false);
        let words_filter = matches!(self.state, AppState::AddDevice);
        // The multi-line compose box lives outside the single-line registry — its clipboard branch first (paste is how long multi-line text usually ARRIVES).
        if self
            .message_textbox
            .as_ref()
            .is_some_and(|t| t.hit_id() == focus)
        {
            // Short borrows: selection out first, then the clipboard op on `self` (the long-lived handle), then re-borrow to mutate — the one handle and the borrow checker share custody.
            let mut edited = false;
            match op {
                "c" => {
                    if let Some(sel) = self.message_textbox.as_ref().unwrap().selected_text() {
                        self.clipboard_set(sel);
                    }
                }
                "x" => {
                    if let Some(sel) = self.message_textbox.as_ref().unwrap().selected_text() {
                        if self.clipboard_set(sel) {
                            self.message_textbox.as_mut().unwrap().delete_selection(text);
                            edited = true;
                        }
                    }
                }
                "v" => {
                    if let Some(s) = self.clipboard_get() {
                        // PASTE ONTO A SELECTION (2026-09-09): a URL pasted while text is selected TAGS the selection as a link to it — the phrase stays, the destination rides as a mark. Any other paste, or no selection, is the ordinary insert.
                        let trimmed = s.trim();
                        let url = crate::types::detect_url_marks(trimmed)
                            .into_iter()
                            .find(|m| m.start == 0 && m.len == trimmed.len())
                            .map(|m| m.dest);
                        let tb = self.message_textbox.as_mut().unwrap();
                        match (tb.selection_range(), url) {
                            (Some((a, b)), Some(dest)) => {
                                tb.tag_link(a, b, dest, *theme::LINK_PURPLE);
                                crate::log("COMPOSE: selection tagged as a link");
                            }
                            _ => tb.insert_str(&s, text),
                        }
                        edited = true;
                    }
                }
                _ => return EventResponse::Pass,
            }
            if edited {
                self.blink_timer.start(Instant::now());
                self.core.mark_dirty();
            }
            return EventResponse::Handled;
        }
        // A busy field can't be the clipboard target: `sync_busy_freeze` releases focus before disabling it, so a frozen box never matches `self.focused` here.
        if self.textbox_by_hit_mut(focus).is_none() {
            return EventResponse::Pass;
        }

        let mut edited = false;
        match op {
            "c" => {
                let sel = self.textbox_by_hit_mut(focus).and_then(|tb| tb.selected_text());
                if let Some(sel) = sel {
                    self.clipboard_set(sel);
                }
            }
            "x" => {
                let sel = self.textbox_by_hit_mut(focus).and_then(|tb| tb.selected_text());
                if let Some(sel) = sel {
                    // Only delete after the clipboard accepts the text — a failed copy must not destroy the selection.
                    if self.clipboard_set(sel) {
                        if let Some(tb) = self.textbox_by_hit_mut(focus) {
                            tb.delete_selection(text);
                            edited = true;
                        }
                    } else {
                        crate::log("clipboard: copy failed, not cutting");
                    }
                }
            }
            "v" => {
                if let Some(s) = self.clipboard_get() {
                    // Words entry accepts only letters and space — strip everything else from the paste (newlines/tabs become nothing; the camelCase/space tokenizer handles the rest).
                    let s: String = if words_filter {
                        s.chars()
                            .filter(|c| c.is_ascii_alphabetic() || *c == ' ')
                            .collect()
                    } else {
                        s
                    };
                    if !s.is_empty() {
                        if let Some(tb) = self.textbox_by_hit_mut(focus) {
                            tb.insert_str(&s, text);
                            edited = true;
                        }
                    }
                }
            }
            _ => {}
        }
        if edited && on_launch {
            self.on_launch_edit();
        }
        EventResponse::Handled
    }

    /// A keystroke in the launch box: while the minting retype is open it IS the second entry (the confirm press compares it), so nothing is torn down; everywhere else an edit cancels as [`Self::clear_launch_error`] says.
    pub(super) fn on_launch_edit(&mut self) {
        if !matches!(self.state, AppState::Launch(LaunchState::Confirm)) {
            self.clear_launch_error();
        }
    }

    /// A launch-handle edit invalidates any prior attestation error OR an armed permanence confirmation — drop `Error`/`Confirm` back to `Fresh` so the message clears and the user can resubmit. Editing the handle IS the cancel gesture for the Confirm interstitial. No-op off the launch screen or in other states.
    pub(super) fn clear_launch_error(&mut self) {
        if matches!(
            self.state,
            AppState::Launch(LaunchState::Error(_))
                | AppState::Launch(LaunchState::Confirm)
                | AppState::Launch(LaunchState::KnownHandle)
        ) {
            // Leaving the join question drops its machine: nothing was sent, so there is nothing to withdraw.
            if matches!(self.state, AppState::Launch(LaunchState::KnownHandle)) {
                self.end_join_flow();
            }
            // A cancelled minting retype puts the first entry back to edit.
            if matches!(self.state, AppState::Launch(LaunchState::Confirm)) {
                self.launch_refill = self.mint_first_entry.take();
            }
            self.mint_first_entry = None;
            self.enter(LaunchState::Fresh);
            self.probed_session = None;
            self.probed_handle = None;
            if let Some(btn) = self.attest_btn.as_mut() {
                btn.set_label(tr(Msg::Attest).into_owned());
            }
        }
    }

    /// Encrypt + send the compose-box contents to the open contact, append it as an outgoing bubble, and persist. No-op unless a CLUTCH-Complete contact is open with a friendship chain and the box is non-empty. The crypto/wire/persist layers already exist (`FriendshipChains::prepare_send`, `StatusChecker::send_message`, `save_messages`); this is the UI→chain→network glue. Orb (chrome app-icon) tap. Returns true if it acted (caller redraws). Routed by screen: Ready → open the settings / about / help panel (its own screen with a nine-page nav rail); Settings → no-op (the dedicated back affordance exits). Launch / AddDevice / Conversation ignore the orb. The interim Ready → AddDevice entry moved onto the Fleet page's "Add device" pill.
    /// Which settings pages the nav rail shows, gated by attest state. Pre-attest (no session) there is no identity to configure — You/Fleet/Recovery/Appearance/Notifications/Diagnostics all need one — so About, Updates, and Security, which says that nothing here can be changed or destroyed before attest (owner, 2026-11-24).
    pub(super) fn settings_pages(&self) -> &'static [SettingsPage] {
        #[cfg(test)]
        if self.core.signed_in() && FERROS_PAGES_IN_TEST.with(|f| f.get()) {
            return &SettingsPage::FERROS;
        }
        if self.core.signed_in() && self.octopus_open {
            &SettingsPage::ALL_OCTOPUS
        } else if self.core.signed_in() {
            &SettingsPage::ALL
        } else {
            // Security is the identity's, and on ferros the identity is `ahau`'s, the OS capsule (`SettingsPage::ALL`).
            #[cfg(not(target_os = "ferros"))]
            {
                &[SettingsPage::About, SettingsPage::Updates, SettingsPage::Security]
            }
            // Updates is ferros's own there (it installs every kist's), so About alone.
            #[cfg(target_os = "ferros")]
            {
                &[SettingsPage::About]
            }
        }
    }

    pub(super) fn on_orb_click(&mut self, text: &mut fluor::text::TextRenderer) -> bool {
        match self.state {
            AppState::Ready => {
                self.change_focus(None);
                // Reload the profile field boxes from settings on open.
                self.you_fields_loaded = false;
                // The rail's first page: You here, the messenger's first page on ferros, where You lives in `ahau`, the OS capsule.
                self.state = AppState::Settings(self.settings_pages()[0]);
                // Under the title arc (ferros) the orb opens the settings' root, the list of every page, not the first page (owner 2026-11-20: landed on Conversations, he did not know he was in the settings).
                self.settings_picker = false;
                if super::settings::orb_opens(self.title_arc_screen()) == super::settings::ArcLevel::Root {
                    self.open_settings_root();
                }
                true
            }
            // Pre-attest: the orb ALSO opens the panel, but `settings_pages` narrows it to About + Updates. Land on About. (Editing the handle already cancels the permanence interstitial, so opening settings from Launch is safe.)
            AppState::Launch(_) => {
                self.change_focus(None);
                self.settings_content_scroll = 0.0;
                self.state = AppState::Settings(SettingsPage::About);
                true
            }
            // In a Conversation the orb opens the conversation's panel — the same panel at every size (docs/conversations.md Phase 1; the orb is a panel entry, never a direct action).
            AppState::Conversation =>  {
                self.settings_picker = false;
                self.open_conversation_panel(text)
            }
            // Settings / AddDevice / the conversation panel fall thru: back is back, the orb is settings, so navigation off those screens is a dedicated control (the back button; on ferros, where none is drawn, the helm's Back thru Escape), never the orb.
            _ => false,
        }
    }

    /// Send a message to the currently selected contact Returns true if message was sent successfully
    /// Drop the selection in every text box but `keep` (the one being typed in), the compose box included; true when one was cleared. See the typing arm at the top of `on_event`.
    pub(super) fn clear_other_selections(&mut self, keep: Option<HitId>) -> bool {
        let mut cleared = false;
        for (_, tb) in self.textboxes_mut() {
            if Some(tb.hit_id()) != keep && tb.selection_anchor.is_some() {
                tb.selection_anchor = None;
                tb.invalidate_cache();
                cleared = true;
            }
        }
        if let Some(tb) = self.message_textbox.as_mut() {
            if Some(tb.hit_id()) != keep && tb.selection_anchor.is_some() {
                tb.selection_anchor = None;
                tb.invalidate_cache();
                cleared = true;
            }
        }
        cleared
    }

    pub(super) fn textboxes_mut(&mut self) -> impl Iterator<Item = (TextboxRole, &mut Textbox)> {
        [
            self.textbox
                .as_mut()
                .map(|t| (TextboxRole::LaunchHandle, t)),
            self.contacts_textbox
                .as_mut()
                .map(|t| (TextboxRole::ContactsSearch, t)),
            self.settings_note_textbox
                .as_mut()
                .map(|t| (TextboxRole::SettingsNote, t)),
            self.octopus_search_textbox
                .as_mut()
                .map(|t| (TextboxRole::OctopusSearch, t)),
            self.ideas_textbox
                .as_mut()
                .map(|t| (TextboxRole::IdeaText, t)),
            self.you_add_textbox
                .as_mut()
                .map(|t| (TextboxRole::ProfileField, t)),
            self.unattended_confirm_tb
                .as_mut()
                .map(|t| (TextboxRole::UnattendedConfirm, t)),
            self.release_confirm_tb
                .as_mut()
                .map(|t| (TextboxRole::ReleaseConfirm, t)),
            self.fleet_rename
                .as_mut()
                .map(|(_, t)| (TextboxRole::FleetRename, t)),
            self.molecule_title_textbox
                .as_mut()
                .map(|t| (TextboxRole::GroupTitle, t)),
        ]
        .into_iter()
        .flatten()
        .chain(self.you_fields.iter_mut().flat_map(|pf| {
            // Value box, then its optional tag box — both full registry members (tab / IME / blink / gestures).
            std::iter::once(&mut pf.tb)
                .chain(pf.tag_tb.as_mut())
                .map(|t| (TextboxRole::ProfileField, t))
        }))
    }

    /// Drive the disabled state of every textbox + its sibling button off the "query in flight" busy flags, in ONE place. A busy field returns `None` from its fluor capability accessors, so click / key / Tab / hover dispatch skip it for free — replacing the per-screen hand-rolled "swallow the click / force hover off / lock the field" code that used to live scattered across `on_event`. Symmetric across screens: the launch handle field + Attest button freeze while attesting (`!can_edit_handle()`), the contacts search box + plus button freeze while an add-friend search is in flight (`add_in_flight`).
    ///
    /// Order matters: if the currently-focused widget is about to be disabled, release focus FIRST (via `change_focus(None)`), because a disabled widget's `focus()` accessor returns `None` and `apply_focus_change` could no longer reach it to clear `set_focused`. Called every `tick`; `set_enabled` is idempotent so steady-state frames are free.
    /// The search box glows how its search stands (fluor `set_glow_colour`): yellow while one is in flight, then green or red for as long as its result line shows (cleared by the next click or key, `clear_hints`). Returns whether that glow changed, so the tick repaints.
    pub(super) fn sync_busy_freeze(&mut self) -> bool {
        let busy_launch = matches!(self.state, AppState::Launch(ref s) if !s.can_edit_handle());
        let busy_contacts = self.core.add_in_flight;

        // Release focus before disabling the widget that holds it.
        let focused = self.focused;
        let focus_on_launch = self.textbox.as_ref().map(|t| t.hit_id()) == focused
            || self.attest_btn.as_ref().map(|b| b.hit_id()) == focused;
        let focus_on_contacts = self.contacts_textbox.as_ref().map(|t| t.hit_id()) == focused
            || self.contacts_plus_btn.as_ref().map(|b| b.hit_id()) == focused;
        if (busy_launch && focus_on_launch) || (busy_contacts && focus_on_contacts) {
            self.change_focus(None);
        }

        if let Some(tb) = self.textbox.as_mut() {
            tb.set_enabled(!busy_launch);
        }
        if let Some(btn) = self.attest_btn.as_mut() {
            btn.set_enabled(!busy_launch);
        }
        let search_glow = if busy_contacts {
            Some(fluor::theme::GLOW_PENDING)
        } else {
            match self.search_status {
                Some((_, colour)) if colour == *theme::SEARCH_FAIL_COLOUR => Some(fluor::theme::GLOW_ERROR),
                Some(_) => Some(fluor::theme::GLOW_SUCCESS),
                None => None,
            }
        };
        let mut glow_moved = false;
        if let Some(tb) = self.contacts_textbox.as_mut() {
            tb.set_enabled(!busy_contacts);
            glow_moved = tb.set_glow_colour(search_glow);
        }
        if let Some(btn) = self.contacts_plus_btn.as_mut() {
            btn.set_enabled(!busy_contacts);
        }
        glow_moved
    }

    /// True iff `id` belongs to one of photon's textboxes. Used by `change_focus` to detect focus transitions into / out of a text-input target so the Android IME show/hide signal can be triggered.
    pub(super) fn is_textbox(&mut self, id: Option<HitId>) -> bool {
        let Some(id) = id else {
            return false;
        };
        self.message_textbox
            .as_ref()
            .is_some_and(|t| t.hit_id() == id)
            || self.textboxes_mut().any(|(_, t)| t.hit_id() == id)
    }

    /// The textbox that currently holds focus, or `None`. The Android IME commit path routes the committed string here, since (unlike desktop keys) it has no focus-generic dispatcher.
    pub(super) fn focused_textbox_mut(&mut self) -> Option<&mut Textbox> {
        let focused = self.focused?;
        self.textboxes_mut()
            .find(|(_, t)| t.hit_id() == focused)
            .map(|(_, t)| t)
    }

    /// The textbox whose stamped hit id is `id`, or `None`. Screen-safe: off-screen boxes never stamp under the cursor, so a hit match is always the visible one. The single lookup every pointer-gesture path uses — covers every box (incl. `you_fields`) with no hand-list.
    pub(super) fn textbox_by_hit_mut(&mut self, id: HitId) -> Option<&mut Textbox> {
        if id == HIT_NONE {
            return None;
        }
        self.textboxes_mut()
            .find(|(_, t)| t.hit_id() == id)
            .map(|(_, t)| t)
    }

    /// Pointer press over hit `id`: if it's a textbox, focus it, place the caret under the pointer, and grab the text for the pan (drag = the text follows the finger — see `drag_pan_text`). Multi-tap streak: double → select word, triple → select paragraph (the whole single-line box). The tap interval comes from the OS (Android's ViewConfiguration double-tap timeout via JNI, X11 XSettings on Linux, 400 ms default). Returns true if a textbox was engaged (caller consumes the press so it can't start a window drag). Works for ANY textbox on ANY screen — the uniform pointer model, every platform.
    pub(super) fn textbox_press(&mut self, id: HitId, x: Coord, y: Coord) -> bool {
        // The multi-line compose box lives outside the single-line registry — its press branch first: focus (which raises the soft keyboard thru change_focus), caret at (x, y), the same multi-tap streak (double = word, triple = all), and the drag baseline for selection.
        if self
            .message_textbox
            .as_ref()
            .is_some_and(|t| t.hit_id() == id)
        {
            let now = Instant::now();
            let interval = fluor::host::os_input::double_click_interval();
            let continues = self.last_click_hit == id
                && self
                    .last_click_time
                    .map_or(false, |t| now.duration_since(t) <= interval);
            let streak = if continues {
                (self.click_streak + 1).min(3)
            } else {
                1
            };
            self.last_click_hit = id;
            self.last_click_time = Some(now);
            self.click_streak = streak;
            self.drag_select_hit = id;
            self.pointer_down = true;
            self.change_focus(Some(id));
            if let Some(tb) = self.message_textbox.as_mut() {
                match streak {
                    2 => {
                        let idx = tb.cursor_index_from_xy(x, y);
                        tb.select_word_at(idx);
                    }
                    3 => tb.select_all(),
                    _ => tb.pointer_press(x, y),
                }
            }
            return true;
        }
        // A busy-frozen box (`!is_enabled`) takes no pointer input — treat it as "not a textbox" so the press falls thru to the normal consume, matching the pre-rework behaviour.
        if self
            .textbox_by_hit_mut(id)
            .map_or(true, |tb| !tb.is_enabled())
        {
            // Press landed off every (live) textbox — break any multi-tap streak so a later tap elsewhere-then-back doesn't count as a double.
            self.last_click_hit = HIT_NONE;
            self.drag_select_hit = HIT_NONE;
            return false;
        }
        let now = Instant::now();
        let interval = fluor::host::os_input::double_click_interval();
        let continues = self.last_click_hit == id
            && self
                .last_click_time
                .map_or(false, |t| now.duration_since(t) <= interval);
        let streak = if continues {
            (self.click_streak + 1).min(3)
        } else {
            1
        };
        self.last_click_hit = id;
        self.last_click_time = Some(now);
        self.click_streak = streak;
        self.drag_select_hit = id;
        self.pointer_down = true;
        self.pan_grab_x = x;
        self.pan_grab_y = y;
        self.drag_axis = 0;
        self.change_focus(Some(id));
        let grab_scroll = self.textbox_by_hit_mut(id).unwrap().scroll_offset();
        self.pan_grab_scroll = grab_scroll;
        let tb = self.textbox_by_hit_mut(id).unwrap();
        match streak {
            2 => {
                let idx = tb.cursor_index_from_x(x);
                tb.select_word_at(idx);
            }
            3 => tb.select_all(),
            _ => tb.pointer_press(x),
        }
        true
    }

    /// Pointer drag while a textbox press is live: pan the TEXT with the pointer — `grab_scroll + (x − grab_x)`, unclamped, so the grabbed character (caret riding it) stays under the finger and the text can be carried infinitely either way; `tick()`'s spring pass eases it home after release. A word/paragraph select (streak ≥ 2) doesn't pan. Returns true if the text moved.
    pub(super) fn drag_pan_text(&mut self, x: Coord, y: Coord) -> bool {
        let id = self.drag_select_hit;
        if self.click_streak >= 2 {
            return false;
        }
        // Compose drag = SELECTION on desktop (the multi-line box selects like an editor). On Android a finger drag SCROLLS the text instead — the scroll rides the touch-synthesized wheel deltas in the wheel arm, so the drag must not also grow a selection under the finger.
        #[cfg(target_os = "android")]
        if self.message_textbox.as_ref().is_some_and(|t| t.hit_id() == id) {
            return true;
        }
        #[cfg(not(target_os = "android"))]
        if let Some(tb) = self.message_textbox.as_mut().filter(|t| t.hit_id() == id) {
            tb.pointer_drag(x, y);
            return true;
        }
        // ANDROID AXIS SPLIT (Nick 2026-09-10): a finger on a single-line box decides its axis in the first few pixels — left-right pans/selects the text, up-down is the PAGE scrolling and the box lets go of the gesture (drag_select_hit cleared, so the wheel path stops suppressing the pane scroll; focus + caret stay where the press put them).
        #[cfg(target_os = "android")]
        {
            if self.drag_axis == 0 {
                let (dx, dy) = (x - self.pan_grab_x, y - self.pan_grab_y);
                const DECIDE_PX: Coord = 10.0;
                if dx.abs() < DECIDE_PX && dy.abs() < DECIDE_PX {
                    return false;
                }
                if dy.abs() > dx.abs() {
                    self.drag_axis = 2;
                    self.drag_select_hit = HIT_NONE;
                    return false;
                }
                self.drag_axis = 1;
            }
        }
        let offset = self.pan_grab_scroll + (x - self.pan_grab_x);
        match self.textbox_by_hit_mut(id) {
            Some(tb) => tb.pan_scroll_to(offset),
            None => false,
        }
    }

    /// Pointer release: end the pan (the spring pass in `tick()` takes over easing any overshoot home).
    pub(super) fn textbox_release(&mut self) {
        // A release off the compose box drops any fling it never started; a release ON it leaves the last frame's delta running (the fling — decayed to zero by the tick).
        let compose_id = self.message_textbox.as_ref().map(|t| t.hit_id()).unwrap_or(HIT_NONE);
        if self.drag_select_hit != compose_id {
            self.compose_fling = 0;
        }
        self.pointer_down = false;
        self.drag_select_hit = HIT_NONE;
        self.drag_axis = 0;
    }

    /// True iff both `[` and `]` are currently held. A bracket is "held" if its press timestamp is more recent than its release timestamp, OR the release was within [`CHORD_RELEASE_GRACE`] — that grace absorbs X11's habit of firing a synthetic Release for a held key the instant another key is pressed.
    pub(super) fn brackets_held(&self, now: Instant) -> bool {
        fn key_held(press: Option<Instant>, release: Option<Instant>, now: Instant) -> bool {
            match (press, release) {
                (Some(p), Some(r)) => p > r || now.duration_since(r) < CHORD_RELEASE_GRACE,
                (Some(_), None) => true,
                _ => false,
            }
        }
        key_held(self.chord_lb_press, self.chord_lb_release, now)
            && key_held(self.chord_rb_press, self.chord_rb_release, now)
    }

}

impl super::app_core::Core {
    /// SCORCHED EARTH: delete the ENTIRE Photon app dirs — vault rings, parked `.legacy` backups, orphan blobs, markers, every stray — both casings, config + data. A `*.vsf` filter used to leave blobs/ and strays standing after a "nuke everything" (field, 2026-08-20). The device vault goes first thru kete (retired, then discarded); the rest is swept. Returns the count of the device vault plus the top-level entries removed. Shared by the Security-page wipe and the `[]n` (nuke, keep running) and `[]x` (nuke + exit) chords; `tag` prefixes the log lines. Does NOT touch the tohu session or any in-memory state beyond the retired vault engine — callers handle that.
    pub(super) fn dev_wipe_vault_files(tag: &str) -> usize {
        let mut count = 0usize;
        // The device vault first, thru kete: its engine is retired before its files go, so no Arc of this process writes into deleted files or serves the old identity to the next one.
        match crate::storage::retire_and_discard_device_vault() {
            Ok(true) => {
                crate::logf!("{} discarded the device vault", tag);
                count += 1;
            }
            Ok(false) => crate::logf!("{} no device vault on disk to discard (its engine, if open, is retired)", tag),
            Err(e) => crate::logf!("{} WARN: {}", tag, e),
        }
        // Then whatever else the app dirs still hold: a vault under another root, the parked pre-unification dir, strays.
        let wipe_dir = |dir: Option<std::path::PathBuf>, count: &mut usize| {
            let Some(base) = dir else { return };
            // Both casings: the unified `photon/` dir (device vault) AND the pre-unification `Photon/` parking lot. A wipe means NOTHING survives, parked or live.
            for sub in [crate::storage::APP.dir, "Photon"] {
                let app_dir = base.join(sub);
                let rd = match std::fs::read_dir(&app_dir) {
                    Ok(rd) => rd,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => {
                        // logf, not eprintln: stderr dies with a .app launch, and a wipe that couldn't even LIST the dir is exactly the forensic line a submitted log must carry (the 2026-08-25 resurrection hunt had only the count).
                        crate::logf!("{} WARN: read_dir {}: {}", tag, app_dir.display(), e);
                        continue;
                    }
                };
                for entry in rd.flatten() {
                    let p = entry.path();
                    let removed = if p.is_dir() {
                        std::fs::remove_dir_all(&p)
                    } else {
                        std::fs::remove_file(&p)
                    };
                    match removed {
                        Ok(()) => {
                            crate::logf!("{} deleted {}", tag, p.display());
                            *count += 1;
                        }
                        Err(e) => {
                            // The worst wipe outcome — a file that SURVIVED — was invisible on stderr.
                            crate::logf!("{} WARN: could not delete {}: {}", tag, p.display(), e)
                        }
                    }
                }
            }
        };
        #[cfg(not(any(target_os = "android", target_os = "ferros")))]
        {
            wipe_dir(dirs::config_dir(), &mut count);
            wipe_dir(dirs::data_dir(), &mut count);
        }
        #[cfg(target_os = "android")]
        {
            // On Android the vault lives in the JNI-injected dirs, NOT dirs::config_dir() (which doesn't resolve there) — walk the actual (primary, shadow) pair so a clean genuinely nukes the vault.
            if let Some((primary, shadow)) = crate::storage::android_vault_dirs() {
                wipe_dir(Some(std::path::PathBuf::from(primary)), &mut count);
                if !shadow.is_empty() {
                    wipe_dir(Some(std::path::PathBuf::from(shadow)), &mut count);
                }
            }
        }
        count
    }

    /// Delete this identity's contacts-backup blobs from FGTW — both the fleet-keyed v1 slot and the device-keyed v0 slot this device may have left behind before the re-key.
    /// Runs on a detached thread: two HTTPS round trips must not stall a wipe the user just confirmed, and the outcome changes nothing locally. Every failure is logged and swallowed.
    /// `done_tx` is dropped when the thread is done, which is bounded because each request carries its own 30 s deadline; the process ends only after every such sender is gone (see `wipe_exit_tick`), or the v0 blob would be stranded.
    pub(super) fn sweep_contacts_backup_blobs(&self, done_tx: std::sync::mpsc::Sender<()>) {
        let (Some(session), Some(keypair)) = (self.session.as_ref(), self.device_keypair.as_ref())
        else {
            return; // nothing attested — no identity seed, so no blob was ever written; `done_tx` drops here
        };
        let identity_seed = session.identity_seed;
        let device_secret = *keypair.secret.as_bytes();
        let kp = keypair.clone();

        // The fleet key is cached in the vault; absent (never joined / fan-out never landed) means no v1 blob was ever written.
        let fleet_key: Option<[u8; 32]> = self.storage.as_ref().and_then(|s| {
            s.read_addr(&crate::storage::vault_key("fleet_key", &session.identity_seed))
                .ok()
                .flatten()
                .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok())
        });
        let wake = self.event_proxy.clone();

        let spawned = std::thread::Builder::new().name("contacts-sweep".into()).spawn(move || {
            use crate::network::fgtw::delete_blob_blocking;
            if let Some(fk) = fleet_key {
                let key = crate::storage::cloud::contacts_storage_key(&identity_seed, &fk);
                match delete_blob_blocking(&key, &kp) {
                    Ok(()) => crate::log("CLEAN: contacts backup (fleet-keyed) deleted from FGTW"),
                    Err(e) => crate::logf!("CLEAN: contacts backup delete failed: {}", e),
                }
            }
            // v0: the pre-re-key, device-bound slot. This is the ONLY moment it is deletable — the address needs this device's secret, which is about to be gone.
            let v0 = crate::storage::cloud::contacts_storage_key_v0_device_bound(
                &identity_seed,
                &device_secret,
            );
            match delete_blob_blocking(&v0, &kp) {
                Ok(()) => crate::log("CLEAN: legacy device-keyed contacts blob swept"),
                Err(e) => crate::logf!("CLEAN: legacy contacts blob sweep failed: {}", e),
            }
            drop(done_tx);
            if let Some(w) = wake {
                super::wake_ui(&w);
            }
        });
        crate::log_err!(spawned, "the contacts backup sweep thread spawn");
    }

    /// The wipe's last edge, once per tick (draw or headless): the disk half and the contacts backup sweep are both done (every sender of `wipe_exit_rx` is gone), so the log is flushed and the process ends.
    /// Android closes Photon and does not start it again (owner 2026-11-22: "Just close Photon"): signal -3 has Kotlin clear the session broadcast, finish the task and end the process. A desktop re-execs into a pristine image.
    pub(super) fn wipe_exit_tick(&mut self) {
        let Some(rx) = self.wipe_exit_rx.as_ref() else { return };
        if let Err(std::sync::mpsc::TryRecvError::Empty) = rx.try_recv() {
            return;
        }
        self.wipe_exit_rx = None;
        #[cfg(target_os = "android")]
        {
            crate::log("CLEAN: the vault is discarded and the contacts backup sweep is done; closing Photon");
            crate::flush_log_buffer();
            self.pending_broadcast_signal = -3;
        }
        #[cfg(not(target_os = "android"))]
        {
            crate::log("CLEAN: the vault is discarded and the contacts backup sweep is done; starting again as a blank slate");
            crate::flush_log_buffer();
            match std::env::current_exe() {
                Ok(exe) => self.update_reexec = Some(exe),
                Err(e) => crate::logf!("CLEAN: this image cannot find itself to start again ({}); the next launch starts blank", e),
            }
        }
    }

    /// The wipe's disk half, on the device-wipe worker: the binding cleared on the live vault (an open after the retire would found a fresh vault just to clear it), then the engine retired and its files discarded thru kete, then the strays.
    fn wipe_device_disk() {
        crate::storage::device_binding::clear();
        let count = Self::dev_wipe_vault_files("clean");
        crate::logf!("CLEAN: wiped {} vault file(s); the device is a blank slate", count);
    }
}

impl PhotonApp {

    /// Fully clean this device for a new owner / a fresh identity: retire and discard the device vault (contacts, chains, keypairs, the cached fleet key) AND clear the tohu session (identity_seed + vault_seed + handle_proof), drop all in-memory state, and end the process (Android) or start it again (desktop) once the contacts backup sweep is done. The device KEY is fingerprint-derived (not stored) so it survives — but with no identity bound and an empty vault the device is a blank slate: a new owner types their handle to attest fresh, or JOINs another fleet. This is `[]n` + `[]u` combined, exposed as a real (non-dev-chord) action for the Security page + the removed-device "start fresh" path.
    pub(super) fn clean_device_for_reuse(&mut self) {
        // LastRites sweep for the contacts backup — BEFORE the wipe, because both keys die with it.
        // The v0 blob is device-bound: its address is BLAKE3(identity_seed ‖ device_secret), which only THIS device can compute, so this is the last moment it can ever be deleted. Miss it and the ciphertext is stranded on FGTW forever — unreadable by anyone and unreachable by any purge, exactly the problem `delete_avatar_blocking` exists to avoid for the wall.
        // The v1 blob is fleet-bound, so a sibling could also delete it; we do it here anyway because the departing device may be the last member.
        // Best-effort and off the critical path: an already-absent blob is the goal state, and a failure must never block the wipe.
        // The process ends only once it is done (wipe_exit_tick), so the one moment the v0 blob is deletable is never cut short.
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        self.core.wipe_exit_rx = Some(done_rx);
        self.core.sweep_contacts_backup_blobs(done_tx.clone());
        // The disk half on a worker (the UI thread makes no vault call): the binding on the live vault, then the engine retired and its files discarded thru kete, then the strays. The exit waits for it too.
        let wake = self.core.event_proxy.clone();
        let disk_tx = done_tx.clone();
        let spawned = std::thread::Builder::new().name("device-wipe".into()).spawn(move || {
            super::app_core::Core::wipe_device_disk();
            drop(disk_tx);
            if let Some(w) = wake {
                super::wake_ui(&w);
            }
        });
        if let Err(e) = spawned {
            crate::logf!("CLEAN: the device-wipe thread did not start ({}); wiping on this thread", e);
            super::app_core::Core::wipe_device_disk();
        }
        drop(done_tx);
        tohu::clear_session();
        self.core.session = None;
        self.core.private_s = crate::crypto::blind::PrivateS::None; // zeroized on overwrite
        self.core.contacts.clear();
        self.core.friendship_chains.clear();
        if let Ok(mut pks) = self.core.contact_pubkeys.lock() {
            pks.clear();
        }
        // Pairwise pong-seal keys are identity-flavoured too — the old identity's derived keys must not seal or open anything under the next one.
        if let Ok(mut keys) = self.core.pong_seal_keys.lock() {
            keys.clear();
        }
        self.core.storage = None; // the engine behind it is retired; a fresh vault opens at the next attest
        // EVERY identity-flavoured RAM slot dies here (observed: one identity's avatar surfaced under a different identity after a wipe — the in-place reset only cleared what it knew about, and the settings cache kept feeding the OLD identity's avatar pin + name into the new session's pongs and wall sync).
        // The process ends once the disk half and the contacts backup sweep are done (wipe_exit_tick), but the network and the ticks run until then, so the list must be COMPLETE.
        self.core.fleet_settings = None; // the big one: cached profile.avatar_pin / profile.name of the OLD identity
        if let Ok(mut g) = self.core.fleet_key_ram.lock() {
            *g = None; // the OLD identity's fleet key must not serve the next session's pages
        }
        self.device_avatar_pixels = None;
        self.own_avatar_row = None;
        self.device_avatar_scaled = None;
        self.device_avatar_scaled_diameter = 0;
        self.avatar_set_rx = None; // an in-flight avatar pick must not install under the next identity
        self.group_faces.clear();
        self.group_faces_decoding.clear();
        self.group_faces_unreadable.clear();
        self.core.group_faces_dirty = true;
        self.avatar_pick_for = None;
        self.core.pending_fleet_key = None;
        self.probed_session = None;
        self.attest_roots = None;
        self.probed_handle = None;
        self.core.look_at(None);
        self.forget_drafts();
        self.clear_toast();
        // THE RESURRECTION CLASS (field 2026-08-25, Android): the wipe deleted the vault and the FGTW backup, then the un-cleared RAM re-persisted everything — `conversations` still held every message row (a stuck un-ACK'd note came back with its attempt counter intact) and the next roster push re-uploaded the roster the wipe had just deleted. Until the process ends, this in-place list IS the wipe: every identity-flavoured slot below must die or the identity survives the seconds before the exit.
        self.core.conversations.clear();
        // A row load still running belongs to the identity just wiped: its landings would hydrate nothing, and what it holds must never replay.
        self.core.rows_load = None;
        self.core.chat_replay_queue.clear();
        self.core.pending_sends.clear();
        self.core.send_encrypt_busy.clear();
        if let Ok(mut sr) = self.core.sync_records.lock() {
            sr.clear(); // pong testimony of the OLD identity's rows
        }
        self.core.lane_rearm_cycles.clear();
        self.core.lane_reserve_bursts.clear();
        self.core.chain_pushed_osc.clear();
        self.core.lane_pushed_pos.clear();
        self.core.hist_rid_map.clear();
        self.core.history_serve.clear();
        self.core.blind_flip.clear();
        self.core.attach_progress.clear();
        self.core.attach_confirmed.clear();
        // Conversation view + drafts: a composed draft is identity content too.
        self.msg_hit_rows.clear();
        self.msg_wave_bands.clear();
        self.wave_scrub = None;
        self.conv_filter = ChatFilter::All;
        self.msg_link_hits.clear();
        self.selected_msg = None;
        self.pending_delete = None;
        self.compose_reply_to = None;
        self.compose_edit_of = None;
        self.compose_react_to = None;
        self.msg_wrap = None;
        if let Some(tb) = self.message_textbox.as_mut() {
            tb.clear();
        }
        if let Some(tb) = self.contacts_textbox.as_mut() {
            tb.clear();
        }
        self.search_status = None;
        self.you_fields.clear();
        self.you_fields_loaded = false;
        // Avatar/orb caches beyond the device-avatar slots already cleared below.
        self.core.avatar_dl_started.clear();
        self.core.avatar_local_started.clear();
        self.core.avatar_req_pending.clear();
        self.avatar_probe_cache.clear();
        self.egged_cache.clear();
        self.orb_contact = None;
        self.orb_key = None;
        self.orb_had_avatar = false;
        // Fleet plane: epochs, claims, spine machinery, roster cycle — all keyed to the old fleet.
        self.core.fleet_epoch = None;
        self.core.fleet_epoch_prev = None;
        self.core.fleet_focus_claim = None;
        self.core.fleet_attention = None;
        self.core.ckpt_mint_due = false;
        self.core.ckpt_spineless_holds = 0;
        self.core.ckpt_rows_base = None;
        self.core.ckpt_busy = false;
        self.core.ckpt_rx = None;
        self.core.ckpt_loaded = false;
        self.core.ckpt_last_attempt = None;
        self.core.roster_pull_rx = None;
        self.core.chain_heads_sent.clear();
        // The Octopus page belonged to the identity that opened it.
        self.octopus_open = false;
        self.octopus_view = None;
        self.octopus_peers.clear();
        self.octopus_status = None;
        self.octopus_rx = None;
        self.octopus_who = None;
        if let Some(tb) = self.octopus_search_textbox.as_mut() {
            tb.clear();
        }
        self.octopus_armed = None;
        self.core.roster_push_rx = None;
        self.core.roster_push_queued = false;
        self.core.needs_initial_roster_pull = true;
        self.core.roster_pull_parked_under = None;
        self.core.roster_pull_exhausted = false;
        self.core.fleet_retired.clear();
        self.fleet_release_armed = None;
        self.core.sibling_rows_seen.clear();
        self.core.release_unsynced = (0, 0);
        self.core.release_unsynced_dirty = false;
        self.fleet_lock_armed = None;
        self.fleet_unlock_armed = None;
        self.core.pending_unlock = None;
        self.core.pending_lock = None;
        self.settings_fleet_selected = None;
        self.core.successor_inflight.clear();
        self.core.scoped_regrant_pending.clear();
        self.core.self_avatar_recover_pending = None;
        self.core.fanout_grow_pending = false;
        self.core.keygen_fleet_gate_holding = false;
        self.core.seed_identity_count = 0;
        self.core.published_bell = None;
        // Peer registry: the old identity's mirrored phonebook slice.
        if let Some(ps) = self.core.peer_store.as_ref() {
            if let Ok(mut store) = ps.lock() {
                *store = crate::network::fgtw::PeerStore::new();
            }
        }
        self.core.peer_store_loaded = false;
        self.core.peer_store_persisted_len = 0;
        self.core.registry_converged_fold.clear();
        self.core.self_record_published_for = None;
        // Live wave dies with the identity.
        self.core.active_wave = None;
        // Bridge: locus/interrupt client state everywhere; host-side maps where the shell host exists.
        self.core.bridge_locus = None;
        self.core.bridge_int = None;
        #[cfg(all(unix, not(target_os = "android")))]
        {
            if let Some(p) = self.core.bridge_partials.as_ref() {
                if let Ok(mut m) = p.lock() {
                    m.clear();
                }
            }
            if let Some(f) = self.bridge_fg.as_ref() {
                if let Ok(mut m) = f.lock() {
                    m.clear();
                }
            }
        }
        // Pairing/join machinery: stop flags signalled, channels dropped, candidates gone; the Join machine dropped without a withdraw (the request lapses at fgtw.org on its own, and the wipe sends nothing in this identity's name).
        self.join = None;
        self.end_join_flow();
        // An add of the old identity's fleet must not land in the new session: the Add machine goes, and its job answers are drained with the Depart machine's below.
        self.add = None;
        self.add_view = None;
        self.add_wake = None;
        self.add_radios = (false, false);
        self.add_page_shown = false;
        self.add_key_held = false;
        self.add_ble_fed = None;
        self.add_device_wordcheck_text.clear();
        self.core.beacon_scan_active = false;
        // Departure state, both sides: no request of ours stands on a wiped device, and none of the old fleet's is ours to answer.
        self.depart = None;
        self.depart_nfc_serve = None;
        self.depart_was_denied = false;
        while self.core.flow_rx.try_recv().is_ok() {}
        self.core.lan_heard.clear();
        self.add_join_status.clear();
        self.add_join_words = None;
        self.add_join_rx = None;
        self.add_join_handle = None;
        self.launch_add_mode = false;
        self.core.add_in_flight = false;
        self.joiner_selected = false;
        // Drain every worker-result channel: an in-flight result of the OLD identity (a keygen completing, a decrypted row, a durable verdict) must not land in the NEW session.
        while self.core.clutch_keygen_rx.try_recv().is_ok() {
            self.core.clutch_jobs_in_flight.set(self.core.clutch_jobs_in_flight.get() - 1);
        }
        while self.core.clutch_kem_encap_rx.try_recv().is_ok() {
            self.core.clutch_jobs_in_flight.set(self.core.clutch_jobs_in_flight.get() - 1);
        }
        while self.core.clutch_ceremony_rx.try_recv().is_ok() {
            self.core.clutch_jobs_in_flight.set(self.core.clutch_jobs_in_flight.get() - 1);
        }
        while self.core.clutch_kem_decap_rx.try_recv().is_ok() {
            self.core.clutch_jobs_in_flight.set(self.core.clutch_jobs_in_flight.get() - 1);
        }
        while self.core.avatar_dl_rx.try_recv().is_ok() {}
        while self.core.attach_installed_rx.try_recv().is_ok() {}
        while self.core.hist_opened_rx.try_recv().is_ok() {}
        while self.core.chain_sync_opened_rx.try_recv().is_ok() {}
        while self.core.braid_rx_rx.try_recv().is_ok() {}
        while self.core.braid_tx_rx.try_recv().is_ok() {}
        while self.core.persist_done.1.try_recv().is_ok() {}
        while self.core.fleet_rotated_rx.try_recv().is_ok() {}
        while self.core.inbox_check_rx.try_recv().is_ok() {}
        if let Some(rx) = self.core.contact_members_rx.as_ref() {
            while rx.try_recv().is_ok() {}
        }
        if let Some(rx) = self.core.successor_rx.as_ref() {
            while rx.try_recv().is_ok() {}
        }
        if let Some(rx) = self.core.fleet_evt_rx.as_ref() {
            while rx.try_recv().is_ok() {}
        }
        self.core.pb_resolve_rx = None;
        self.core.pb_resolve_cursor = 0;
        self.diag_log_close();
        crate::network::status::set_profile_name(""); // pong slots: empty/zero = omitted
        crate::network::status::set_avatar_pin(&[0u8; 64]);
        self.core.pending_broadcast_signal = -1; // Android: drop the sticky session broadcast now; -3 follows when the sweep is done
        { let phase = self.core.not_signed_in_phase(); self.enter(phase); }
        // A wipe is the ultimate re-proof teardown: a retained handle turned "attest fresh" into "press the button" (field 2026-08-25 — Shred left the handle sitting in the attest field).
        self.clear_handle_for_reproof();
        crate::log("CLEAN: session cleared; the process ends once the vault is discarded and the contacts backup sweep is done");
        // No exec and no relaunch here: a process that held the old identity must not carry on as the next one (the retired engine errs on any stale handle, but every other static of the old session is still in RAM).
        // Android closes Photon (owner 2026-11-22: "Just close Photon"); a desktop execs into a pristine image, the update machinery's re-exec. Both wait for the wipe's edge in wipe_exit_tick.
    }

    /// Dispatch a chord action character (`a`, `h`, `p`, etc.) that was pressed while both brackets are held. Returns true if anything happened (caller should request a redraw); false for unknown letters (no-op fallthrough — no whitelist so new bindings only add to dispatch, not gating).
    pub(super) fn handle_chord_action(&mut self, ac: char, ctx: &mut Context) -> bool {
        use std::sync::atomic::Ordering;
        let mut acted = true;
        match ac {
            'h' => {
                self.show_hitmask = !self.show_hitmask;
                paint::DEBUG_SHOW_HITMASK.store(self.show_hitmask, Ordering::Relaxed);
                crate::logf!("[]h hitmask = {}", self.show_hitmask);
                if self.show_hitmask {
                    // xorshift32 seeded from process nanos → 256 random opaque RGBs stored in α + darkness. Fresh palette every toggle so distinct IDs always pop visually.
                    let seed = (std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.subsec_nanos())
                        .unwrap_or(1))
                        | 1;
                    let mut s = seed;
                    self.debug_hit_colours.clear();
                    self.debug_hit_colours.reserve(256);
                    for _ in 0..256 {
                        s ^= s << 13;
                        s ^= s >> 17;
                        s ^= s << 5;
                        let r = (s >> 16) & 0xFF;
                        s ^= s << 13;
                        s ^= s >> 17;
                        s ^= s << 5;
                        let g = (s >> 16) & 0xFF;
                        s ^= s << 13;
                        s ^= s >> 17;
                        s ^= s << 5;
                        let b = (s >> 16) & 0xFF;
                        let visible = (r << 16) | (g << 8) | b;
                        let dark = visible ^ 0x00FFFFFF;
                        self.debug_hit_colours.push(0xFF000000 | dark);
                    }
                }
            }
            'p' => {
                let cur = paint::DEBUG_SKIP_PREMULT.load(Ordering::Relaxed);
                paint::DEBUG_SKIP_PREMULT.store(!cur, Ordering::Relaxed);
                crate::logf!("[]p skip-premult = {}", !cur);
            }
            'a' => {
                // Cycle: off (0) → grayscale (1) → force-opaque (2) → off.
                let cur = paint::DEBUG_SHOW_ALPHA.load(Ordering::Relaxed);
                let next = (cur + 1) % 3;
                paint::DEBUG_SHOW_ALPHA.store(next, Ordering::Relaxed);
                let label = match next {
                    0 => "off",
                    1 => "grayscale",
                    _ => "force-opaque",
                };
                crate::logf!("[]a show-alpha = {} ({})", next, label);
            }
            'c' => {
                let cur = paint::DEBUG_SKIP_CHROME.load(Ordering::Relaxed);
                paint::DEBUG_SKIP_CHROME.store(!cur, Ordering::Relaxed);
                if let Some(chrome) = self.chrome.as_mut() {
                    chrome.invalidate_chrome();
                }
                crate::logf!("[]c skip-chrome = {}", !cur);
            }
            'l' => {
                let cur = paint::DEBUG_SKIP_CONTROLS.load(Ordering::Relaxed);
                paint::DEBUG_SKIP_CONTROLS.store(!cur, Ordering::Relaxed);
                if let Some(chrome) = self.chrome.as_mut() {
                    chrome.invalidate_chrome();
                }
                crate::logf!("[]l skip-controls = {}", !cur);
            }
            'r' => {
                if let Some(chrome) = self.chrome.as_mut() {
                    chrome.invalidate_bg();
                    chrome.invalidate_chrome();
                }
                crate::logf!("[]r force-redraw");
            }
            'f' => {
                let cur = paint::DEBUG_SHOW_FPS.load(Ordering::Relaxed);
                paint::DEBUG_SHOW_FPS.store(!cur, Ordering::Relaxed);
                crate::logf!("[]f fps-strip = {}", !cur);
            }
            'w' => {
                let cur = paint::DEBUG_SHOW_DAMAGE.load(Ordering::Relaxed);
                paint::DEBUG_SHOW_DAMAGE.store(!cur, Ordering::Relaxed);
                crate::logf!("[]w damage-outline = {}", !cur);
            }
            'd' => {
                let cur = paint::DEBUG_SHOW_FADE.load(Ordering::Relaxed);
                paint::DEBUG_SHOW_FADE.store(!cur, Ordering::Relaxed);
                crate::logf!("[]d screen-decay = {}", !cur);
            }
            'b' => {
                let cur = paint::DEBUG_SHOW_OPAQUE_SCAN.load(Ordering::Relaxed);
                paint::DEBUG_SHOW_OPAQUE_SCAN.store(!cur, Ordering::Relaxed);
                crate::logf!("[]b opaque-scan tint = {}", !cur);
            }
            'n' => {
                // Nuke the local VAULT only — wipes every .vsf in the Photon app dirs (contacts, CLUTCH slots, ephemeral keypairs, friendship chains; also catches old-path strays and derivation-change orphans). Deliberately does NOT touch the tohu session: the identity_seed/vault_seed/handle_proof stay in memory + cache, so you remain attested on Ready with a freshly-empty vault. To clear the identity itself, use []u (de-attest). Only fires in development builds.
                let count = super::app_core::Core::dev_wipe_vault_files("[]n");
                // Drop the in-memory vault state so the UI reflects the wipe immediately. Keep the session: the old engine is retired, so the session gets a fresh vault under the same identity and the app stays usable without a relaunch.
                self.core.storage = match (self.core.session.as_ref(), self.core.device_keypair.as_ref()) {
                    (Some(s), Some(kp)) => crate::storage::open_session_vault(s.identity_seed, crate::storage::session_key_root(s), *kp.secret.as_bytes())
                        .map_err(|e| crate::logf!("[]n the fresh vault did not open: {}", e))
                        .ok(),
                    _ => None,
                };
                self.core.contacts.clear();
                self.core.friendship_chains.clear();
                if let Ok(mut pks) = self.core.contact_pubkeys.lock() {
                    pks.clear();
                }
                // Contacts are gone, so their pairwise pong-seal keys go with them (a re-add re-derives).
                if let Ok(mut keys) = self.core.pong_seal_keys.lock() {
                    keys.clear();
                }
                // Drop S too (zeroized) — the reset-recovery E2E is exactly "[]n then reconstitute from a friend's blind"; keeping it in RAM would fake the recovery.
                self.core.private_s = crate::crypto::blind::PrivateS::None;
                crate::logf!(
                    "[]n nuked {} vault file(s); session kept (still attested)",
                    count
                );
            }
            'u' => {
                // De-attest — clear the tohu session (identity_seed/vault_seed/handle_proof) and drop back to the attest screen, leaving the vault on disk intact. The identity is deterministic from the handle, so re-typing it re-derives the same roots. Mirror of []n: []u forgets WHO you are, []n forgets WHAT you've stored. Only fires in development builds.
                tohu::clear_session();
                self.core.session = None;
                self.core.private_s = crate::crypto::blind::PrivateS::None; // zeroized on overwrite — no identity, no S
                self.core.pending_broadcast_signal = -1; // Android: drop the sticky session broadcast.
                { let phase = self.core.not_signed_in_phase(); self.enter(phase); }
                self.clear_handle_for_reproof();
                crate::logf!("[]u de-attested; session cleared — re-type handle to re-attest");
            }
            'x' => {
                // Full clean-slate reset for the dev loop: nuke the vault ([]n), clear the session ([]u), then KILL the process so the window dies and the next launch starts truly fresh — no lingering in-memory state, no half-reset UI. The disk wipe is the part that must persist; everything else dies with the process, so we exit right after.
                // Clear the device-identity BINDING marker too, or the next launch sees a still-bound device and shows "this device already carries an identity — type its handle to resume" (device_binding.vsf lives in the config dir, OUTSIDE the vault the wipe above walks, so it survives a vault nuke). []x means TRULY fresh; the proper Security-page shred (clean_device_for_reuse) already clears it, and this dev chord must match.
                // On the live vault, before the wipe retires it: an open after the retire would found a fresh vault just to clear it.
                crate::storage::device_binding::clear();
                let count = super::app_core::Core::dev_wipe_vault_files("[]x");
                tohu::clear_session();
                crate::clear_log(); // wipe photon.log.vsf too — a clean relaunch leaves no trace
                eprintln!(
                    "[]x nuked {} vault file(s) + de-attested + cleared device binding + wiped logs; exiting for a clean relaunch",
                    count
                );
                std::process::exit(0);
            }
            _ => acted = false,
        }
        if acted {
            ctx.window.request_redraw();
        }
        acted
    }
}

// Under test, ferros's page list on any target, so a desktop render of the ferros layout (a safe circle) shows the pages ferros gets; never compiled into a build.
#[cfg(test)]
thread_local! {
    pub(crate) static FERROS_PAGES_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
