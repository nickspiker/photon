//! `render_frame` — the whole-frame paint, split out of the `FluorApp::render` trait method so the frame body lives in its own file.

use super::*;

/// The bracket chords the Diagnostics page offers as pills on an Android dev build (see the DEBUG ROW); their settings-pill slots start at DEBUG_PILL_SLOT0.
pub(super) const DEBUG_PILL_CHORDS: &[&str] = &["h", "p", "a", "c", "l", "r", "f", "w", "d", "b"];
pub(super) const DEBUG_PILL_SLOT0: HitId = 10;
/// The Ideas page's two pills in the settings pill block.
pub(super) const IDEAS_PILL_IDEA: HitId = 20;
pub(super) const IDEAS_PILL_FIX: HitId = 21;
/// The Octopus page's pills in the settings pill block: Refresh, Nuke all, Filter, All, then one per fgtw.org bucket from slot 8 up to the block's end.
pub(super) const OCTOPUS_PILL_REFRESH: HitId = 0;
pub(super) const OCTOPUS_PILL_NUKE: HitId = 1;
pub(super) const OCTOPUS_PILL_FILTER: HitId = 2;
pub(super) const OCTOPUS_PILL_ALL: HitId = 3;
pub(super) const OCTOPUS_PILL_BUCKET0: HitId = 8;
pub(super) const OCTOPUS_BUCKET_SLOTS: HitId = super::driver::SETTINGS_PILL_SLOTS - OCTOPUS_PILL_BUCKET0;

/// Lines an image attachment's preview band reserves above its pill (typed attachments 2026-09-10): the row's micro thumb, or the decoded preview blob (twice as tall).
pub(super) const IMG_PREVIEW_LINES: usize = 4;
pub(super) const IMG_PREVIEW_LINES_FULL: usize = 8;

/// THE settings-pane hairline (Nick 2026-09-10: "a unified style"): the conversation's divider — pure white at α=1/8, one ru thick — drawn edge to edge across the whole content pane, never inset. Every settings page that separates rows draws its dividers thru here.
fn pane_hairline(canvas: &mut Canvas, layout: &SettingsLayout, y: f32, ru: f32, clip: Option<fluor::paint::Clip>) {
    paint::fill_rect(canvas, layout.content.x as isize, y as isize, layout.content.w as isize, hairline_px(ru) as isize, theme::VERSION_COLOUR, clip, None);
}

/// The hash a conversation row's wrapped lines are kept under (`msg_wrap_rows`): the body it shows and the face it is shaped in.
fn wrap_body_hash(body: &str, oxanium: bool) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    body.hash(&mut h);
    oxanium.hash(&mut h);
    h.finish()
}

/// Greedy word wrap against a pixel width: one measure per candidate join. The attest band and stream entry #0's status line both need it — long ceremony steps and locked-device messages must fold, never run off the sides.
fn wrap_to_width(text: &mut fluor::text::TextRenderer, s: &str, style: &TextStyle, max_w: f32) -> Vec<String> {
    // Explicit '\n' is an authored break (the clutch steps use line returns, never dashes — Nick 2026-09-07): each segment wraps independently and the break always survives.
    if s.contains('\n') {
        return s.lines().flat_map(|seg| wrap_to_width(text, seg, style, max_w)).collect();
    }
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in s.split_whitespace() {
        let cand = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
        if !cur.is_empty() && text.measure_text(&cand, style) > max_w {
            lines.push(std::mem::take(&mut cur));
            cur = word.to_string();
        } else {
            cur = cand;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

/// Place a labelled checkbox in a Flow: its natural width when the label fits, the whole pane width with a WRAPPED label when it does not (a scaled-up font, a narrow phone — Nick 2026-09-09: "Auto-attest on reboot", "Be a custodian", "Chime", "Vibrate on incoming", "Check for updates" all ran off the pane). The band grows to the wrapped height; the box stays one square (fluor Checkbox::box_side).
fn flow_checkbox(flow: &mut Flow, canvas: &mut Canvas, text: &mut fluor::text::TextRenderer, hit_map: &mut [HitId], cb: &mut fluor::widgets::Checkbox, label: &str, size: f32) {
    cb.set_label(label);
    cb.set_font_size(size);
    let side = size * 1.3;
    let natural = side + size * 0.5 + text.measure_text(label, &TextStyle::new(size, 0)) + size * 0.3;
    let w = natural.min(flow.w.max(side * 2.0));
    // Width first, so the height measurement wraps at the width the label will actually get.
    cb.set_rect(flow.x + w * 0.5, flow.y, w, side);
    let h = cb.needed_height(text);
    let band = flow.band(h + size * 0.7);
    cb.set_rect(band.x + w * 0.5, band.center_y(), w, h);
    cb.render_content_into(canvas, text, None, Some(hit_map));
}

/// SCROLL AS A MEMMOVE: a pane's draw clip narrowed to the frame's damage when the shift path is on — rows outside it arrived by memmove and are already in the buffer (painting them again would only cost); untouched otherwise.
/// The frame less a scrolling pane, as four rects (some empty): the rows above and below it at the frame's width, and the columns beside it at its height.
/// On a memmove frame these stand still while the noise under them moves with the pane, so damage_rect draws them again whole (the one noise field, owner 2026-11-21).
/// `pane` lies inside the `vw × vh` frame, which damage_rect checks before it asks.
pub(super) fn around_pane(pane: fluor::canvas::PixelRect, vw: usize, vh: usize) -> [fluor::canvas::PixelRect; 4] {
    use fluor::canvas::PixelRect;
    [PixelRect::new(0, 0, vw, pane.y0), PixelRect::new(0, pane.y1, vw, vh), PixelRect::new(0, pane.y0, pane.x0, pane.y1), PixelRect::new(pane.x1, pane.y0, vw, pane.y1)]
}

/// The clip is narrowed to the box of the frame's rects where they meet it, not to their own box: a memmove frame's rects (the band, the overlays, the fixed bands around the pane) have the whole frame for their box, while inside the pane they are the band and the overlays.
fn clip_to_damage(clip: fluor::paint::Clip, hinted: bool, rects: &[fluor::canvas::PixelRect]) -> fluor::paint::Clip {
    if !hinted {
        return clip;
    }
    let pane = fluor::canvas::PixelRect::new(clip.x_start, clip.y_start, clip.x_end, clip.y_end);
    // Each rect cut at the pane (an empty result where they do not meet, which the union passes over).
    let damage = rects.iter().map(|r| fluor::canvas::PixelRect::new(r.x0.max(pane.x0), r.y0.max(pane.y0), r.x1.min(pane.x1), r.y1.min(pane.y1))).fold(fluor::canvas::PixelRect::empty(), |a, r| a.union(r));
    // No rect meets the pane: an empty clip at its top, so nothing in it is drawn.
    if damage.is_empty() {
        return fluor::paint::Clip::new(clip.x_start, clip.y_start, clip.x_start, clip.y_start);
    }
    fluor::paint::Clip::new(damage.x0, damage.y0, damage.x1, damage.y1)
}

impl super::app_core::Core {
    /// The contacts screen's drawn title: how many devices answer. Read by the render and by the tick, which sets it on the chrome BEFORE the frame's damage is decided, so a count that moves at rest repaints the title's band alone (a title set during the render landed after the damage and showed only when something else redrew there; ferros Pro 2026-11-17).
    pub(super) fn ready_title(&self) -> String {
        // A safe circle's orb (ferros) has no title beside it, exactly as the render's title says, so the tick and the render set the same string.
        // Until 2026-11-18 the tick set the count and the render set nothing, each frame undoing the other: the chrome re-rastered every frame at rest (14 % of the Pro's frame, about 60 a second) and every scroll's memmove was refused for a dirty chrome.
        if crate::ui::safe_circle().is_some() {
            return String::new();
        }
        // Nodes, not people (Nick 2026-11-29: "it need not say 7 peers, it need say 16 nodes, or however many devices answer"): every device that has answered this one since its network last came up, our siblings included, this device not.
        // Until 2026-12-17 it was every phonebook record signed within a week, answered or not, so a MacBook started with no network read 12 nodes.
        tr(Msg::NodesOnline(self.phonebook_counts().2)).into_owned()
    }

    /// The phonebook in three numbers: the people in it other than us, their devices other than this one, and how many of those devices have answered since the network last came up.
    pub(super) fn phonebook_counts(&self) -> (usize, usize, usize) {
        let own_device = self.device_keypair.as_ref().map(|kp| kp.public.to_bytes());
        let own_person = self.our_handle_proof();
        self.handle_query
            .as_ref()
            .and_then(|hq| hq.get_transport())
            .and_then(|t| {
                t.lock().ok().map(|s| {
                    (
                        own_person.map_or_else(|| s.handle_count(), |hp| s.handle_count_excluding(&hp)),
                        own_device.map_or_else(|| s.peer_count(), |d| s.device_count_excluding(&d)),
                        s.heard_count_excluding(own_device.as_ref()),
                    )
                })
            })
            .unwrap_or((0, 0, 0))
    }
}

impl PhotonApp {

    /// The full frame paint — the body of [`FluorApp::render`], verbatim; the trait method in `driver.rs` delegates here so the paint code can live in its own file.
    pub(super) fn render_frame(&mut self, target: &mut [Px], ctx: &mut Context) {
        self.drain_core_events();
        // The scene is about to be painted in full: clear the dirty flag NOW, so a flag raised DURING this render (a first-frame measurement that moved the rows) survives to claim the next frame instead of being wiped at the end of this one (field 2026-10-01: the contacts sat under the wrapped filter strip's second line until a scroll forced another frame — the correction frame was asked for and then forgotten).
        self.core.scene_dirty = false;
        self.slide_dirty = false;
        // The rings this frame shows are kept afresh (a row off the screen is not among them: its ring is drawn as it is when a scroll brings it in).
        self.ready_rings.clear();
        // The rings owed a frame are drawn by this one (`damage_rect` took their boxes before it, or the frame is whole).
        self.ring_damage.clear();
        // The strip's box is this frame's to record, on a conversation that draws one.
        self.strip_live_rect = None;
        // So are the rows of the open conversation it lays out.
        self.conv_view = None;
        // A launch-box refill waiting on the text renderer (the minting retype puts the first entry back on a mismatch or a cancel).
        if let Some(s) = self.launch_refill.take() {
            if let Some(tb) = self.textbox.as_mut() {
                tb.set_text(&s, ctx.text);
            }
        }
        // Standing render probe (born in the 2026-08-08 typing-lag hunt, kept for regressions). A Drop guard so it fires on every return path. The bar is a MISSED 60fps FRAME: the phone's healthy full-viewport render is 9-16ms, and the hunt's original 8ms bar logged every one of those — 3,326 lines in a 15-minute field log, the single biggest log-volume source (2026-08-09).
        // Stage marks ride the guard (the render-pass sub-profiler, TICKETS 2026-08-21: 5.8/8.3/8.8s single renders named no stage): each `mark` stamps the elapsed ms at a boundary, and a pass past ONE SECOND logs them — bg+chrome, the screen body, and the tail (overlays, extent, chrome finalize) fall out by subtraction.
        struct RenderTimer(std::time::Instant, &'static str, Vec<(&'static str, u128)>, bool);
        impl RenderTimer {
            fn mark(&mut self, stage: &'static str) {
                self.2.push((stage, self.0.elapsed().as_millis()));
            }
        }
        impl Drop for RenderTimer {
            fn drop(&mut self) {
                let ms = self.0.elapsed().as_millis();
                if ms > 16 {
                    crate::logf!("PERF: render took {}ms on {} (UI thread)", ms, self.1);
                }
                // `self.3`: the scroll instrument asked for the stage breakdown on this frame (a memmove frame, dev builds).
                if ms > 1000 || self.3 {
                    let mut prev = 0u128;
                    let stages: Vec<String> = self.2.iter().map(|(s, t)| {
                        let d = t - prev; // stages are pushed in order off one Instant, so each t ≥ the one before
                        prev = *t;
                        format!("{s} {d}ms")
                    }).collect();
                    crate::logf!("PERF: render stages on {} — {}, tail {}ms", self.1, stages.join(", "), ms - prev); // ms is read after every stage, off the same Instant
                }
            }
        }
        let mut _rt = RenderTimer(
            std::time::Instant::now(),
            // Every state named exactly — a sustained render storm hid behind "other" in a 2026-08-15 field log and the label couldn't say WHICH screen was looping.
            match self.state {
                AppState::Conversation => "Conversation",
                AppState::Ready => "Ready",
                AppState::Launch(_) => "Launch",
                AppState::Searching => "Searching",
                AppState::AddDevice => "AddDevice",
                AppState::Connected { .. } => "Connected",
                AppState::Settings(SettingsPage::You) => "Settings:You",
                AppState::Settings(SettingsPage::Fleet) => "Settings:Fleet",
                AppState::Settings(SettingsPage::Security) => "Settings:Security",
                AppState::Settings(SettingsPage::Recovery) => "Settings:Recovery",
                AppState::Settings(SettingsPage::Appearance) => "Settings:Appearance",
                AppState::Settings(SettingsPage::Notifications) => "Settings:Notifications",
                AppState::Settings(SettingsPage::Ideas) => "Settings:Ideas",
                AppState::Settings(SettingsPage::Updates) => "Settings:Updates",
                AppState::Settings(SettingsPage::Diagnostics) => "Settings:Diagnostics",
                AppState::Settings(SettingsPage::Language) => "Settings:Language",
                AppState::Settings(SettingsPage::Vault) => "Settings:Vault",
                AppState::Settings(SettingsPage::Wave) => "Settings:Wave",
                AppState::Settings(SettingsPage::Beam) => "Settings:Beam",
                AppState::Settings(SettingsPage::Dozenal) => "Settings:Dozenal",
                AppState::Settings(SettingsPage::Conversations) => "Settings:Conversations",
                AppState::Settings(SettingsPage::About) => "Settings:About",
                AppState::Settings(SettingsPage::Octopus) => "Settings:Octopus",
                AppState::ConversationPanel(_) => "ConversationPanel",
            },
            Vec::new(),
            false
        );
        // Press-hold-release: sync the "held" visual on every clickable WIDGET (attest / + / send Buttons) to the pointer arbiter's currently-pressed hit id. On desktop the host's overlay pass then paints the held tint from each Button's `tint_delta`; the app's own hit-stamped elements (pills, contact rows, nav rows) read `ctx.pressed_hit` directly further down. Must run before the widget tree is walked for overlay deltas (post-render), so a press lights up the same frame.
        let pressed_hit = ctx.pressed_hit;
        widget::apply_pressed(self, pressed_hit);
        // Publish the frame's hovered hit id for every immediate-mode action pill (settings/launch/contact-panel) so fluor's shared pill renderer can light the hovered one — the hover the hand-rolled pills never had. One set, read by draw_stub_pill* below; retained Buttons get hover via the overlay-delta pass instead.
        super::set_stub_hover(self.hover_hit);
        // Compute chord-held state BEFORE taking the mutable `chrome` borrow — `brackets_held` reads `&self` and the chrome borrow lives thru the entire render. Update `last_chord_held` here too so the next frame's `damage_rect` knows whether to include the hint bbox for the one-frame clear.
        let held_now = self.brackets_held(Instant::now());
        self.last_chord_held = held_now;
        let show_hitmask = self.show_hitmask;
        // Snapshot the colour table so the post-flatten hitmask overlay can read it after the chrome borrow ends.
        let buf_w = ctx.viewport.width_px as usize;
        let buf_h = ctx.viewport.height_px as usize;

        // Arm the zoom hint: the host swallows zoom events and mutates `ru` directly, so we detect a zoom by `ru` changing frame-to-frame. Arm only when a zoom modifier is held (so a programmatic/resize ru change wouldn't trigger it, and merely holding Ctrl with no scroll doesn't either — the change is what arms it). `ModifiersChanged` clears it on release.
        let zoom_mod_held = ctx.modifiers.control_key() || ctx.modifiers.super_key();
        if ctx.viewport.ru != self.last_ru {
            if zoom_mod_held {
                self.zoom_hint = true;
            }
            self.last_ru = ctx.viewport.ru;
        }
        // Dev-only: the zoom-% readout is a debugging aid, not a shipped affordance. Desktop shows it while a zoom modifier is held after a change (`zoom_hint`); Android pinch-zoom has NO keyboard modifier to arm/clear against, so there we show it whenever `ru` sits away from 100% — always accurate, no touch-release event needed (which fluor's multi-touch layer doesn't emit yet).
        let show_zoom = cfg!(feature = "development")
            && (self.zoom_hint
                || (cfg!(target_os = "android") && (ctx.viewport.ru - 1.0).abs() > 0.001));

        // The open conversation's contact row + compose gate, resolved ONCE before the chrome borrow — the borrow lives thru the whole render, so no `&self` method can run past this point.
        let active_ci = self.core.active_contact();
        // The open conversation's HEADER (ConvHeader): one view at any size, resolved here before the borrow — a group is no longer painted thru a transient contact.
        let active_gi = self.core.active_molecule();
        // The conversation panel's rail and the two-person conversation's person — asked here, before the chrome borrow (the panel draws inside it).
        let conv_rail = self.core.conversation_rail();
        let conv_pair_person = self.core.pair_person();
        let conv_hdr: Option<super::ConvHeader> = self.core.conv_header();
        let active_gid: Option<crate::types::molecule::MoleculeId> = active_gi.map(|gi| self.core.molecule_rosters[gi].0);
        // Where a roster-backed conversation stands (Joining, CatchingUp, Standing, Left) — the status line under its header reads it, as a pair's reads its CLUTCH step.
        let active_phase: Option<crate::storage::molecule::MoleculePhase> = active_gid.map(|g| self.core.molecule_locals.iter().find(|(lg, _)| *lg == g).map(|(_, l)| l.phase).unwrap_or_default());
        // A member's name grant by party id, for the author line above each incoming group row ("Pending…" until their fold names them).
        let molecule_names: Vec<([u8; 32], String)> = active_gi
            .map(|gi| self.core.molecule_rosters[gi].1.members.values().map(|m| (m.party, if m.name.is_empty() { tr(Msg::PendingMember).into_owned() } else { m.name.clone() })).collect())
            .unwrap_or_default();
        // THE DELIVERY RING (Nick 2026-10-25: "equal segments per identity, consistent for 1 or 1000"), snapshotted pre-chrome: the conversation's people in join order, and the stamps of our rows that have not left this device yet.
        let ring_us: [u8; 32] = self.core.own_party_id().unwrap_or([0u8; 32]);
        let ring_parties: Vec<[u8; 32]> = match (active_gi, self.core.active_conversation) {
            (Some(gi), _) => self.core.molecule_rosters[gi].1.join_order(),
            (None, Some(id)) => {
                let mut v = self.core.members_of(id);
                v.sort_unstable();
                v
            }
            _ => Vec::new(),
        };
        // A fleet of one has no sibling to hold a row: this device IS the fleet, so our wedge is our colour at once.
        let ring_fleet_of_one = !self.core.has_usable_sibling();
        let compose_ready = self.core.compose_ready();
        // Prompt-gate snapshot (same pre-chrome discipline): bridge command in flight → the send arrow dims and submit refuses.
        let bridge_held = active_ci.map_or(false, |ci| {
            self.core.contacts.get(ci).map_or(false, |c| c.is_sibling)
                && self.core.bridge_inflight_target(ci).is_some()
        });
        // The ranked reaction strip, same pre-chrome discipline (reads fleet settings thru &self). Cheap: a prefix scan of the settings map.
        let ranked_reactions = self.core.ranked_reactions();
        // Title-bar text by screen, computed BEFORE the chrome borrow (peer count reads `self.core.handle_query` / `self.core.session`). Launch/attest shows the "← Network" affordance; once attested (Ready) it shows the peer count — distinct identities in the store EXCLUDING our own: peers are PEOPLE, so the FGTW seed is not a peer (the old `+1` when online) and neither are our own fleet siblings (their records ride the same store for direct routing). `set_title` only re-rasterizes chrome when the string actually changes, so this is cheap to recompute each frame.
        let title_text: String = if crate::ui::safe_circle().is_some() {
            // A safe circle's orb (ferros) hangs at the top centre with the console's circles either side: no title beside it, and each screen names itself under the orb.
            String::new()
        } else if self.wave_screen() {
            // The wave screen names the other party itself, under the square — no chrome title behind it.
            String::new()
        } else if matches!(
            self.state,
            AppState::Conversation | AppState::ConversationPanel(_)
        ) {
            // Pending… until they publish a real name — the title bar is a visual surface; the pseudonym lives ONLY in the contact panel's identity section (Nick 2026-08-21, matching the contact list). Siblings show their machine name; a group its shared title.
            conv_hdr
                .as_ref()
                .map(|h| h.title.clone())
                .unwrap_or_else(|| tr(Msg::ConversationTitle).into_owned())
        } else if matches!(self.state, AppState::Ready) {
            self.core.ready_title()
        } else if matches!(self.state, AppState::Settings(_)) {
            // The settings screen draws its own "Settings" heading in the header band — a chrome title would double up behind it (portrait showed "‹ Network" bleeding thru the heading).
            String::new()
        } else {
            tr(Msg::NetworkBack).into_owned()
        };

        // Clamp the contacts block scroll and refresh the contacts widget layout BEFORE taking the long-lived `chrome` borrow. The whole user section (avatar, hint, search box, separator) now scrolls with the contact rows as one block, and the search box / plus button rects are positioned in `update_widget_layout` off `contacts_scroll`; doing this here (rather than inside the borrowed render block, which can't call `&mut self`) keeps the box, the avatar, and the rows all reading the SAME clamped offset within a frame — no one-frame mismatch at the over-scroll boundary. The formula matches the in-block geometry exactly: `max_scroll = (rows.y0 + matching·row_h) − buf_h`, hard-stopped at 0. Scrolled Y for the Ready-screen version watermark (rides the scroll block); `None` on other screens, where the version uses its pinned `version_cy`.
        let mut ready_block_version_y: Option<f32> = None;
        if matches!(self.state, AppState::Ready) {
            let rl = ReadyLayout::compute(buf_w, buf_h, ctx.viewport.ru);
            let row_h = rl.row_height.max(1) as isize; // WHY/PROOF: a window shorter than one row computes a 0 row height, and the row walk steps by it — one pixel per row is the floor that keeps it a walk
            let filter: String = self
                .contacts_textbox
                .as_ref()
                .map(|t| t.chars.iter().collect::<String>().to_lowercase())
                .unwrap_or_default();
            // A handle typed exactly matches its contact too (typed_handle_party); the render pass below filters the same way.
            let typed_party = super::app_core::Core::typed_handle_party(&self.contacts_textbox.as_ref().map(|t| t.chars.iter().collect::<String>()).unwrap_or_default());
            // Wrap every listed contact's name at the row's text width (measured at the hover weight, so a hovered row never re-wraps) and sum the resulting row heights — one line = the layout row, each extra line adds a line step. The row walk below reads the same lines.
            let avatar_r = rl.contact_avatar_diameter as f32 * 0.5;
            let text_x = rl.rows.x0 as f32 + avatar_r * 3.0;
            // While picking members the row's right edge holds a checkbox, so names wrap short of it.
            let pick_room = if self.atom_naming { row_h as f32 } else { 0.0 };
            let name_w = (rl.rows.x1 as f32 - text_x - avatar_r * 0.5 - pick_room).max(row_h as f32);
            let text_size = row_h as f32 * 0.5;
            let wrap_style = TextStyle::new(text_size, 0).weight(700).font("Oxanium");
            let seed = self.core.session.as_ref().map(|se| se.identity_seed);
            let mut lines_by_ci: Vec<Vec<String>> = Vec::with_capacity(self.core.contacts.len());
            for c in &self.core.contacts {
                if c.is_sibling {
                    lines_by_ci.push(Vec::new());
                    continue;
                }
                let name = super::contact_visible_name(c, seed.as_ref(), self.core.fleet_settings.as_ref());
                let mut lines = wrap_text_lines(ctx.text, &name, &wrap_style, name_w);
                if lines.is_empty() {
                    lines.push(String::new());
                }
                lines_by_ci.push(lines);
            }
            // GROUP rows (docs/molecules.md §10.5) wrap their shared title the same way; the filter matches on the title.
            let mut lines_by_gi: Vec<Vec<String>> = Vec::with_capacity(self.core.molecule_rosters.len());
            for (gid, roster) in &self.core.molecule_rosters {
                let mut lines = wrap_text_lines(ctx.text, &roster.display_title(), &wrap_style, name_w);
                if lines.is_empty() {
                    lines.push(String::new());
                }
                // The SPONSOR'S VIEW of its open invites (Nick 2026-10-24): who was offered and has not joined yet, under the title — the atom moves to Molecules the moment one joins.
                let waiting: Vec<String> = self
                    .core
                    .molecule_locals
                    .iter()
                    .find(|(g, _)| g == gid)
                    .map(|(_, l)| {
                        l.offered
                            .iter()
                            .filter(|(p, _)| !roster.is_standing(p))
                            .filter_map(|(p, _)| self.core.contacts.iter().find(|c| c.handle_hash == *p && !c.is_sibling))
                            .map(|c| super::contact_visible_name(c, seed.as_ref(), self.core.fleet_settings.as_ref()))
                            .collect()
                    })
                    .unwrap_or_default();
                if !waiting.is_empty() {
                    lines.extend(wrap_text_lines(ctx.text, &tr(Msg::InvitedWaiting { names: &waiting.join(", ") }), &wrap_style, name_w));
                }
                lines_by_gi.push(lines);
            }
            // INVITATION rows (docs/conversations.md): who offers us which conversation and how many stand in it, then one line for the Bind and Decline pills. An answered offer has no row.
            let mut lines_by_oi: Vec<Vec<String>> = Vec::with_capacity(self.core.bond_offers.len());
            for o in &self.core.bond_offers {
                if o.accepted {
                    lines_by_oi.push(Vec::new());
                    continue;
                }
                let sponsor = self.core.contacts.iter().find(|c| c.handle_hash == o.sponsor && !c.is_sibling).map(|c| super::contact_visible_name(c, seed.as_ref(), self.core.fleet_settings.as_ref())).unwrap_or_else(|| tr(Msg::MemberPendingName).into_owned());
                let mut lines = wrap_text_lines(ctx.text, &tr(Msg::BondOfferLine { sponsor: &sponsor, title: &o.snapshot.display_title(), n: &crate::fmt_mag(o.snapshot.standing().len() as u64) }), &wrap_style, name_w);
                lines.push(String::new());
                lines_by_oi.push(lines);
            }
            // THE MEMBER PICKER'S OWN ROW (Nick 2026-10-27): our name, at the top of the list while naming a new atom.
            let own_name = self.core.fleet_settings.as_ref().and_then(|fs| fs.effective("profile.name")).and_then(crate::storage::fleet_settings::as_text).filter(|n| !n.is_empty()).unwrap_or_else(|| tr(Msg::PendingMember).into_owned());
            let mut me_lines = wrap_text_lines(ctx.text, &own_name, &wrap_style, name_w);
            if me_lines.is_empty() {
                me_lines.push(String::new());
            }
            // THE FRONT PAGE's rows (front.rs), wrapped as the contacts' are: the list a launch draws before its contacts are loaded.
            if let Some(front) = self.front.as_mut() {
                front.lines = front
                    .rows
                    .iter()
                    .map(|r| {
                        let mut lines = wrap_text_lines(ctx.text, &r.name, &wrap_style, name_w);
                        if lines.is_empty() {
                            lines.push(String::new());
                        }
                        lines
                    })
                    .collect();
            }
            let front_h: isize = self.front.as_ref().map_or(0, |f| f.lines.iter().map(|l| contact_row_height(row_h, l.len())).sum());
            // An Invitations view with nothing left in it (the last one answered) falls back to All.
            if self.ready_filter == ReadyFilter::Invitations && !self.core.bond_offers.iter().any(|o| !o.accepted) {
                self.ready_filter = ReadyFilter::All;
            }
            // While naming a new atom the list is the member picker: us, then the people — no conversations, no invitations.
            let rf = if self.atom_naming { ReadyFilter::People } else { self.ready_filter };
            let us_pid = self.core.own_party_id().unwrap_or([0u8; 32]);
            // The strip's height as last measured (wrapped pills push the first row down), one row until first drawn.
            let strip_h: isize = if self.ready_strip_h > 0.0 { self.ready_strip_h.ceil() as isize } else { row_h };
            let block_h: isize = strip_h
                + self
                    .core
                    .contacts
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| {
                        // Must mirror the render pass's `matching` filter exactly (siblings hidden, the strip's filter) or the two clamps disagree within a frame.
                        super::ready_admits_contact(rf, c, &us_pid)
                            && (filter.is_empty() || self.atom_naming || c.display_name().to_lowercase().contains(&filter) || typed_party == Some(c.handle_hash))
                    })
                    .map(|(ci, _)| contact_row_height(row_h, lines_by_ci[ci].len()))
                    .sum::<isize>()
                + self
                    .core
                    .molecule_rosters
                    .iter()
                    .enumerate()
                    .filter(|(_, (g, r))| !self.atom_naming && !self.core.molecule_is_left(g) && super::ready_admits_group(rf, r.standing().len()) && (filter.is_empty() || r.display_title().to_lowercase().contains(&filter)))
                    .map(|(gi, _)| contact_row_height(row_h, lines_by_gi[gi].len()))
                    .sum::<isize>()
                // Invitations show under All and alone under Invitations — never among the people.
                + if self.atom_naming || !matches!(rf, ReadyFilter::All | ReadyFilter::Invitations) { 0 } else { lines_by_oi.iter().filter(|l| !l.is_empty()).map(|l| contact_row_height(row_h, l.len())).sum::<isize>() }
                + if self.atom_naming { contact_row_height(row_h, me_lines.len()) } else { 0 }
                + front_h;
            self.contact_row_lines = lines_by_ci;
            self.molecule_row_lines = lines_by_gi;
            self.offer_row_lines = lines_by_oi;
            self.me_row_lines = me_lines;
            let block_bottom_at_zero = rl.rows.y0 as isize + block_h;
            // The version footer rides the block one row-height past the last row; extend the scroll extent past it (footer gap + a row-height of bottom margin) so the user can scroll the version fully into view instead of the bottom edge swallowing it.
            let block_end = block_bottom_at_zero + row_h * 2;
            let max_scroll = (block_end - rl.rows.y1 as isize).max(0); // the algorithm: a block shorter than the rows' room has no scroll (the rows stop at the frame's bottom, or the circle's floor on ferros)
            // Publish the extent — no hard clamp; the wheel resists past-the-end and tick() springs the overshoot back (rubber-band).
            self.contacts_scroll_extent = max_scroll;
            self.update_widget_layout(ctx);
            // Contacts version watermark rides the scroll block: it sits just past the last contact row (one row-height of breathing room) and scrolls up with everything else, rather than being pinned to the bottom. Stash the scrolled Y for the bg-layer closure below; other screens keep the pinned `version_cy`.
            ready_block_version_y =
                Some((block_bottom_at_zero + row_h - self.contacts_scroll) as f32);
        }
        // Settings scroll: clamp the rail + content offsets to their NATURAL-height extents (no clamp-to-fit in layout → content can overflow → this scroll reveals it, bounded so it can't scroll off the page). MUST run BEFORE update_widget_layout: the wheel handler writes unclamped deltas, and positioning the widgets off the raw value for one frame (then the clamped one next frame) is what made the textboxes rubber-band past the top while the immediate-mode labels (drawn from the clamped locals) hard-stopped. One clamp, then everything this frame reads the same value. Captured into locals for use inside the borrowed render block.
        let (settings_rail_scroll, settings_content_scroll) = if let AppState::Settings(page) =
            self.state
        {
            let sl = SettingsLayout::compute(&ctx.viewport);
            // Publish the extents (rubber-band bounds) — NO hard clamp: the wheel handler resists past-the-end steps and tick() eases the overshoot back, so an out-of-range value here is the rubber-band mid-stretch, rendered as-is. Labels, widgets, and bg all read this same raw value, so the whole pane stretches together.
            self.settings_rail_extent = if self.settings_root() {
                // The settings' root (ferros): its list from where it starts in the body (SettingsLayout::list_inset) to its last row's bottom, past the body's floor.
                let total = sl.nav_row_h() * self.settings_pages().len() as Coord;
                (sl.list_inset(sl.content.h, total) + total - sl.content.h).max(0.0) // the algorithm: a list shorter than the body does not scroll
            } else {
                (sl.nav_row_h() * (self.settings_pages().len() as Coord + 1.0) - sl.rail_inset().h)
                    .max(0.0) // the algorithm: content shorter than its pane does not scroll
            };
            // The You page is a dynamic form — its row count is the field set plus the fixed chrome rows, not a constant. The Diagnostics log viewer counts fractionally: two full-height header rows plus half-height record rows (matching diag_log_row_rect exactly, or the scroll bound and the drawn rows disagree).
            let content_rows_h = if page == SettingsPage::You {
                sl.content_line_h() * you_rows_plan(&self.you_fields).len() as Coord
            } else if page == SettingsPage::About {
                // Logo(4) + gap + killswitch + passless + link + no-servers prose(8×0.8) + consent block + TOKEN block + version + toggle + why-dozenal rant ≈ 37 rows collapsed (each prose line 0.8, three 1-row section headers, inter-block gaps); the version reveal adds the spelled line + "dozenal" header + 6 cheat rows ≈ 8.4.
                let rows = 26.0 + if self.about_version_spelled { 1.4 } else { 0.0 };
                sl.content_line_h() * rows
            } else if page == SettingsPage::Diagnostics && self.diag_log_view {
                let n = match &self.diag_log_inspect {
                    Some((_, lines)) => lines.len(),
                    None => self.diag_log_rows.len(),
                };
                sl.content_line_h() * (2.5 + n as Coord * 0.5)
            } else {
                sl.content_line_h() * settings_page_rows(page) as Coord
            };
            self.settings_content_extent = (content_rows_h - sl.content_inset().h).max(0.0); // (no scroll when it fits — see above)
            // The pinned log viewer rides the newest record: scroll sits at the extent as records append, until the user scrolls up (the wheel handler un-pins).
            if page == SettingsPage::Diagnostics && self.diag_log_view && self.diag_log_follow {
                self.settings_content_scroll = self.settings_content_extent;
            }
            (self.settings_rail_scroll, self.settings_content_scroll)
        } else if let AppState::ConversationPanel(page) = self.state {
            // The conversation panel rides the SAME scroll fields + extents machinery as settings (it's the structural mirror). Rail = pinned Back + the rail pages; content rows come from the one budget the render arm also reads (Bonds sized by the rows as last drawn).
            let sl = SettingsLayout::compute(&ctx.viewport);
            self.settings_rail_extent = (sl.nav_row_h() * (crate::ui::state::ConversationPage::RAIL.len() as Coord + 1.0) - sl.rail_inset().h).max(0.0); // (no scroll when it fits)
            let n = conversation_page_rows(page, self.bond_rows.len(), self.core.active_molecule().is_some(), self.core.person_card_rows(page)) - self.core.conversation_page_skip(page);
            self.settings_content_extent = (sl.content_line_h() * n as Coord - sl.content_inset().h).max(0.0); // (no scroll when it fits)
            (self.settings_rail_scroll, self.settings_content_scroll)
        } else {
            (0.0, 0.0)
        };
        // Settings panel: reposition the active page's widgets each frame so zoom / resize track — AFTER the clamp above (widgets and labels must read the same scroll), before the long-lived `chrome` borrow since it takes `&mut self`.
        if matches!(self.state, AppState::Settings(_)) {
            self.update_widget_layout(ctx);
        }
        // Fleet device inventory, gathered before the long-lived `chrome` borrow (the Fleet render arm can't call the `&self` helper while `chrome` is borrowed mutably). Empty off the Fleet page.
        let fleet_devices = if matches!(self.state, AppState::Settings(SettingsPage::Fleet)) {
            self.fleet_device_rows()
        } else {
            Vec::new()
        };
        // Conversation: lay out the compose textbox + send button each frame. Without this the send button kept stale placeholder geometry (mid-screen), rendered under the opaque message-list fill, and under()-blend discarded it — it never appeared. Same reason as the Ready/Settings branches above; must run before the long-lived `chrome` borrow (takes `&mut self`).
        if matches!(self.state, AppState::Conversation) && !self.wave_screen() {
            self.update_widget_layout(ctx);
        }

        // Capture the settings page set BEFORE the chrome mutable-borrow — it returns &'static data (reads only self.core.session), so the local outlives the borrow and the render loop can't re-borrow self.
        let settings_pages = self.settings_pages();
        // Same hoist for the IME inset (Android keyboard height): read it before the chrome borrow so the conversation block can use it without re-borrowing self.
        let ime_lift = self.ime_lift();
        // The conversation's compose bar lifts by the keyboard and, on a safe circle (ferros), by the circle's floor at its corners (`bottom_lift`, the layout pass's same term).
        let conv_lift = self.bottom_lift(buf_w, buf_h, ReadyLayout::compute(buf_w, buf_h, ctx.viewport.ru).unit_height);
        // The orb's unread dot (every platform, owner 2026-11-20): any conversation but the one open waits unread.
        // The title arc (ferros): the pages this screen goes round and the open one, read before the chrome borrow.
        let title_arc = if self.title_arc_screen() { self.title_arc_pages() } else { None };
        let orb_dot = self.core.conversations.iter().any(|v| v.unread_count > 0 && Some(v.id()) != self.core.active_conversation);
        // The launch form's lift: the keyboard, plus the permanence warning under the button while it shows (input.rs `launch_lift_below`).
        let launch_lift = ime_lift + self.launch_lift_below(buf_w, buf_h, ctx.viewport.ru);
        // Same hoist for the Fleet page's locked set (treat-as-stolen rows): the row loop can't re-borrow self.
        let fleet_locked_set = self.core.locked_devices();
        // And which rows are Photons on the alias alone (Lock out, never Revoke), and whether this one is (its About page signs it out).
        let alias_only_set: Vec<[u8; 32]> = self.core.alias_listed_devices().into_iter().chain(self.core.chain_listed_locked.iter().copied()).filter(|d| self.core.is_alias_only_device(d)).collect();
        let alias_alone = self.core.alias_alone();
        let fleet_schemes = self.core.fleet_schemes.clone();
        // Hoisted for the wave overlay (the chrome borrow below outlives it): SHOW the ☎ pill for any real friend conversation (discoverable, dimmed when it can't connect); ENABLE it only when the friend is online with a usable chain. Also whether a wave is live (phase + peer name for the bar). All read before the chrome `as_mut` since the overlay draws early, under-blend-topmost, on every screen.
        // A MOLECULE waves too (docs/group-waves.md): the pill shows once the conversation stands, and lights when any other standing member is online.
        let molecule_wave = conv_hdr.as_ref().filter(|h| h.roster).map(|h| (h.woven, h.woven && h.online));
        // A wave already running in this group that we are not in: the pills JOIN it (late, or again after leaving) instead of starting one.
        let group_joinable = active_gi.is_some_and(|gi| self.core.live_group_wave_joinable(gi));
        let wave_pill_show = self
            .core.active_contact()
            .and_then(|ci| self.core.contacts.get(ci))
            .map_or(false, |c| !c.is_sibling && c.friendship_id.is_some())
            || molecule_wave.is_some_and(|(show, _)| show);
        // No calibration gate on placing a wave (the doctrine retired 2026-09-07): every wave opens with the v-chirp probe, so the route is measured before any voice connects.
        // A WAVE NEEDS A DIRECT PATH (Nick 2026-09-17, the Jon waves: three connected, none carried a packet — relay media does not exist yet): online over the relay alone shows the pill dimmed and labelled "no direct path" instead of placing a wave that connects into silence. The punch pulse keeps trying behind it; the label flips back to Wave the moment a path validates.
        let wave_pill_no_path = self
            .core.active_contact()
            .and_then(|ci| self.core.contacts.get(ci))
            .map_or(false, |c| {
                !c.is_sibling && c.is_online && (c.chain_woven || c.friendship_id.is_some()) && !c.validated_path.is_some_and(|(a, _)| a != crate::network::status::RELAY_ADDR)
            })
            // A group the same (2026-11-01): standing with members online, but none on a direct path, reads "no direct path" and stays dimmed.
            || (molecule_wave.is_some_and(|(_, on)| on) && !active_gi.is_some_and(|gi| self.core.molecule_direct_path(gi)));
        let wave_pill_enabled = self
            .core.active_contact()
            .and_then(|ci| self.core.contacts.get(ci))
            .map_or(false, |c| {
                !c.is_sibling && c.is_online && (c.chain_woven || c.friendship_id.is_some())
            })
            && !wave_pill_no_path
            || (molecule_wave.is_some_and(|(_, on)| on) && !wave_pill_no_path);
        // A molecule beams too: our camera to every link (docs/group-waves.md).
        let beam_pill_enabled = wave_pill_enabled && crate::wave::beam_session::camera_usable();
        // Live wave-duration seconds, computed here (a per-frame recompute from the frozen osc stamps — no stored timer): Active counts up from `phase_osc` (re-stamped at answer); Ended freezes at `final_osc - phase_osc`; other phases show 0. Carried in the overlay tuple so the panel + strip render it via the base-aware `fmt_duration`.
        let wave_overlay: Option<(crate::wave::WavePhase, String, bool, Option<usize>, i64)> =
            self.core.active_wave.as_ref().map(|c| {
                let pi = self
                    .core
                    .contacts
                    .iter()
                    .position(|k| k.handle_hash == c.peer_handle_hash);
                let peer = pi.map(|i| &self.core.contacts[i]);
                let name = peer.map(|k| k.display_name()).unwrap_or_else(|| "?".into());
                // LIVE direct-path check, recomputed every frame: relay-only media does not exist yet, so a wave with no validated direct path may sit Active-and-silent — the bar says so, and the warning self-clears the instant a punch validates (the engine bootstraps from the peer's first authenticated packet). No stored flag to go stale.
                let direct = peer.map_or(false, |k| k.validated_path.is_some());
                let ops = vsf::OSCILLATIONS_PER_SECOND as i64;
                let dur = match c.phase {
                    crate::wave::WavePhase::Active => {
                        (vsf::eagle_time_oscillations() - c.phase_osc).max(0) / ops // WHY/PROOF: the wall clock can step back past a phase's start — its age is 0, never negative
                    }
                    _ => 0,
                };
                (c.phase, name, direct, pi, dur)
            }).or_else(|| {
                // A GROUP wave (docs/group-waves.md) shows on the same screen: the molecule's title, the first other member's face, the time since we joined.
                self.core.group_wave.as_ref().map(|w| {
                    let phase = w.screen_phase();
                    let dur = if phase == crate::wave::WavePhase::Active {
                        (vsf::eagle_time_oscillations() - w.phase_osc).max(0) / vsf::OSCILLATIONS_PER_SECOND as i64 // WHY/PROOF: the wall clock can step back past the join — its age is 0, never negative
                    } else {
                        0
                    };
                    (phase, self.core.group_wave_title().unwrap_or_else(|| "?".into()), true, self.core.group_wave_face(), dur)
                })
            });
        // Ringing shows a SECOND action (Decline) beside the primary — hoisted so the paint and its hit claim read one phase.
        let wave_two_actions = wave_overlay.as_ref().map_or(false, |(p, _, _, _, _)| {
            matches!(p, crate::wave::WavePhase::Ringing)
        });
        // Full-screen wave panel: Ringing (redesign 2026-08-30 — the compact bar squeezed Answer/Decline under the title band where Android's heads-up notification drops) and Active UNLESS minimized. Ended no longer exists — waves record by default and land straight in the conversation (2026-09-08). Minimized Active yields to the screen underneath (Phase 3 strip / the compact bar), so messaging + navigation stay live.
        let wave_minimized = self.wave_minimized;
        let wave_fullscreen = match wave_overlay.as_ref().map(|(p, _, _, _, _)| *p) {
            Some(crate::wave::WavePhase::Ringing) => true,
            // Placing a wave IS the wave (Nick 2026-09-29: "no intermediary screen between placing a wave and a wave happening"): Outgoing opens the same full-screen panel as Active, only our own avatar until they join.
            Some(crate::wave::WavePhase::Active | crate::wave::WavePhase::Outgoing) => !wave_minimized,
            _ => false,
        };
        // Duration string hoisted BEFORE the chrome borrow (`fmt_duration` reads `&self`; the `&mut self.chrome` borrow below would otherwise block it). Used by the full-screen timer + the Ended summary.
        let wave_dur_str = wave_overlay
            .as_ref()
            .map(|t| self.core.fmt_duration(t.4))
            .unwrap_or_default();
        // Receive-drought state for the Active status line (wave_drought_tick owns the flag).
        let wave_reconnecting = self.core.active_wave.as_ref().is_some_and(|c| c.reconnecting) || self.core.group_reconnecting();
        // Fleet wave-presence chip text, hoisted like the duration (machine_name reads &self): shown only in the chip's own conversation, only while THIS device has no wave UI of its own.
        let fleet_chip_text: Option<String> = self.core.fleet_wave_elsewhere.and_then(|(_, dev, chip_peer)| {
            if self.core.active_wave.is_some() || !matches!(self.state, AppState::Conversation) {
                return None;
            }
            let viewing = self
                .core.active_contact()
                .and_then(|ci| self.core.contacts.get(ci))
                .is_some_and(|c| c.handle_hash == chip_peer);
            if !viewing {
                return None;
            }
            match dev {
                Some(pk) => {
                    let seed = self.core.session.as_ref()?.identity_seed;
                    let name = super::machine_name(&pk, &seed, self.core.fleet_settings.as_ref());
                    Some(tr(Msg::WaveChipElsewhere(&name)).into_owned())
                }
                None => Some(tr(Msg::WaveChipElsewhereUnknown).into_owned()),
            }
        });
        // THE WAVE SCREEN'S BANDS (wave_field.rs `wave_layout`; Nick 2026-10-31): measured here, before the chrome borrow pins `self` — the status text and the dock's buttons decide how tall the strip and the dock are, and the stage takes whatever height is left.
        let wave_unit = ReadyLayout::compute(buf_w, buf_h, ctx.viewport.ru).unit_height;
        let wave_phase_now = wave_overlay.as_ref().map(|o| o.0);
        let wave_live = matches!(wave_phase_now, Some(crate::wave::WavePhase::Active | crate::wave::WavePhase::Outgoing));
        let group_layout = self.core.group_wave.is_some();
        let group_beaming = self.core.group_beaming();
        // The Beam page reads this inside the chrome borrow.
        let beam_follows = self.core.beam_follows_fleet();
        let roll = if wave_fullscreen && group_layout { self.core.group_roll() } else { Vec::new() };
        // A PICTURE IS UP when someone else's is (Nick 2026-10-14: "we don't need the ripple effect or the avatars on beam. just the buttons"): the peer's on a pair, any other member's on a group.
        // Our own camera alone is only the inset (or our own tile), so the avatars stay until theirs arrives.
        let picture_up = wave_fullscreen
            && if group_layout {
                roll.iter().any(|f| !f.us && f.slot.is_some_and(|s| crate::wave::beam_session::picture_slot(s).is_some()))
            } else {
                crate::wave::beam_session::picture().is_some()
            };
        // RINGING OUT WITH THE CAMERA ON (Nick 2026-10-31: "Should show your video before it connects"): a pair's beam we placed shows our own camera across the stage until theirs arrives, where the inset takes it; the name and status stay in the strip.
        let self_stage = wave_fullscreen && !group_layout && !picture_up && wave_phase_now == Some(crate::wave::WavePhase::Outgoing) && crate::wave::beam_session::self_picture().is_some();
        // CALIBRATION on the status line (beam_calibrate.rs): "looking" while the scan runs; the outcome until the next poke after it — an edge, never a timer.
        let cal_line: Option<String> = {
            use crate::wave::beam_calibrate::Status;
            let unpoked = |t: std::time::Instant| self.last_poke.map_or(true, |p| p <= t);
            match crate::wave::beam_calibrate::status() {
                (Status::Scanning, _) => Some(tr(Msg::CalScanning).into_owned()),
                (Status::Done { serial, warning }, Some(t)) if unpoked(t) => {
                    let line = tr(Msg::Calibrated(&serial.to_string())).into_owned();
                    Some(match warning.lines().map(str::trim).find(|l| !l.is_empty()) {
                        Some(w) => format!("{line} \u{00B7} \u{26A0} {w}"),
                        None => line,
                    })
                }
                (Status::Failed(why), Some(t)) if unpoked(t) => Some(tr(Msg::CalFailed(why.lines().next().unwrap_or("").trim())).into_owned()),
                _ => None,
            }
        };
        // The status under the name: the incoming cue while ringing, the live timer while talking, or what is wrong (the mic, the path, the calibration).
        let (wave_status_line, wave_status_warns) = match &wave_overlay {
            Some((phase, name, direct, _, _)) => match phase {
                // A refused grant says so on the ring (the camera off: Wave back still answers).
                crate::wave::WavePhase::Ringing if self.wave_grant_note.is_some() => (self.wave_grant_note.clone().unwrap_or_default(), true),
                crate::wave::WavePhase::Ringing => (
                    if self.core.active_wave.as_ref().is_some_and(|w| w.beam) {
                        tr(Msg::IncomingBeam).into_owned()
                    } else if *direct {
                        tr(Msg::IncomingWave).into_owned()
                    } else {
                        tr(Msg::IncomingWaveNoPath).into_owned()
                    },
                    false,
                ),
                crate::wave::WavePhase::Active => {
                    use std::sync::atomic::Ordering::Relaxed;
                    // THE MIC, named (field 2026-10-10): a denied grant or a capture of zeros is said on the status line, so the one end that is broken knows it is this one.
                    if crate::wave::MIC_RELAUNCH.load(Relaxed) {
                        (tr(Msg::MicRelaunch).into_owned(), true)
                    } else if crate::wave::MIC_DENIED.load(Relaxed) {
                        (tr(Msg::MicDenied).into_owned(), true)
                    } else if crate::wave::MIC_DEAF.load(Relaxed) {
                        (tr(Msg::MicDeaf).into_owned(), true)
                    } else if let Some(line) = cal_line {
                        (line, true)
                    } else if crate::wave::MIC_SILENT.load(Relaxed) {
                        (format!("{} \u{00B7} {}", wave_dur_str, tr(Msg::MicSilent)), true)
                    } else if wave_reconnecting {
                        (tr(Msg::WaveReconnecting).into_owned(), true)
                    } else if *direct {
                        // Glyph + duration only (no words) — nothing to translate, stays a raw format.
                        (format!("\u{260E} {}", wave_dur_str), false)
                    } else {
                        (tr(Msg::WaveActiveNoPath(&wave_dur_str)).into_owned(), false)
                    }
                }
                // A beam we placed says so (field 2026-10-13: "Beam from mac says 'waving Emma' rather than beaming").
                crate::wave::WavePhase::Outgoing if self.core.active_wave.as_ref().is_some_and(|w| w.beam) => (tr(Msg::BeamingName(name)).into_owned(), false),
                crate::wave::WavePhase::Outgoing => (tr(Msg::WavingName(name)).into_owned(), false),
            },
            None => (String::new(), false),
        };
        // WRAPPED (field 2026-10-13: "you have to resize Photon super wide to read it"): a long status breaks onto as many centred lines as it needs within 90% of the window — measured HERE, so the strip is as tall as its text and the stage gives up the height.
        // Over a picture only a warning shows.
        let wave_status_style = TextStyle::new(wave_unit * 0.62, *theme::STATUS_TEXT_COLOUR).font("Oxanium");
        let mut wave_status_lines: Vec<String> = Vec::new();
        if wave_fullscreen && (!picture_up || wave_status_warns) {
            let max_w = buf_w as f32 * 0.9;
            let mut cur = String::new();
            for word in wave_status_line.split(' ') {
                let trial = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
                if !cur.is_empty() && ctx.text.measure_text(&trial, &wave_status_style) > max_w {
                    wave_status_lines.push(std::mem::take(&mut cur));
                    cur = word.to_string();
                } else {
                    cur = trial;
                }
            }
            if !cur.is_empty() {
                wave_status_lines.push(cur);
            }
        }
        // THE READOUT (Nick 2026-09-28, the round trip mouth to ear and back; moved off the stage into the strip 2026-10-31): a pair talking without a picture.
        let wave_readout = wave_fullscreen && wave_phase_now == Some(crate::wave::WavePhase::Active) && !picture_up && !group_layout;
        // THE DEVICE NUMBERS (Nick 2026-10-31: "show cam and mic stats for wave and beam"): while talking, the microphone and speaker this end opened (and the microphone's own rate), and on a beam what the camera delivers, what goes out and what arrives — measured, not what the drivers claim.
        let wave_stats: Vec<String> = if wave_fullscreen && wave_phase_now == Some(crate::wave::WavePhase::Active) {
            let mut v = Vec::new();
            let (mic, speaker) = crate::platform::audio::opened();
            let rate = crate::platform::audio::capture_rate().map_or(String::new(), |r| format!(" \u{00B7} {} Hz", crate::fmt_num(r)));
            v.push(format!("\u{1F3A4} {}{}   \u{1F50A} {}", mic.unwrap_or_else(|| "\u{2014}".into()), rate, speaker.unwrap_or_else(|| "\u{2014}".into())));
            if let Some(s) = crate::wave::beam_session::send_stats() {
                v.push(format!(
                    "\u{1F4F7} {} {}\u{00D7}{} \u{00B7} {} fps   \u{2191} {}\u{00D7}{} \u{00B7} {} fps \u{00B7} {} kbit/s",
                    crate::wave::beam_session::camera_name().unwrap_or_default(),
                    crate::fmt_num(s.cam_w as u32),
                    crate::fmt_num(s.cam_h as u32),
                    crate::fmt_num(s.cam_fps),
                    crate::fmt_num(s.sent_w as u32),
                    crate::fmt_num(s.sent_h as u32),
                    crate::fmt_num(s.sent_fps),
                    crate::fmt_num(s.kbps)
                ));
            }
            if let Some(r) = crate::wave::beam_session::recv_stats().filter(|_| !group_layout) {
                v.push(format!("\u{2193} {}\u{00D7}{} \u{00B7} {} fps", crate::fmt_num(r.w as u32), crate::fmt_num(r.h as u32), crate::fmt_num(r.fps)));
            }
            v
        } else {
            Vec::new()
        };
        // THE DOCK'S SECONDARY ROW, one row of equal pills above the diagonal — the same gates drive the paint, the hit stamp and `visit_app_widgets`.
        // Ringing: the other answer.
        // Talking or ringing out: the speaker and mic pickers on a desktop (the route pill holds the diagonal's right slot on a phone, so there the row carries the mic and the Beam toggle), and Calibrate while it can run.
        // A beam this device can place or answer now: a codec, a camera it may use (the grant not refused, one listed) — otherwise only Wave back answers a ring (Nick 2026-10-31).
        let can_beam = crate::wave::beam_session::camera_usable();
        let dock_other = wave_phase_now == Some(crate::wave::WavePhase::Ringing) && can_beam;
        let dock_out = wave_live && cfg!(not(target_os = "android"));
        let dock_mic = wave_live;
        let wave_muted = self.wave_muted;
        let dock_beam2 = wave_live && cfg!(target_os = "android");
        let dock_cal = wave_phase_now == Some(crate::wave::WavePhase::Active) && crate::wave::beam_calibrate::available();
        let dock_secondary = dock_other || dock_out || dock_mic || dock_beam2 || dock_cal;
        let wave_layout = wave_fullscreen.then(|| super::wave_field::wave_layout(buf_w, buf_h, wave_unit, !picture_up, wave_status_lines.len() + wave_readout as usize + wave_stats.len(), dock_secondary));
        // THE WAVE FIELD (wave_field.rs), prepared here for the same reason: the square inside the stage, its per-pixel ages (rebuilt only when the square changes size), this paint's live snapshot as colour tables, and both avatars at the field's diameter.
        // ONE WAVE SCREEN (Nick 2026-09-29): ringing in, ringing out and talking all lay out on the same square — only who is shown changes.
        let field_geom = wave_layout.map(|l| super::wave_field::field_geom(buf_w, buf_h, wave_unit, l.stage));
        if let Some(g) = field_geom {
            if self.wave_field_map.as_ref().map_or(true, |m| m.key != (g.w, g.h, g.side, g.y0)) {
                self.wave_field_map = Some(super::wave_field::FieldMap::build(&g));
            }
            let (tx, rx) = &mut self.wave_field_scratch;
            if crate::wave::live::snapshot(crate::platform::audio::play_head(), tx, rx) {
                self.wave_field_tabs.fill(rx, tx);
            } else {
                self.wave_field_tabs = Default::default();
            }
            let diameter = ((g.r * 2.0) as usize).max(2);
            if self.wave_field_avatars.as_ref().map_or(true, |(d, _, _)| *d != diameter) {
                if let Some((_, _, _, Some(pi), _)) = &wave_overlay {
                    let scaled = |pixels: Option<&Vec<u8>>, proof: &[u8; 32]| match pixels {
                        Some(base) => crate::ui::avatar_render::update_avatar_scaled(base, crate::ui::avatar::AVATAR_SIZE, diameter),
                        None => gradient_avatar_rgb(proof_gradient_seed(proof), diameter),
                    };
                    let c = &self.core.contacts[*pi];
                    let theirs = scaled(c.avatar_pixels.as_ref(), &c.handle_proof);
                    let our_proof = self.core.session.as_ref().map(|s| s.handle_proof).unwrap_or_default();
                    let ours = scaled(self.device_avatar_pixels.as_ref(), &our_proof);
                    self.wave_field_avatars = Some((diameter, theirs, ours));
                }
            }
        } else if self.wave_field_map.is_some() {
            self.wave_field_map = None;
            self.wave_field_avatars = None;
            self.wave_field_tabs = Default::default();
        }
        // THE REPLAYED WAVE SCREEN's faces (replay.rs), scaled at its tile size before the paint borrows `self`.
        if let Some(n) = self.wave_replay.as_ref().map(|r| r.voices.len()) {
            let area_top = if cfg!(target_os = "android") { crate::ui::safe_top_px() as f32 } else { fluor::host::chrome::strip_height(ctx.viewport) };
            let g = super::replay::replay_geom(buf_w, buf_h, wave_unit, area_top);
            if let Some(&(_, (_, _, r))) = super::wave_field::face_tiles(g.stage, n, wave_unit).first() {
                self.refresh_replay_faces(((r * 2.0) as usize).max(2));
            }
        }
        // THE GROUP TILES (docs/group-waves.md; one grid for faces and pictures, 2026-10-31): each member a tile on the stage — their faces scaled here, before the paint borrows `self`.
        let group_roll: Vec<(super::group_wave::RollFace, ((usize, usize, usize, usize), (f32, f32, f32)))> = match wave_layout.filter(|_| group_layout) {
            Some(l) => {
                let at = super::wave_field::face_tiles(l.stage, roll.len(), wave_unit);
                if let Some(&(_, (_, _, r))) = at.first() {
                    self.refresh_group_roll_avatars(((r * 2.0) as usize).max(2));
                }
                roll.into_iter().zip(at).collect()
            }
            None => {
                if !self.group_roll_avatars.is_empty() {
                    self.group_roll_avatars.clear();
                }
                Vec::new()
            }
        };


        // Content-scroll → background offset (hoisted before the chrome borrow, which takes `&mut self`). The background noise translates WITH the foreground content so the whole scene is one rigid vertical shift on scroll — the bg tracks whatever you're reading, and (once the host learns to scroll-copy) a scroll becomes a memcopy of the prior frame plus a repaint of just the newly-exposed slice instead of a full redraw. Sign matches the foreground pixel motion: Contacts moves rows UP as `contacts_scroll` grows (`row_top = … − contacts_scroll`) → texture shifts by `−contacts_scroll`; Conversation moves messages DOWN as `scroll_offset` grows (`y = … + scroll`) → texture shifts by `+scroll_offset`. Settings and the conversation panel roll it with their content pane, not their rail. `scroll_offset` is clamped elsewhere (tick clamps the stored conversation offset; contacts_scroll is clamped in the render block), so reading it raw here matches what the foreground draws.
        // A zoom's change to the scroll is held out of the roll (`noise_pin`), so a pinch leaves the noise still under the fingers.
        // ONE CLEAN FIELD (owner 2026-11-21: "that galois should be clean for the whole screen"): one offset for the whole screen, the main pane's (`noise_scroll`), with no split at a pinned box or between Settings' rail and content.
        // A frame that draws only part of the screen lays the noise where the rest of the screen already shows it (`noise_drawn`), moved by the frame's memmove when it rides one; damage_rect makes a frame whole when the offset moved any other way, and should one still arrive here, the noise keeps the offset on screen and the next frame is drawn whole.
        let noise_want = (self.noise_scroll(), self.core.noise_base());
        // Every pixel drawn: the frame is one rect, the whole of it (a memmove frame names several rects, whose box may be the whole frame while the pane between them is only moved).
        let whole_frame = ctx.damage_rects() == [fluor::canvas::PixelRect::new(0, 0, buf_w, buf_h)];
        // The memmove this frame rides: the shift damage_rect armed, as the host says it applied it (`ctx.scroll`), never inferred from the damage's shape.
        // Until 2026-11-21 it was taken as applied whenever the damage's box was not the whole frame, and a conversation's memmove frame (its header and compose bar drawn again with the band) has the whole frame for its box.
        let scroll_hint = self.scroll_hint_armed.filter(|(rect, dy, _)| ctx.scroll == Some((*rect, *dy)));
        let noise_on_screen = match scroll_hint {
            Some((_, dy, _)) => (self.noise_drawn.0 + dy as isize, self.noise_drawn.1),
            None => self.noise_drawn,
        };
        let (noise_scroll, noise_base) = if whole_frame || noise_want == noise_on_screen {
            noise_want
        } else {
            self.core.scene_dirty = true;
            super::RedrawAsk::here().note(&mut self.core.redraw_why, &mut self.core.frame_why);
            ctx.window.request_redraw();
            noise_on_screen
        };
        self.noise_drawn = (noise_scroll, noise_base);
        // The Security page's model (fgtw::security), the name of each device its rows name, and the act under way with its device's name — hoisted here for the same reason as the scroll above: the pills draw inside the chrome borrow, and asking `self` a question there is a second borrow.
        let security_view = matches!(self.state, AppState::Settings(SettingsPage::Security)).then(|| {
            let (intro, rows) = self.security_model();
            let names: Vec<String> = rows.iter().map(|r| self.core.security_device_name(r.act)).collect();
            let status = self.security_page.status().map(|s| (s, self.core.security_device_name(s.act)));
            (intro, rows, names, status)
        });
        // The standing bands are computed BEFORE the chrome borrow (they read plain state), then painted by a free fn on the two screens that show them.
        let standing_bands = self.standing_bands();
        let link_btn_visible = self.compose_link_available();
        // Our party id, asked before the chrome borrow for the same reason.
        let own_pid = self.core.own_party_id();
        let messenger_root = self.core.messenger_root();
        // The Vault page's limits switch (keep.rs), asked before the chrome borrow likewise.
        let keep_follows = self.core.keep_follows_fleet();
        let Some(chrome) = self.chrome.as_mut() else {
            return;
        };
        chrome.set_title(title_text);

        // Bg noise: generated where it is drawn, at the end of the frame, under everything (fluor `noise_under`), mirrored about the screen's centre and rolled by the one offset above (0 on Launch, where the attest screen's noise stands still). `bg_scroll` turns the wave's phase.
        let bg_scroll = self.bg_scroll;
        // Launch layout: faithful proportional slicing port from legacy `Layout::new` — spectrum near the top, logo wordmark overlapping its bottom, attest block (textbox + hint + button) below. Compute every frame; cheap and lets resize flow thru without a separate cache.
        let layout = LaunchLayout::compute(buf_w, buf_h, ctx.viewport.ru).lifted(launch_lift, buf_h);
        // Chromatic wave phase has two summands: * Scroll-driven base (`bg_scroll * 1/128 rad/scroll-unit`) — one wheel-notch ≈ 8 units → ~1/16 rad shift; user-tunable by changing the shift exponent.
        // * `attest_anim_phase` (advanced in `tick()` while `LaunchState::Attesting`) — the "query in flight" cue, 1 cycle/sec.
        // Summing them means the wave responds to BOTH inputs simultaneously: a user scrolling during an attestation still nudges the phase on top of the animation.
        let phase = bg_scroll as f32 * (1. / ((1 << 7) as f32)) + self.attest_anim_phase;
        let period_scale = 1.;
        let spectrum_rect = layout.spectrum;
        let logo_rect = layout.photon_text;
        // Faint dozenal version watermark, bottom-left on every screen it shows. Size = half the "handle" hint text (hint slot height × 0.7, halved); rendered at weight 400 so it resolves to the Oxanium `+glyphs` face carrying the dozenal control-block glyphs, in near-transparent white (theme::VERSION_COLOUR) so it sits in the background like a watermark rather than competing with the foreground.
        let attest_for_version = AttestBlockLayout::compute(layout.attest_block);
        let version_size =
            (attest_for_version.hint.y1 - attest_for_version.hint.y0) as f32 * 0.7 * 0.5;
        let version_glyphs = version_dozenal_glyphs();
        // Bottom-LEFT watermark; the Security/Recovery posture meters sit bottom-right on the Ready strip. Left edge one font-size in from the screen edge, mirroring the posture group's right margin.
        let version_x = version_size;
        // `draw_text_left_u32`'s y is the text BOX CENTRE, not the baseline/bottom. Anchor by the glyph bottom instead: put the text's bottom edge one `version_size` up from the window bottom (mirroring the one-`version_size` left margin), so the version reads as bottom-left-aligned from the corner rather than centre-aligned. line_height = size × 1.2 (the renderer's Metrics::relative ratio), so the centre sits half that above the bottom edge.
        let version_line_h = version_size * 1.2;
        let version_cy = buf_h as f32 - version_size - version_line_h * 0.5;
        // Zoom watermark, top-centre: current `ru` zoom factor as a decimal percentage ("100%", "103%"), twice the version size, at 1/4 opacity. Mirrors the version's bottom-centre placement (one font-size in from the edge). Integer percent — the ~3%/step zoom granularity makes decimals noise.
        let zoom_size = version_size * 2.0;
        // Dozenal zoom is per-GROSS, not per-cent: no ×100, just base convert — 1.0× renders as dozenal 100 ("zila", = ×144), 2.0× as dozenal 200 ("zilor"). No % sign (percent is a decimal concept). Decimal mode keeps the familiar NN%.
        let zoom_text = match crate::num_base() {
            crate::NumBase::Dozenal => crate::dozenal_glyphs((ctx.viewport.ru * 144.0).round() as u32),
            // Hex zoom is per-256 by the same logic: 1.0× renders as hex 100.
            crate::NumBase::Hex => crate::hex_glyphs((ctx.viewport.ru * 256.0).round() as u32),
            crate::NumBase::Arabic => format!("{}%", (ctx.viewport.ru * 100.0).round() as u32),
        };
        let zoom_cx = buf_w as f32 * 0.5;
        let zoom_cy = zoom_size;
        // Split-borrow `ctx.damage` (consumed by rasterize_bg's first arg) and `ctx.text` (captured by the closure for the logo's text rendering). These are disjoint fields of `Context` so the borrow checker allows both reborrows simultaneously. The closure is non-`move` so the text reborrow ends when rasterize_bg returns, leaving `ctx.text` available for `rasterize_chrome` on the next line.
        let text = &mut *ctx.text;
        // Bg-first compose chain: noise paints opaque, the wave reads it for the `sqrt(c*scale + c_bg²)` blend, then the logo (glow / body / highlight) paints over both via legacy visible-RGB ops. Each step preserves α on the pixels it touches. The wave + logo are Launch-screen chrome — once attested the user shouldn't be staring at the wordmark every time they open the app, so Ready / Searching / Conversation get just the background noise and let their own widgets own the canvas.
        let on_launch = matches!(self.state, AppState::Launch(_));
        // ABOUT-PAGE SLAB (Nick 2026-09-02): the wave + wordmark SCROLL with the card but never SCALE (fixed window-proportional size, zoom-independent — content sits on a fixed slab instead of the logo warping with zoom). Drawn HERE in the bg pass because that's the only place the wave works: it quadrature-reads the noise beneath it, and fluor's under-blend made the old content-pass draw invisible ("suspiciously absent"). The content arm advances past the same slab height without painting.
        let about_slab_bands: Option<(usize, usize, isize, usize, isize, usize, usize, usize)> =
            if matches!(self.state, AppState::Settings(SettingsPage::About)) {
                let sl = SettingsLayout::compute(&ctx.viewport);
                let inset = sl.content_inset();
                let (unit, _) = about_slab(buf_w, buf_h, inset.w);
                // LOGICAL band: the attest proportions in slab units (air 0.75u, wave 6u, wordmark 3.5u overlapping by 2u), fixed size, positioned by the scroll — may extend above the pane; the clipped draws crop.
                let top = (inset.y - settings_content_scroll) as isize;
                let sx0 = inset.x as usize;
                let sx1 = ((inset.x + inset.w) as usize).min(buf_w);
                let clip_y0 = inset.y as usize;
                let clip_y1 = ((inset.y + inset.h) as usize).min(buf_h);
                (sx1 > sx0 && clip_y1 > clip_y0).then(|| {
                    (
                        sx0,
                        sx1,
                        top + (unit * ABOUT_SLAB_AIR) as isize,
                        (unit * ABOUT_SLAB_WAVE_H) as usize,
                        top + (unit * ABOUT_SLAB_LOGO_TOP) as isize,
                        (unit * ABOUT_SLAB_LOGO_H) as usize,
                        clip_y0,
                        clip_y1,
                    )
                })
            } else {
                None
            };
        let about_wave_phase = self.bg_scroll as f32 / ((1 << 7) as f32);
        // Faint dozenal version watermark shows on the ATTEST screen ONLY (Launch) — a quiet bottom-left mark while you sign in. Ready / Conversation stay clean; the About page carries the version in full (normal-white dozenal glyphs, tap to spell out). Never arabic anywhere.
        let show_version = on_launch;
        // The 1-px noise inset exists ONLY to clear the window perimeter hairline / shadow band — so gate it on whether that perimeter is actually drawn, which is exactly `!chrome.full_edge`. A windowed desktop draws the perimeter → inset. A maximized/fullscreen desktop goes full_edge (no perimeter) and Android forces full_edge too → paint to the screen edge, else a 1-px unpainted border shows. (Earlier this was hardcoded per-OS, so desktop-maximized still inset for a perimeter that wasn't there.) `|| cfg!(android)` keeps the Android always-fullscreen guarantee even on a transient pre-resize frame where full_edge hasn't synced yet.
        let bg_fullscreen = chrome.full_edge || cfg!(target_os = "android");
        // MEASURED settings scroll extent (the Flow pages): a converted page arm records (content_height, pane_height) here as it draws; applied to self.settings_content_extent after the borrows release — one frame stale, which the rubber-band tolerates, and it retires the hand-counted row estimates page by page.
        let mut measured_extent: Option<(f32, f32)> = None;
        // Stage marks for the >1s breakdown at the end of the frame — the flat "render took Nms" line named the SCREEN but not the STAGE, which stalled the 2026-08-21 hang hunt (5.8-8.8s Conversation renders, no idea where inside).
        let mark_pre = std::time::Instant::now();
        // SCROLL AS A MEMMOVE (Nick 2026-10-06): when the host applied the shift `damage_rect` armed for this frame (`scroll_hint` above), the bg layer shifts by the same dy and only the exposed band re-rasters; the host has shifted the hit map with the scratch; the lists clip their rows to the damage; the final bg flatten covers only the damage.
        // The rects the host cleared and presents this frame (one, the damage clip, unless a memmove frame named several), copied before the canvas borrows the context.
        let frame_rects: Vec<fluor::canvas::PixelRect> = match ctx.damage_rects.as_slice() { [] => vec![ctx.damage_clip], r => r.to_vec() };
        _rt.3 = scroll_hint.is_some() && self.scroll_frames_hinted < 3 && crate::is_dev_build();
        // A scroll this frame that the hint did NOT carry (something else was dirty, the host forced a full repaint, no pane recorded yet): the bg layer `pane_scroll` left alone must now re-raster at the new offset, or the noise stands still under moving rows.
        // The hit map needs nothing here: such a frame is a whole one, and the host cleared every pixel of the map before this render (until 2026-11-17 the chrome was invalidated too, only so its re-raster would wipe the map).
        if scroll_hint.is_none() && self.scroll_shift != 0 {
            chrome.invalidate_bg();
        }
        if self.scroll_shift != 0 {
            if scroll_hint.is_some() { self.scroll_frames_hinted += 1 } else { self.scroll_frames_full += 1 }
        }
        let mut paint_bg = |canvas: &mut Canvas, bg_clip: Option<fluor::paint::Clip>| {
            // LOGO first (an under() layer — first-drawn claims its pixels; the noise then composes beneath). The wave goes in after the logo and the text, before the noise.
            if on_launch {
                paint_photon_logo(canvas, text, logo_rect);
            }
            // About slab wordmark — SAME rule as the launch logo: an under() layer must claim its pixels BEFORE the noise paints them opaque (drawing it post-noise under()'d against opaque pixels = invisible, the second vanished-wordmark bug).
            if let Some((sx0, sx1, _, _, logo_top, logo_h, clip_y0, clip_y1)) = about_slab_bands {
                paint_photon_logo_clipped(canvas, text, sx0, sx1, logo_top, logo_h, clip_y0, clip_y1);
            }
            if show_version {
                // On the Ready screen the version rides the scroll block (positioned past the last contact row); elsewhere it stays pinned at `version_cy`.
                let vy = ready_block_version_y.unwrap_or(version_cy);
                text.draw_text_left(
                    canvas,
                    &version_glyphs,
                    version_x,
                    vy,
                    &TextStyle::new(version_size, theme::VERSION_COLOUR).font("Oxanium"),
                    bg_clip,
                    None,
                );
            }
            // Zoom hint is independent of the version's screen gate — it shows on ANY screen, but only while actively zooming (a held zoom modifier after a `ru` change), per `show_zoom`.
            if show_zoom {
                text.draw_text_center(
                    canvas,
                    &zoom_text,
                    zoom_cx,
                    zoom_cy,
                    &TextStyle::new(zoom_size, theme::ZOOM_COLOUR).font("Oxanium"),
                    None,
                    None,
                );
            }
            // WAVE before the noise: a light layer of its own under() the logo and the text, with the noise going in behind it (front to back, owner 2026-11-07; it used to add its light onto the finished noise and the logo).
            if on_launch {
                chromatic_wave(canvas, spectrum_rect, phase, period_scale);
            }
            // The About slab: CLIPPED crop-not-shrink variants — the pattern/wordmark stay anchored to the full logical band (top goes negative as the card scrolls) and only pane-visible rows paint. Shrinking the rects instead RESCALED both (the "wave scales when scrolling" + vanished-wordmark field bugs; the shrunken-rect span math also underflowed).
            if let Some((sx0, sx1, wave_top, wave_h, _, _, clip_y0, clip_y1)) = about_slab_bands {
                chromatic_wave_clipped(canvas, sx0, sx1, wave_top, wave_h, clip_y0, clip_y1, about_wave_phase, 1.0);
            }
            // The noise goes in behind all of this at the end of the frame, generated where it is drawn (fluor `noise_under`), not into this layer.
        };
        // The bg layer holds only the attest screen's logo, wave and version, the About slab and the zoom hint. On a screen with none of them it is neither kept nor flattened (a full-frame clear and blit of an empty layer, and a memmove of it on every scroll): settled, and marked stale so the first screen that uses it again paints it whole.
        let bg_layer_used = on_launch || about_slab_bands.is_some() || show_zoom;
        let band_only = std::mem::take(&mut self.attest_band_only);
        if !bg_layer_used {
            chrome.settle_bg();
            self.bg_layer_stale = true;
        } else if self.bg_layer_stale {
            chrome.invalidate_bg();
            chrome.rasterize_bg(ctx.damage, |canvas| paint_bg(canvas, None));
            self.bg_layer_stale = false;
        } else if band_only && on_launch {
            // THE ATTEST BAND ALONE while the handle proof runs (driver tick, PROVING_FRAME_EVERY): the spectrum and the wordmark over it, cleared and repainted in place thru the scroll path with no shift, so the proof keeps the rest of the screen's cores.
            let band = fluor::canvas::PixelRect::new(
                spectrum_rect.x0.min(logo_rect.x0),
                spectrum_rect.y0.min(logo_rect.y0),
                spectrum_rect.x1.max(logo_rect.x1),
                spectrum_rect.y1.max(logo_rect.y1),
            );
            chrome.scroll_bg(band, 0, band, ctx.damage, |canvas| paint_bg(canvas, Some(fluor::paint::Clip::new(band.x0, band.y0, band.x1, band.y1))));
            // A layer something else dirtied this frame is repainted whole as usual (the band path leaves a dirty layer alone).
            chrome.rasterize_bg(ctx.damage, |canvas| paint_bg(canvas, None));
        } else {
            match scroll_hint {
                Some((rect, dy, band)) => chrome.scroll_bg(rect, dy, band, ctx.damage, |canvas| paint_bg(canvas, Some(fluor::paint::Clip::new(band.x0, band.y0, band.x1, band.y1)))),
                None => chrome.rasterize_bg(ctx.damage, |canvas| paint_bg(canvas, None)),
            }
        }
        // Window-perimeter hairline FIRST — painted straight into `target` (not the chrome group) and carves the window-shape clip_mask. fluor is under-blend only, so whatever lands in `target` first wins at shared edge pixels; drawing the hairline before any content makes it survive over full-bleed screens (Ready/Conversation) whose content reaches the window edge. The chrome group (buttons / orb / strip / title) still composites UNDER content via `flatten_into` below. The clip_mask carve here is the SOLE source of the single window-shape alpha-trim done at the OS boundary in finalize.
        chrome.rasterize_perimeter(target, buf_w, buf_h, ctx.clip_mask);
        // Orb press glow lives IN the chrome layer now (drawn after the orb+ring, so under() blooms it beneath them): feed the pressed state each frame; the setter no-ops when unchanged and re-rasters chrome on the press/release edges.
        chrome.set_orb_pressed(
            ctx.pressed_hit != HIT_NONE && ctx.pressed_hit == chrome.app_icon_btn.id(),
        );
        // THE BLIND (conv_blind): on the conversation screen the orb is its top slat; everywhere else it rests.
        let blind_strip_floor = if cfg!(target_os = "android") { 0.0 } else { fluor::host::chrome::strip_height(ctx.viewport) };
        let blind_unit = ReadyLayout::compute(buf_w, buf_h, ctx.viewport.ru).unit_height;
        // A safe circle's orb (ferros) stays put under the camera, the face of the conversation: no blind there.
        let blind_on = matches!(self.state, AppState::Conversation) && !wave_fullscreen && self.viewer.is_none() && self.reader.is_none() && crate::ui::safe_circle().is_none();
        let conv_blind_now = conv_blind(buf_h, blind_unit, blind_strip_floor, if blind_on { self.conv_blind_h } else { [0.0; 3] }, chrome.orb_geometry().is_some());
        chrome.set_orb_dy(if blind_on { conv_blind_now.orb_dy } else { 0.0 });
        chrome.rasterize_chrome(ctx.damage, ctx.text, ctx.clip_mask);
        // THE HIT MAP GOES FRONT TO BACK, as the pixels do (fluor `paint::claim_hit`, 2026-11-17): the frontmost thing claims its pixels first and a pixel already claimed is never written again.
        // Nothing has claimed yet: the bg, the perimeter and the chrome's re-raster above write no hits into the frame's map (the chrome's go in at its flatten below).
        // The host moved the map with the scroll and cleared it over these same `frame_rects` before this render, as it did the scratch (fluor 2026-11-26; this render did both itself until then); outside the damage it keeps last frame's claims, as the frame keeps last frame's pixels.
        // Until 2026-11-17 each screen wiped its own region with HIT_NONE stamps (taking the chrome's and the wave bar's hits with them) and the wave overlay re-stamped itself last to win them back.
        // The orb's bbox (ring included): a fixed thing that may reach into a scrolling pane, so the pane records it as an overlay for the memmove path.
        let orb_bbox: Option<fluor::canvas::PixelRect> = chrome.orb_geometry().map(|(cx, cy, r)| {
            let t = super::ring_thickness(r as f32).ceil() as isize + 1;
            fluor::canvas::PixelRect::new((cx - r - t).max(0) as usize, (cy - r - t).max(0) as usize, (cx + r + t).max(0) as usize, (cy + r + t).max(0) as usize)
        });
        let mark_chrome = std::time::Instant::now();

        // Chord hint — painted INTO `target` FIRST so the hint glyphs sit at the TOP of the under-blend chain (the chrome composes under them).
        if held_now {
            let span = ctx.viewport.effective_span();
            let mut canvas = Canvas::new(target, buf_w, buf_h, ctx.damage);
            paint::draw_chord_hint(&mut canvas, ctx.text, CHORD_HINTS, span);
        }
        // THE UNREAD DOT (owner 2026-11-18 on ferros: "so dot instead of magenta ring. I like. I think it looks slick."; every platform since 2026-11-20): on the orb, a dot in the unread colour on its upper left while a conversation other than the one open waits unread, in front of the orb and its own to tap.
        // Its centre is on the orb's outer edge, the ring stroke's extent and not the icon's (owner: "stroke max defines the box"), at the upper-left diagonal, and its radius R(1 − 1/√2), the largest that fits that circle's square (owner 2026-11-20: "top left and much bigger").
        if let (true, Some((ox, oy, or))) = (orb_dot, chrome.orb_geometry()) {
            let (ox, oy, outer) = (ox as f32, oy as f32, fluor::host::chrome::orb_ring_outer(or) as f32);
            let along = outer * std::f32::consts::FRAC_1_SQRT_2;
            let (dx, dy, dr) = (ox - along, oy - along, outer - along);
            let mut canvas = Canvas::new(target, buf_w, buf_h, ctx.damage);
            claim_hit_circle_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, dx, dy, dr, chrome.app_icon_btn.id());
            paint::draw_circle(&mut canvas, dx, dy, dr, *theme::RING_UNREAD_COLOUR, Some(fluor::paint::Clip::new(ctx.damage_clip.x0, ctx.damage_clip.y0, ctx.damage_clip.x1, ctx.damage_clip.y1)));
        }
        // The CHROME LAYER (orb, controls strip, title, window buttons) goes in NOW, before any content: fluor is front to back, so it stays on top of everything the screens draw — rows scrolled up under the title strip, the full-screen wave panel. Its bg layer (the speckle) is flattened LAST, under all content (`flatten_bg_into` below).
        // Over the damage only: outside it the frame already holds last frame's composite, chrome included, and a chrome change is chrome damage that widens the frame's damage (damage_rect).
        // Each of the frame's rects alone, not their box: a memmove frame's rects have the whole frame for their box, and the pane between them is last frame's, already opaque.
        // Laid thru the host (fluor `Context::lay_chrome`, ferros GPU-COMPOSE.md 3.2): flattened into `target` over each rect on the desktop and Android, and on a ferros display that composes layers put in a layer of its own in front of this frame.
        ctx.lay_chrome(target, chrome);

        // WAVE OVERLAY (docs/waves.md) — retained fluor Buttons (no hand-rolled pills), painted HERE, EARLY, so under-blend keeps them above every screen's body (the whole point: a ring must be visible + answerable from wherever the user is). A live wave shows the status chip + action bar; an open callable conversation with no wave shows the ☎ start pill. Each button claims its hits right after its own paint (`stamp_hit_into`, the whole pill with its label and anti-aliased rim), in the same front-to-back order as its pixels, so every screen drawn after takes only what the overlay left; a pill that must not dispatch (dimmed, or a label) claims nothing of its own. Hover/press/dispatch ride `visit_app_widgets`. y sits just below the chrome title-bar band.
        {
            let mut canvas = Canvas::new(target, buf_w, buf_h, ctx.damage);
            // The ONE zoom-aware line unit the rest of the UI sizes off (back arrow, contact rows, avatar) — harmonic-mean of span·ru and the height budget, so it tracks Ctrl+/− and pinch; every dimension below is a multiple of it: NO fixed pixels, NO clamps (AGENT.md).
            let unit = ReadyLayout::compute(buf_w, buf_h, ctx.viewport.ru).unit_height;
            let y0 = unit; // top margin, one line down — scales with the rest of the top bar
            let pill_h = unit * 2.; // a comfortable tap target, two lines tall
            let cy = y0 + pill_h * 0.5; // Buttons take a CENTRE; the row is one pill tall
            let wave_font = unit * 0.55; // button-text scale, proportional to the pill so it tracks zoom
            _rt.mark("bg+chrome");
            if let (Some(l), Some(g)) = (wave_layout, field_geom) {
                // ── FULL-SCREEN WAVE PANEL ── three bands (wave_field.rs `wave_layout`): the stage, the info strip under it, the dock at the bottom; every element scales off `unit` (zoom-honest, no fixed pixels).
                // Where the panel shows is read against the α before it draws (the chrome is already in), over the frame's damage: outside the damage nothing it draws changes a pixel.
                self.surface_shown.before(canvas.pixels, buf_w, buf_h, ctx.damage_clip);
                let (phase, name, pi) = match &wave_overlay {
                    Some((ph, n, _, p, _)) => (*ph, n.clone(), *p),
                    None => (crate::wave::WavePhase::Ringing, String::from("?"), None),
                };
                let w = buf_w as f32;
                let colour = pi
                    .and_then(|i| {
                        let c = &self.core.contacts[i];
                        own_pid.map(|us| {
                            party_colour(&relationship_digest(
                                &c.handle_hash,
                                &us,
                            ))
                        })
                    })
                    .unwrap_or(*theme::STATUS_TEXT_COLOUR);
                let (sx, sy, sw, sh) = l.stage;
                // ── THE STAGE ──
                // A GROUP: one tile per member (one grid for faces and pictures, 2026-10-31) — a member whose picture is up fills their tile with it, the rest show their face ringed in the colour of their newest audio (ours from what we send), the name inside the tile in that person's colour.
                self.beam_self_rect = None;
                if group_layout {
                    let us = own_pid;
                    let me = crate::wave::beam_session::self_picture();
                    for (face, ((tx, ty, tw, th), (fx, fy, fr))) in &group_roll {
                        let (label, tint) = if face.us {
                            (tr(Msg::WaveYou).into_owned(), *theme::STATUS_TEXT_COLOUR)
                        } else {
                            (face.name.clone(), us.map(|u| party_colour(&relationship_digest(&face.party, &u))).unwrap_or(*theme::STATUS_TEXT_COLOUR))
                        };
                        let pic = if face.us { me.clone() } else { face.slot.and_then(crate::wave::beam_session::picture_slot) };
                        let name_style = TextStyle::new(unit * 0.55, tint);
                        match pic {
                            Some(p) => {
                                // Our own tile is the camera switch while we beam and there is another camera to switch to.
                                if face.us && self.core.group_wave.as_ref().is_some_and(|w| w.beam_tx.is_some()) && (cfg!(target_os = "android") || crate::wave::beam_session::desktop_cameras().len() > 1) {
                                    self.beam_self_rect = Some((*tx, *ty, *tx + *tw, *ty + *th));
                                    // WHY/PROOF (a rect, not the paint): its tap claims the whole tile (its picture inset a quarter unit, and the name), before the tile paints, on a live wave.
                                    if wave_phase_now == Some(crate::wave::WavePhase::Active) {
                                        claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, *tx as isize, *ty as isize, (*tx + *tw) as isize, (*ty + *th) as isize, self.beam_self_hit);
                                    }
                                }
                                // The name rides the tile's foot, painted first so it sits over the picture.
                                ctx.text.draw_text_center(&mut canvas, &label, (*tx + *tw / 2) as f32, (*ty + *th) as f32 - unit * 0.6, &name_style, None, None);
                                // A quarter unit in from each tile edge, so neighbouring frames' rounded corners read as separate frames.
                                let gp = (unit / 4.0) as usize;
                                // WHY/PROOF: a tile is the stage split by the member count, and on a tiny window it is narrower than the two margins — the plain subtraction would wrap to a huge width and the blit would run past the buffer; the frame then has no size and paints nothing.
                                super::wave_field::paint_picture_rect(&mut canvas, *tx + gp, *ty + gp, tw.saturating_sub(2 * gp), th.saturating_sub(2 * gp), &p, false);
                            }
                            None => {
                                if let Some((_, diam, px)) = self.group_roll_avatars.iter().find(|(d, _, _)| *d == face.device) {
                                    crate::ui::avatar_render::draw_avatar(&mut canvas, *fx, *fy, *fr, px, *diam, None);
                                }
                                // Ours from what we send; theirs from their link's far slot, dark until the link is up.
                                let ring = match (face.us, face.slot) {
                                    (true, _) => super::wave_field::env_ring_colour(crate::wave::live::latest(None)),
                                    (false, Some(s)) => super::wave_field::env_ring_colour(crate::wave::live::latest(Some(s))),
                                    (false, None) => 0,
                                };
                                paint::draw_circle(&mut canvas, *fx, *fy, *fr + super::ring_thickness(*fr), ring, None);
                                ctx.text.draw_text_center(&mut canvas, &label, *fx, *fy + *fr + unit * 0.75, &name_style, None, None);
                            }
                        }
                    }
                } else if !picture_up && !self_stage {
                    // A PAIR without their picture: both parties, theirs top-right and ours bottom-left, each ringed in the colour of its field at age 0 — the newest audio, exactly as the ripple leaves the avatar (Nick 2026-09-28; the path quality lives in the top-left orb) — at the usual fixed ring width (Nick: no stroke width changes). Drawn before the field, so they sit on top of it.
                    // Each party is shown once it is IN the wave (Nick 2026-09-29): ringing out, only ours; ringing in, only theirs (they are already waving); talking, both.
                    let show_theirs = !matches!(phase, crate::wave::WavePhase::Outgoing);
                    let show_ours = !matches!(phase, crate::wave::WavePhase::Ringing);
                    if let Some((diam, theirs, ours)) = self.wave_field_avatars.as_ref() {
                        if show_theirs {
                            crate::ui::avatar_render::draw_avatar(&mut canvas, g.theirs.0, g.theirs.1, g.r, theirs, *diam, None);
                        }
                        if show_ours {
                            crate::ui::avatar_render::draw_avatar(&mut canvas, g.ours.0, g.ours.1, g.r, ours, *diam, None);
                        }
                    }
                    let th = super::ring_thickness(g.r);
                    // Ringing in, their ring is the living circle below; the level ring takes over once the wave's audio runs.
                    if show_theirs && !matches!(phase, crate::wave::WavePhase::Ringing) {
                        paint::draw_circle(&mut canvas, g.theirs.0, g.theirs.1, g.r + th, self.wave_field_tabs.ring_colour(true), None);
                    }
                    if show_ours {
                        paint::draw_circle(&mut canvas, g.ours.0, g.ours.1, g.r + th, self.wave_field_tabs.ring_colour(false), None);
                    }
                }
                // The living circle — ONLY while Ringing (Active sits calm): one perfect circle BEHIND the avatar (paint order per Nick: avatar, circle, text/buttons, background — later paints compose under earlier, so the avatar covers it and it washes over the text where it reaches). Digest-keyed waveforms move it, a spin decouples the offsets from the axes, a fourth scales it, a fifth breathes its opacity (ui::ring_rim); relationship colour, same as the name. Pure function of (digest, now) — the wake_at tick keeps frames coming while Ringing.
                if matches!(phase, crate::wave::WavePhase::Ringing) {
                    if let Some(digest) = pi.and_then(|i| {
                        let c = &self.core.contacts[i];
                        own_pid.map(|us| {
                            relationship_digest(
                                &c.handle_hash,
                                &us,
                            )
                        })
                    }) {
                        let orbit = crate::ui::ring_rim::orbit_for(&digest);
                        let t_secs = vsf::eagle_time_oscillations() as f64
                            / vsf::OSCILLATIONS_PER_SECOND as f64;
                        let m = crate::ui::ring_rim::sample(&orbit, t_secs);
                        // Around THEIR avatar: the pair's square, or the first tile of a group.
                        let (acx, acy, avatar_r) = match group_roll.first() {
                            Some((_, (_, at))) if group_layout => *at,
                            _ => (g.theirs.0, g.theirs.1, g.r),
                        };
                        // Edge budget (Nick 2026-09-04): the rim lives roughly 31/32..17/16 of the avatar radius — mostly peeking, sometimes swallowed. Radius carries ±1/64 of it, the offset the remaining ~1.5/64 (×√2 when both axes peak lands the extremes on the budget).
                        let r = avatar_r * (65.0 + m.scale) / 64.0;
                        let a = (0x28 as f32 + m.opacity * 0x38 as f32) as u32;
                        paint::draw_circle(
                            &mut canvas,
                            acx + m.dx * avatar_r * (1.5 / 64.0),
                            acy + m.dy * avatar_r * (1.5 / 64.0),
                            r,
                            (a << 24) | (colour & 0x00FF_FFFF),
                            None,
                        );
                    }
                }
                // ── THE INFO STRIP ── the name in the relationship colour, large; the status lines beneath in the status grey (measured before the paint, so the strip is exactly as tall as they are); the readout last.
                if let Some(ny) = l.name_y {
                    ctx.text.draw_text_center(&mut canvas, &name, w * 0.5, ny, &TextStyle::new(unit * 1.05, colour), None, None);
                }
                for (i, line) in wave_status_lines.iter().enumerate() {
                    ctx.text.draw_text_center(&mut canvas, line, w * 0.5, l.text_y + i as f32 * l.line, &wave_status_style, None, None);
                }
                // THE READOUT: the rung we hear them on (↓), the ROUND TRIP mouth to ear and back (Nick 2026-09-28: our own l plus the l they report — exact whatever the two clocks disagree by), and the rung we send on (↑).
                if wave_readout {
                    use std::sync::atomic::Ordering::Relaxed;
                    let rung = |t: u32| if t == u32::MAX { "\u{2014}".to_string() } else { crate::wave::engine::tier_name(t as usize).to_string() };
                    let ours_l = crate::platform::audio::play_latency().map(|l| (l.max(0) / 48) as u32);
                    let theirs_l = Some(crate::wave::LAST_PEER_L_MS.load(Relaxed)).filter(|&v| v != u32::MAX);
                    let round_trip = match (ours_l, theirs_l) {
                        (Some(a), Some(b)) => format!("{} ms", crate::fmt_num(a + b)),
                        _ => "\u{2014}".to_string(),
                    };
                    let line = format!("\u{2193} {} \u{00B7} {} \u{00B7} \u{2191} {}", rung(crate::wave::LAST_PEER_TIER.load(Relaxed)), round_trip, rung(crate::wave::LAST_LINK_TIER.load(Relaxed)));
                    let st = TextStyle::new(unit * 0.5, *theme::LABEL_COLOUR).font("Oxanium");
                    ctx.text.draw_text_center(&mut canvas, &line, w * 0.5, l.text_y + wave_status_lines.len() as f32 * l.line, &st, None, None);
                }
                // The device numbers under it, each line shrunk to fit 90% of the window rather than run off it.
                let stats_y = l.text_y + (wave_status_lines.len() + wave_readout as usize) as f32 * l.line;
                for (i, line) in wave_stats.iter().enumerate() {
                    let want = unit * 0.5;
                    let width = ctx.text.measure_text(line, &TextStyle::new(want, *theme::LABEL_COLOUR).font("Oxanium"));
                    let size = if width > w * 0.9 { want * w * 0.9 / width } else { want };
                    ctx.text.draw_text_center(&mut canvas, line, w * 0.5, stats_y + i as f32 * l.line, &TextStyle::new(size, *theme::LABEL_COLOUR).font("Oxanium"), None, None);
                }
                // ── THE DOCK ──
                // ONE BOTTOM ROW, three slots, every phase (Nick 2026-09-29): the main action always in the middle, so the thumb that answers is already on End wave. Ringing in: Reject (silent — nothing leaves the fleet) · Wave back · Decline (tells them). Ringing out and talking: ‹ Contact (minimise) · End wave · Beam (desktop) or the route (Android). Bottom-anchored so a heads-up banner (which owns the top) never covers them.
                // THE DIAGONAL (Nick 2026-09-30, in the spirit of Beam over Wave): each slot sits a little higher than the one to its right — left highest, the main action centred, right lowest.
                // Every label is fitted to its pill: a long one shrinks rather than overflowing.
                let (bw, bh) = (l.bw, l.bh);
                let bfont = unit * 0.75;
                let [lx, cx, rx] = l.cols;
                let [ly, by, ry] = l.rows;
                match phase {
                    crate::wave::WavePhase::Ringing => {
                        // THE RING LEADS WITH WHAT IS COMING (Nick 2026-10-31: "it needs to focus on the incoming type and that should be the larger more prominent button"): the answer in kind is the big one; Reject and Decline step back. The answer is 1.15 buttons wide and the sides 0.85, so on the diagonal their facing edges stay exactly one gap apart; the answer's 1.4 height still clears the dock's top and the screen's bottom margin.
                        let (side_w, side_h) = (bw * 0.85, bh * 0.85);
                        let (main_w, main_h) = (bw * 1.15, bh * 1.4);
                        if let Some(b) = self.wave_reject_btn.as_mut() {
                            b.set_rect(lx, ly, side_w, side_h);
                            b.set_label(tr(Msg::Reject));
                            b.set_font_size_fitted(bfont * 0.8, ctx.text);
                            b.set_fill(Some(theme::PILL_GREY.0));
                            let id = b.hit_id();
                            b.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, id);
                            b.stamp_hit_into(&mut chrome.hit_test_map, buf_w, buf_h, id);
                        }
                        if let Some(b) = self.wave_action_btn.as_mut() {
                            b.set_rect(cx, by, main_w, main_h);
                            // The big button answers in KIND (Nick 2026-10-10): what is coming at us — Beam back on an incoming beam this device can return, Wave back otherwise ("Wave back" = answering is choosing AUDIO, 2026-09-09).
                            let beam_in = self.core.active_wave.as_ref().is_some_and(|w| w.beam) && can_beam;
                            b.set_label(tr(if beam_in { Msg::BeamBack } else { Msg::WaveBack }));
                            b.set_font_size_fitted(bfont * 1.3, ctx.text);
                            b.set_enabled(true);
                            b.set_fill(Some(*theme::WAVE_ACCEPT_FILL));
                            b.set_hover_fill(Some(*theme::WAVE_ACCEPT_HOVER));
                            b.set_held_fill(Some(*theme::WAVE_ACCEPT_HOVER));
                            let id = b.hit_id();
                            b.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, id);
                            b.stamp_hit_into(&mut chrome.hit_test_map, buf_w, buf_h, id);
                        }
                        if let Some(b) = self.wave_decline_btn.as_mut() {
                            b.set_rect(rx, ry, side_w, side_h);
                            b.set_label(tr(Msg::Decline));
                            b.set_font_size_fitted(bfont * 0.8, ctx.text);
                            b.set_fill(Some(*theme::WAVE_DANGER_FILL));
                            b.set_hover_fill(Some(*theme::WAVE_DANGER_HOVER));
                            b.set_held_fill(Some(*theme::WAVE_DANGER_HOVER));
                            let id = b.hit_id();
                            b.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, id);
                            b.stamp_hit_into(&mut chrome.hit_test_map, buf_w, buf_h, id);
                        }
                    }
                    _ => {
                        if let Some(b) = self.wave_back_btn.as_mut() {
                            b.set_rect(lx, ly, bw, bh);
                            b.set_label(tr(Msg::BackToContact));
                            b.set_font_size_fitted(bfont * 0.8, ctx.text);
                            let id = b.hit_id();
                            b.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, id);
                            b.stamp_hit_into(&mut chrome.hit_test_map, buf_w, buf_h, id);
                        }
                        if let Some(b) = self.wave_action_btn.as_mut() {
                            b.set_rect(cx, by, bw, bh);
                            // A wave with video in it is a beam (Nick 2026-10-21: "when your camera is on it still has an End wave"): our camera on or opening, or the far side's picture up.
                            let beaming = crate::wave::beam_session::showing()
                                || self.core.active_wave.as_ref().is_some_and(|w| w.beam_tx.is_some() || w.beam_opening.is_some())
                                || group_beaming;
                            b.set_label(tr(if beaming { Msg::LeaveBeam } else { Msg::LeaveWave }));
                            b.set_font_size_fitted(bfont, ctx.text);
                            b.set_enabled(true);
                            b.set_fill(Some(*theme::WAVE_DANGER_FILL));
                            b.set_hover_fill(Some(*theme::WAVE_DANGER_HOVER));
                            b.set_held_fill(Some(*theme::WAVE_DANGER_HOVER));
                            let id = b.hit_id();
                            b.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, id);
                            b.stamp_hit_into(&mut chrome.hit_test_map, buf_w, buf_h, id);
                        }
                        // The route (Android, field 2026-09-14): labelled with the device the wave plays on (the Kotlin route mirror); a tap cycles to the next available output.
                        #[cfg(target_os = "android")]
                        if let Some(b) = self.wave_speaker_btn.as_mut() {
                            b.set_rect(rx, ry, bw, bh);
                            let route = crate::platform::audio::route_id();
                            let label = match route.as_str() {
                                "speaker" => tr(Msg::SpeakerPlain).into_owned(),
                                // The earpiece on a device whose voice path is slow is the SLOW choice — say so (Nick 2026-09-29).
                                "earpiece" if crate::platform::audio::voice_path_slow() => tr(Msg::EarpieceSlower).into_owned(),
                                "earpiece" => tr(Msg::EarpiecePlain).into_owned(),
                                _ => route.split_once(':').map_or_else(|| route.clone(), |(_, name)| name.to_string()),
                            };
                            b.set_label(label);
                            b.set_font_size_fitted(bfont * 0.8, ctx.text);
                            let id = b.hit_id();
                            b.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, id);
                            b.stamp_hit_into(&mut chrome.hit_test_map, buf_w, buf_h, id);
                        }
                        // The BEAM toggle (docs/beams.md), in the right slot the route button holds on Android: live when this device has a codec and a camera path.
                        #[cfg(not(target_os = "android"))]
                        if let Some(b) = self.beam_btn.as_mut() {
                            b.set_rect(rx, ry, bw, bh);
                            // A camera still opening reads as sending: the next tap cancels it.
                            let sending = self.core.active_wave.as_ref().map_or(false, |w| w.beam_tx.is_some() || w.beam_opening.is_some()) || group_beaming;
                            b.set_label(tr(if sending { Msg::CameraOff } else { Msg::BeamStart }));
                            b.set_font_size_fitted(bfont * 0.8, ctx.text);
                            b.set_enabled(can_beam);
                            let id = b.hit_id();
                            b.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, id);
                            // A tap only on a live wave this device can beam on; ringing out it shows, hiding what is behind it, but takes none.
                            let live = wave_phase_now == Some(crate::wave::WavePhase::Active) && can_beam;
                            b.stamp_hit_into(&mut chrome.hit_test_map, buf_w, buf_h, if live { id } else { HIT_BLOCK });
                        }
                    }
                }
                // THE SECONDARY ROW: equal pills spanning the diagonal's width, in a fixed order (the other answer; the speaker, the mic, the Beam toggle on a phone, Calibrate), each labelled with what it acts on (Nick 2026-10-17: "enumerate the names").
                let row: Vec<u8> = [(dock_other, 0u8), (dock_out, 1), (dock_mic, 2), (dock_mic, 5), (dock_beam2, 3), (dock_cal, 4)].iter().filter(|(on, _)| *on).map(|(_, k)| *k).collect();
                if !row.is_empty() {
                    let span = 3.0 * bw + 2.0 * l.gap;
                    let pw = (span - (row.len() - 1) as f32 * l.gap) / row.len() as f32;
                    let sfont = bfont * 0.7;
                    let (mic_pick, out_pick) = crate::platform::audio::picks();
                    let (mic_open, out_open) = crate::platform::audio::opened();
                    for (i, k) in row.iter().enumerate() {
                        let px = w * 0.5 - span * 0.5 + pw * 0.5 + i as f32 * (pw + l.gap);
                        let b = match k {
                            0 => self.beam_back_btn.as_mut(),
                            1 => self.wave_out_btn.as_mut(),
                            2 => self.wave_mic_btn.as_mut(),
                            3 => self.beam_btn.as_mut(),
                            5 => self.wave_mute_btn.as_mut(),
                            _ => self.beam_cal_btn.as_mut(),
                        };
                        let Some(b) = b else {
                            continue;
                        };
                        b.set_rect(px, l.sec_y, pw, l.sec_h);
                        match k {
                            // THE OTHER ANSWER: Wave back on an incoming beam, Beam back on an incoming wave.
                            0 => {
                                let beam_in = self.core.active_wave.as_ref().is_some_and(|w| w.beam);
                                b.set_label(tr(if beam_in { Msg::WaveBack } else { Msg::BeamBack }));
                                b.set_enabled(true);
                                b.set_fill(Some(*theme::WAVE_ACCEPT_FILL));
                                b.set_hover_fill(Some(*theme::WAVE_ACCEPT_HOVER));
                                b.set_held_fill(Some(*theme::WAVE_ACCEPT_HOVER));
                            }
                            1 => b.set_label(super::app_core::Core::device_label("🔊", out_pick.clone(), out_open.clone())),
                            2 => b.set_label(super::app_core::Core::device_label("🎤", mic_pick.clone(), mic_open.clone())),
                            3 => {
                                let sending = crate::wave::beam_session::android_sending();
                                b.set_label(tr(if sending { Msg::CameraOff } else { Msg::BeamStart }));
                                b.set_enabled(true);
                            }
                            // MUTE: says what a tap does — Mute while the microphone goes out, Unmute while it is silenced (the danger fill marks a muted wave at a glance).
                            5 => {
                                b.set_label(tr(if wave_muted { Msg::WaveUnmute } else { Msg::WaveMute }));
                                b.set_enabled(true);
                                b.set_fill(if wave_muted { Some(*theme::WAVE_DANGER_FILL) } else { None });
                                b.set_hover_fill(if wave_muted { Some(*theme::WAVE_DANGER_HOVER) } else { None });
                                b.set_held_fill(if wave_muted { Some(*theme::WAVE_DANGER_HOVER) } else { None });
                            }
                            _ => {
                                b.set_label(tr(Msg::Calibrate));
                                b.set_enabled(crate::wave::beam_calibrate::status().0 != crate::wave::beam_calibrate::Status::Scanning);
                            }
                        }
                        b.set_font_size_fitted(sfont, ctx.text);
                        let id = b.hit_id();
                        b.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, id);
                        // The phone's Beam toggle takes a tap only on a live wave this device can beam on, and otherwise shows without one (the rest of the row is gated by its inclusion above).
                        let live = *k != 3 || (wave_phase_now == Some(crate::wave::WavePhase::Active) && can_beam);
                        b.stamp_hit_into(&mut chrome.hit_test_map, buf_w, buf_h, if live { id } else { HIT_BLOCK });
                    }
                }
                // THE PAIR'S PICTURES (Nick 2026-10-13): the peer's picture as big as the stage allows, TOP-anchored, so the spare room falls below it; our camera as an inset in the picture's bottom-right corner (the stage's, until theirs arrives), its name inside the inset's foot. The inset paints FIRST: fluor composites front to back, so it lands over the picture painted next and under the text and buttons.
                if !group_layout {
                    let peer = crate::wave::beam_session::picture();
                    // The picture's drawn height (fit to width first), so the inset hugs its corner rather than the stage's.
                    let ph = peer.as_ref().map_or(sh, |p| if p.w * sh >= p.h * sw { (p.h * sw / p.w.max(1)).min(sh) } else { sh });
                    if let Some(me) = crate::wave::beam_session::self_picture().filter(|_| self_stage) {
                        // Ringing out: our camera across the stage, top-anchored like theirs will be, its name in the strip's status line already.
                        super::wave_field::paint_picture_rect(&mut canvas, sx, sy, sw, sh, &me, true);
                    } else if let Some(me) = crate::wave::beam_session::self_picture() {
                        let s = sw.min(ph) / 4;
                        let m = s / 8;
                        // WHY/PROOF: `ph` follows the PEER's picture shape — a sliver of a picture is shorter than the inset and its margin, and the inset then sits at the stage's top rather than a wrapped row past the buffer.
                        let (ix, iy) = (sx + sw - s - m, sy + ph.saturating_sub(s + m));
                        // WHY/PROOF (a rect, not the paint): the inset is the camera switch (a tap cycles lenses on a phone, devices on a desktop), and its whole square claims the tap on a live wave, before the inset and its name paint.
                        let sending = if cfg!(target_os = "android") {
                            crate::wave::beam_session::android_sending()
                        } else {
                            self.core.active_wave.as_ref().is_some_and(|w| w.beam_tx.is_some()) && crate::wave::beam_session::desktop_cameras().len() > 1
                        };
                        if sending {
                            self.beam_self_rect = Some((ix, iy, ix + s, iy + s));
                            if wave_phase_now == Some(crate::wave::WavePhase::Active) {
                                claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, ix as isize, iy as isize, (ix + s) as isize, (iy + s) as isize, self.beam_self_hit);
                            }
                        }
                        // The camera's name inside the inset's foot (Nick 2026-10-17: "enumerate the names"), painted before the inset so it sits on it.
                        if let Some(name) = super::app_core::Core::camera_label() {
                            let cap = TextStyle::new(s as f32 / 9.0, *theme::STATUS_TEXT_COLOUR).font("Oxanium");
                            ctx.text.draw_text_center(&mut canvas, &name, (ix + s / 2) as f32, (iy + s) as f32 - s as f32 / 8.0, &cap, None, None);
                        }
                        super::wave_field::paint_picture_rect(&mut canvas, ix, iy, s, s, &me, false);
                    }
                    if let Some(p) = peer {
                        super::wave_field::paint_picture_rect(&mut canvas, sx, sy, sw, sh, &p, true);
                    }
                }
                // The field goes UNDER everything drawn so far in this panel (avatars, rings, text, buttons): fluor composites front to back. It is translucent; the panel paints NO backdrop of its own (Nick 2026-09-28: it must not hide things) — what lands under it is the chrome group's speckle layer, flattened last, and the chrome itself stays on top (flattened first).
                if let (Some(m), false, false, false) = (self.wave_field_map.as_ref(), picture_up, self_stage, group_layout) {
                    super::wave_field::paint_field(&mut canvas, &g, m, &self.wave_field_tabs);
                }
                // THE PANEL IS MODAL BY ITS CLAIM: everything it showed on that no control of it claimed (the field's wash, the faces, the text, the dock's rims) hides what is behind it, translucent or not, as the frontmost layer there; nothing it drew behind an already opaque pixel (the chrome's) claims.
                // Where the panel paints nothing the window's own surface shows and stays unclaimed; no screen draws behind the panel anyway.
                // Until 2026-11-17 the whole map was wiped at the end of the frame, the chrome's hits with it.
                self.surface_shown.settle(canvas.pixels);
                self.surface_shown.claim(&mut chrome.hit_test_map, HIT_BLOCK);
            } else if let Some((phase, name, direct, _pi, _dur)) = &wave_overlay {
                let phase = *phase;
                let bar_w = buf_w as f32 * 0.9; // window-relative width — a bar spans the window
                let x0 = (buf_w as f32 - bar_w) * 0.5;
                let gap = unit * 0.5;
                // A beam's picture rides the bar as a thumbnail: a square the bar's height at its left, claimed for the chip's tap (so it brings the panel back too) before it paints, letterboxed by the same painter as the stage; the chip gives it room. No picture flowing (a wave, or a beam before its first frame): the chip takes the whole span.
                let pic = crate::wave::beam_session::picture();
                let thumb = pic.as_ref().map_or(0., |_| pill_h + gap);
                if let Some(p) = pic.as_ref() {
                    if let Some(id) = self.wave_status_btn.as_ref().map(|b| b.hit_id()) {
                        claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, x0 as isize, y0 as isize, (x0 + pill_h) as isize, (y0 + pill_h) as isize, id);
                    }
                    super::wave_field::paint_picture_in(&mut canvas, x0 as usize, y0 as usize, pill_h as usize, p);
                }
                let x0 = x0 + thumb;
                let bar_w = bar_w - thumb;
                let mut status = match phase {
                    crate::wave::WavePhase::Outgoing if self.core.active_wave.as_ref().is_some_and(|w| w.beam) => tr(Msg::BeamingName(name)).into_owned(),
                    crate::wave::WavePhase::Outgoing => tr(Msg::WavingName(name)).into_owned(),
                    crate::wave::WavePhase::Ringing if self.core.active_wave.as_ref().is_some_and(|w| w.beam) => tr(Msg::BeamBarBeaming(name)).into_owned(),
                    crate::wave::WavePhase::Ringing => tr(Msg::WaveBarWaving(name)).into_owned(),
                    crate::wave::WavePhase::Active => tr(Msg::WaveBarInWave(name)).into_owned(),
                };
                // Talking, the chip carries the wave's running time after the name (the once-a-second wave repaint keeps it moving), the same mid-dot join as the panel's status line.
                if phase == crate::wave::WavePhase::Active {
                    status.push_str(" \u{00B7} ");
                    status.push_str(&wave_dur_str);
                }
                // No validated direct path in a live phase → say so on the bar (media may be silent until a punch lands; the warning disappears live when it does). The ⚠ is safe everywhere: fonts are fully bundled + deterministic (fluor's explicit-db TextRenderer, zero system-font pulls — verified 2026-08-20), and Noto Sans Symbols 2 covers U+26A0 in the same 2600 block as the field-proven ☎.
                if !direct {
                    status.push_str(&tr(Msg::NoDirectPathSuffix));
                }
                let status_w = if wave_two_actions {
                    bar_w * 0.44
                } else {
                    bar_w * 0.62
                };
                let action_w = if wave_two_actions {
                    (bar_w - status_w - gap * 2.) * 0.5
                } else {
                    bar_w - status_w - gap
                };
                // Status chip: the way back to the full wave screen (the owner, 2026-12-02: minimised, there was none). Its own id, walked in `visit_app_widgets` while minimised, dispatched in `dispatch_wave_button_clicks`; it hides what is behind it wherever it shows, rim and all.
                if let Some(b) = self.wave_status_btn.as_mut() {
                    b.set_rect(x0 + status_w * 0.5, cy, status_w, pill_h);
                    b.set_font_size(wave_font);
                    b.set_label(status);
                    b.set_enabled(true);
                    let id = b.hit_id();
                    b.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, id);
                    b.stamp_hit_into(&mut chrome.hit_test_map, buf_w, buf_h, id);
                }
                let ax = x0 + status_w + gap;
                let a_label = tr(match phase {
                    crate::wave::WavePhase::Ringing => Msg::Answer,
                    _ => Msg::HangUp,
                });
                if let Some(b) = self.wave_action_btn.as_mut() {
                    b.set_rect(ax + action_w * 0.5, cy, action_w, pill_h);
                    b.set_font_size(wave_font);
                    b.set_label(a_label);
                    b.set_enabled(true);
                    // Traffic light by semantics: Answer/Keep green, HangUp red — same law as the full panel.
                    let accept = matches!(phase, crate::wave::WavePhase::Ringing);
                    b.set_fill(Some(if accept { *theme::WAVE_ACCEPT_FILL } else { *theme::WAVE_DANGER_FILL }));
                    b.set_hover_fill(Some(if accept { *theme::WAVE_ACCEPT_HOVER } else { *theme::WAVE_DANGER_HOVER }));
                    b.set_held_fill(Some(if accept { *theme::WAVE_ACCEPT_HOVER } else { *theme::WAVE_DANGER_HOVER }));
                    let id = b.hit_id();
                    b.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, id);
                    b.stamp_hit_into(&mut chrome.hit_test_map, buf_w, buf_h, id);
                }
                if wave_two_actions {
                    let dx = x0 + status_w + gap * 2. + action_w;
                    let d_label = tr(Msg::Decline);
                    if let Some(b) = self.wave_decline_btn.as_mut() {
                        b.set_rect(dx + action_w * 0.5, cy, action_w, pill_h);
                        b.set_font_size(wave_font);
                        b.set_label(d_label);
                        b.set_fill(Some(*theme::WAVE_DANGER_FILL));
                        b.set_hover_fill(Some(*theme::WAVE_DANGER_HOVER));
                        b.set_held_fill(Some(*theme::WAVE_DANGER_HOVER));
                        let id = b.hit_id();
                        b.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, id);
                        b.stamp_hit_into(&mut chrome.hit_test_map, buf_w, buf_h, id);
                    }
                }
            } else if matches!(self.state, AppState::Conversation) && wave_pill_show && self.viewer.is_none() && self.reader.is_none() {
                // The Wave / Beam pills — top-right of the conversation, HALF the old size (Nick 2026-09-15: "2x too big"), and one pill height ABOVE the "‹ Contacts" line so the two never overlap on a narrow screen; on desktop the chrome strip is the floor. They slide up-under with the message scroll (`conv_topbar_off`) like the back arrow.
                let pill_h = unit;
                let pill_font = wave_font * 0.5;
                let pill_w = unit * 2.5;
                // The blind's slats (conv_blind): Wave on the "‹ Contacts" row at the right margin, Beam above it and a little left, stacked.
                let wave_cy = conv_blind_now.row_cy;
                let beam_cy = conv_blind_now.beam_cy;
                let wave_cx = buf_w as f32 - unit * 0.5 - pill_w * 0.5;
                // A safe circle (ferros): Wave and Beam are beads on the orb's shoulders, on the arc thru its centre concentric with the circle (safe_layout), Wave left and Beam right: true circles, each with its mark and no words (the owner, 2026-11-18); one that cannot start (no direct path, no camera) is dimmed, its mark grey on a darker bead, and takes no tap.
                let beads = crate::ui::safe_circle().map(|c| crate::ui::safe_layout::OrbLayout::compute(&c, buf_w as f32, ctx.viewport.effective_span() / 32.).beads);
                if let Some(b) = self.wave_start_btn.as_mut() {
                    let pw = pill_w * if wave_pill_no_path { 1.8 } else if group_joinable { 1.5 } else { 1.0 };
                    b.set_round(beads.is_some());
                    match beads {
                        Some([(x, y, r), _]) => {
                            b.set_rect(x, y, r * 2., r * 2.);
                            b.set_label(WAVE_MARK);
                            b.set_font_size(r * BEAD_MARK);
                            b.set_fill((!wave_pill_enabled).then(|| fluor::paint::scale_brightness(fluor::theme::BUTTON_FILL, 1, 2)));
                        }
                        None => {
                            b.set_rect(buf_w as f32 - unit * 0.5 - pw * 0.5, wave_cy, pw, pill_h);
                            b.set_font_size(pill_font);
                            b.set_label(tr(if wave_pill_no_path { Msg::WaveStartNoPath } else if group_joinable { Msg::WaveJoin } else { Msg::WaveStart }));
                        }
                    }
                    b.set_enabled(wave_pill_enabled);
                    let id = b.hit_id();
                    b.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, id);
                    // Dimmed, it still shows: it hides what is behind it and takes no tap.
                    b.stamp_hit_into(&mut chrome.hit_test_map, buf_w, buf_h, if wave_pill_enabled { id } else { HIT_BLOCK });
                }
                // Beam (video) — the slat above Wave, a third of a pill left of it so the two read as a stack: live when a wave could start and this device can send a beam (a codec + a camera path; docs/beams.md); a tap starts the wave with the beam armed.
                if let Some(b) = self.beam_btn.as_mut() {
                    let bw = pill_w * if group_joinable { 1.5 } else { 1.0 };
                    b.set_round(beads.is_some());
                    match beads {
                        Some([_, (x, y, r)]) => {
                            b.set_rect(x, y, r * 2., r * 2.);
                            b.set_label(BEAM_MARK);
                            b.set_font_size(r * BEAD_MARK);
                            b.set_fill((!beam_pill_enabled).then(|| fluor::paint::scale_brightness(fluor::theme::BUTTON_FILL, 1, 2)));
                        }
                        None => {
                            b.set_rect(wave_cx - pill_w * 0.35 - (bw - pill_w) * 0.5, beam_cy, bw, pill_h);
                            b.set_font_size(pill_font);
                            b.set_label(tr(if group_joinable { Msg::BeamJoin } else { Msg::BeamStart }));
                        }
                    }
                    b.set_enabled(beam_pill_enabled);
                    let id = b.hit_id();
                    b.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, id);
                    b.stamp_hit_into(&mut chrome.hit_test_map, buf_w, buf_h, if wave_pill_enabled && beam_pill_enabled { id } else { HIT_BLOCK });
                }
                // Fleet wave-presence chip: a wave is live on another of our devices — informational v1, the join/switch affordance lands with handoff.
                if let Some(txt) = &fleet_chip_text {
                    ctx.text.draw_text_center(
                        &mut canvas,
                        txt,
                        buf_w as f32 * 0.5,
                        wave_cy,
                        &TextStyle::new(wave_font * 0.8, *theme::SEARCH_FOUND_COLOUR).font("Oxanium"),
                        None,
                        None,
                    );
                }
            }
        }

        // DISTINCT SCREEN while ringing (2026-08-31): the full-screen ring panel is opaque and modal, so painting the underlying screen is pure waste — at full frame rate (the pulse animation), during the one moment the radio + speaker are also busy. Every per-screen body below is skipped; the panel (modal by its own claim), chrome flatten and joiner flood still run. Screen-side frame bookkeeping (scroll extents, textbox geometry) goes stale for the ring's duration by design — the drain repaints fully on every ring edge, so the first non-ringing frame rebuilds it all.
        if !wave_fullscreen {

        // Launch-screen widgets paint UNDER the chord hint (so the hint always wins over the textbox) and OVER chrome (so the pill sits on top of the spectrum strip / wordmark). Same target buffer as the chord hint; widgets stamp their hit IDs into chrome's shared `hit_test_map`. Only paint when the launch screen is the active state — Ready/Searching/Conversation get their own widgets later.
        if let AppState::Launch(launch_state) = &self.state {
            let layout =
                LaunchLayout::compute(buf_w, buf_h, ctx.viewport.ru).lifted(launch_lift, buf_h);
            let attest = AttestBlockLayout::compute(layout.attest_block);
            let mut canvas = Canvas::new(target, buf_w, buf_h, ctx.damage);

            // ONE IDENTITY PER DEVICE (docs/lifecycle.md D2): if the binding marker exists this device already carries an identity, so the launch screen must offer only RESUME (type the bound handle) + WIPE.
            // Awareness lives at RENDER time here, mirroring the submit-time refusal at attest(): a bound device must never render fresh-attest-as-anyone / join-another-fleet / pairing-words UI, only get bounced after interacting.
            // Presence-only — no handle comparison happens here, so no oracle: the marker's existence gates the UI, its VALUE only ever meets a post-proof compare (2026-08-23 ticket).
            // Read by the vault-open worker and held in storage: a draw never opens the vault or waits on its open (2026-12-08: this line once did, and a mirror heal froze the launch screen for 15 s).
            // Until the worker has read it, neither the bound device's words nor the join offers are drawn.
            let bound_known = crate::storage::launch_bound();
            let device_bound = bound_known == Some(true);
            let device_unbound = bound_known == Some(false);

            // Status slot — `attest.error` rect above the textbox. Carries either the red error message (`LaunchState::Error`) or the white "Attesting…" indicator (`LaunchState::Attesting`); empty in Fresh. Same geometry for both so they swap in place; colour differentiates "something's wrong" from "we're working". Wave's 1-cycle/sec phase animation pairs with the "Attesting…" line as the secondary cue.
            let status: Option<(std::borrow::Cow<'_, str>, u32)> = if self.launch_add_mode
                && !self.add_join_status.is_empty()
            {
                Some((self.add_join_status.as_str().into(), (*theme::STATUS_TEXT_COLOUR)))
            } else {
                match launch_state {
                        // The step the attest is on, in plain words (handle_query::ATTEST_STAGE), so a slow one shows what it waits on.
                        LaunchState::Attesting => Some((
                            tr(Msg::AttestStage(crate::network::handle_query::ATTEST_STAGE.load(std::sync::atomic::Ordering::Relaxed))),
                            (*theme::STATUS_TEXT_COLOUR),
                        )),
                        LaunchState::Error(msg) if !msg.is_empty() => {
                            Some((msg.as_str().into(), (*theme::ERROR_TEXT_COLOUR)))
                        }
                        // Terminal brick: the fleet locked this device. Red, dead-end — no handle re-type helps (the identity is real, the fleet owner marked the hardware stolen), only an unlock from another of the owner's devices clears it.
                        LaunchState::Locked => Some((
                            tr(Msg::RevokedByFleet),
                            (*theme::ERROR_TEXT_COLOUR),
                        )),
                        LaunchState::WaitingForIdentity => Some((tr(Msg::WaitingForIdentity), (*theme::STATUS_TEXT_COLOUR))),
                        LaunchState::Opening => Some((tr(Msg::OpeningConversations), (*theme::STATUS_TEXT_COLOUR))),
                        // Up-front hint: a bound device in Fresh gets the resume-or-wipe line in the STATUS colour (not error-red) so the restriction is visible before any submit.
                        // Confirm/KnownHandle fall thru to None and keep their own bands.
                        LaunchState::Fresh if device_bound => Some((
                            tr(Msg::IdentityCarriedHint),
                            (*theme::STATUS_TEXT_COLOUR),
                        )),
                        _ => None,
                    }
            };
            if let Some((text, colour)) = status {
                let error_rect = attest.error;
                if !error_rect.is_empty() {
                    let region_h = (error_rect.y1 - error_rect.y0) as f32;
                    let region_w = (error_rect.x1 - error_rect.x0) as f32;
                    let cx = (error_rect.x0 + error_rect.x1) as f32 * 0.5;
                    let cy = (error_rect.y0 + error_rect.y1) as f32 * 0.5;
                    // Word wrap (Nick 2026-09-04): greedy against the band width — a message that outgrows one line wraps at a step-smaller size instead of running off the sides.
                    let mut size = region_h * 0.5;
                    let style = |sz: f32| TextStyle::new(sz, colour).weight(500).font("Oxanium");
                    // The shared wrapper, so a line return in the message is a line break here too.
                    let wrap = |text: &str, sz: f32, tx: &mut fluor::text::TextRenderer| -> Vec<String> { wrap_text_lines(tx, text, &style(sz), region_w * 0.96) };
                    let mut lines = wrap(&text, size, ctx.text);
                    if lines.len() > 1 {
                        size = region_h * 0.38;
                        lines = wrap(&text, size, ctx.text);
                    }
                    let pitch = size * 1.25;
                    let mut y = cy - pitch * (lines.len() as f32 - 1.0) * 0.5;
                    for line in &lines {
                        ctx.text.draw_text_center(&mut canvas, line, cx, y, &style(size), None, None);
                        y += pitch;
                    }
                }
            }

            // Permanence warning block (`LaunchState::Confirm`) — drawn in the empty 6-unit band BELOW the attest button, sized with the same ru-scaled math as the join-words rows. The headline takes the error colour for gravity; the detail lines stay in status grey. The button above now reads "Yes — forever" and the emptied box takes the handle a second time; a press elsewhere cancels back to Fresh.
            if matches!(launch_state, LaunchState::Confirm) && !self.launch_add_mode {
                let tb_h = (attest.textbox.y1 - attest.textbox.y0) as f32;
                let line_h = (tb_h * 0.45).min(buf_w as f32 / 22.0);
                let cx = buf_w as f32 * 0.5;
                let mut y = attest.attest.y1 as f32 + line_h * 1.6;
                // What's permanent is the IDENTITY, not the handle: a handle is a mutable label, but attesting mints crypto roots with no password / reset / recovery. Ownership binds to the HUMAN, not the hardware — the first person to attest owns that identity, while devices stay replaceable thru the fleet chain (remove the first device whenever, as long as another is added first). The warning must not mis-teach "this phone owns it" NOR "this name is a life sentence" — it's the identity behind it that can't be undone.
                // One catalog passage; line 0 is the headline and takes the error colour, the detail lines stay in status grey.
                let passage = tr(Msg::PermanenceWarning);
                for (i, line) in passage.lines().enumerate() {
                    let colour = if i == 0 {
                        *theme::ERROR_TEXT_COLOUR
                    } else {
                        *theme::STATUS_TEXT_COLOUR
                    };
                    ctx.text.draw_text_center(
                        &mut canvas,
                        line,
                        cx,
                        y,
                        &TextStyle::new(line_h, colour).weight(600).font("Oxanium"),
                        None,
                        None,
                    );
                    y += line_h * 1.35;
                }
            }

            // KnownHandle fork (docs/lifecycle.md D1), the Join machine's question (fgtw::flow::join, the owner's rules of 2026-11-22): the identity has a fleet and this device is unbound, and NOTHING has left this device. The prompt (headline in the error colour), then the two pills: the typo or the collider's way out first, then the owner's sentence, the one press that lets the join out.
            // Suppressed when device_bound: a bound device can't join another fleet (the machine refuses it too).
            if matches!(launch_state, LaunchState::KnownHandle)
                && !self.launch_add_mode
                && device_unbound
            {
                let tb_h = (attest.textbox.y1 - attest.textbox.y0) as f32;
                let line_h = (tb_h * 0.45).min(buf_w as f32 / 22.0);
                let cx = buf_w as f32 * 0.5;
                let mut y = attest.attest.y1 as f32 + line_h * 1.6;
                let px = attest.textbox.x0 as f32;
                let pw = (attest.textbox.x1 - attest.textbox.x0) as f32;
                // Wrapped to the pill's width: the prompt is a sentence, and a narrow phone breaks it further.
                let passage = tr(fgtw::text::Msg::JoinConfirmPrompt);
                let mut first = true;
                for seg in passage.split('\n') {
                    let colour = if first { *theme::ERROR_TEXT_COLOUR } else { *theme::STATUS_TEXT_COLOUR };
                    let style = TextStyle::new(line_h, colour).weight(600).font("Oxanium");
                    for line in wrap_text_lines(ctx.text, seg, &style, pw) {
                        ctx.text.draw_text_center(&mut canvas, &line, cx, y, &style, None, None);
                        y += line_h * 1.35;
                    }
                    first = false;
                }
                y += line_h * 0.5;
                let pick = fluor::region::Region::new(px, y, pw, tb_h);
                draw_stub_pill(
                    &mut canvas,
                    ctx.text,
                    &mut chrome.hit_test_map,
                    buf_w,
                    buf_h,
                    pick,
                    &tr(Msg::PickAnotherName),
                    self.known_pick_hit,
                    ctx.pressed_hit,
                );
                y += tb_h * 1.3;
                // The owner's sentence is long, so its pill grows to the lines it wraps to and the words are laid over it (the pill's own label fits one line only).
                let yes = tr(fgtw::text::Msg::JoinConfirmYes);
                let ysize = line_h * 0.85;
                let ystyle = TextStyle::new(ysize, *theme::CONTACT_NAME_COLOUR).weight(600).font("Open Sans");
                let ylines = wrap_text_lines(ctx.text, &yes, &ystyle, pw - tb_h);
                let pitch = ysize * 1.3;
                let mine_h = tb_h.max(ylines.len() as f32 * pitch + ysize);
                let mine = fluor::region::Region::new(px, y, pw, mine_h);
                // The words first, the pill after: front to back, what is drawn later lands under what is there, so the words laid after the opaque pill were hidden under it (the owner's blank button, 2026-11-24).
                let mut ly = y + mine_h * 0.5 - pitch * (ylines.len() as f32 - 1.) * 0.5;
                let mut line_boxes: Vec<(f32, f32, f32, f32)> = Vec::with_capacity(ylines.len());
                for line in &ylines {
                    ctx.text.draw_text_center(&mut canvas, line, cx, ly, &ystyle, None, None);
                    let half = ctx.text.measure_text(line, &ystyle) * 0.5;
                    line_boxes.push((cx - half, ly - pitch * 0.5, cx + half, ly + pitch * 0.5));
                    ly += pitch;
                }
                draw_stub_pill(
                    &mut canvas,
                    ctx.text,
                    &mut chrome.hit_test_map,
                    buf_w,
                    buf_h,
                    mine,
                    "",
                    self.known_mine_hit,
                    ctx.pressed_hit,
                );
                // The pill claims only what it paints, and the words' pixels were opaque before it went in, so a tap on a letter found no hit: each line's box is the pill's too, wherever nothing in front claimed it.
                for (bx0, by0, bx1, by1) in line_boxes {
                    // WHY the min: the pill grows with the lines it wraps to, so on a short window a line's box can run past the buffer's right or bottom edge; past it the index leaves the hit map.
                    let (x0, x1) = (bx0 as usize, (bx1 as usize).min(buf_w));
                    let (y0, y1) = (by0 as usize, (by1 as usize).min(buf_h));
                    for row in y0..y1 {
                        for col in x0..x1 {
                            let i = row * buf_w + col;
                            if chrome.hit_test_map[i] == HIT_NONE {
                                chrome.hit_test_map[i] = self.known_mine_hit;
                            }
                        }
                    }
                }
            }

            // The join screen (new device, past the yes; fgtw::flow::join): display-only. How to finish first (the two devices together, else the touch to add), this device's name, and the words only behind "Not in range?" (shoulder surfing), which is also what gives fgtw.org's registry the request. No textbox, no attest button.
            // Suppressed when device_bound: a bound device must never ask to join another fleet.
            let join_up = self.launch_add_mode && self.join_view.as_ref().is_some_and(|v| v.phase == fgtw::flow::join::Phase::Asking);
            if join_up && device_unbound {
                let cx = buf_w as f32 * 0.5;
                // Size + anchor from the attest-block layout so the screen scales with ru/zoom like every other widget and sits BELOW the status slot. Width-capped so 4-word lines fit a narrow window.
                let tb_h = (attest.textbox.y1 - attest.textbox.y0) as f32;
                let line_h = (tb_h * 0.45).min(buf_w as f32 / 18.0);
                let wrap_w = (attest.textbox.x1 - attest.textbox.x0) as f32;
                let mut y = attest.error.y1 as f32 + line_h * 1.0;
                // THE GREEN (owner 2026-11-10: "background should change from black to VSF primary green at (0.,1.,0.)"): a device of this fleet picked this one (bind_select, its sender checked against the chain), and the person there is asked "Is your new device bright green?".
                // The whole screen floods VSF primary green (the flood at the end of the body, under everything drawn here) and says only who picked it, this device's name and that the add is approved there, in dark ink, as ferros's does; the words, the ways to finish and Start fresh wait until the join ends.
                if let Some(by) = self.join_selected_by.as_ref() {
                    let ink = *theme::FLOOD_INK;
                    let gsize = line_h * 1.3;
                    ctx.text.draw_text_center(&mut canvas, &tr(fgtw::text::Msg::SelectedBy(by)), cx, y + gsize * 0.5, &TextStyle::new(gsize, ink).weight(800).font("Oxanium"), None, None);
                    y += gsize * 1.6;
                    if let Some(name) = self.join_view.as_ref().map(|v| v.name.clone()) {
                        ctx.text.draw_text_center(&mut canvas, &tr(Msg::ThisDeviceName(&name)), cx, y, &TextStyle::new(line_h * 0.8, ink).weight(600).font("Oxanium"), None, None);
                        y += line_h * 1.4;
                    }
                    let gsize = line_h * 0.62;
                    let style = TextStyle::new(gsize, ink).weight(500).font("Oxanium");
                    for line in wrap_text_lines(ctx.text, &tr(fgtw::text::Msg::LaunchJoinConfirmNote), &style, wrap_w) {
                        ctx.text.draw_text_center(&mut canvas, &line, cx, y, &style, None, None);
                        y += gsize * 1.5;
                    }
                } else {
                // How to finish (owner, 2026-11-22): NFC first, the other device's screen on and its Fleet page open; else the touch to add over BLE.
                {
                    let gsize = line_h * 0.62;
                    let style = TextStyle::new(gsize, fluor::theme::HINT_COLOUR).font("Oxanium");
                    for line in wrap_text_lines(ctx.text, &tr(fgtw::text::Msg::JoinTogether), &style, wrap_w) {
                        ctx.text.draw_text_center(&mut canvas, &line, cx, y, &style, None, None);
                        y += gsize * 1.5;
                    }
                    y += line_h * 0.5;
                }
                // Name the device being enrolled, so a person adding several can tell on both screens which one this is: the keyed default the Fleet list on every device of this fleet shows (the machine's view).
                if let Some(name) = self.join_view.as_ref().map(|v| v.name.clone()) {
                    ctx.text.draw_text_center(
                        &mut canvas,
                        &tr(Msg::ThisDeviceName(&name)),
                        cx,
                        y,
                        &TextStyle::new(line_h * 0.8, fluor::theme::HINT_COLOUR).weight(500).font("Oxanium"),
                        None,
                        None,
                    );
                    y += line_h * 1.2;
                }
                match self.add_join_words.as_ref() {
                    // The words, only once asked for: drawn in rows for reading onto the other device or dictating, then "Copy words".
                    Some(words) => {
                        let mut tokens: Vec<String> = Vec::new();
                        let mut cur = String::new();
                        for c in words.chars() {
                            if c.is_ascii_uppercase() && !cur.is_empty() {
                                tokens.push(std::mem::take(&mut cur));
                            }
                            cur.push(c);
                        }
                        if !cur.is_empty() {
                            tokens.push(cur);
                        }
                        for line in tokens.chunks(4).map(|c| c.join(" ")) {
                            ctx.text.draw_text_center(&mut canvas, &line, cx, y, &TextStyle::new(line_h, *theme::STATUS_TEXT_COLOUR).weight(600).font("Oxanium"), None, None);
                            y += line_h * 1.35;
                        }
                        // "Copy words" tappable: the space-separated words on the clipboard so they can ride email/messenger to the other device. Label flips on interaction, never on a timer.
                        y += line_h * 0.5;
                        let csize = line_h * 0.7;
                        let (clabel, ccolour) = if self.join_words_copied {
                            (tr(Msg::WordsCopied), *theme::STATUS_TEXT_COLOUR)
                        } else {
                            (tr(Msg::CopyWords), *theme::CONTACT_NAME_COLOUR)
                        };
                        // WHY/PROOF (a rect, not the paint): the line's tap band (most of the width, padded round the glyphs, so more than the text shows), claimed before the text paints.
                        let half_w = buf_w as f32 * 0.4;
                        claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, (cx - half_w) as isize, (y - csize * 0.8) as isize, (cx + half_w) as isize, (y + csize * 0.8) as isize, self.join_copywords_hit_id);
                        ctx.text.draw_text_center(&mut canvas, &clabel, cx, y, &TextStyle::new(csize, ccolour).weight(600).font("Oxanium"), None, None);
                        y += csize * 0.9;
                    }
                    // "Not in range? Show words to copy/paste or dictate": the words wait behind it.
                    None => {
                        let msize = line_h * 0.62;
                        let style = TextStyle::new(msize, *theme::CONTACT_NAME_COLOUR).weight(500).font("Oxanium");
                        let lines = wrap_text_lines(ctx.text, &tr(fgtw::text::Msg::JoinShowWords), &style, wrap_w);
                        let band_h = lines.len() as f32 * msize * 1.4;
                        // WHY/PROOF (a rect, not the paint): the button's padded tap band over every line it wraps to, before the text paints.
                        let half_w = buf_w as f32 * 0.4;
                        claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, (cx - half_w) as isize, (y - msize * 0.8) as isize, (cx + half_w) as isize, (y + band_h) as isize, self.join_mailbox_hit_id);
                        for line in &lines {
                            ctx.text.draw_text_center(&mut canvas, line, cx, y, &style, None, None);
                            y += msize * 1.4;
                        }
                    }
                }
                // The confirm reminder closes the block: the add is approved on the OTHER device.
                {
                    y += line_h * 0.9;
                    let gsize = line_h * 0.62;
                    ctx.text.draw_text_center(&mut canvas, &tr(fgtw::text::Msg::LaunchJoinConfirmNote), cx, y, &TextStyle::new(gsize, fluor::theme::HINT_COLOUR).font("Oxanium"), None, None);
                    y += gsize * 1.5;
                }
                // "Start fresh (wipe this device)" — the secondary escape: a device that was REMOVED from a fleet can't attest (can't reach the Security page), so this is its only self-clean path. Two-tap confirm. Hit-stamped so a tap on Android works (no chords there). Pushed well below the add guidance so it reads as the edge case, not the main action.
                {
                    y += line_h * 1.4;
                    let sf_label = tr(if self.join_startfresh_armed {
                        Msg::StartFreshArmed
                    } else {
                        Msg::StartFreshIdle
                    });
                    let sf_size = line_h * 0.7;
                    let sf_colour = if self.join_startfresh_armed {
                        *theme::ERROR_TEXT_COLOUR
                    } else {
                        fluor::theme::HINT_COLOUR
                    };
                    // WHY/PROOF (a rect, not the paint): the line's padded tap band, as Copy words above, before the text paints.
                    let half_w = buf_w as f32 * 0.4;
                    claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, (cx - half_w) as isize, (y - sf_size * 0.8) as isize, (cx + half_w) as isize, (y + sf_size * 0.8) as isize, self.join_startfresh_hit_id);
                    ctx.text.draw_text_center(
                        &mut canvas,
                        &sf_label,
                        cx,
                        y,
                        &TextStyle::new(sf_size, sf_colour)
                            .weight(500)
                            .font("Oxanium"),
                        None,
                        None,
                    );
                }
                // "Send this device's log": a joiner cannot reach Diagnostics, and a join that fails is read from both ends (owner 2026-11-28). The line says what happened to the last send: sending, sent, or why not.
                {
                    y += line_h * 1.1;
                    let size = line_h * 0.62;
                    let label = if self.log_submit_inflight {
                        tr(Msg::SendingLog(&crate::unit_size(crate::log_size_bytes(), crate::SizeUnit::KiB))).into_owned()
                    } else if let Some(t) = self.ready_toast.as_ref() {
                        t.clone()
                    } else {
                        tr(Msg::JoinSendLog).into_owned()
                    };
                    // WHY/PROOF (a rect, not the paint): the line's padded tap band, as Start fresh above, before the text paints.
                    let half_w = buf_w as f32 * 0.4;
                    claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, (cx - half_w) as isize, (y - size * 0.8) as isize, (cx + half_w) as isize, (y + size * 0.8) as isize, self.join_sendlog_hit_id);
                    ctx.text.draw_text_center(&mut canvas, &label, cx, y, &TextStyle::new(size, fluor::theme::HINT_COLOUR).weight(500).font("Oxanium"), None, None);
                }
                }
            } else {
                // Hint slot — static "handle" label below the textbox. Tells the user what to type.
                let hint_rect = attest.hint;
                // Waiting for the identity (ferros), or opening the vault once it is known, is one line and nothing else: no field, no hint, nothing that leads to a handle.
                let waiting = matches!(launch_state, LaunchState::WaitingForIdentity | LaunchState::Opening);
                if !hint_rect.is_empty() && !waiting {
                    let region_h = (hint_rect.y1 - hint_rect.y0) as f32;
                    let cx = (hint_rect.x0 + hint_rect.x1) as f32 * 0.5;
                    let cy = (hint_rect.y0 + hint_rect.y1) as f32 * 0.5;
                    let hint_label = tr(if self.launch_add_mode {
                        Msg::HandleHintJoin
                    } else {
                        Msg::HandleHint
                    });
                    ctx.text.draw_text_center(
                        &mut canvas,
                        &hint_label,
                        cx,
                        cy,
                        &TextStyle::new(region_h * 0.7, fluor::theme::HINT_COLOUR)
                            .weight(500)
                            .font("Oxanium"),
                        None,
                        None,
                    );
                }

                // Resting-state gates for the attest slot. The handle textbox owns the empty/focused truth; the attest button and the infinity glyph are the two mutually-exclusive things that can occupy the slot below it.
                // - handle_entered: any typed character → show the Attest button (mirrors the contacts plus-button's `!chars.is_empty()` reveal).
                // - textbox_active: the textbox is focused (cursor in it) → the user is mid-entry even with no character yet, so the resting infinity steps aside.
                let handle_entered = self
                    .textbox
                    .as_ref()
                    .map(|tb| !tb.chars.is_empty())
                    .unwrap_or(false);
                let textbox_active = self
                    .textbox
                    .as_ref()
                    .map(|tb| Some(tb.hit_id()) == self.focused)
                    .unwrap_or(false);
                // Locked is a terminal brick: suppress the ∞ placeholder AND the handle field entirely, so the screen is just the red "locked by your fleet" line with nothing that invites input (the Attest button is already gated off by handle_entered, which is false on the cleared field).
                let launch_locked = matches!(launch_state, LaunchState::Locked | LaunchState::WaitingForIdentity | LaunchState::Opening);

                // Dormant infinity centred IN the handle textbox — it sits where the typed handle will appear, a half-brightness grey placeholder for the resting field, shown only while the field is empty AND unfocused. Painted BEFORE the textbox: fluor's under-blend is "topmost paints first; later opaque dst wins", so the glyph must precede the textbox's empty-pill fill to survive (same ordering the contacts plus-button uses). The instant the user focuses (cursor in) or a character lands, the gate goes false and the textbox owns the slot alone. Anchor and size come straight off the textbox (`center_x/center_y/font_size`), so the glyph lands pixel-identical to where a typed character would — the textbox draws its own glyphs via `draw_text_center_u32` at the same anchor, so matching it here keeps the ∞ from sitting high or scaling differently.
                if !handle_entered && !textbox_active && !launch_locked {
                    if let Some(tb) = self.textbox.as_ref() {
                        // ∞ ink sits ~1-2px high because `draw_text_center_u32` centres on the line box (ascent+descent), and a math symbol's ink rides the math axis, slightly above where baseline-seated text reads as centred. Nudge the y anchor down by font_size/32 (≈1-2px here, scales with zoom) to seat the glyph at the pill's visual centre.
                        let baseline_nudge = tb.font_size * (1.0 / (1 << 5) as f32);
                        ctx.text.draw_text_center(
                            &mut canvas,
                            "\u{221E}",
                            tb.center_x,
                            tb.center_y + baseline_nudge,
                            &TextStyle::new(
                                tb.font_size, // Same weight the textbox renders its own glyphs at (see textbox `measure_text_widths_per_char` / draw calls).
                                fluor::theme::HINT_COLOUR,
                            )
                            .font("Oxanium"),
                            None,
                            None,
                        );
                    }
                }

                if !launch_locked {
                    if let Some(tb) = self.textbox.as_mut() {
                        let id = tb.hit_id();
                        tb.render_content_into(
                            &mut canvas,
                            0.,
                            0.,
                            ctx.text,
                            None,
                            None,
                            Some(&mut chrome.hit_test_map),
                            id,
                        );
                    }
                } else if !waiting {
                    // The dead-end's ONE interaction: the user claims a sibling has unlocked this device. The pill returns to the normal resume entry (locked_retry_hit handler) and deliberately does NOT open a handle field here — a locked device never prompts for the root secret.
                    let r = attest.attest;
                    let pill = fluor::region::Region::new(
                        r.x0 as f32,
                        r.y0 as f32,
                        (r.x1 - r.x0) as f32,
                        (r.y1 - r.y0) as f32,
                    )
                    .center_h(0.85);
                    draw_stub_pill_filled(
                        &mut canvas,
                        ctx.text,
                        &mut chrome.hit_test_map,
                        buf_w,
                        buf_h,
                        pill,
                        &tr(Msg::LockedRetry),
                        self.locked_retry_hit,
                        ctx.pressed_hit,
                        true,
                        None,
                        "Open Sans",
                    );
                }
                // The Attest button only exists once there's a handle to attest. An empty, untouched field shows the dormant infinity in its place instead; a focused-but-empty field shows neither (the user is typing). Hiding the button also keeps its hit-rect out of `hit_test_map`, so an empty field can't dispatch a no-op attest click.
                if handle_entered {
                    if let Some(btn) = self.attest_btn.as_mut() {
                        let id = btn.hit_id();
                        btn.render_content_into(
                            &mut canvas,
                            0.,
                            0.,
                            ctx.text,
                            None,
                            Some(&mut chrome.hit_test_map),
                            id,
                        );
                    }
                }
            }
            // The standing bands ride the attest screen too (Nick 2026-09-09: contact and attest pages only). Unit = the span term the Ready layout uses, so the two screens agree.
            {
                let span = buf_w.min(buf_h) as f32;
                let band_h = span / 32.0 * ctx.viewport.ru * 1.5;
                draw_standing_bands(&standing_bands, &mut canvas, ctx.text, buf_w, buf_h, band_h);
            }
        }

        // Ready screen — slice-based layout matching legacy ContactsUnifiedLayout. Today only the avatar circle is painted; the layout already carries rects for handle / hint / textbox / separator / contact rows so subsequent slices drop into named slots without re-computing geometry.
        if matches!(self.state, AppState::Ready) {
            let ready_layout = ReadyLayout::compute(buf_w, buf_h, ctx.viewport.ru);
            // The screen draws on the frame's rows down to where its rows stop (ReadyLayout: the frame's bottom, or the circle's floor above the helm on ferros), so nothing of the list, its pills or its hits runs below it; the rows scroll in what is above.
            let page_rows = ready_layout.rows.y1;
            let mut canvas = Canvas::new(&mut target[..page_rows * buf_w], buf_w, page_rows, ctx.damage);
            let buf_h = page_rows;

            // The whole user section (avatar, hint, search box + plus, separator) scrolls together with the contact rows as one block; `contacts_scroll` is the single block offset (0 = rest, avatar at its natural top). Subtract it from the Y of every scrolling element. The version watermark, Sec/Rec meters, and background do NOT scroll (rendered elsewhere / left unoffset here). The upper clamp lands below once `matching`/`rows` are known.
            let scroll = self.contacts_scroll as f32;

            let (cx, cy_natural, radius) = ready_layout.avatar_center_radius();
            let cy = cy_natural - scroll;
            // NAMING A NEW ATOM (Nick 2026-10-27): our avatar gives way to the create pill — "Create atom" alone, "Create molecule" once a friend is picked — live once the box holds a name. It claims the avatar's hit id, so a tap founds instead of picking a picture.
            // A safe circle's orb (ferros) is our face already and sits in front of this block: the create pill takes the hint line under it instead, and no second face is drawn.
            let safe = crate::ui::safe_circle().is_some();
            // The search box and the hint line over it stay put under the orb on a safe circle (owner 2026-11-20), the list scrolling beneath them; elsewhere the whole block scrolls as one.
            let pin_scroll = if safe { 0.0 } else { scroll };
            if self.atom_naming {
                let named = self.contacts_textbox.as_ref().is_some_and(|t| !t.chars.is_empty());
                let label = if self.atom_picks.is_empty() { tr(Msg::CreateAtom) } else { tr(Msg::CreateMolecule) };
                let hint = ready_layout.hint;
                let (pcx, pcy, ph) = if safe { ((hint.x0 + hint.x1) as f32 * 0.5, (hint.y0 + hint.y1) as f32 * 0.5 - pin_scroll, (hint.y1 - hint.y0) as f32) } else { (cx, cy, radius * 0.9) };
                let pw = (ph * 4.).min(buf_w as f32 * 0.8);
                let pill = fluor::region::Region::new(pcx - pw * 0.5, pcy - ph * 0.5, pw, ph);
                draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, pill, &label, self.avatar_hit_id, ctx.pressed_hit, named, named.then_some(*theme::PILL_GREEN), "Oxanium");
            } else if !safe {
            // WHY/PROOF (a circle, not the paint): the avatar's whole disc takes the tap whatever its picture shows, claimed BEFORE it paints and only where nothing opaque (the chrome) already sits (see claim_hit_rect_under).
            claim_hit_circle_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, cx, cy, radius, self.avatar_hit_id);
            // 0xFFC5C5C5 in fluor's α+darkness format = α 0xFF, darkness 0xC5 each channel = visible RGB(0x3A, 0x3A, 0x3A) ≈ 22% brightness. Standalone constant (no theme.rs entry yet) — promote when Ready chrome gets a proper palette pass.
            if self.device_avatar_pixels.is_some() {
                let diameter = (radius * 2.0) as usize;
                if self.device_avatar_scaled.is_none()
                    || self.device_avatar_scaled_diameter != diameter
                {
                    let base = self.device_avatar_pixels.as_ref().unwrap();
                    self.device_avatar_scaled =
                        Some(crate::ui::avatar_render::update_avatar_scaled(
                            base,
                            crate::ui::avatar::AVATAR_SIZE,
                            diameter,
                        ));
                    self.device_avatar_scaled_diameter = diameter;
                }
                crate::ui::avatar_render::draw_avatar(
                    &mut canvas,
                    cx,
                    cy,
                    radius,
                    self.device_avatar_scaled.as_ref().unwrap(),
                    diameter,
                    None,
                );
            } else {
                // Default unset avatar: our deterministic per-identity gradient (public proof) instead of a flat grey disk.
                let seed = self
                    .core
                    .session
                    .as_ref()
                    .map(|s| proof_gradient_seed(&s.handle_proof))
                    .unwrap_or(0);
                draw_gradient_avatar(&mut canvas, cx, cy, radius, seed, None);
            }
            }
            // Avatar update hint below the circle — DESKTOP ONLY, shown on hover. On Android, tapping the grey circle to pick an image is self-evident.
            #[cfg(not(target_os = "android"))]
            if self.avatar_hovered && !self.atom_naming {
                // Anchored directly below the avatar circle (not the hint slot), at half the hint slot's text size.
                let size = (ready_layout.hint.y1 - ready_layout.hint.y0) as f32 * 0.3;
                let hcy = cy + radius + size;
                ctx.text.draw_text_center(
                    &mut canvas,
                    &tr(Msg::AvatarDropHint),
                    cx,
                    hcy,
                    &TextStyle::new(size, fluor::theme::HINT_COLOUR)
                        .weight(500)
                        .font("Oxanium"),
                    None,
                    None,
                );
            }

            // Contacts-page textbox + plus button. The plus button is OVERLAID inside the textbox right edge and ONLY rendered when the textbox has content — empty textbox shows no button. While an add-friend search is in flight, a rotating hourglass replaces the button (and the button is not hit-stampable, so it can't be re-clicked mid-search).
            //
            // Under-blend is topmost-FIRST (first opaque writer wins colour AND its per-pixel hit stamp). Paint the button/hourglass BEFORE the textbox: the button claims its exact pill silhouette in the framebuffer and hit map, and the textbox drawn under it can't overwrite either (its own stamp is per-opaque-pixel too). The button claims every pixel it shows on (its glyph and anti-aliased rim too) as it paints, before the textbox does.
            let plus_visible = self
                .contacts_textbox
                .as_ref()
                .map(|tb| !tb.chars.is_empty())
                .unwrap_or(false);
            if self.core.add_in_flight {
                if let Some(btn) = self.contacts_plus_btn.as_ref() {
                    let sz = btn.width.min(btn.height);
                    draw_hourglass(
                        &mut canvas,
                        btn.center_x,
                        btn.center_y,
                        sz,
                        self.hourglass_angle,
                        *theme::HOURGLASS_COLOUR,
                    );
                }
            } else if plus_visible {
                if let Some(btn) = self.contacts_plus_btn.as_mut() {
                    let id = btn.hit_id();
                    btn.render_content_into(
                        &mut canvas,
                        0.,
                        0.,
                        ctx.text,
                        None,
                        Some(&mut chrome.hit_test_map),
                        id,
                    );
                }
            }
            // Search box placeholder — same treatment as the launch screen's ∞: a grey prompt centred in the empty, unfocused box, painted BEFORE the textbox so the under-blend keeps it behind the empty pill fill. Clears on focus or first character.
            let search_empty = self
                .contacts_textbox
                .as_ref()
                .map(|t| t.chars.is_empty())
                .unwrap_or(true);
            let search_focused = self
                .contacts_textbox
                .as_ref()
                .map(|t| Some(t.hit_id()) == self.focused)
                .unwrap_or(false);
            if search_empty && !search_focused {
                if let Some(tb) = self.contacts_textbox.as_ref() {
                    // Fitted to the box: the prompt and the box's own padding either side held under its width, softly (safe_layout::soft_cap, C∞), so at 400% it shrinks into the box instead of spilling past its ends; well inside the width it is the box's 0.6 of its font as before.
                    let prompt = tr(Msg::SearchPlaceholder);
                    let want = tb.font_size * 0.6;
                    let style = TextStyle::new(want, 0).weight(500).font("Oxanium");
                    let fill = ctx.text.measure_text(&prompt, &style) + 2. * tb.padding();
                    let size = crate::ui::safe_layout::soft_cap(want, want * tb.width / fill);
                    ctx.text.draw_text_center(
                        &mut canvas,
                        &prompt,
                        tb.center_x,
                        tb.center_y,
                        &TextStyle::new(size, fluor::theme::HINT_COLOUR)
                            .weight(500)
                            .font("Oxanium"),
                        None,
                        None,
                    );
                }
            }
            if let Some(tb) = self.contacts_textbox.as_mut() {
                let id = tb.hit_id();
                tb.render_content_into(
                    &mut canvas,
                    0.,
                    0.,
                    ctx.text,
                    None,
                    None,
                    Some(&mut chrome.hit_test_map),
                    id,
                );
            }

            // Add-friend result text in the hint slot above the search box: green "added {h}", red "not found" / "error: …". Stays until the next search starts (cleared in `submit_add_friend`).
            if let Some((text, colour)) = self.search_status.as_ref() {
                let hint = ready_layout.hint;
                if !hint.is_empty() {
                    let region_h = (hint.y1 - hint.y0) as f32;
                    let scx = (hint.x0 + hint.x1) as f32 * 0.5;
                    let scy = (hint.y0 + hint.y1) as f32 * 0.5 - pin_scroll;
                    ctx.text.draw_text_center(
                        &mut canvas,
                        text,
                        scx,
                        scy,
                        &TextStyle::new(region_h * 0.6, *colour)
                            .weight(500)
                            .font("Oxanium"),
                        None,
                        None,
                    );
                }
            }

            // "Device added √" confirmation — in the hint slot ABOVE the search box (not the bottom band). Green; sits until the next click/keystroke clears it via clear_hints (never time-based). Lifts one line when the add-friend result already occupies the hint slot so the two don't overlap.
            if let Some(msg) = &self.ready_toast {
                let hint = ready_layout.hint;
                if !hint.is_empty() {
                    let region_h = (hint.y1 - hint.y0) as f32;
                    let tcx = (hint.x0 + hint.x1) as f32 * 0.5;
                    let lift = if self.search_status.is_some() {
                        region_h * 1.15
                    } else {
                        0.0
                    };
                    let tcy = ((hint.y0 + hint.y1) as f32 * 0.5 - pin_scroll - lift).min(toast_floor(buf_h, region_h * 0.6));
                    let ts = region_h * 0.6;
                    let style = TextStyle::new(ts, *theme::SEARCH_FOUND_COLOUR).weight(600).font("Oxanium");
                    draw_toast(&mut canvas, ctx.text, msg, tcx, (hint.x1 - hint.x0) as f32, tcy, ts, &style);
                }
            }

            // ───────── Separator + scrollable contact list ───────── 1-pixel hairline centred in the separator slot (height 0 = hairline; the slot itself is just reserved breathing room around the line).
            let rows = ready_layout.rows;
            let row_h = ready_layout.row_height.max(1) as isize; // WHY/PROOF: as above — a 0-height row would make the walk stand still
            // THE FILTERS' SLAT (ferros, a safe circle; owner 2026-11-20): the list's top is the search box's bottom, and the gap under the box with the filter strip is a slat the list carries up under the box as it goes toward its end and drops again as it comes back, the conversation's blind for its Wave and Beam (conv_blind_step).
            // Moved here by whatever moved the list since the last frame; at the list's top (and in its rubber band) it rides the list itself, wholly shown.
            let list_top = ready_layout.textbox.y1 as f32;
            let slat_h = rows.y0 as f32 - list_top + if self.ready_strip_h > 0.0 { self.ready_strip_h.ceil() } else { row_h as f32 };
            // How far the slat sits above its rest (ready_slat_at): the hidden part, or the list's own pull past its top.
            let blind = if safe {
                let extent = self.contacts_scroll_extent as f32;
                let (hide, off) = ready_slat_at(self.ready_blind, self.ready_blind_scroll, scroll, extent, slat_h);
                self.ready_blind = hide;
                self.ready_blind_scroll = scroll.min(extent);
                self.ready_slat_h = slat_h;
                self.ready_slat_off = off;
                off
            } else {
                scroll
            };
            // Where the list shows from: the slat's bottom on a safe circle, the frame's top elsewhere (the whole block scrolls there).
            let list_from = if safe { list_top + slat_h - blind } else { 0.0 };
            let sep = ready_layout.separator;
            let sep_y = ((sep.y0 + sep.y1) / 2) as f32 - blind;
            // Under the box (a safe circle) the line shows only below the box's bottom, as the slat it rides does.
            if !safe || sep_y >= list_top {
            paint::fill_rect(
                &mut canvas,
                sep.x0 as isize,
                sep_y as isize,
                (sep.x1 - sep.x0) as isize,
                0,
                theme::SEPARATOR_COLOUR,
                None,
                None,
            );
            }
            let diam = ready_layout.contact_avatar_diameter;
            let avatar_r = diam as f32 * 0.5;
            // Rows now scroll up into (and past) where the user section sat, so the clip can no longer stop at `rows.y0`. Clip top = the top of the content area (0); the chrome title bar stays on top because its layer is flattened into `target` BEFORE any content (`flatten_chrome_into`), exactly as it does for the unclipped avatar that already draws high. Keep the x extent at the rows' columns.
            // On a safe circle the clip's top is where the list shows from, the slat's bottom (never above the box's bottom: the slat is hidden at most its own height).
            let rows_clip = fluor::paint::Clip::new(rows.x0, list_from as usize, rows.x1, buf_h);
            // SCROLL AS A MEMMOVE: the contacts block is the pane — everything below the chrome strip (the whole surface on a phone) translates with `contacts_scroll`; the standing bands at the bottom and the orb are the fixed overlays. Recorded for the NEXT frame's `damage_rect`; this frame's rows clip to the damage when it rides a shift.
            {
                // On a safe circle the pane is the list under the pinned box: the box, the hint line and the orb above it stay put and are never moved.
                let pane_top = if safe { list_top as usize } else if cfg!(target_os = "android") { 0 } else { fluor::host::chrome::strip_height(ctx.viewport) as usize };
                let mut pane_overlays: Vec<fluor::canvas::PixelRect> = Vec::new();
                let bands_h = standing_bands.len() as f32 * ready_layout.unit_height * 1.5 * 2.0;
                if bands_h > 0.0 {
                    pane_overlays.push(fluor::canvas::PixelRect::new(0, (buf_h as f32 - bands_h) as usize, buf_w, buf_h));
                }
                if let (false, Some(orb)) = (safe, orb_bbox) {
                    pane_overlays.push(orb);
                }
                // The slat moves with the list, except while it rests wholly shown with the list moving under it, or meets an end of its travel: its place is kept for the next frame's damage, which draws it again where it sat and where the move took it on such a move only (damage_rect).
                // The box's focus glow reaching into the pane under it is a fixed overlay while the box has the focus.
                if safe {
                    self.ready_slat_rect = Some(fluor::canvas::PixelRect::new(0, list_top as usize, buf_w, list_from as usize));
                    if self.contacts_textbox.as_ref().is_some_and(|t| Some(t.hit_id()) == self.focused) {
                        let glow = ((ready_layout.textbox.y1 - ready_layout.textbox.y0) / 2) as f32;
                        pane_overlays.push(fluor::canvas::PixelRect::new(0, list_top as usize, buf_w, (list_top + glow) as usize));
                    }
                }
                self.last_pane = Some((2, fluor::canvas::PixelRect::new(0, pane_top.min(buf_h), buf_w, buf_h), pane_overlays));
            }
            let rows_clip = clip_to_damage(rows_clip, scroll_hint.is_some(), &frame_rects);

            // Filter by the search text (case-insensitive substring on the handle); empty filter = all.
            let filter: String = self
                .contacts_textbox
                .as_ref()
                .map(|t| t.chars.iter().collect::<String>().to_lowercase())
                .unwrap_or_default();
            // NEW ATOM mode: the box holds a title, not a search — the list stays whole.
            let filter = if self.atom_naming { String::new() } else { filter };
            // The box also answers to a handle typed exactly: the contact it derives to shows whatever its name (typed_handle_party).
            let typed_party = if self.atom_naming { None } else { super::app_core::Core::typed_handle_party(&self.contacts_textbox.as_ref().map(|t| t.chars.iter().collect::<String>()).unwrap_or_default()) };
            // …and it is the member picker: us, then the people (the pre-pass sized exactly these).
            let rf = if self.atom_naming { ReadyFilter::People } else { self.ready_filter };
            let us_pid = own_pid.unwrap_or([0u8; 32]);
            let mut matching: Vec<ReadyRow> = self
                .atom_naming
                .then_some(ReadyRow::Me)
                .into_iter()
                // Everyone under All, people alone under People (docs/conversations.md D8, revised 2026-10-29); fleet siblings are infrastructure, never listed.
                .chain(self.core.contacts.iter().enumerate().filter(|(_, c)| super::ready_admits_contact(rf, c, &us_pid) && (filter.is_empty() || c.display_name().to_lowercase().contains(&filter) || typed_party == Some(c.handle_hash))).map(|(i, _)| ReadyRow::Contact(i)))
                // ATOM and MOLECULE rows (docs/molecules.md §10.5): one list with the friends, sorted by the same key, narrowed by the strip.
                .chain(
                    self.core.molecule_rosters
                        .iter()
                        .enumerate()
                        // A molecule we LEFT is off the list (its records stay on disk, read-only). Read the field, not the method: the chrome borrow is live here.
                        .filter(|(_, (g, r))| !self.atom_naming && !self.core.molecule_locals.iter().any(|(lg, l)| lg == g && l.phase == crate::storage::molecule::MoleculePhase::Left) && super::ready_admits_group(rf, r.standing().len()) && (filter.is_empty() || r.display_title().to_lowercase().contains(&filter)))
                        .map(|(gi, _)| ReadyRow::Group(gi)),
                )
                // INVITATIONS (docs/conversations.md): every open offer, under All and alone under Invitations — the pre-pass sized exactly these.
                .chain(self.offer_row_lines.iter().enumerate().filter(|(_, l)| !self.atom_naming && !l.is_empty() && matches!(rf, ReadyFilter::All | ReadyFilter::Invitations)).map(|(oi, _)| ReadyRow::Offer(oi)))
                // THE FRONT PAGE's rows, while the launch's contacts are still loading (the lists above are empty then).
                .chain(self.front.iter().flat_map(|f| 0..f.rows.len()).map(ReadyRow::Front))
                .collect();
            // ORDER: unread conversations float to the top, then everyone sorts by MOST-RECENT activity (last message either way — a fresh reply or a fresh receipt lifts the contact). `matching` is the ONE place display order exists — the row loop draws from it AND stamps each row's hit id with the TRUE contact index it holds, so the tap handler resolves taps with no knowledge of the permutation. The key is (unread-first, newest-activity-first); i64::MIN for a contact with no messages sinks it below any conversation.
            let our_handle_hash = own_pid
                .unwrap_or([0u8; 32]);
            // Cached: the key walks the row's whole history, and an uncached sort asks for it at every comparison.
            matching.sort_by_cached_key(|row| {
                let conv = match *row {
                    // Our own row heads the member picker.
                    ReadyRow::Me => return (0u8, std::cmp::Reverse(i64::MAX)),
                    // The front page holds its rows in the order they were drawn when it was written: one group, each row ahead of the next.
                    ReadyRow::Front(fi) => return (1u8, std::cmp::Reverse(i64::MAX - fi as i64)),
                    ReadyRow::Contact(ci) => dm_conversation(&self.core.conversations, &our_handle_hash, &self.core.contacts[ci]),
                    ReadyRow::Group(gi) => self.core.conversations.iter().find(|v| v.id().as_bytes() == &self.core.molecule_rosters[gi].0 .0),
                    // An invitation waits on us: it sits above everything, newest offer first.
                    ReadyRow::Offer(oi) => return (0u8, std::cmp::Reverse(self.core.bond_offers.get(oi).map_or(i64::MIN, |o| o.row_osc))),
                };
                let last_activity = conv
                    .map(|v| v.messages.as_slice())
                    .unwrap_or(&[])
                    .iter()
                    .filter(|m| !m.is_control() && !m.deleted)
                    .map(|m| m.timestamp)
                    .max()
                    .unwrap_or(i64::MIN);
                (
                    1 + u8::from(conv.is_none_or(|v| v.unread_count == 0)),
                    std::cmp::Reverse(last_activity),
                )
            });

            // Clamp scroll over the FULL block (user section + rows + version footer), hard-stop at both ends. Down-scroll stops when the version footer (one row past the last row) plus a row of bottom margin reaches the screen bottom; up-scroll stops at rest (0), with the avatar at its natural top. MUST match the pre-chrome clamp above (`block_end = block_bottom_at_zero + row_h*2`) so both passes agree within a frame.
            let strip_h: isize = if self.ready_strip_h > 0.0 { self.ready_strip_h.ceil() as isize } else { row_h };
            let block_h: isize = strip_h
                + matching
                    .iter()
                    .map(|row| match *row {
                        ReadyRow::Contact(ci) => contact_row_height(row_h, self.contact_row_lines.get(ci).map_or(1, |l| l.len())), // WHY/PROOF: the name-wrap cache is from the last layout — a contact added since has no entry yet
                        ReadyRow::Group(gi) => contact_row_height(row_h, self.molecule_row_lines.get(gi).map_or(1, |l| l.len())), // (stale wrap cache — see above)
                        ReadyRow::Offer(oi) => contact_row_height(row_h, self.offer_row_lines.get(oi).map_or(1, |l| l.len())), // (stale wrap cache — see above)
                        ReadyRow::Me => contact_row_height(row_h, self.me_row_lines.len()),
                        // A front row exists only while the front page does, and the layout pass above wrapped every row of it this frame.
                        ReadyRow::Front(fi) => contact_row_height(row_h, self.front.as_ref().unwrap().lines[fi].len()),
                    })
                    .sum::<isize>();
            let block_bottom_at_zero = rows.y0 as isize + block_h;
            let block_end = block_bottom_at_zero + row_h * 2;
            let max_scroll = (block_end - buf_h as isize).max(0); // the algorithm: a block shorter than the rows' room has no scroll (buf_h: the rows' floor here)
            if self.contacts_scroll > max_scroll {
                self.contacts_scroll = max_scroll;
            }

            // Row geometry: avatar on the left with a half-radius margin, name to its right.
            let avatar_cx = rows.x0 as f32 + avatar_r * 1.5;
            let text_x = avatar_cx + avatar_r * 1.5;
            let text_size = row_h as f32 * 0.5;
            // +1 on top of the proportional thickness so the presence/online ring keeps a visible annulus at small avatar sizes (where `avatar_r * 0.0375` floors at the 1px min and the ring all but vanishes). One extra pixel is imperceptible on large avatars, load-bearing on tiny ones.
            let ring_thickness = super::ring_thickness(avatar_r);
            // Handle names render in each contact's relationship colour (spaghettify per visible row is microseconds; revisit with a cache if contact lists ever get huge). `our_handle_hash` is bound above the sort — one derivation for the ordering and the rows.
            // THE FILTER STRIP (docs/conversations.md D2, D8): the one filter pill and New atom — a pseudo-row at the top of the block that scrolls with it.
            let strip_now: isize = {
                let strip_top = rows.y0 as f32 - blind;
                let strip = fluor::region::Region::new(rows.x0 as f32, strip_top + row_h as f32 * 0.1, (rows.x1 - rows.x0) as f32, row_h as f32 * 0.8);
                // Each pill carries its hit slot: 0 the filter, 1 New atom.
                let open_invites = self.core.bond_offers.iter().filter(|o| !o.accepted).count();
                // TWO BUTTONS (Nick 2026-10-25): the filter, which names the view it shows and cycles All → People → Atoms → Molecules (→ Invitations while any wait, with their count), and New atom.
                let filter_label: std::borrow::Cow<'static, str> = match self.ready_filter {
                    ReadyFilter::All if open_invites > 0 => format!("{} \u{00b7} {} {}", tr(Msg::FilterAll), open_invites, tr(Msg::FilterInvitations)).into(),
                    ReadyFilter::All => tr(Msg::FilterAll),
                    ReadyFilter::People => tr(Msg::FilterPeople),
                    ReadyFilter::Atoms => tr(Msg::FilterAtoms),
                    ReadyFilter::Molecules => tr(Msg::FilterMolecules),
                    ReadyFilter::Invitations => format!("{} \u{00b7} {}", tr(Msg::FilterInvitations), open_invites).into(),
                };
                let labels: Vec<(std::borrow::Cow<'static, str>, HitId)> = vec![(filter_label, 0), (tr(Msg::NewAtom), 1)];
                let chosen = |slot: HitId| match slot {
                    0 if self.ready_filter != ReadyFilter::All => Some(*theme::PILL_GREEN),
                    1 if self.atom_naming => Some(*theme::PILL_GREEN),
                    _ => None,
                };
                let pills: Vec<(&str, HitId, bool, Option<(u32, u32)>)> = labels.iter().map(|(l, slot)| (l.as_ref(), (self.ready_filter_base + *slot), true, chosen(*slot))).collect();
                // On a safe circle the strip flows in a band from the box's bottom down (below), so it is laid out in that band's rows.
                let t = if safe { list_top as usize } else { 0 };
                let mut flow = Flow::new(fluor::region::Region::new(strip.x, strip.y - t as f32, strip.w, strip.h * 4.0), 0.0);
                if safe {
                    // Cut at the box's bottom, paint and taps alike: the part of the strip gone up under the box neither shows nor takes a tap (draw_stub_pill_banded's band).
                    let mut band_damage = fluor::canvas::Damage::new();
                    {
                        let mut band = Canvas::new(&mut canvas.pixels[t * buf_w..], buf_w, buf_h - t, &mut band_damage);
                        flow_pills(&mut flow, &mut band, ctx.text, &mut chrome.hit_test_map[t * buf_w..buf_h * buf_w], buf_w, buf_h - t, ctx.pressed_hit, text_size * 0.8, &pills, "Oxanium");
                    }
                    if !band_damage.is_empty() {
                        let r = band_damage.bbox();
                        canvas.damage.add(fluor::canvas::PixelRect::new(r.x0, r.y0 + t, r.x1, r.y1 + t));
                    }
                } else {
                    flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, text_size * 0.8, &pills, "Oxanium");
                }
                // Measure: the wrapped strip's real height (plus the row's top/bottom margin) drives the next frame's row offset and extent.
                let measured = flow.used() + row_h as f32 * 0.2;
                // Compared as stored (at least one row): a strip measuring under a row compared raw never matched the stored row height, so every Ready frame asked for another full one and the scroll memmove never armed (ferros Pro 2026-11-17: "already set before the tick: true", blame line 0).
                if (measured.max(row_h as f32) - self.ready_strip_h).abs() > 0.5 {
                    self.ready_strip_h = measured.max(row_h as f32);
                    // The extent and the scroll clamp above read LAST frame's height; ask for the frame that reads this one.
                    self.core.scene_dirty = true;
                    super::RedrawAsk::here().note(&mut self.core.redraw_why, &mut self.core.frame_why);
                    ctx.window.request_redraw();
                }
                measured.max(row_h as f32).ceil() as isize
            };
            // Rows stack at their OWN heights (a wrapped name grows its row); `row_cursor` is the next row's top at scroll zero, THIS frame's measured strip height down (field 2026-09-30: the first frame used last frame's height — none yet, one row — and the contacts sat under the strip's wrapped second line until something else redrew).
            let mut row_cursor = rows.y0 as isize + strip_now;
            for row in matching.iter() {
                // One row, two sources: a contact (the cached scaled avatar, the relationship colour, the presence tier) or a group (the members' gradient pie, the group's own colour, the best tier over its members' rows). Everything below reads the view, never a contact index, so a group row paints thru the identical geometry.
                let rctx = ReadyCtx {
                    contacts: &self.core.contacts,
                    conversations: &self.core.conversations,
                    contact_row_lines: &self.contact_row_lines,
                    molecule_rosters: &self.core.molecule_rosters,
                    molecule_locals: &self.core.molecule_locals,
                    molecule_row_lines: &self.molecule_row_lines,
                    bond_offers: &self.core.bond_offers,
                    offer_row_lines: &self.offer_row_lines,
                    contact_hit_base: self.contact_hit_base,
                    molecule_hit_base: self.molecule_hit_base,
                };
                // Under People a row is the PERSON, not the conversation of the two of you (Nick 2026-10-29): it carries no unread cue — that belongs to the conversation, under All and Molecules.
                let people_view = rf == ReadyFilter::People;
                let view: RowView = match *row {
                    ReadyRow::Contact(ci) => RowView::of_contact(&rctx, ci, &our_handle_hash),
                    ReadyRow::Group(gi) => RowView::of_group(&rctx, gi, &our_handle_hash),
                    ReadyRow::Offer(oi) => RowView::of_offer(&rctx, oi, &our_handle_hash),
                    ReadyRow::Me => RowView::of_me(&self.me_row_lines, self.core.session.as_ref().map_or([0u8; 32], |s| s.handle_proof)),
                    ReadyRow::Front(fi) => {
                        let front = self.front.as_ref().unwrap();
                        RowView::of_front(&front.rows[fi], &front.lines[fi])
                    }
                };
                let view = RowView { unread: view.unread && !(people_view && matches!(*row, ReadyRow::Contact(_))), ..view };
                let name_lines: Vec<String> = view.name_lines.clone();
                let rh = contact_row_height(row_h, name_lines.len()); // contact_row_height already reads an empty name as one row
                let row_top_at_zero = row_cursor;
                row_cursor += rh;
                // Use the SAME `scroll` snapshot the avatar / hint / search box / separator read (captured up top, before the down-scroll clamp below mutated `self.contacts_scroll`). Reading the live field here made the rows lag the rest of the block by the clamp delta: on an up-scroll past rest the avatar + textbox dragged with the rubber-band overshoot (they read the snapshot) but the names sat still (they read the post-clamp value). One block, one offset.
                let row_top = row_top_at_zero - scroll as isize;
                if row_top + rh <= 0 || row_top >= buf_h as isize {
                    continue; // fully outside the visible content area (rows now scroll up to the top, not just `rows.y0`)
                }
                // Kept for the next presence change (`ring_rects`), for every row on the screen, a memmove's carried rows too: a ring that changed alone is drawn again in this box.
                // The box reaches the stroke's outer edge, the hover's wider stroke, and a ring thickness more for the antialiasing; a float cast stops at 0 (a row partly above the frame), and `damage_rect` cuts the far edges at the frame.
                let ring_key = match *row {
                    ReadyRow::Contact(ci) => Some(RingKey::Contact(self.core.contacts[ci].id)),
                    ReadyRow::Group(gi) => Some(RingKey::Group(self.core.molecule_rosters[gi].0)),
                    ReadyRow::Me | ReadyRow::Offer(_) | ReadyRow::Front(_) => None,
                };
                if let Some(key) = ring_key {
                    let (cy, reach) = ((row_top + rh / 2) as f32, avatar_r + ring_thickness * 2. + 1.);
                    let rect = fluor::canvas::PixelRect::new((avatar_cx - reach).floor() as usize, (cy - reach).floor() as usize, (avatar_cx + reach).ceil() as usize, (cy + reach).ceil() as usize);
                    self.ready_rings.push(DrawnRing { key, ring: view.ring, rect });
                }
                // A MEMMOVE frame repaints only the exposed band and the overlays: a row a whole row's height clear of them (room for its glow) was moved with the pane, hit stamps and all, and is not built at all (ferros Pro 2026-11-17: the row walk was 12-16 ms of a frame that drew a 20-row band).
                if scroll_hint.is_some() && frame_rects.iter().all(|d| row_top + 2 * rh <= rows_clip.y_start.max(d.y0) as isize || row_top - rh >= rows_clip.y_end.min(d.y1) as isize) {
                    continue;
                }
                // Hover/press vocabulary (block tints vetoed): hover = the NAME goes heavier + the presence ring strokes 1px wider; press = the logo's white-glow halo blooms behind the name. No fills, no deltas — weight, stroke, and light.
                let row_hit_here = view.hit;
                let row_pressed =
                    view.hit != HIT_NONE && ctx.pressed_hit != HIT_NONE && ctx.pressed_hit == row_hit_here;
                let row_hovered = row_pressed
                    || (view.hit != HIT_NONE && ctx.pressed_hit == HIT_NONE && self.hover_hit == row_hit_here);
                // The avatar centres on the WHOLE row block, so a wrapped name sits balanced beside it (Nick 2026-09-09).
                let cy = (row_top + rh / 2) as f32;
                // WHY/PROOF (a rect, not the paint): the row's whole rect takes the tap (the gaps round its name and avatar too), claimed BEFORE the row paints and only where nothing opaque already sits: a row scrolled up under the title strip or the orb leaves those pixels to the chrome, exactly as its pixels do (field 2026-10-01: a blind after-paint stamp took the orb until the next chrome-dirty frame).
                // Cut at where the list shows from (the slat's bottom on a safe circle, the frame's top elsewhere), as its paint is.
                if view.hit != HIT_NONE {
                    claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, rows.x0 as isize, row_top.max(list_from as isize), rows.x1 as isize, row_top + rh, view.hit);
                }

                // Build/refresh a contact's scaled-avatar cache at the row diameter (a group's pie is computed per frame — a few thousand pixels, no cache).
                if let ReadyRow::Contact(ci) = *row {
                    let has_avatar = self.core.contacts[ci].avatar_pixels.is_some();
                    if has_avatar
                        && (self.core.contacts[ci].avatar_scaled.is_none()
                            || self.core.contacts[ci].avatar_scaled_diameter != diam)
                    {
                        let base = self.core.contacts[ci].avatar_pixels.as_ref().unwrap();
                        let scaled = crate::ui::avatar_render::update_avatar_scaled(
                            base,
                            crate::ui::avatar::AVATAR_SIZE,
                            diam,
                        );
                        self.core.contacts[ci].avatar_scaled = Some(scaled);
                        self.core.contacts[ci].avatar_scaled_diameter = diam;
                    }
                }

                // A front row's face at the row diameter, as a contact's above.
                if let (ReadyRow::Front(fi), Some(front)) = (*row, self.front.as_mut()) {
                    let key = front.rows[fi].face;
                    if let Some(face) = front.faces.iter_mut().find(|f| Some(f.key) == key) {
                        if face.scaled.is_none() || face.diameter != diam {
                            face.scaled = Some(crate::ui::avatar_render::update_avatar_scaled(&face.pixels, crate::ui::avatar::AVATAR_SIZE, diam));
                            face.diameter = diam;
                        }
                    }
                }
                // A group's picture at the row diameter (group_avatar.rs).
                if let Some(h) = view.face.as_ref() {
                    super::group_avatar::scale(&mut self.group_faces, h, diam);
                }
                // Our face at the row diameter, for our own row in the member picker.
                if matches!(*row, ReadyRow::Me) && self.own_avatar_row.as_ref().is_none_or(|(d, _)| *d != diam) {
                    if let Some(base) = self.device_avatar_pixels.as_ref() {
                        self.own_avatar_row = Some((diam, crate::ui::avatar_render::update_avatar_scaled(base, crate::ui::avatar::AVATAR_SIZE, diam)));
                    }
                }
                // The unread cue is a dot on the upper left, in front of the avatar, as on the orb and the taskbar icon (every platform, owner 2026-11-20).
                // The circle it hangs on is the presence ring's outer edge, the stroke's extent and not the image's (owner: "stroke max defines the box"): its centre on that edge at the diagonal, its radius R(1 − 1/√2), the largest that fits that circle's square.
                let unread_dot = view.unread;
                if unread_dot {
                    let outer = avatar_r + ring_thickness;
                    let along = outer * std::f32::consts::FRAC_1_SQRT_2;
                    paint::draw_circle(&mut canvas, avatar_cx - along, cy - along, outer - along, *theme::RING_UNREAD_COLOUR, Some(rows_clip));
                }
                // Avatar (or placeholder) is topmost; the presence ring paints UNDER it so only the rim shows.
                match (*row, view.pie.as_ref()) {
                    (ReadyRow::Me, None) if self.own_avatar_row.is_some() => {
                        crate::ui::avatar_render::draw_avatar(&mut canvas, avatar_cx, cy, avatar_r, &self.own_avatar_row.as_ref().unwrap().1, diam, Some(rows_clip));
                    }
                    (ReadyRow::Contact(ci), None) if self.core.contacts[ci].avatar_scaled.is_some() => {
                        crate::ui::avatar_render::draw_avatar(
                            &mut canvas,
                            avatar_cx,
                            cy,
                            avatar_r,
                            self.core.contacts[ci].avatar_scaled.as_ref().unwrap(),
                            diam,
                            Some(rows_clip),
                        );
                    }
                    (ReadyRow::Front(fi), _) if front_face(self.front.as_ref(), fi).is_some() => {
                        crate::ui::avatar_render::draw_avatar(&mut canvas, avatar_cx, cy, avatar_r, front_face(self.front.as_ref(), fi).unwrap(), diam, Some(rows_clip));
                    }
                    (_, Some(_)) if view.face.is_some_and(|h| super::group_avatar::face_at(&self.group_faces, &h, diam).is_some()) => {
                        // The group's own picture (group_avatar.rs).
                        let h = view.face.unwrap();
                        crate::ui::avatar_render::draw_avatar(&mut canvas, avatar_cx, cy, avatar_r, super::group_avatar::face_at(&self.group_faces, &h, diam).unwrap(), diam, Some(rows_clip));
                    }
                    (_, Some(pie)) => {
                        // The group's avatar: a pie of its members at the row diameter, each slice their picture where it is held (a front row's from the front page's faces, front.rs) and their gradient where it is not.
                        let gd = disk_px(avatar_r * 2.0);
                        let rgb = match (*row, self.front.as_mut()) {
                            (ReadyRow::Front(_), Some(front)) => {
                                for face in front.faces.iter_mut().filter(|f| pie.iter().any(|s| s.who == f.key)) {
                                    if face.scaled.is_none() || face.diameter != gd {
                                        face.scaled = Some(crate::ui::avatar_render::update_avatar_scaled(&face.pixels, crate::ui::avatar::AVATAR_SIZE, gd));
                                        face.diameter = gd;
                                    }
                                }
                                molecule_avatar_rgb(pie, |who| front.faces.iter().find(|f| f.key == *who).and_then(|f| f.scaled.as_deref()), view.gradient_seed, gd)
                            }
                            _ => {
                                super::front::pie_faces_ready(&mut self.pie_faces, &self.core.contacts, pie, gd);
                                molecule_avatar_rgb(pie, |who| self.pie_faces.iter().find(|(w, d, _)| w == who && *d == gd).map(|(.., px)| px.as_slice()), view.gradient_seed, gd)
                            }
                        };
                        crate::ui::avatar_render::draw_avatar(&mut canvas, avatar_cx, cy, avatar_r, &rgb, gd, Some(rows_clip));
                    }
                    _ => {
                        // Default unset avatar: the deterministic gradient (a contact's public proof; a group's id).
                        draw_gradient_avatar(&mut canvas, avatar_cx, cy, avatar_r, view.gradient_seed, Some(rows_clip));
                    }
                }
                // The row's colour — a contact's relationship colour (ears and eyes and the unread cue all agree on it), a group's own. A zero-remote row gets the neutral anchor.
                let row_colour = view.colour;
                // Presence ring at the rim (connectivity tier); the unread cue is the dot above, never a ring, so it never overlaps or recolours the connectivity ring.
                let unread = view.unread;
                let ring = view.ring;
                paint::draw_circle(
                    &mut canvas,
                    avatar_cx,
                    cy,
                    avatar_r + ring_thickness + if row_hovered { 1.0 } else { 0.0 },
                    ring,
                    Some(rows_clip),
                );

                // Handle name, vertically centred in the row, clipped to the list region — in this contact's relationship colour (computed above).
                // "Pending…" reads in SHEAR (the honest oblique — tan 12°): a name-shaped placeholder must not look like a name. Hover reads as WEIGHT (500 → 700), not a fill — and an unread row holds that same 700 weight until opened.
                let row_weight = if row_hovered || unread { 700 } else { 500 };
                let row_style = if view.has_real_name {
                    TextStyle::new(text_size, row_colour)
                        .weight(row_weight)
                        .font("Oxanium")
                } else {
                    TextStyle::new(text_size, row_colour)
                        .weight(row_weight)
                        .font("Oxanium")
                        .shear(0.2126)
                };
                // The wrapped name lines (from the pre-borrow wrap), stacked about the row centre at the line step.
                let line_step = contact_line_step(row_h);
                let line_cy = |k: usize| cy - (name_lines.len() as f32 - 1.0) * 0.5 * line_step + k as f32 * line_step;
                for (k, line) in name_lines.iter().enumerate() {
                    ctx.text.draw_text_left(
                        &mut canvas,
                        line,
                        text_x,
                        line_cy(k),
                        &row_style,
                        Some(rows_clip),
                        None,
                    );
                }
                // THE MEMBER PICKER'S CHECKBOX (Nick 2026-10-27) at the row's right edge: ours always checked (no tap — we are in every atom we found), a friend's as picked. The row's own hit is the toggle, so the box stamps nothing.
                if self.atom_naming {
                    let picked = match *row {
                        ReadyRow::Me => Some(true),
                        ReadyRow::Contact(ci) => Some(self.atom_picks.contains(&self.core.contacts[ci].handle_hash)),
                        _ => None,
                    };
                    if let Some(checked) = picked {
                        let side = row_h as f32 * 0.45;
                        let mut id_slot = HIT_NONE;
                        let mut cb = fluor::widgets::checkbox::Checkbox::new(&mut id_slot, "", rows.x1 as f32 - side * 1.5, cy, side, side, text_size, checked);
                        cb.render_content_into(&mut canvas, ctx.text, Some(rows_clip), None);
                    }
                }
                // An INVITATION's verbs on its last line (docs/conversations.md): Bind — the consent — and Decline — the undo, as if it was never sent. Drawn only while the band sits wholly inside the list, so a row scrolling under the strip never leaves a live pill over it.
                // WHY/PROOF: the row's lines come from a wrap cache that can be stale and empty for a frame (`unwrap_or_default` in the view) — no last line, no verbs, rather than a wrapped line index.
                if let (ReadyRow::Offer(oi), Some(last)) = (*row, name_lines.len().checked_sub(1)) {
                    let band_y = line_cy(last);
                    let ph = line_step * 0.85;
                    let pw = text_size * 4.2;
                    let inside = band_y - ph * 0.5 >= rows.y0 as f32 && band_y - ph * 0.5 >= list_from && band_y + ph * 0.5 <= rows.y1 as f32;
                    if inside && oi < 16 {
                        let bind = fluor::region::Region::new(text_x, band_y - ph * 0.5, pw, ph);
                        let decline = fluor::region::Region::new(text_x + pw * 1.15, band_y - ph * 0.5, pw, ph);
                        draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, bind, &tr(Msg::BindPill), self.invite_hit_base + 2 * oi as HitId, ctx.pressed_hit, true, Some(*theme::PILL_GREEN), "Oxanium");
                        draw_stub_pill(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, decline, &tr(Msg::Decline), self.invite_hit_base + 2 * oi as HitId + 1, ctx.pressed_hit);
                    }
                }
                if row_pressed {
                    // Press = the wordmark's halo, scoped to this row — composited AFTER the name (under() = topmost paints first, so program-order-later lands BENEATH the glyphs; the logo calls its glow last for the same reason — glow-first blew the text out to white). Full-width band like the wordmark, so the shared blur math holds.
                    // The band reaches past the row as far as the halo's light carries at this frame's depth, so no band edge cuts the glow (owner, 2026-11-26: "glows technically extend forever").
                    let halo = crate::ui::photon_logo::halo_rows::<crate::ui::Px>(0xB0) as isize;
                    let band_top = (row_top - halo).max(list_from as isize) as usize; // WHY/PROOF: a row scrolled above the buffer has a negative top — the usize cast would wrap it; on a safe circle the glow stops where the list shows from, as the row does
                    // WHY: a scrolled row can lie wholly BELOW the buffer, so its clipped bottom is above its top.
                    // PROOF: that row has no band — zero height, skipped by the `>= 2` gate — where a plain subtraction would wrap to a band taller than the screen.
                    let band_h =
                        ((row_top + rh + halo).min(buf_h as isize) as usize).saturating_sub(band_top);
                    if band_h >= 2 {
                        let mut scratch = vec![0u8; buf_w * band_h];
                        for (k, line) in name_lines.iter().enumerate() {
                            ctx.text.draw_text_left_legacy(
                                &mut scratch,
                                buf_w as u32,
                                band_h as u32,
                                line,
                                text_x,
                                line_cy(k) - band_top as f32,
                                text_size,
                                row_weight,
                                vec![0xB0],
                                0,
                                "Oxanium",
                            );
                        }
                        crate::ui::photon_logo::halo_under(canvas.pixels, buf_w, band_top as isize, (0, buf_h), &scratch);
                    }
                }

            }

            // Standing bands (storage, auto-attest, clock, update) stacked from the bottom — one list, one painter (standing_bands / draw_standing_bands).
            draw_standing_bands(&standing_bands, &mut canvas, ctx.text, buf_w, buf_h, ready_layout.unit_height * 1.5);

            // (The Security / Recovery posture meters that used to sit bottom-right were removed — the security posture belongs on a dedicated Security page, not as ambient bottom-strip dots that read as noise. identity_posture/posture_colour/POSTURE_PIPS stay defined for that page.)
        }

        // THE CONVERSATION PANEL (docs/conversations.md Phase 1): ONE panel for every conversation at any size — the Settings screen's structure, conversation-scoped: same SettingsLayout, pinned-Back nav rail with Bonds / In numbers / Manage, hairline divider, scrolled natural-height content, and a Person page drilled into from Bonds. Rides the SAME scroll fields/extents as settings.
        // The conversation's members and keys still come from one of two sources (a contact's pair, or a roster) until Phase 2 makes them one; everything below reads the merged view, so a two-member conversation and a twelve-member one draw thru the same rows.
        if let AppState::ConversationPanel(page) = self.state {
            use crate::ui::state::ConversationPage;
            let layout = SettingsLayout::compute(&ctx.viewport);
            // The title arc (ferros): no rail; the page picker, while it is up, lays the rail's rows across the body.
            let arc = crate::ui::safe_circle().zip(title_arc.as_ref());
            let picker = arc.is_some() && self.settings_picker;
            let layout = if picker { SettingsLayout { rail: layout.content, ..layout } } else { layout };
            // Under the title arc (ferros) the page draws on the frame's rows down to the body's bottom alone, the circle's floor above the helm (SettingsLayout): a page scrolls within that band and whatever runs past it is cut there, the pills, boxes and wrapped prose included, none of which carries a clip of its own; elsewhere the whole frame, as before.
            // content.bottom() is the frame's height less bar_floor, which is never negative (safe_layout), so these rows are the frame's own.
            let page_rows = if arc.is_some() { layout.content.bottom() as usize } else { buf_h };
            let mut canvas = Canvas::new(&mut target[..page_rows * buf_w], buf_w, page_rows, ctx.damage);
            // The page's rows are the frame here: every pill, claim and hit below stops at the floor with the pixels.
            let buf_h = page_rows;
            if conv_hdr.is_some() {
                // Our pid keys the colours below — a keyed colour, not a self-check. "Is this only me" is the participant count.
                let our_hh = own_pid.unwrap_or([0u8; 32]);
                let seed_ref = self.core.session.as_ref().map(|se| se.identity_seed);
                // The person a Person page shows, as a contact row when they are one of ours.
                let person = if let ConversationPage::Person(p) = page { Some(p) } else { None };
                // The rail for this conversation (a two-person one: About · In numbers), the same list the tap handler reads.
                let rail_pages = &conv_rail;
                // This page is the person of a two-person conversation (the panel IS theirs): the conversation's own actions live on it.
                let own_pair_page = person.is_some() && person == conv_pair_person;
                let person_ci = person.and_then(|p| self.core.contacts.iter().position(|c| c.handle_hash == p && !c.is_sibling));
                // Avatar cache at the Person-page diameter, rebuilt BEFORE the immutable borrows below.
                let avatar_r = layout.unit * 2.0;
                let diam = (avatar_r * 2.0) as usize;
                if let Some(ci) = person_ci {
                    if self.core.contacts[ci].avatar_pixels.is_some() && (self.core.contacts[ci].avatar_scaled.is_none() || self.core.contacts[ci].avatar_scaled_diameter != diam) {
                        let scaled = crate::ui::avatar_render::update_avatar_scaled(self.core.contacts[ci].avatar_pixels.as_ref().unwrap(), crate::ui::avatar::AVATAR_SIZE, diam);
                        self.core.contacts[ci].avatar_scaled = Some(scaled);
                        self.core.contacts[ci].avatar_scaled_diameter = diam;
                    }
                }
                // The group's picture at the same diameter (group_avatar.rs), scaled BEFORE the immutable borrows below.
                let group_face = active_gi.and_then(|gi| self.core.molecule_rosters[gi].1.avatar_image());
                if let Some(h) = group_face.as_ref() {
                    super::group_avatar::scale(&mut self.group_faces, h, diam);
                }
                // The roster, when the conversation carries one.
                let roster_src = active_gi.map(|gi| {
                    let (gid, roster) = &self.core.molecule_rosters[gi];
                    let local = self.core.molecule_locals.iter().find(|(g, _)| g == gid).map(|(_, l)| l);
                    (*gid, roster, local.map(|l| l.phase).unwrap_or_default(), local.is_some_and(|l| l.muted), local.map(|l| l.offered.iter().map(|(p, _)| *p).collect::<Vec<_>>()).unwrap_or_default())
                });
                let pair_ci = if roster_src.is_none() { active_ci } else { None };
                let pair_is_sibling = pair_ci.is_some_and(|ci| self.core.contacts[ci].is_sibling);
                // Only us in it: the general rule on an empty remote set, never a self-check.
                let remote = match (&roster_src, pair_ci) {
                    (Some((_, r, ..)), _) => r.standing().iter().filter(|p| **p != our_hh).count(),
                    (None, Some(ci)) => self.core.contacts[ci].remote_count(&our_hh),
                    _ => 0,
                };

                // --- THE BONDS LIST (Nick 2026-10-24: "that screen should look just like the contacts list"): built once per frame and kept in `bond_rows` for the tap handler, so the drawn rows are exactly the tappable rows. Order: you, the members, then your open invites, then the friends you could bring in. ---
                let mut bonds: Vec<super::BondRow> = Vec::new();
                let member_name = |party: &[u8; 32], ci: Option<usize>, granted: &str| -> String {
                    if *party == our_hh {
                        tr(Msg::YouLabel).into_owned()
                    } else if let Some(ci) = ci {
                        super::contact_visible_name(&self.core.contacts[ci], seed_ref.as_ref(), self.core.fleet_settings.as_ref())
                    } else if granted.is_empty() {
                        tr(Msg::MemberPendingName).into_owned()
                    } else {
                        granted.to_string()
                    }
                };
                match (&roster_src, pair_ci) {
                    (Some((_, roster, ..)), _) => {
                        let mut standing_members: Vec<&crate::types::molecule::MemberRecord> = roster.members.values().filter(|m| roster.is_standing(&m.party)).collect();
                        standing_members.sort_unstable_by_key(|m| (m.party != our_hh, m.signed_osc));
                        for m in standing_members {
                            let ci = self.core.contacts.iter().position(|c| c.handle_hash == m.party && !c.is_sibling);
                            let kind = if m.party == our_hh { super::BondKind::You } else { super::BondKind::Member };
                            bonds.push(super::BondRow { party: m.party, ci, kind, name: member_name(&m.party, ci, &m.name) });
                        }
                    }
                    (None, Some(ci)) => {
                        bonds.push(super::BondRow { party: our_hh, ci: None, kind: super::BondKind::You, name: member_name(&our_hh, None, "") });
                        if remote > 0 && !pair_is_sibling {
                            let them = self.core.contacts[ci].handle_hash;
                            bonds.push(super::BondRow { party: them, ci: Some(ci), kind: super::BondKind::Member, name: member_name(&them, Some(ci), "") });
                        }
                    }
                    _ => {}
                }
                let first_outside = bonds.len();
                if !pair_is_sibling {
                    let offered: &[[u8; 32]] = roster_src.as_ref().map_or(&[], |(.., o)| o.as_slice());
                    for (ci, c) in self.core.contacts.iter().enumerate() {
                        if c.is_sibling || c.friendship_id.is_none() || c.remote_count(&our_hh) == 0 || bonds.iter().any(|b| b.party == c.handle_hash) {
                            continue;
                        }
                        let kind = if offered.contains(&c.handle_hash) { super::BondKind::Invited } else { super::BondKind::Friend };
                        bonds.push(super::BondRow { party: c.handle_hash, ci: Some(ci), kind, name: super::contact_visible_name(c, seed_ref.as_ref(), self.core.fleet_settings.as_ref()) });
                    }
                    bonds[first_outside..].sort_by_key(|b| b.kind != super::BondKind::Invited);
                }

                // --- Header: the conversation's name, centred on the rail|content divider — the panel's "Settings" slot. A chosen name's line returns are honoured (Nathan's has one on purpose): the lines stack centred on the header row. ---
                let hspan = (layout.unit * 1.05).min(layout.header.h * 0.72);
                let (title, name_colour) = match (&roster_src, pair_ci) {
                    (Some((gid, roster, ..)), _) => (roster.display_title(), party_colour(&molecule_digest(gid, &our_hh))),
                    (None, Some(ci)) => {
                        let c = &self.core.contacts[ci];
                        (super::contact_visible_name(c, seed_ref.as_ref(), self.core.fleet_settings.as_ref()), if remote == 0 { self_colour() } else { party_colour(&relationship_digest(&c.handle_hash, &our_hh)) })
                    }
                    _ => (String::new(), *theme::CONTACT_NAME_COLOUR),
                };
                let panel_lines: Vec<&str> = title.split('\n').collect();
                let panel_step = hspan * 1.15;
                // Under the title arc (ferros) the header is the pages' titles; the orb above is the conversation's face.
                if let Some((c, (titles, at))) = arc {
                    draw_title_arc(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, c, layout.header, layout.unit * 1.05, titles, *at, self.settings_turn / buf_w as f32, self.settings_title_hit, name_colour);
                }
                for (k, line) in panel_lines.iter().enumerate().filter(|_| arc.is_none()) {
                    ctx.text.draw_text_center(&mut canvas, line, layout.content.x, layout.header.center_y() - (panel_lines.len() as f32 - 1.0) * 0.5 * panel_step + k as f32 * panel_step, &TextStyle::new(hspan, name_colour).weight(600).font("Oxanium"), None, None);
                }

                // --- Nav rail: pinned Back (returns to the conversation, or from a Person page to Bonds), then the page rows scrolling below — the settings rail verbatim. ---
                let rail_inset = layout.rail_inset();
                let nav_h = layout.nav_row_h();
                let rspan = layout.unit * 0.58;
                // No pinned Back under the title arc (ferros): the helm's Back leaves the panel, never the orb.
                if arc.is_none() {
                    let r = fluor::region::Region::new(rail_inset.x, rail_inset.y, rail_inset.w, nav_h);
                    let back_held = ctx.pressed_hit != HIT_NONE && ctx.pressed_hit == self.back_btn_hit_id;
                    // WHY/PROOF (a rect, not the paint): its hits first, over the fill's own rect (the label and the fill paint next, the fill covering the whole rect, so the rect is what shows).
                    claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, layout.rail.x as isize, layout.rail.y as isize, layout.rail.right() as isize, r.bottom() as isize, self.back_btn_hit_id);
                    ctx.text.draw_text_left(&mut canvas, &tr(Msg::SettingsBack), r.x + rspan * 0.6, r.center_y(), &TextStyle::new(rspan, *theme::SEARCH_FOUND_COLOUR).weight(600).font("Oxanium"), None, None);
                    let fill = if back_held { fluor::theme::BUTTON_HELD } else { theme::BACK_BUTTON_IDLE_FILL };
                    // Full rail column, up to the rail's true top — no padding (Nick 2026-09-02).
                    paint::fill_rect(&mut canvas, layout.rail.x as isize, layout.rail.y as isize, layout.rail.w as isize, (r.bottom() - layout.rail.y) as isize, fill, None, None);
                }
                let pages_top = rail_inset.y + if arc.is_none() { nav_h } else { 0.0 };
                let pages_clip = fluor::paint::Clip::new(layout.rail.x as usize, pages_top.max(layout.rail.y) as usize, layout.rail.right() as usize, layout.rail.bottom() as usize);
                // Under the title arc the rows show only in the picker.
                let rows_shown = arc.is_none() || picker;
                for (i, p) in rail_pages.iter().enumerate().filter(|_| rows_shown) {
                    let r = fluor::region::Region::new(rail_inset.x, pages_top - settings_rail_scroll + i as Coord * nav_h, rail_inset.w, nav_h);
                    if r.bottom() <= pages_top || r.y >= layout.rail.bottom() {
                        continue;
                    }
                    // A Person page sits under Bonds, so Bonds stays lit while one is open.
                    let active = *p == page || (person.is_some() && *p == ConversationPage::Bonds);
                    let hid = self.conv_nav_base + i as HitId;
                    let held = ctx.pressed_hit != HIT_NONE && ctx.pressed_hit == hid;
                    let colour = if active { *theme::CONTACT_NAME_COLOUR } else { *theme::LABEL_COLOUR };
                    // WHY/PROOF (a rect, not the paint): the row's tap band, cut to the pages region as its paint is, before the row paints; an idle row paints only its label there, so the band reaches past what shows.
                    claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, layout.rail.x as isize, r.y.max(pages_top) as isize, layout.rail.right() as isize, r.bottom().min(layout.rail.bottom()) as isize, hid);
                    ctx.text.draw_text_left(&mut canvas, &tr(Msg::ConversationPageName(*p)), r.x + rspan * 0.6, r.center_y(), &TextStyle::new(rspan, colour).weight(if active { 600 } else { 400 }).font("Oxanium"), Some(pages_clip), None);
                    if held {
                        // Full rail column, edge to edge (Nick 2026-09-02).
                        paint::fill_rect(&mut canvas, layout.rail.x as isize, r.y as isize, layout.rail.w as isize, r.h as isize, fluor::theme::BUTTON_HELD, Some(pages_clip), None);
                    } else if active {
                        paint::fill_rect(&mut canvas, layout.rail.x as isize, r.y as isize, layout.rail.w as isize, r.h as isize, theme::RAIL_ACTIVE_COLOUR, Some(pages_clip), None);
                    }
                }
                // The picker (ferros): an opaque page over the body, in front of it and its taps, its rows above; no hairline under the title arc.
                if picker {
                    claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, layout.content.x as isize, layout.content.y as isize, layout.content.right() as isize, layout.content.bottom() as isize, HIT_BLOCK);
                    paint::fill_rect(&mut canvas, layout.content.x as isize, layout.content.y as isize, layout.content.w as isize, layout.content.h as isize, *theme::VIEWER_BG_COLOUR, None, None);
                }
                if arc.is_none() {
                    paint::fill_rect(&mut canvas, layout.content.x as isize, layout.content.y as isize, 1, layout.content.h as isize, theme::SEPARATOR_COLOUR, None, None);
                }

                // --- Selected page body: natural-height rows over the shared content scroll, clipped to the reading column. ---
                let inset = layout.content_inset();
                let content_clip = fluor::paint::Clip::new(inset.x as usize, inset.y as usize, inset.right() as usize, inset.bottom() as usize);
                let tspan = layout.unit * 0.72;
                let hspan2 = tspan * 0.75;
                // A page's rows, the ones it leaves out (`conversation_page_skip`: the pair's person page on ferros drops its picture, the orb's face) standing empty ahead so every row keeps its number.
                let skip = super::conv_panel::page_skip(page, own_pair_page);
                // The two cards on a person's page (card.rs): the lines they share with us, and ours as switches.
                let (their_card, our_card, card_hp) = match page {
                    ConversationPage::Person(p) => self.core.person_card(&p),
                    _ => (Vec::new(), Vec::new(), None),
                };
                let n = super::conversation_page_rows(page, bonds.len(), roster_src.is_some(), their_card.len() + our_card.len()) - skip;
                let rows: Vec<fluor::region::Region> = std::iter::repeat(fluor::region::Region::new(0., 0., 0., 0.)).take(skip).chain(rows_n(layout.content_scrolled(n, settings_content_scroll), n)).collect();
                let pill = |r: fluor::region::Region, frac: f32| fluor::region::Region::new(r.x + r.w * 0.1, r.y, r.w * frac, r.h * 0.9);
                let btn = self.conv_panel_btn_base;
                let conv = self.core.active_conversation.and_then(|id| self.core.conversations.iter().find(|v| v.id() == id));
                let era = match (&roster_src, pair_ci) {
                    (Some((gid, ..)), _) => self.core.friendship_chains.iter().find(|(id, _)| id.as_bytes() == &gid.0).map(|(_, c)| c.era_index),
                    (None, Some(ci)) => self.core.contacts[ci].friendship_id.and_then(|fid| self.core.friendship_chains.iter().find(|(id, _)| *id == fid).map(|(_, c)| c.era_index)),
                    _ => None,
                };
                // Display doctrine (matches clutch_status_detail): dozenal is the acclimation surface for VERSION + REPUTATION only — counters stay in current mixed arabic units for now.
                match page {
                    ConversationPage::Bonds => {
                        if skip == 0 {
                            settings_line(&mut canvas, ctx.text, rows[0], &tr(Msg::ConversationPageName(page)), tspan, *theme::CONTACT_NAME_COLOUR, 600); // the arc names the page on ferros (page_skip)
                        }
                        settings_line(&mut canvas, ctx.text, rows[1], &tr(Msg::BindNote), hspan2, *theme::LABEL_COLOUR, 400);
                        // Inviting needs the conversation's own key to outlive the pair's bond: a roster-backed conversation can grow today, a pair-keyed one once its keys split from the bond (docs/conversations.md Phase 3).
                        let editable = roster_src.as_ref().is_some_and(|(_, _, phase, ..)| *phase == crate::storage::molecule::MoleculePhase::Standing);
                        let gid = roster_src.as_ref().map(|(g, ..)| *g);
                        for (k, b) in bonds.iter().enumerate() {
                            let Some(r) = rows.get(2 + k).copied() else { break };
                            let staged = gid.is_some_and(|g| self.bonds_staged.contains(&(g, b.party)));
                            // Members are locked in (they leave on their own); a sent invite cannot be undone (Nick 2026-11-02: "Once the invite to join a molecule gets sent, the checkbox should go bye bye since you cannot undo it"); a friend is unchecked until you stage an invite.
                            let checked = match b.kind {
                                super::BondKind::You | super::BondKind::Member => true,
                                super::BondKind::Invited => true,
                                super::BondKind::Friend => staged,
                            };
                            let tag = match (b.kind, staged) {
                                (super::BondKind::Member, _) => Some(tr(Msg::BondMember)),
                                (super::BondKind::Invited, _) => Some(tr(Msg::BondInvited)),
                                (super::BondKind::Friend, true) => Some(tr(Msg::BondWillInvite)),
                                _ => None,
                            };
                            // A member's row opens their Person page; a friend toggles a staged invite where the conversation can grow; a sent invite is settled and takes no tap.
                            let tappable = k < 40 && match b.kind {
                                super::BondKind::You | super::BondKind::Member => true,
                                super::BondKind::Invited => false,
                                super::BondKind::Friend => editable,
                            };
                            let hid = if tappable { btn + super::conv_panel::SLOT_BONDS + k as HitId } else { HIT_NONE };
                            // WHY/PROOF (a rect, not the paint): the whole row is its tap target (its avatar, name and checkbox, and the room between them), claimed before any of it paints.
                            if hid != HIT_NONE {
                                claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, r.x as isize, r.y as isize, r.right() as isize, r.bottom() as isize, hid);
                            }
                            // Avatar: the contact's own picture as the contacts list draws it, else its deterministic gradient (a member we never friended: their party's).
                            let ar = r.h * 0.36;
                            let acx = r.x + r.h * 0.55;
                            let acy = r.center_y();
                            let own = b.ci.and_then(|ci| self.core.contacts[ci].avatar_scaled.as_ref().map(|a| (a, self.core.contacts[ci].avatar_scaled_diameter)));
                            match own {
                                Some((a, d)) => crate::ui::avatar_render::draw_avatar(&mut canvas, acx, acy, ar, a, d, None),
                                None => {
                                    let seed = b.ci.map_or_else(|| super::proof_gradient_seed(&b.party), |ci| super::proof_gradient_seed(&self.core.contacts[ci].handle_proof));
                                    super::draw_gradient_avatar(&mut canvas, acx, acy, ar, seed, None);
                                }
                            }
                            // Name, bold while selected (Nick: "it turns bold/normal"), then its tag dimmer.
                            let name_x = acx + ar * 1.7;
                            let colour = if checked { *theme::CONTACT_NAME_COLOUR } else { *theme::LABEL_COLOUR };
                            let label = match &tag {
                                Some(t) => format!("{} \u{00b7} {}", b.name, t),
                                None => b.name.clone(),
                            };
                            ctx.text.draw_text_left(&mut canvas, &label, name_x, acy, &TextStyle::new(hspan2, colour).weight(if checked { 700 } else { 400 }).font("Oxanium"), None, None);
                            // The checkbox at the row's right edge — fluor's own, claiming the row's id (a row that cannot be tapped stamps nothing). A sent invite has none: nothing about it can change.
                            if b.kind != super::BondKind::Invited {
                                let side = r.h * 0.5;
                                let mut id_slot = hid;
                                let mut cb = fluor::widgets::checkbox::Checkbox::new(&mut id_slot, "", r.right() - side * 1.5, acy, side, side, hspan2, checked);
                                cb.render_content_into(&mut canvas, ctx.text, None, if hid != HIT_NONE { Some(&mut chrome.hit_test_map[..]) } else { None });
                            }
                        }
                        if bonds.len() == first_outside {
                            if let Some(r) = rows.get(2 + bonds.len()) {
                                settings_line(&mut canvas, ctx.text, *r, &tr(Msg::NobodyToAdd), hspan2, *theme::LABEL_COLOUR, 400);
                            }
                        }
                    }
                    ConversationPage::Stats => {
                        // Hidden probe rows are bookkeeping, not conversation — keep them out of every human-facing count.
                        let human: Vec<&crate::types::ChatMessage> = conv.map(|v| v.messages.as_slice()).unwrap_or(&[]).iter().filter(|m| !m.is_control() && !m.deleted).collect();
                        let sent = human.iter().filter(|m| m.is_outgoing).count();
                        let recv = human.len() - sent;
                        let delivered = human.iter().filter(|m| m.is_outgoing && m.delivered).count();
                        let span_days = {
                            let first = human.iter().map(|m| m.timestamp).min();
                            let last = human.iter().map(|m| m.timestamp).max();
                            match (first, last) {
                                (Some(a), Some(b)) if b > a => ((b - a) / (vsf::OSCILLATIONS_PER_SECOND as i64 * 86_400)).max(0) as usize, // WHY/PROOF: a negative isize before a usize cast — see the row band above
                                _ => 0,
                            }
                        };
                        let history_line = match conv.and_then(|v| v.history_recovery.as_ref()).map(|r| r.complete) {
                            Some(true) => tr(Msg::HistoryComplete),
                            Some(false) => tr(Msg::HistorySyncing),
                            None => tr(Msg::HistoryIdle),
                        };
                        // THE KEY LADDER, the same line at every size: where this conversation's keys stand.
                        let era_note = |s: std::borrow::Cow<'static, str>| -> String {
                            match era {
                                Some(e) => format!("{} \u{00b7} {}", s, tr(Msg::EraIndex { n: &crate::fmt_num64(e) })),
                                None => s.into_owned(),
                            }
                        };
                        let chain_line: String = match (&roster_src, pair_ci) {
                            (Some((_, _, phase, ..)), _) => match phase {
                                crate::storage::molecule::MoleculePhase::Joining => tr(Msg::JoiningStatus).into_owned(),
                                crate::storage::molecule::MoleculePhase::CatchingUp => era_note(tr(Msg::CatchingUpStatus)),
                                crate::storage::molecule::MoleculePhase::Left => tr(Msg::LeftStatus).into_owned(),
                                _ => era_note(tr(Msg::ChainWoven)),
                            },
                            (None, Some(ci)) => {
                                let contact = &self.core.contacts[ci];
                                if remote == 0 {
                                    tr(Msg::SelfNoChain).into_owned()
                                } else if contact.chain_woven {
                                    era_note(tr(Msg::ChainWoven))
                                } else {
                                    contact_status_line(contact, self.core.device_keypair.as_ref().map(|kp| *kp.public.as_bytes()), self.core.session.as_ref().map(|se| &se.identity_seed), self.core.contacts.iter().any(|s| s.is_sibling), self.core.fleet_settings.as_ref()).replace('\n', " \u{00b7} ")
                                }
                            }
                            _ => String::new(),
                        };
                        // NAME the path, don't just colour the avatar ring with it (Nick 2026-09-08): with one other person, their path in its colour (cyan LAN, green WAN, amber relay); with more, how many of them are online.
                        let others: Vec<usize> = bonds.iter().filter(|b| b.kind == super::BondKind::Member).filter_map(|b| b.ci).collect();
                        let members_total = bonds.iter().filter(|b| b.kind == super::BondKind::Member).count();
                        let (connection_line, connection_colour, path_shown) = if remote == 0 {
                            (tr(Msg::AlwaysReachableSelf).into_owned(), *theme::LABEL_COLOUR, false)
                        } else if members_total == 1 && others.len() == 1 {
                            let contact = &self.core.contacts[others[0]];
                            if contact.is_online {
                                let shown = super::path_tier_shown(contact, true);
                                (match super::tier_label(shown).as_deref() { Some(w) => tr(Msg::OnlineVia(w)), None => tr(Msg::Online) }.into_owned(), super::shown_tier_colour(shown).unwrap_or(*theme::LABEL_COLOUR), true)
                            } else {
                                (tr(Msg::Offline).into_owned(), *theme::LABEL_COLOUR, false)
                            }
                        } else {
                            let online = others.iter().filter(|ci| self.core.contacts[**ci].is_online).count();
                            (tr(Msg::MembersOnline { online, total: members_total }).into_owned(), *theme::LABEL_COLOUR, false)
                        };
                        // These rows should CONVERGE across your fleet devices — two devices showing different numbers here IS the sync bug, made visible.
                        if skip == 0 {
                            settings_line(&mut canvas, ctx.text, rows[0], &tr(Msg::ConversationPageName(page)), tspan, *theme::CONTACT_NAME_COLOUR, 600); // the arc names the page on ferros (page_skip)
                        }
                        settings_line(&mut canvas, ctx.text, rows[1], &tr(Msg::MessagesSentReceived { total: human.len(), sent, recv }), hspan2, *theme::LABEL_COLOUR, 400);
                        settings_line(&mut canvas, ctx.text, rows[2], &tr(Msg::MessagesDelivered(delivered)), hspan2, *theme::LABEL_COLOUR, 400);
                        settings_line(&mut canvas, ctx.text, rows[3], &tr(Msg::ChatDaysSpan(span_days)), hspan2, *theme::LABEL_COLOUR, 400);
                        settings_line(&mut canvas, ctx.text, rows[4], &history_line, hspan2, *theme::LABEL_COLOUR, 400);
                        settings_line(&mut canvas, ctx.text, rows[5], &chain_line, hspan2, *theme::LABEL_COLOUR, 400);
                        settings_line(&mut canvas, ctx.text, rows[6], &connection_line, hspan2, connection_colour, 400);
                        if path_shown {
                            settings_line(&mut canvas, ctx.text, rows[7], &tr(Msg::TierLegend), hspan2 * 0.8, *theme::LABEL_COLOUR, 400);
                        }
                        settings_line(&mut canvas, ctx.text, rows[8], &tr(Msg::RowsShouldMatch), hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                    }
                    ConversationPage::Manage => {
                        if skip == 0 {
                            settings_line(&mut canvas, ctx.text, rows[0], &tr(Msg::ConversationPageName(page)), tspan, *theme::CONTACT_NAME_COLOUR, 600); // the arc names the page on ferros (page_skip)
                        }
                        let left = roster_src.as_ref().is_some_and(|(_, _, phase, ..)| *phase == crate::storage::molecule::MoleculePhase::Left);
                        // THE GROUP'S PICTURE (group_avatar.rs, Nick 2026-11-02): the big avatar over rows 1–5, the drop hint under it on hover (desktop), Remove under that while one is set; every row below moves down by `fo`.
                        let fo = if roster_src.is_some() { super::MANAGE_FACE_ROWS } else { 0 };
                        if let Some((gid, roster, ..)) = roster_src.as_ref() {
                            let block = fluor::region::Region::new(rows[1].x, rows[1].y, rows[1].w, rows[1].h * 5.0);
                            let (cx, cy) = (block.center_x(), block.center_y());
                            // WHY/PROOF (a circle, not the paint): the picture's whole disc takes the tap, claimed before it paints.
                            // Tappable unless we have left: Android picks a picture, the desktop's hover shows the hint (and a tap says to drop one).
                            if !left {
                                claim_hit_circle_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, cx, cy, avatar_r, btn + super::conv_panel::SLOT_AVATAR);
                            }
                            match group_face.as_ref().and_then(|h| super::group_avatar::face_at(&self.group_faces, h, diam)) {
                                Some(scaled) => crate::ui::avatar_render::draw_avatar(&mut canvas, cx, cy, avatar_r, scaled, diam, Some(content_clip)),
                                None => {
                                    // No picture (or not here yet): the members' pie the group's row wears.
                                    let pie: Vec<PieSlice> = roster.standing().iter().filter(|p| **p != our_hh).map(|p| PieSlice { seed: proof_gradient_seed(&roster.members.get(p).map_or(*p, |m| m.handle_proof)), who: *p }).collect();
                                    let gd = diam.max(1); // an avatar is at least one pixel across — see `disk_px`
                                    super::front::pie_faces_ready(&mut self.pie_faces, &self.core.contacts, &pie, gd);
                                    let rgb = molecule_avatar_rgb(&pie, |who| self.pie_faces.iter().find(|(w, d, _)| w == who && *d == gd).map(|(.., px)| px.as_slice()), proof_gradient_seed(&gid.0), gd);
                                    crate::ui::avatar_render::draw_avatar(&mut canvas, cx, cy, avatar_r, &rgb, gd, Some(content_clip));
                                }
                            }
                            #[cfg(not(target_os = "android"))]
                            if self.group_face_hovered && !left {
                                ctx.text.draw_text_center(&mut canvas, &tr(Msg::GroupAvatarDropHint), cx, rows[6].center_y(), &TextStyle::new(hspan2 * 0.8, fluor::theme::HINT_COLOUR).weight(500).font("Oxanium"), Some(content_clip), None);
                            }
                            if group_face.is_some() && !left {
                                draw_stub_pill(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, pill(rows[7], 0.5), &tr(Msg::RemoveGroupAvatarPill), btn + super::conv_panel::SLOT_AVATAR_REMOVE, ctx.pressed_hit);
                            }
                        }
                        // Row 1: the title box + Rename (a roster record anyone may post), where the conversation carries a shared title.
                        if roster_src.is_some() {
                            let r1 = rows[fo + 1];
                            if let Some(tb) = self.molecule_title_textbox.as_mut() {
                                let tb_left = r1.x + r1.w * 0.05;
                                let tb_w = (r1.w * 0.55).max(hspan2 * 6.0);
                                tb.set_rect(tb_left + tb_w * 0.5, r1.center_y(), tb_w, r1.h * 0.85);
                                tb.set_font_size(hspan2, ctx.text);
                                let id = tb.hit_id();
                                tb.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, Some(&mut chrome.hit_test_map), id);
                            }
                            let has_title = self.molecule_title_textbox.as_ref().is_some_and(|t| t.chars.iter().any(|c| !c.is_whitespace()));
                            draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, fluor::region::Region::new(r1.x + r1.w * 0.64, r1.y, r1.w * 0.3, r1.h * 0.9), &tr(Msg::RenamePill), if has_title && !left { btn + 2 } else { HIT_NONE }, ctx.pressed_hit, has_title, None, "Oxanium");
                        }
                        // Row 2: the history policy and the era.
                        let policy = roster_src.as_ref().map(|(_, roster, ..)| if roster.genesis.as_ref().map_or(false, |g| g.history_from_genesis) { tr(Msg::HistoryFromGenesis) } else { tr(Msg::HistoryFromJoin) });
                        let era_line = era.map(|e| tr(Msg::EraIndex { n: &crate::fmt_num64(e) }).into_owned());
                        let line2 = match (policy, era_line) {
                            (Some(p), Some(e)) => format!("{} \u{00b7} {}", p, e),
                            (Some(p), None) => p.into_owned(),
                            (None, Some(e)) => e,
                            (None, None) => String::new(),
                        };
                        settings_line(&mut canvas, ctx.text, rows[fo + 2], &line2, hspan2, *theme::LABEL_COLOUR, 400);
                        // Row 3: Mute (this device only).
                        if let Some((.., muted, _)) = roster_src.as_ref() {
                            draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, pill(rows[fo + 3], 0.5), &tr(Msg::MutePill { muted: *muted }), btn + 1, ctx.pressed_hit, true, muted.then_some(*theme::PILL_GREEN), "Oxanium");
                        }
                        // Rows 4–6: clearing, two-tap each, then the note that says whose copies they touch.
                        if !pair_is_sibling {
                            Self::draw_clear_pills(self.contact_clear_armed, btn + 4, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, [rows[fo + 4], rows[fo + 5], rows[fo + 6]], hspan2, ctx.pressed_hit);
                        }
                        // Rows 7–8: leaving — the only way out (Nick 2026-10-24: nobody removes anyone).
                        if pair_is_sibling {
                            settings_line(&mut canvas, ctx.text, rows[fo + 7], &tr(Msg::SiblingSignsItselfOut), hspan2, *theme::LABEL_COLOUR, 400);
                        } else if left {
                            settings_line(&mut canvas, ctx.text, rows[fo + 7], &tr(Msg::YouLeftNote), hspan2, *theme::LABEL_COLOUR, 400);
                        } else if roster_src.is_some() || remote == 0 {
                            draw_stub_pill(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, pill(rows[fo + 7], 0.5), &tr(Msg::LeaveMoleculePill { armed: self.molecule_leave_armed }), btn, ctx.pressed_hit);
                            settings_line(&mut canvas, ctx.text, rows[fo + 8], &tr(Msg::LeaveMoleculeNote), hspan2, *theme::LABEL_COLOUR, 400);
                        }
                    }
                    ConversationPage::Person(party) => {
                        // Avatar block spans the first 5 rows: presence-tier ring under the picture, centred in the column.
                        let block = fluor::region::Region::new(rows[0].x, rows[0].y, rows[0].w, rows[0].h * 5.0);
                        let (cx, cy) = (block.center_x(), block.center_y());
                        let contact = person_ci.map(|ci| &self.core.contacts[ci]);
                        let peer = self.core.molecule_peers.iter().find(|p| p.party == party);
                        let granted = roster_src.as_ref().and_then(|(_, r, ..)| r.members.get(&party)).map(|m| m.name.clone()).unwrap_or_default();
                        match contact.and_then(|c| c.avatar_scaled.as_ref()) {
                            // No picture where the page skips its face rows (ferros: the orb above is this person).
                            _ if skip > 0 => {}
                            Some(scaled) => crate::ui::avatar_render::draw_avatar(&mut canvas, cx, cy, avatar_r, scaled, diam, Some(content_clip)),
                            None => {
                                let gd = diam.max(1); // an avatar is at least one pixel across — see `disk_px`
                                let seed = contact.map_or_else(|| proof_gradient_seed(&party), |c| proof_gradient_seed(&c.handle_proof));
                                crate::ui::avatar_render::draw_avatar(&mut canvas, cx, cy, avatar_r, &gradient_avatar_rgb(seed, gd), gd, Some(content_clip));
                            }
                        }
                        if let Some(c) = contact.filter(|_| skip == 0) {
                            // +1 keeps the presence ring visible at small avatar sizes (see the contacts-row `ring_thickness`).
                            paint::draw_circle(&mut canvas, cx, cy, avatar_r + super::ring_thickness(avatar_r), row_ring_tier_in(&self.core.contacts, c, true), Some(content_clip));
                        }
                        let name = member_name(&party, person_ci, &granted);
                        settings_line(&mut canvas, ctx.text, rows[5], &name, tspan, *theme::CONTACT_NAME_COLOUR, 600);
                        // Message (docs/conversations.md D8): the person's own action — open the conversation of exactly the two of you, founding it when there is none.
                        if contact.is_some() {
                            draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, pill(rows[6], 0.5), &tr(Msg::MessagePill), btn + 6, ctx.pressed_hit, true, Some(*theme::PILL_GREEN), "Oxanium");
                        }
                        if let Some(c) = contact {
                            let shared_name = if c.published_name.is_empty() { tr(Msg::NameNotShared) } else { tr(Msg::NameShared(&c.published_name)) };
                            let shared_avatar = if c.avatar_pin == [0u8; 64] { tr(Msg::AvatarNotShared) } else { tr(Msg::AvatarShared) };
                            settings_line(&mut canvas, ctx.text, rows[7], &tr(Msg::WhatTheyShare), hspan2, *theme::CONTACT_NAME_COLOUR, 600);
                            settings_line(&mut canvas, ctx.text, rows[8], &shared_name, hspan2, *theme::LABEL_COLOUR, 400);
                            settings_line(&mut canvas, ctx.text, rows[9], &shared_avatar, hspan2, *theme::LABEL_COLOUR, 400);
                        }
                        // The fields of their card they share with us, a line each; every row below moves down by `ck`.
                        let ck = their_card.len();
                        for (i, line) in their_card.iter().enumerate() {
                            settings_line(&mut canvas, ctx.text, rows[10 + i], line, hspan2, *theme::LABEL_COLOUR, 400);
                        }
                        let identity_line = match contact {
                            Some(c) if c.identity_superseded => tr(Msg::ReclaimedStranger),
                            Some(c) if c.identity_ended => tr(Msg::IdentityEndedByOwner),
                            Some(c) if c.pinned_genesis != [0u8; 32] => tr(Msg::ContactFleetPinned(c.fleet_members.len().max(1))), // WHY/PROOF: a pinned genesis whose roster has not folded yet still names the one device it was pinned from
                            Some(_) => tr(Msg::IdentityNotFolded),
                            None if party == our_hh => tr(Msg::ContactFleetPinned(1 + self.core.contacts.iter().filter(|c| c.is_sibling).count())),
                            None => match peer {
                                Some(p) if !p.devices.is_empty() => tr(Msg::ContactFleetPinned(p.devices.len())),
                                _ => tr(Msg::IdentityNotFolded),
                            },
                        };
                        settings_line(&mut canvas, ctx.text, rows[10 + ck], &tr(Msg::YouIdentity), hspan2, *theme::CONTACT_NAME_COLOUR, 600);
                        // Their devices, and how many answer right now (each device's own verdict, DeviceEndpoint.online).
                        let identity_line = match contact {
                            Some(c) => format!("{} \u{00b7} {}", identity_line, tr(Msg::DevicesOnline(c.device_endpoints.iter().filter(|e| e.online).count()))),
                            None => identity_line.into_owned(),
                        };
                        settings_line(&mut canvas, ctx.text, rows[11 + ck], &identity_line, hspan2, *theme::LABEL_COLOUR, 400);
                        // The deterministic two-word voca pseudonym, always shown even when a published name renders elsewhere: it derives from the party id, so it's the one name that can't be changed or spoofed — the human-checkable identity anchor (compare it out-of-band and you've verified the person).
                        settings_line(&mut canvas, ctx.text, rows[12 + ck], &tr(Msg::PublishedNameExplainer(&crate::network::fgtw::fleet::keyed_pseudonym(&party))), hspan2, *theme::LABEL_COLOUR, 400);
                        // The friendship's own action: Boot (two-tap) — ostracism, not erasure.
                        if contact.is_some() {
                            draw_stub_pill(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, pill(rows[13 + ck], 0.5), &tr(Msg::BootPill { armed: self.contact_boot_armed }), btn + 3, ctx.pressed_hit);
                            settings_line(&mut canvas, ctx.text, rows[14 + ck], &tr(Msg::BootRemovesEverywhere), hspan2, *theme::LABEL_COLOUR, 400);
                            settings_line(&mut canvas, ctx.text, rows[15 + ck], &tr(Msg::BootOstracism), hspan2, *theme::LABEL_COLOUR, 400);
                        }
                        // YOUR CONVERSATION WITH THEM (Nick 2026-11-01, one person page): its clearing lives here, two-tap each, the same pills a group's Manage page draws — only on the page of the person this conversation is with, never on a group member's (those pills act on the open conversation).
                        if own_pair_page {
                            Self::draw_clear_pills(self.contact_clear_armed, btn + 4, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, [rows[16 + ck], rows[17 + ck], rows[18 + ck]], hspan2, ctx.pressed_hit);
                        }
                        // OUR CARD, a switch per field (owner 2026-12-22: per-contact toggles on the contact panel): filled while the field is handed to this person, a tap hands it or takes it back.
                        if !our_card.is_empty() {
                            settings_line(&mut canvas, ctx.text, rows[19 + ck], &tr(Msg::WhatYouShare), hspan2, *theme::CONTACT_NAME_COLOUR, 600);
                        }
                        for (j, (_, line, on)) in our_card.iter().enumerate() {
                            let r = rows[20 + ck + j];
                            draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, fluor::region::Region::new(r.x + r.w * 0.05, r.y, r.w * 0.9, r.h * 0.9), line, btn + super::conv_panel::SLOT_SHARE + j as HitId, ctx.pressed_hit, true, on.then_some(*theme::PILL_GREEN), "Oxanium");
                        }
                        self.share_rows = match card_hp {
                            Some(hp) => our_card.iter().map(|(label, _, on)| (hp, label.clone(), *on)).collect(),
                            None => Vec::new(),
                        };
                    }
                }
                self.bond_rows = bonds;
            }
        }

        if matches!(self.state, AppState::Conversation) {
            let mut canvas = Canvas::new(target, buf_w, buf_h, ctx.damage);
            // ── DISTINCT VIEWER SCREEN (2026-09-11) ── while the image viewer or text reader is open it IS the conversation screen: the header, message walk, and composer are skipped entirely. They used to render every frame under an opaque pane that discarded them pixel by pixel (full shaping + paint cost for a black rectangle — Nick: "thrashing the CPU, RAM and bus for literally no reason"), and the pane itself was painted FIRST, so under topmost-first under-blend the pane swallowed its own image and pills too (the documented 2026-08-31 backdrop-order class).
            let viewer_open = self.viewer.is_some() || self.reader.is_some() || self.wave_replay.is_some();
            // THE REPLAYED WAVE SCREEN (replay.rs): over the conversation like the viewer, the body skipped.
            if self.viewer.is_none() && self.reader.is_none() {
                if let Some(rp) = self.wave_replay.as_mut() {
                    let unit = ReadyLayout::compute(buf_w, buf_h, ctx.viewport.ru).unit_height;
                    let area_top = if cfg!(target_os = "android") { crate::ui::safe_top_px() as f32 } else { fluor::host::chrome::strip_height(ctx.viewport) };
                    let pb = self.wave_playback.as_ref().filter(|_| self.wave_playback_hash == Some(rp.hash));
                    super::replay::draw_replay(rp, pb, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, unit, area_top, self.replay_base, ctx.pressed_hit, ctx.damage_clip, &mut self.surface_shown);
                }
            }
            if self.viewer.is_some() || self.reader.is_some() {
                if let Some(open_id) = self.core.active_conversation {
                    let ru = ctx.viewport.ru;
                    let unit = ReadyLayout::compute(buf_w, buf_h, ru).unit_height;
                    let msg_size = unit * 0.62;
                    let line_h = msg_size * 1.6;
                    let pad_x = unit.max(crate::ui::safe_side_px() as f32); // the padding, or a landscape side cutout where wider — never added (it may touch the camera, not go under it)
                    // The viewer owns everything below the chrome strip (desktop) / the status bar (Android, edge to edge); the Back and Save pills sit at its top-left, over the picture.
                    let area_top = if cfg!(target_os = "android") { crate::ui::safe_top_px() as f32 } else { fluor::host::chrome::strip_height(ctx.viewport) };
                    let pill_h = line_h * 1.4;
                    let pw = ((buf_w as f32 - pad_x * 2.0) * 0.28).max(msg_size * 3.0);
                    // Below the orb as well as the strip: on the desktop the orb (and the title beside it) hangs below the strip into this area, and the pills sat under it (Nick 2026-10-28: "the preview screen tho, that needs some work too").
                    // The lower of the two edges, not a clamp: whichever chrome reaches further down is what the pills must clear.
                    let chrome_bottom = orb_bbox.map_or(area_top, |b| area_top.max(b.y1 as f32));
                    let py = chrome_bottom + unit * 0.4;
                    let prects = [
                        fluor::region::Region::new(pad_x, py, pw, pill_h * 0.9),
                        fluor::region::Region::new(pad_x + pw + line_h * 0.5, py, pw, pill_h * 0.9),
                        fluor::region::Region::new(pad_x + (pw + line_h * 0.5) * 2., py, pw, pill_h * 0.9),
                    ];
                    // The hits go in with the pixels, front to back: the pills claim theirs as they paint, the view's widgets theirs, and the viewer's own surface (`viewer_base + 3`) claims whatever else of it shows, last, below.
                    // Where the viewer shows is read against the α before it draws, from its top edge down over the frame's damage (the chrome, and the orb hanging below the strip, are already in and keep theirs).
                    let d = ctx.damage_clip;
                    self.surface_shown.before(canvas.pixels, buf_w, buf_h, fluor::canvas::PixelRect::new(d.x0, d.y0.max(area_top as usize), d.x1, d.y1));
                    // Topmost first: pills paint before the picture, the picture before the backdrop — everything wins exactly its own pixels.
                    if let Some(v) = self.viewer.as_mut() {
                        let held = crate::storage::blob_present_or_pending(&v.hash);
                        // Back and Save are controls too: hidden with the rest while the picture shows alone (a tap on it, or Escape, brings them back).
                        let plain = v.view.as_ref().is_some_and(|view| view.plain());
                        if !plain {
                            draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, prects[0], &tr(Msg::ViewerBack), self.viewer_base, ctx.pressed_hit, true, None, "Oxanium");
                            draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, prects[1], &tr(Msg::SavePill), self.viewer_base + 2, ctx.pressed_hit, held, None, "Oxanium");
                        }
                        match v.view.as_mut() {
                            Some(view) => {
                                // OPSIN'S VIEWER, WHOLE (Nick 2026-09-17): image area + tool panel + HUD, its pills stamped into the shared hit map under the ids photon reserved for them.
                                view.set_area(opsin::view::Area { x: 0.0, y: area_top, w: buf_w as f32, h: buf_h as f32 - area_top });
                                // opsin's view draws 8-bit: at a wider depth it goes in widened, under what is already here (depth.rs).
                                Px::paint_8bit(&mut canvas, &mut self.front8, |c8| view.render(c8, ctx.viewport, ctx.text, ctx.damage_clip, (ctx.cursor_x, ctx.cursor_y), &mut chrome.hit_test_map));
                                // Photon's pills claimed their rects as they painted, ahead of the view, so a panel widget laid over the top-left takes none of Back (field 2026-10-01, "back button doesn't do anything on the full-screen viewer"; until 2026-11-17 they re-won them here as the last writer).
                            }
                            None => {
                                // The decode is on its way (or the original is still being fetched): the preview blob / micro thumb fitted in the area, the name and the state underneath.
                                let state: Option<std::borrow::Cow<'_, str>> = if v.failed { None } else if held { Some(tr(Msg::ViewerDecoding)) } else { Some(tr(Msg::FetchingFromDevices)) };
                                let caption = match (v.name.is_empty(), state) {
                                    (true, Some(s)) => s.into_owned(),
                                    (false, Some(s)) => format!("{} \u{00B7} {}", v.name, s),
                                    (_, None) => v.name.clone(),
                                };
                                // The caption FITS the width — a long file name shrinks rather than running off the window (fluor's pill fit rule: never grown, floored by nothing).
                                let cap_size = msg_size * 0.85;
                                let avail = buf_w as f32 - pad_x * 2.0;
                                let cap_w = ctx.text.measure_text(&caption, &TextStyle::new(cap_size, 0).weight(500).font("Oxanium"));
                                let cap_size = if cap_w > avail { cap_size * avail / cap_w } else { cap_size };
                                let small = TextStyle::new(cap_size, *theme::LABEL_COLOUR).weight(500).font("Oxanium");
                                ctx.text.draw_text_left(&mut canvas, &caption, pad_x, buf_h as f32 - line_h * 0.4, &small, None, None);
                                // THE BAR (Nick 2026-10-05, "right now it just looks like a big UI hang"): the fetch's chunk count while the original is still arriving, the decode's reported stage once it is here. Fill first, then the track — fluor is under-blend, first paint wins. Drawn only while something is actually moving; a failed decode leaves the caption alone.
                                let frac: Option<f32> = if v.failed {
                                    None
                                } else if held {
                                    v.decoding.then(|| f32::from_bits(v.decode_frac.load(std::sync::atomic::Ordering::Relaxed)))
                                } else {
                                    self.core.attach_chunk_progress.get(&v.hash).map(|(have, total)| frac_of(*have as u64, *total as u64))
                                };
                                if let Some(frac) = frac {
                                    let bar_x = pad_x as isize;
                                    let bar_w = (buf_w as f32 - pad_x * 2.0) as isize;
                                    let bar_y = (buf_h as f32 - line_h * 1.35) as isize;
                                    let bar_h = (hairline_px(ru) * 3.0).max(2.0) as isize;
                                    // Neither source reads past done: opsin reports 0.05, 0.6, 1.0, and the chunk count is held at its total where it is counted (the manifest seed is below total, a full one installs instead).
                                    let fill_w = (bar_w as f32 * frac) as isize;
                                    paint::fill_rect(&mut canvas, bar_x, bar_y, fill_w,bar_h, *theme::PROGRESS_FILL, None, None);
                                    paint::fill_rect(&mut canvas, bar_x, bar_y, bar_w, bar_h, *theme::PROGRESS_TRACK, None, None);
                                }
                                let msgs: &[crate::types::ChatMessage] = self.core.conversations.iter().find(|v| v.id() == open_id).map(|c| c.messages.as_slice()).unwrap_or(&[]);
                                if let Some((w, h, px)) = super::viewer::viewer_pixels_of(v, &self.img_cache, msgs) {
                                    // The preview sits BETWEEN the pills and the caption — it no longer slides under either (the pill band above, the progress bar and caption below).
                                    let img_top = py + pill_h * 0.9 + unit * 0.4;
                                    let img_bottom = buf_h as f32 - line_h * 1.35 - unit * 0.4;
                                    let ah = img_bottom - img_top;
                                    // WHY/PROOF: w and h are an image's claimed dimensions (a peer's metadata or a decoder's header) — a 0 would divide into infinity and size the view to nothing.
                                    let fit = ((buf_w as f32 - pad_x * 2.0) / w.max(1) as f32).min(ah / h.max(1) as f32);
                                    let (dw, dh) = (w as f32 * fit, h as f32 * fit);
                                    // A window shorter than the two bands leaves no room for the preview at all (ah ≤ 0 would size it negative).
                                    if ah > 0. {
                                        paint::draw_image(&mut canvas, &px, w, h, buf_w as f32 * 0.5, img_top + ah * 0.5, dw, dh, None);
                                    }
                                }
                            }
                        }
                    } else if let Some(r) = self.reader.as_mut() {
                        let mono = TextStyle::new(msg_size * 0.9, *theme::CONTACT_NAME_COLOUR).weight(500).font("Oxanium");
                        let step = msg_size * 1.2;
                        let text_top = py + pill_h * 1.1;
                        let text_bottom = buf_h as f32 - line_h;
                        let clip = fluor::paint::Clip::new(0, text_top as usize, buf_w, text_bottom as usize);
                        let wrap_w = buf_w as f32 - pad_x * 2.;
                        // The plain reader settles on its source lines; a tuhinga settles on its own below, and has none of these.
                        if r.tuhinga.is_none() {
                        // Settle the scroll onto its top line: the wheel only moves `scroll`, and here it carries over whole lines (each as tall as its wrapped rows) until it lies inside the top one.
                        while r.scroll < 0. && r.top > 0 {
                            r.top -= 1;
                            r.scroll += viewer::reader_rows(ctx.text, &r.lines[r.top], &mono, wrap_w, r.wrap).len() as f32 * step;
                        }
                        while r.top + 1 < r.lines.len() {
                            let h = viewer::reader_rows(ctx.text, &r.lines[r.top], &mono, wrap_w, r.wrap).len() as f32 * step;
                            if r.scroll < h {
                                break;
                            }
                            r.scroll -= h;
                            r.top += 1;
                        }
                        // The algorithm: scrolling past the top stops at the top (only the first line can still be above itself here), and past the end stops with the last line at the pane's top.
                        if r.scroll < 0. {
                            r.scroll = 0.;
                        }
                        if r.top + 1 >= r.lines.len() {
                            r.scroll = 0.;
                        }
                        }
                        // A TUHINGA (tuhinga.rs): its display lines in place of the source lines, each as tall as its own fold, the same settle and the same stops.
                        if let viewer::Reader { tuhinga: Some(doc), top, scroll, .. } = &mut *r {
                            let tall = |text: &mut fluor::text::TextRenderer, at: usize| super::tuhinga::height(text, &doc.lines[at], msg_size, wrap_w);
                            while *scroll < 0. && *top > 0 {
                                *top -= 1;
                                *scroll += tall(ctx.text, *top);
                            }
                            while *top + 1 < doc.lines.len() {
                                let h = tall(ctx.text, *top);
                                if *scroll < h {
                                    break;
                                }
                                *scroll -= h;
                                *top += 1;
                            }
                            if *scroll < 0. || *top + 1 >= doc.lines.len() {
                                *scroll = 0.;
                            }
                            let mut ly = text_top - *scroll;
                            for line in doc.lines.iter().skip(*top) {
                                if ly > text_bottom {
                                    break;
                                }
                                ly += super::tuhinga::draw_line(&mut canvas, ctx.text, line, msg_size, pad_x, wrap_w, ly, clip);
                            }
                        }
                        let hscroll = if r.wrap { 0. } else { r.hscroll };
                        let mut ly = text_top + step - r.scroll;
                        'page: for line in r.lines.iter().skip(r.top) {
                            for row in viewer::reader_rows(ctx.text, line, &mono, wrap_w, r.wrap) {
                                if ly > text_bottom + step {
                                    break 'page;
                                }
                                ctx.text.draw_text_left(&mut canvas, &row, pad_x - hscroll, ly, &mono, Some(clip), None);
                                ly += step;
                            }
                        }
                        let small = TextStyle::new(msg_size * 0.85, *theme::LABEL_COLOUR).weight(500).font("Oxanium");
                        ctx.text.draw_text_left(&mut canvas, &r.name, pad_x, buf_h as f32 - line_h * 0.4, &small, None, None);
                        draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, prects[0], &tr(Msg::ViewerBack), self.viewer_base, ctx.pressed_hit, true, None, "Oxanium");
                        if r.tuhinga.as_ref().is_some_and(|p| p.ask.is_some()) {
                            // A Markdown file just attached: the tuhinga it reads into is shown, and the sender picks which goes (Back sends neither).
                            draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, prects[1], &tr(Msg::TuhingaSend), self.viewer_base + 2, ctx.pressed_hit, true, None, "Oxanium");
                            draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, prects[2], &tr(Msg::TuhingaSendFile), self.viewer_base + 4, ctx.pressed_hit, true, None, "Oxanium");
                        } else {
                            draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, prects[1], &tr(Msg::SavePill), self.viewer_base + 2, ctx.pressed_hit, true, None, "Oxanium");
                        }
                    }
                    // The READER's page: its backdrop LAST (under-blend: everything above already owns its pixels), the whole buffer below the chrome strip.
                    // The image viewer paints none — Photon's speckle shows behind the picture and its controls (Nick 2026-10-28, "the massive black rectangle that gets painted in front of the background").
                    if self.reader.is_some() {
                        let bd_top = if cfg!(target_os = "android") { 0.0 } else { fluor::host::chrome::strip_height(ctx.viewport) };
                        paint::fill_rect(&mut canvas, 0, bd_top as isize, buf_w as isize, (buf_h as f32 - bd_top) as isize, *theme::VIEWER_BG_COLOUR, None, None);
                    }
                    // THE VIEWER'S OWN SURFACE, last: whatever of the viewer shows that no pill or view widget claimed (the picture, its caption and bar, a dimmed Save, the reader's page) takes the viewer's own id, a tap that does nothing, so nothing behind it answers.
                    // Where the image viewer shows nothing the speckle behind it does, unclaimed: the window's own surface (until 2026-11-17 the whole area below the strip was swallowed, the speckle with it).
                    self.surface_shown.settle(canvas.pixels);
                    self.surface_shown.claim(&mut chrome.hit_test_map, self.viewer_base + 3);
                }
            }
            // The one conversation arm paints ANY conversation from its header; `hdr.ci` is the one person it is with, when it is with one we hold a contact for.
            let active_hdr: Option<&super::ConvHeader> = if viewer_open { None } else { conv_hdr.as_ref() };
            if let Some(hdr) = active_hdr {
                {
                    let ru = ctx.viewport.ru;
                    // Build/refresh the contact's scaled-avatar cache at the CONVERSATION-HEADER diameter BEFORE the immutable borrow below. The header renders the avatar bigger than the contact-list rows, but it has no rebuild of its own — it used to draw whatever `avatar_scaled` happened to hold (built at the small row diameter) while telling draw_avatar the buffer was header-sized → it sampled past the smaller buffer → "index out of bounds: len 2028 (26²·3) but index 2307" panic on conversation-open. Rebuilding here at the header diameter keeps the cache and the claimed scaled_diameter in lockstep.
                    {
                        let (_, _, header_r) =
                            ReadyLayout::compute(buf_w, buf_h, ru).avatar_center_radius();
                        let header_diam = (header_r * 2.0) as usize;
                        if let Some(ci) = hdr.ci.filter(|&ci| ci < self.core.contacts.len()
                            && self.core.contacts[ci].avatar_pixels.is_some()
                            && (self.core.contacts[ci].avatar_scaled.is_none()
                                || self.core.contacts[ci].avatar_scaled_diameter != header_diam))
                        {
                            let base = self.core.contacts[ci].avatar_pixels.as_ref().unwrap();
                            let scaled = crate::ui::avatar_render::update_avatar_scaled(
                                base,
                                crate::ui::avatar::AVATAR_SIZE,
                                header_diam,
                            );
                            self.core.contacts[ci].avatar_scaled = Some(scaled);
                            self.core.contacts[ci].avatar_scaled_diameter = header_diam;
                        }
                    }
                    // The person this conversation is with, when it is with one (their picture); everything else reads the header.
                    let peer: Option<&crate::types::Contact> = hdr.ci.map(|ci| &self.core.contacts[ci]);
                    // Scale off the SAME span-based harmonic unit the contacts screen uses, so the conversation screen scales identically (aspect-ratio-robust, zoom-aware, no hardcoded pixels) instead of the old crude height-only `buf_h·0.04` with a magic 12px floor.
                    let conv_layout = ReadyLayout::compute(buf_w, buf_h, ru);
                    let unit = conv_layout.unit_height;

                    // Back arrow (top-left) — below the chrome title bar area. Slides off vertically by conv_topbar_off (scroll-tied, browser-toolbar style); the hit rect follows and claims nothing once mostly gone so a ghost tap can't fire it.
                    // Half the old size (Nick 2026-09-15: "2x too big").
                    let back_size = unit * 0.575;
                    // The blind's bottom row (conv_blind): wholly above the screen once raised, never a sliver left peeking.
                    let back_y = conv_blind_now.row_cy;
                    let back_x = unit.max(crate::ui::safe_left_px() as f32); // the padding, or a landscape left cutout where wider — never added
                    let back_text = tr(Msg::BackToContacts);
                    // ferros draws no back button: the helm's Back sends Escape, up one page (WINDOWS.md "The helm").
                    let safe_orb = crate::ui::safe_circle().map(|c| crate::ui::safe_layout::OrbLayout::compute(&c, buf_w as f32, ctx.viewport.effective_span() / 32.));
                    let topbar_visible = safe_orb.is_none() && back_y + back_size > 0.0;
                    // Same hover/press vocabulary as the contact rows: hover = weight 500 → 700, press = the wordmark's glow behind the label (composited AFTER the text — under() layers beneath).
                    let back_pressed = topbar_visible
                        && ctx.pressed_hit != HIT_NONE
                        && ctx.pressed_hit == self.back_btn_hit_id;
                    let back_hovered = back_pressed
                        || (topbar_visible
                            && ctx.pressed_hit == HIT_NONE
                            && self.hover_hit == self.back_btn_hit_id);
                    let back_weight = if back_hovered { 700 } else { 500 };
                    // WHY/PROOF (a rect, not the paint): the back button's tap band, padded round its label (and its press glow), claimed before either paints; none once the bar is mostly gone, so a ghost tap cannot fire it.
                    if topbar_visible {
                        let back_w = ctx.text.measure_text(&back_text, &TextStyle::new(back_size, 0).weight(back_weight).font("Oxanium"));
                        claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, 0, (back_y - back_size) as isize, (back_x + back_w + unit) as isize, (back_y + back_size) as isize, self.back_btn_hit_id);
                    }
                    if topbar_visible {
                        ctx.text.draw_text_left(
                            &mut canvas,
                            &back_text,
                            back_x,
                            back_y,
                            &TextStyle::new(back_size, *theme::CONTACT_NAME_COLOUR)
                                .weight(back_weight)
                                .font("Oxanium"),
                            None,
                            None,
                        );
                    }
                    if back_pressed {
                        // The band reaches past the label as far as the halo's light carries at this frame's depth, as the row's does above; the f32 cast floors a top above the buffer at row 0.
                        let halo = crate::ui::photon_logo::halo_rows::<crate::ui::Px>(0xB0) as f32;
                        let band_top = (back_y - back_size - halo) as usize;
                        // WHY/PROOF: as for the row band above — the back pill can sit below the buffer, and its band is then empty, not a wrapped giant.
                        let band_h =
                            (((back_y + back_size + halo) as usize).min(buf_h)).saturating_sub(band_top);
                        if band_h >= 2 {
                            let mut scratch = vec![0u8; buf_w * band_h];
                            ctx.text.draw_text_left_legacy(
                                &mut scratch,
                                buf_w as u32,
                                band_h as u32,
                                &back_text,
                                back_x,
                                back_y - band_top as f32,
                                back_size,
                                back_weight,
                                vec![0xB0],
                                0,
                                "Oxanium",
                            );
                            crate::ui::photon_logo::halo_under(canvas.pixels, buf_w, band_top as isize, (0, buf_h), &scratch);
                        }
                    }
                    // ONE LAYOUT, ONE LAYER (user spec, 2026-07-26): the conversation is a single scrolling stream whose ENTRY #0 is the avatar + name (+ ceremony status while pending) — visible ONLY at the conversation GENESIS, at the literal top of the content area, scrolling like any message. The fixed centred header is DEAD for every state (its pre-woven survival was the root of the "different layer" saga). The fixed strip holds ONLY the tiny always-on name, the orb, and the sliding "‹ Contacts".
                    let (_, _, avatar_r) = conv_layout.avatar_center_radius();
                    let avatar_diam = (avatar_r * 2.0) as usize;
                    let avatar_cx = buf_w as f32 * 0.5;
                    // A group's own picture (group_avatar.rs), scaled here before the closure below borrows; the gradient stays when none is set or read yet.
                    let group_face = if hdr.roster { self.core.molecule_rosters.iter().find(|(g, _)| g.0 == *hdr.conv_id.as_bytes()).and_then(|(_, r)| r.avatar_image()) } else { None };
                    if let Some(h) = group_face.as_ref() {
                        super::group_avatar::scale(&mut self.group_faces, h, avatar_diam);
                    }
                    let group_face_px = group_face.and_then(|h| super::group_avatar::face_at(&self.group_faces, &h, avatar_diam));
                    // Relationship colour inputs, hoisted above the avatar closure so both it and the header share them. Our pid feeds the relationship digest — a keyed colour, not a self-check; "is this me" is the participant count.
                    let our_handle_hash = own_pid
                        .unwrap_or([0u8; 32]);
                    // The device-derived sibling pid, captured here (immutable self reads only) so the conv key below needs no &self call while `contact` holds a borrow.
                    let is_self_contact = hdr.remote == 0;
                    // BRIDGE locus strip inputs (2026-08-23, the blind-cwd fix): the host-reported host:cwd for THIS sibling device, plus whether a command is in flight — which puts the Stop pill in the band.
                    let bridge_strip_txt: Option<String> = if hdr.sibling {
                        self.core.bridge_locus
                            .as_ref()
                            .filter(|(d, _, _)| Some(*d) == hdr.device_key)
                            .map(|(_, h, c)| format!("{h}:{c}"))
                    } else {
                        None
                    };
                    // THE conversation key MUST match how the SEND path keyed it (`our_party_id`): for a SIBLING that is the device-derived sibling pid, NOT our_handle_hash (the identity pid). Using our_handle_hash here made the render look up an EMPTY phantom conversation for every sibling — the send inserted the bubble into the sibling-pid-keyed conversation, the screen painted the identity-keyed one, and a bridge command vanished on send ("BOOP", field 2026-08-21). Friends and self are unaffected: their party id already EQUALS our_handle_hash. Mirrors `our_party_id` exactly, so insert and render read the same object.
                    // The conversation this screen paints — messages, scroll, unread all read from here, never from the contact. Field-precise lookup: the scope below writes disjoint `self` fields while this borrow is live.
                    let conv: Option<&crate::types::Conversation> = self.core.conversations.iter().find(|v| v.id() == hdr.conv_id);
                    // In-flight = the newest outgoing BridgeCmd with no FINAL output yet (bridge_exit stamped by the replace-in-place). Field-precise mirror of bridge_inflight_target — a &self method call here would collide with the live chrome borrow.
                    let bridge_inflight = hdr.sibling
                        && conv.map_or(false, |v| {
                            v.messages
                                .iter()
                                .rev()
                                .find(|m| {
                                    m.is_outgoing
                                        && matches!(
                                            m.reference,
                                            Some((crate::types::RefKind::BridgeCmd, _))
                                        )
                                })
                                .map_or(false, |cmd| {
                                    !v.messages.iter().any(|m| {
                                        m.reference
                                            == Some((
                                                crate::types::RefKind::BridgeOut,
                                                cmd.timestamp,
                                            ))
                                            && m.bridge_exit.is_some()
                                    })
                                })
                        });
                    // Ring computed BEFORE the closure: row_ring_tier borrows &self, and the closure outlives writes to disjoint self fields below.
                    let conv_ring = hdr.ring;
                    // Stamp the avatar disc + tier ring at a given centre-y — stream entry #0's avatar. Clip rides in as a parameter and the caller passes the LIST clip: the avatar obeys exactly the same boundary as every message (a hardcoded None once let it paint thru the top edge onto its own visual layer).
                    let draw_conv_avatar =
                        |canvas: &mut Canvas, cy: f32, clip: Option<fluor::paint::Clip>| {
                            if let Some(scaled) = peer.and_then(|c| c.avatar_scaled.as_ref()) {
                                crate::ui::avatar_render::draw_avatar(
                                    canvas,
                                    avatar_cx,
                                    cy,
                                    avatar_r,
                                    scaled,
                                    avatar_diam,
                                    clip,
                                );
                            } else if let Some(px) = group_face_px {
                                crate::ui::avatar_render::draw_avatar(canvas, avatar_cx, cy, avatar_r, px, avatar_diam, clip);
                            } else {
                                let gd = disk_px(avatar_r * 2.0);
                                let seed = proof_gradient_seed(&hdr.seed);
                                crate::ui::avatar_render::draw_avatar(
                                    canvas,
                                    avatar_cx,
                                    cy,
                                    avatar_r,
                                    &gradient_avatar_rgb(seed, gd),
                                    gd,
                                    clip,
                                );
                            }
                            let ring = conv_ring;
                            // +1 keeps the presence ring visible at small avatar sizes (see the contacts-row `ring_thickness`).
                            let ring_thick = super::ring_thickness(avatar_r);
                            paint::draw_circle(
                                canvas,
                                avatar_cx,
                                cy,
                                avatar_r + ring_thick,
                                ring,
                                clip,
                            );
                        };

                    // Relationship colour for this contact: everything handle-specific on this screen (name, their message text) renders in it. A zero-remote conversation has no other party, so no relationship colour — everything is the neutral anchor.
                    let their_colour = match hdr.colour_party {
                        None => self_colour(),
                        Some(p) => party_colour(&relationship_digest(&p, &our_handle_hash)),
                    };
                    // A row's colour is its AUTHOR's, keyed on the pair (that person, us) exactly as a two-member conversation colours them (D3, docs/conversations.md: one colour per person on our devices, in every conversation; their colour on someone else's screen differs).
                    let author_colour = |m: &crate::types::ChatMessage| -> u32 {
                        match (active_gid.as_ref(), m.author.as_ref()) {
                            (Some(_), Some(a)) if *a == our_handle_hash => self_colour(),
                            (Some(_), Some(a)) => party_colour(&relationship_digest(a, &our_handle_hash)),
                            _ => their_colour,
                        }
                    };
                    // The author line above an incoming group row: the member's name grant, or "Pending…".
                    let author_line = |m: &crate::types::ChatMessage| -> Option<String> {
                        if active_gid.is_none() || m.is_outgoing {
                            return None;
                        }
                        let a = m.author.as_ref()?;
                        Some(molecule_names.iter().find(|(p, _)| p == a).map(|(_, n)| n.clone()).unwrap_or_else(|| tr(Msg::PendingMember).into_owned()))
                    };

                    // Petname style for stream entry #0 (pending names shear italic like everywhere else).
                    let name_size = unit * 1.2;
                    let header_style = if hdr.has_real_name {
                        TextStyle::new(name_size, their_colour)
                            .weight(600)
                            .font("Oxanium")
                    } else {
                        TextStyle::new(name_size, their_colour)
                            .weight(600)
                            .font("Oxanium")
                            .shear(0.2126)
                    };

                    // THE STATUS LINE — the same rule at every size (docs/conversations.md Phase 1): computed here, DRAWN inside stream entry #0 (under the name, at genesis). End-of-identity states outrank the key line; a secured conversation shows no line at all (the working conversation is its own proof).
                    // A pair shows its CLUTCH step until the chain is woven; a roster-backed conversation shows binding / catching up / you left until it stands. A conversation with nobody else in it has nothing pending and gets NO line (Nick 2026-10-01: self is a contact like anyone).
                    let show_status = hdr.superseded
                        || hdr.ended
                        || (!is_self_contact && !hdr.woven);
                    let status_in_stream: Option<(String, u32)> = if show_status {
                        Some(if hdr.superseded {
                            (tr(Msg::NameReclaimed).into_owned(), *theme::ERROR_TEXT_COLOUR)
                        } else if hdr.ended {
                            (tr(Msg::IdentityEndedFrozen).into_owned(), *theme::LABEL_COLOUR)
                        } else if let (Some(phase), true) = (active_phase, hdr.roster) {
                            match phase {
                                crate::storage::molecule::MoleculePhase::Left => (tr(Msg::LeftStatus).into_owned(), *theme::LABEL_COLOUR),
                                crate::storage::molecule::MoleculePhase::CatchingUp => (tr(Msg::CatchingUpStatus).into_owned(), *theme::HOURGLASS_COLOUR),
                                _ => (tr(Msg::JoiningStatus).into_owned(), *theme::HOURGLASS_COLOUR),
                            }
                        } else {
                            (
                                tr(Msg::ClutchStatus(&hdr.clutch_line)).into_owned(),
                                if hdr.clutch_complete { *theme::SEARCH_FOUND_COLOUR } else { *theme::HOURGLASS_COLOUR },
                            )
                        })
                    } else {
                        None
                    };

                    // Status wrap: computed HERE (once) so the height budget below and the entry-#0 draw agree on the line count — a long ceremony step folds instead of running off the sides.
                    let status_wrapped: Option<(Vec<String>, u32)> =
                        status_in_stream.as_ref().map(|(label, colour)| {
                            let sstyle = TextStyle::new(unit * 0.6, *colour).weight(500).font("Oxanium");
                            (wrap_to_width(ctx.text, label, &sstyle, buf_w as f32 * 0.92), *colour)
                        });

                    // The stream renders for EVERY conversation state — an empty one is just entry #0 (avatar/name/status) alone. Only the COMPOSE box stays gated below (sending needs a chain somewhere).
                    {
                        // ── Message list ─────────────────────────────────────────── Text-only, right-aligned (outgoing) / left-aligned (incoming), one thin white divider after every message. Newest at the bottom, just above the compose bar; older scroll up off-screen.
                        // Our text is the neutral-grey anchor (same Y = 0.5, zero chroma); theirs is the relationship colour computed above.
                        let our_colour = self_colour();

                        let msg_size = unit * 0.62;
                        let line_h = msg_size * 1.6; // text + breathing room per message
                        let pad_x = unit.max(crate::ui::safe_side_px() as f32); // left/right inset: the padding, or a landscape side cutout where wider — never added
                                          // Woven chat reclaims the whole header strip for the message list (the avatar/name ride the scroll-top instead, drawn below); pre-woven keeps the status header space.
                                          // The floor clears the CHROME title strip on desktop plus the tiny always-on name; Android draws no strip (full-edge) so a slim margin stands.
                        // The list's hard top (Nick 2026-09-30): the status bar's bottom on a phone, the window's top edge on desktop — never a layout-unit guess. The blind's row sits above it while down; raised, the text runs right up to this line (the chrome is flattened on top of it).
                        let top_floor = crate::ui::safe_top_px() as f32;
                        // Under a safe circle's orb (ferros) the list starts below the name hung under it.
                        let list_top = match safe_orb { Some(o) => o.orb_bottom() + unit * 1.25, None => (back_y + unit).max(top_floor) };
                        // The name under the orb (ferros): the desktop's chrome title, which a safe circle's orb has no room beside, fitted to three quarters of the width.
                        if let Some(o) = safe_orb {
                            let name = hdr.title.split('\n').next().unwrap_or_default();
                            let name_style = |s: f32| {
                                let t = TextStyle::new(s, their_colour).weight(600).font("Oxanium");
                                if hdr.has_real_name { t } else { t.shear(0.2126) }
                            };
                            let size = unit * 0.6;
                            let room = buf_w as f32 * 0.75;
                            let w = ctx.text.measure_text(name, &name_style(size));
                            // WHY/PROOF: the fit shrinks a name wider than the room, never grows one; the name is the person's own text of any length, and a long one would run under the console's circles.
                            let style = name_style(if w > room { size * room / w } else { size });
                            ctx.text.draw_text_center(&mut canvas, name, o.orb.0, o.orb_bottom() + unit * 0.55, &style, None, None);
                        }
                        // Compose bar reserves the bottom strip, lifted off the bottom edge by `compose_margin` — and above the soft keyboard (`ime_lift`; the surface never resizes for the IME). The list lives between list_top and list_bottom. Must match the layout pass's `compose_h`/`compose_margin` below.
                        // The layout pass's (ComposeFit): 1.8 units at every zoom.
                        let compose_h = self.compose_bar_h;
                        let compose_margin = unit * super::conversation::COMPOSE_MARGIN;
                        // Armed reply/edit strip: one extra band above the compose box naming what the next send references (drawn half-alpha below). Reserved OUT of the list so it never overdraws the newest message.
                        let compose_strip: Option<(i64, u8)> = if compose_ready {
                            self.compose_edit_of
                                .map(|t| (t, 1u8))
                                .or(self.compose_react_to.map(|t| (t, 2u8)))
                                .or(self.compose_reply_to.map(|t| (t, 0u8)))
                        } else {
                            None
                        };
                        // The compose box GROWS upward now — the list yields to its live height, not the one-line constant.
                        let live_compose_h = self
                            .message_textbox
                            .as_ref()
                            .map(|t| t.height)
                            .unwrap_or(compose_h)
                            .max(compose_h);
                        // THE DIGIT STRIP (Nick 2026-09-16): while the message box has focus in the dozenal base, a band of the twelve glyph keys sits between the list and the compose box — the keyboard has no key for a digit byte, so the app supplies one.
                        let digit_strip = compose_ready
                            && crate::num_base() == crate::NumBase::Dozenal
                            && self.message_textbox.as_ref().is_some_and(|tb| self.focused == Some(tb.hit_id()));
                        let digit_band_h = if digit_strip { unit * 1.1 } else { 0.0 };
                        let list_bottom = buf_h as f32
                            - conv_lift
                            - live_compose_h
                            - compose_margin
                            - unit * 0.5
                            - digit_band_h
                            - if compose_strip.is_some()
                                || (bridge_strip_txt.is_some() || bridge_inflight)
                            {
                                unit * 0.9
                            } else {
                                0.0
                            };
                        // The stream filter pill's size, and on a safe circle (ferros) a band of its own between the list and the compose bar: there it once sat inside the list's bottom right, and at 400% it lay over the selected row's actions. It scales with the unit; the list gives up the room.
                        let (f_h, f_w) = (unit * 1.3, unit * 3.2);
                        let filter_band = if crate::ui::safe_circle().is_some() { f_h + unit * 0.25 } else { 0. };
                        let list_bottom = list_bottom - filter_band;
                        // Clamp so a short window (tall header) can never invert the clip (list_top > list_bottom) — that's what made every message vanish on resize. When there's no room, list_bottom collapses to list_top and the list is simply empty rather than drawing with a negative-height (inverted) clip.
                        let list_bottom = list_bottom.max(list_top);
                        // Status toast on the CONVERSATION screen — the Ready hint slot and the Settings pane both draw `ready_toast`, but this AppState never did, which made a refused self-row persist (its toast fires while the user is right here) invisible (2026-08-21 erasure ticket). Above the compose bar, painted early so under-blend keeps it over the list; event-shown, cleared on the next interaction via clear_toast, never time-based.
                        let mut toast_rows = 0;
                        if let Some(msg) = &self.ready_toast {
                            let ts = unit * 0.72;
                            let style = TextStyle::new(ts, *theme::SEARCH_FOUND_COLOUR).weight(600).font("Oxanium");
                            toast_rows = draw_toast(&mut canvas, ctx.text, msg, buf_w as f32 * 0.5, buf_w as f32 - ts * 2.0, (list_bottom - ts * 0.4).min(toast_floor(buf_h, ts)), ts, &style);
                        }
                        let list_clip = fluor::paint::Clip::new(
                            0,
                            list_top as usize,
                            buf_w,
                            list_bottom as usize,
                        );
                        // SCROLL AS A MEMMOVE: record the pane for the NEXT frame's `damage_rect` — its rect, and the fixed things drawn over it (the toast; the orb where it reaches in) — and, when this frame rides a shift, paint rows only into the damage (the rest arrived by memmove).
                        {
                            let pane_rect = fluor::canvas::PixelRect::new(0, list_top as usize, buf_w, list_bottom as usize);
                            let mut pane_overlays: Vec<fluor::canvas::PixelRect> = Vec::new();
                            if self.ready_toast.is_some() {
                                let ts = unit * 0.72;
                                pane_overlays.push(fluor::canvas::PixelRect::new(0, (list_bottom - ts * 1.4 - (toast_rows - 1) as f32 * ts * 1.25) as usize, buf_w, list_bottom as usize));
                            }
                            if let Some(orb) = orb_bbox {
                                pane_overlays.push(orb);
                            }
                            self.last_pane = Some((1, pane_rect, pane_overlays));
                        }
                        // A frame that draws only part of the screen (a memmove's band, the strip's age alone) draws rows only where its rects meet the list: the rest of the list is last frame's, already opaque.
                        let list_clip = clip_to_damage(list_clip, scroll_hint.is_some() || !whole_frame, &frame_rects);
                        // The strip records its box below when it is on the list; off it, the box stays empty and its age draws nothing.
                        self.strip_live_rect = Some(fluor::canvas::PixelRect::empty());

                        // Lay messages out bottom-up so the newest sits at list_bottom. Clamp scroll offset to the actual overscroll range so a stale offset from a previous (larger) window size can't push every message above list_top on resize.
                        // Probe rows (hidden chain-weave records, persisted for re-ACK durability) never render — filter before layout so the scroll height matches what's drawn.
                        let raw_msgs: &[crate::types::ChatMessage] =
                            conv.map(|v| v.messages.as_slice()).unwrap_or(&[]);
                        // Newest live edit row per target — render-time supersede (the original row is braid key material and never mutates; see EDIT_MARKER_PREFIX). Deleting an edit row reverts to the previous edit or the original.
                        // Keyed by (target, DIRECTION): only the author edits their own words — an edit row supersedes only rows travelling its own way, so a peer's edit targeting OUR timestamp can never repaint our bubble (the authorship law, Nick 2026-09-14).
                        let mut edit_over: crate::linear_map::SortedMap<(i64, bool), (i64, String)> =
                            crate::linear_map::SortedMap::new();
                        for m in raw_msgs.iter().filter(|m| !m.deleted) {
                            if let Some((crate::types::RefKind::Edit, t)) = m.reference {
                                let e = edit_over
                                    .entry((t, m.is_outgoing))
                                    .or_insert_with(|| (m.timestamp, m.content.clone()));
                                if m.timestamp >= e.0 {
                                    *e = (m.timestamp, m.content.clone());
                                }
                            }
                        }
                        // Current reaction per target per direction — the shared builder (the scroll walk counts with the same map).
                        let react_over = build_react_over(raw_msgs);
                        // The line a reacted bubble grows underneath — PER PARTY, because each glyph paints in its reactor's colour (the field ruling, 2026-08-09: "make sure the colour matches the party"): (theirs, ours), retracts dropped, None when neither.
                        let react_line = |ts: i64| -> Option<(Option<String>, Option<String>)> {
                            let slots = react_over.get(&ts)?;
                            let pick = |s: &Option<(i64, String)>| {
                                s.as_ref().map(|(_, g)| g.clone()).filter(|g| !g.is_empty())
                            };
                            let theirs = pick(&slots[0]);
                            let ours = pick(&slots[1]);
                            if theirs.is_none() && ours.is_none() {
                                None
                            } else {
                                Some((theirs, ours))
                            }
                        };
                        // Bubble DISPLAY body: attachments keep their pill line; an edited row shows its newest edit body; reply/edit markers strip to their text.
                        // The kept recording currently playing (hash, percent) — its bubble shows ■ progress instead of ▶ size.
                        let playing_rec: Option<([u8; 32], u32)> = self.wave_playback_hash.and_then(|h| {
                            self.wave_playback.as_ref().map(|p| {
                                (h, (frac_of(p.position() as u64, p.total as u64) * 100.0).min(100.0) as u32)
                            })
                        });
                        let body_of = |m: &crate::types::ChatMessage| -> String {
                            // A headed file whose head is still on the way: an ellipsis holds its line until the name and picture land.
                            if m.head_pending().is_some() {
                                return "\u{2026}".to_string();
                            }
                            if m.file_parts().is_none() {
                                if let Some((_, b)) = edit_over.get(&(m.timestamp, m.is_outgoing)) {
                                    return b.clone();
                                }
                            }
                            if let (Some((ph, pct)), Some((h, _, _))) =
                                (playing_rec, m.file_parts())
                            {
                                if m.is_wave_recording() && h == ph {
                                    return tr(Msg::RecordingPlaying { pct }).into_owned();
                                }
                            }
                            display_row(m)
                        };
                        let conv_filter = self.conv_filter;
                        let row_targets = RowTargets::of(raw_msgs);
                        let visible: Vec<&crate::types::ChatMessage> = raw_msgs
                            .iter()
                            .filter(|m| chat_row_visible(&row_targets, m, conv_filter))
                            .collect();
                        let n = visible.len();
                        // The recording that folds into each wave row's card: wave row ts → the live wave.audio row referencing it (RefKind::Wave). TWO recordings for one wave (field 2026-09-17: the phone minted a second keep of the same wave 75 s after the first) fold to the one HELD here, then the larger — never "the last row the walk met", which read "fetch" on the very device that made the wave.
                        let rec_over: crate::linear_map::SortedMap<i64, &crate::types::ChatMessage> = {
                            let mut m: crate::linear_map::SortedMap<i64, &crate::types::ChatMessage> = crate::linear_map::SortedMap::new();
                            let rank = |r: &crate::types::ChatMessage| -> (bool, u64) {
                                r.file_parts().map_or((false, 0), |(h, _, size)| (crate::storage::blob_present(&h), size))
                            };
                            for r in raw_msgs.iter().filter(|r| !r.deleted && r.is_wave_recording()) {
                                if let Some((crate::types::RefKind::Wave, t)) = r.reference {
                                    match m.get(&t) {
                                        Some(cur) if rank(cur) >= rank(r) => {}
                                        _ => {
                                            m.insert(t, r);
                                        }
                                    }
                                }
                            }
                            m
                        };
                        // The wave.env rows that fold into each card: wave ts → (our env blob hash, their env blob hash) — each party's own shared 3-channel tensor (wave/wave_env.rs).
                        let env_over: crate::linear_map::SortedMap<i64, (Option<[u8; 32]>, Option<[u8; 32]>)> = {
                            let mut m: crate::linear_map::SortedMap<i64, (Option<[u8; 32]>, Option<[u8; 32]>)> = crate::linear_map::SortedMap::new();
                            for e in raw_msgs.iter().filter(|m| !m.deleted) {
                                if let (Some((crate::types::RefKind::Wave, t)), Some(f)) = (e.reference, e.file.as_ref()) {
                                    let h = f.addr();
                                    if f.role == crate::types::AttachRole::WaveEnv {
                                        let slot = m.entry(t).or_default();
                                        if e.is_outgoing {
                                            slot.0 = Some(h);
                                        } else {
                                            slot.1 = Some(h);
                                        }
                                    }
                                }
                            }
                            m
                        };
                        // Stream entry #0 (avatar + name + optional status) is the oldest item: its height joins content_h so scrolling to genesis reveals it above message 1. Unconditional — every conversation has entry #0.
                        // The contact's chosen name may carry line returns — each extra line adds a pitch to entry #0 (the avatar above rides up by the same).
                        let header_name = hdr.title.clone();
                        let header_name_lines: Vec<String> = header_name.split('\n').map(|s| s.to_string()).collect();
                        let header_name_extra = unit * 0.9 * (header_name_lines.len() - 1) as f32; // `split` always yields at least one piece
                        // Under a safe circle the orb is their face and the name hangs under it: entry #0 holds the status alone, half a unit above the first row.
                        let header_block_h = if safe_orb.is_some() { unit * 0.5 } else { avatar_r * 2.0 + unit * 3.0 + header_name_extra }
                            + status_wrapped
                                .as_ref()
                                .map(|(lines, _)| unit * 0.25 + unit * 0.75 * lines.len() as f32)
                                .unwrap_or(0.0);
                        // Details-strip selection for THIS conversation (identity-keyed): one strip line joins content_h so the stream shifts to make room rather than overdrawing a neighbour row.
                        // The strip's row: the selection, else the NEWEST row unasked (its options stay up until tapped closed or a newer row lands).
                        let sel_key = self
                            .selected_msg
                            .filter(|(sid, _, _)| Some(*sid) == self.core.active_conversation)
                            .map(|(_, ts, out)| (ts, out))
                            .or_else(|| {
                                if self.selected_msg.is_some() {
                                    return None;
                                }
                                visible
                                    .last()
                                    .map(|m| (m.timestamp, m.is_outgoing))
                                    .filter(|&(ts, out)| self.strip_dismissed != self.core.active_conversation.map(|id| (id, ts, out)))
                            });
                        // Two strip lines BELOW the media, padded — the action row and the reaction row — PLUS the action row's wrap overflow: the pills WRAP to more lines instead of walking off a narrow screen (Nick 2026-09-14), and the extra height is measured in the pill loop and fed back thru self.sel_action_extra_h exactly like sel_meta_h (one frame late on a selection change; settles like any overshoot). The META section lives ABOVE the media (Nick 2026-09-12, the four-section block) and wraps too.
                        let detail_h = line_h * 2.5 + self.sel_action_extra_h;
                        let sel_in_stream = sel_key.is_some_and(|(ts, out)| {
                            visible
                                .iter()
                                .any(|m| m.timestamp == ts && m.is_outgoing == out)
                        });
                        // WORD-WRAP: messages wrap to the pane width instead of trailing off-screen. Metrics style matches the draw style below minus colour (colour never changes glyph widths). `intra` = spacing between a message's own wrapped lines; the inter-message gap stays line_h on the last line, so single-line spacing is pixel-identical to the pre-wrap layout. The line-count CACHE (see msg_wrap) covers all of history for content_h; drawn messages re-wrap for their actual strings.
                        let wrap_style = TextStyle::new(msg_size, 0).weight(500);
                        let avail_w = (buf_w as f32 - pad_x * 2.0).max(msg_size);
                        let intra = msg_size * 1.25;
                        // The conversation's contact, for the preview wants the walk collects.
                        let peer_handle_hash = peer.map(|c| c.handle_hash).unwrap_or([0u8; 32]);
                        // The decoded-picture count rides the key: a preview blob landing grows its row's band.
                        let wrap_key =
                            (self.core.active_conversation, n, raw_msgs.len() + (self.img_cache.len() << 20) + sel_key.map_or(0, |(t, o)| (t as usize) ^ (o as usize)), avail_w.to_bits(), msg_size.to_bits(), conv_filter as u8);
                        if self.msg_wrap.as_ref().map(|(k, _, _)| *k) != Some(wrap_key) {
                            let mut all_lines: Vec<Vec<String>> = Vec::with_capacity(n);
                            // The last build's lines, when it wrapped this conversation at this width and size: a row whose body is unchanged takes its lines from there (`msg_wrap_rows`).
                            let same_text = self.msg_wrap.as_ref().is_some_and(|(k, _, _)| k.0 == wrap_key.0 && k.3 == wrap_key.3 && k.4 == wrap_key.4);
                            let (mut old_lines, mut old_rows) = match (same_text, self.msg_wrap.take()) {
                                (true, Some((_, lines, _))) => (lines, std::mem::take(&mut self.msg_wrap_rows)),
                                _ => (Vec::new(), Vec::new()),
                            };
                            let mut rows: Vec<(i64, bool, Option<u64>)> = Vec::with_capacity(n);
                            let mut total = 0usize;
                            for m in &visible {
                                let mut row_hash: Option<u64> = None;
                                // wave.audio rows draw in Oxanium (so the dozenal size + ▶ resolve) — measure with the SAME font or the wrapped line count disagrees with the draw.
                                let row_wrap = if m.is_wave_recording() {
                                    TextStyle::new(msg_size, 0).weight(500).font("Oxanium")
                                } else {
                                    wrap_style.clone()
                                };
                                // A wave row's one line is its header (outcome + duration, base-aware); a LIVE wave reserves two more for the waveform band beneath it.
                                let lines = match m.wave {
                                    Some(w) => {
                                        // A live wave's row is its band alone until selected — hairline to hairline, no header line above it (Nick 2026-09-12: "when not selected, don't show the duration, what it is or the play button").
                                        let selected = sel_key.is_some_and(|(ts, out)| m.timestamp == ts && m.is_outgoing == out);
                                        if w.outcome.was_live() {
                                            total += 2;
                                            if selected { vec![super::wave_ui::wave_header(w)] } else { Vec::new() }
                                        } else {
                                            vec![super::wave_ui::wave_header(w)]
                                        }
                                    }
                                    None => {
                                        let body = body_of(m);
                                        // A picture row has no text: the band IS the row, so it reserves no body line at all (the draw walks an empty body; the band anchors off max(1)).
                                        if body.is_empty() && m.attach.is_some() {
                                            Vec::new()
                                        } else {
                                            let h = wrap_body_hash(&body, m.is_wave_recording());
                                            row_hash = Some(h);
                                            // The same row with the same body in the last build (rows sorted by stamp): its lines, taken once.
                                            let from = old_rows.partition_point(|r| r.0 < m.timestamp);
                                            match old_rows[from..].iter().take_while(|r| r.0 == m.timestamp).position(|r| r.1 == m.is_outgoing && r.2 == Some(h)) {
                                                Some(k) => {
                                                    old_rows[from + k].2 = None;
                                                    std::mem::take(&mut old_lines[from + k])
                                                }
                                                None => wrap_text_lines(ctx.text, &body, &row_wrap, avail_w - if super::is_file_tile(m) { super::file_tile_indent(msg_size) } else { 0. }),
                                            }
                                        }
                                    }
                                };
                                rows.push((m.timestamp, m.is_outgoing, row_hash));
                                total += lines.len();
                                // An image attachment with a micro preview reserves a band above its pill (IMG_PREVIEW_LINES lines) — the picture draws there before any blob is fetched.
                                total += super::viewer::img_band_lines_of(&self.img_cache, m);
                                total += super::viewer::audio_band_lines_of(m);
                                // A reply row reserves ONE extra line for its half-alpha reference snippet above the body.
                                if matches!(m.reference, Some((crate::types::RefKind::Reply, _))) {
                                    total += 1;
                                }
                                // An incoming GROUP row reserves ONE extra line for its author above the body (docs/molecules.md §10.5).
                                if author_line(m).is_some() {
                                    total += 1;
                                }
                                // A reacted row reserves ONE extra line for its reaction glyphs below the body.
                                if react_line(m.timestamp).is_some() {
                                    total += 1;
                                }
                                all_lines.push(lines);
                            }
                            self.msg_wrap = Some((wrap_key, all_lines, total));
                            self.msg_wrap_rows = rows;
                        }
                        let total_lines = self.msg_wrap.as_ref().map(|(_, _, t)| *t).unwrap_or(n);
                        let content_h = n as f32 * line_h
                            + (total_lines - n) as f32 * intra // the wrap cache is keyed to these rows and every row wraps to ≥ 1 line, so total ≥ n
                            + header_block_h
                            + if sel_in_stream { detail_h + self.sel_meta_h } else { 0.0 };
                        let view_h = (list_bottom - list_top).max(0.0); // the algorithm: a list squeezed to nothing has no view, not a negative one
                        let max_scroll = (content_h - view_h).max(0.0); // the algorithm: content shorter than its view does not scroll
                        // Publish the ceiling so the tick can clamp the STORED offset (this field write is disjoint from the `contact` borrow above); the local `scroll` only fixes THIS frame's draw.
                        self.msg_max_scroll = max_scroll;
                        self.msg_max_floor = false;
                        self.msg_view_h = view_h;
                        // WHY/PROOF: the stored offset was set against LAST frame's content — rows tombstoned or re-wrapped since can shrink the ceiling under it.
                        // Whole pixels: the memmove path shifts the buffer by the rounded delta, so the rows must sit where that shift puts them (SCROLL AS A MEMMOVE).
                        let scroll = conv
                            .map(|v| v.scroll_offset)
                            .unwrap_or(0.0)
                            .clamp(0.0, max_scroll)
                            .round();
                        self.msg_hit_rows.clear();
                        self.msg_hit_rows.resize(super::MSG_HIT_SPAN as usize, None);
                        self.msg_wave_bands.clear();
                        self.msg_wave_bands.resize(super::MSG_HIT_SPAN as usize, None);
                        self.msg_attach_visuals.clear();
                        self.msg_attach_visuals.resize(super::MSG_HIT_SPAN as usize, None);
                        self.msg_link_hits.clear();
                        // ── LINK CONSENT PANEL ── painted BEFORE the message walk, its hits with it (the earliest paint and the earliest claim win). A tapped link never opens silently: the full destination shows verbatim — punycode/homograph honesty — with Open / Copy / Cancel (Nick 2026-09-04).
                        if let Some(dest) = self.link_consent.clone() {
                            let url_style = TextStyle::new(msg_size * 0.9, *theme::LINK_COLOUR).weight(500).font("Oxanium");
                            let panel_w = (buf_w as f32 - pad_x * 2.0).max(msg_size);
                            let url_lines = wrap_text_lines(ctx.text, &dest, &url_style, panel_w * 0.94);
                            let non_ascii = !dest.is_ascii();
                            let warn_h = if non_ascii { line_h } else { 0.0 };
                            let pill_h = line_h * 1.4;
                            let panel_h = line_h * 1.4 + url_lines.len() as f32 * line_h + warn_h + pill_h + line_h * 0.8;
                            let py0 = (list_bottom - panel_h).max(list_top);
                            // Top hairline FIRST (topmost-first under-blend); the opaque backdrop paints LAST, after the text and pills below — painted first it swallowed the panel's own content (the same 2026-08-31 backdrop-order class as the viewer pane).
                            paint::fill_rect(&mut canvas, 0, py0 as isize, buf_w as isize, hairline_px(ctx.viewport.ru) as isize, theme::VERSION_COLOUR, None, None);
                            let mut ty = py0 + line_h;
                            ctx.text.draw_text_left(&mut canvas, &tr(Msg::LinkConsentTitle), pad_x, ty, &TextStyle::new(msg_size, *theme::CONTACT_NAME_COLOUR).weight(600), Some(list_clip), None);
                            ty += line_h * 1.1;
                            for ul in &url_lines {
                                ctx.text.draw_text_left(&mut canvas, ul, pad_x, ty, &url_style, Some(list_clip), None);
                                ty += line_h;
                            }
                            if non_ascii {
                                ctx.text.draw_text_left(&mut canvas, &tr(Msg::LinkNonAsciiWarn), pad_x, ty, &TextStyle::new(msg_size * 0.85, *theme::SEARCH_FAIL_COLOUR).weight(600), Some(list_clip), None);
                                ty += line_h;
                            }
                            let pw = panel_w * 0.28;
                            let prects = [
                                fluor::region::Region::new(pad_x, ty, pw, pill_h * 0.9),
                                fluor::region::Region::new(pad_x + pw + line_h * 0.5, ty, pw, pill_h * 0.9),
                                fluor::region::Region::new(pad_x + (pw + line_h * 0.5) * 2.0, ty, pw, pill_h * 0.9),
                            ];
                            draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, prects[0], &tr(Msg::OpenLinkPill), self.link_consent_base, ctx.pressed_hit, true, Some(*theme::PILL_GREEN), "Open Sans");
                            draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, prects[1], &tr(Msg::CopyPill), self.link_consent_base + 1, ctx.pressed_hit, true, None, "Open Sans");
                            draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, prects[2], &tr(Msg::Cancel), self.link_consent_base + 2, ctx.pressed_hit, true, None, "Open Sans");
                            // WHY/PROOF (a rect, not the paint): the backdrop fills this whole rect, so the rect is what it shows; it hides the rows behind it and takes no tap of its own, claiming what the pills left of the panel, before it paints.
                            claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, 0, py0 as isize, buf_w as isize, list_bottom as isize, HIT_BLOCK);
                            paint::fill_rect(&mut canvas, 0, py0 as isize, buf_w as isize, (list_bottom - py0) as isize, *theme::CONSENT_BG_COLOUR, None, None);
                        }
                        // (The image viewer / text reader is a DISTINCT screen now — drawn above, this whole body skipped while it's open.)
                        // TOP-ANCHOR while the conversation fits the view: the stream reads avatar/name → msg 1 → msg 2 from the top, ONE strip — bottom-anchoring a short history floated the header block mid-screen above a clump of bottom messages ("rendered in a different layer"). Once content outgrows the view the min() saturates and the classic newest-at-bottom anchor takes over seamlessly.
                        let mut y = (list_top + content_h).min(list_bottom) - msg_size + scroll;
                        // Whether the walk reached the conversation's FIRST message (no early break): the scroll-top avatar/name block may only draw then — drawing it at the break position floated it mid-stream over recent messages in any long conversation ("the avatar and name are rendered in a different block").
                        let mut reached_oldest = true;
                        // Hold the cached wrap strings for the whole walk (disjoint field from everything the loop mutates).
                        let wrap_cache: &Vec<Vec<String>> =
                            &self.msg_wrap.as_ref().expect("wrap cache built above").1;
                        // STREAM FILTER PILL — bottom RIGHT, drawn BEFORE the row walk so under-blend keeps it above the rows (Nick 2026-09-12: "the filter button is not drawn first like it should be"); it sits just above the compose box (Nick 2026-09-09: the top-centre spot overlapped the title), sliding off to the RIGHT with the same scroll-tied offset the top bar slides up with. It claims its rect as it paints, ahead of the rows; while slid away it still hides what is behind it but takes no tap.
                        {
                            let f_label = tr(match self.conv_filter {
                                ChatFilter::All => Msg::FilterAll,
                                ChatFilter::Waves => Msg::FilterWaves,
                                ChatFilter::Text => Msg::FilterText,
                            });
                            let f_x = buf_w as f32 - pad_x - f_w + self.conv_topbar_off; // slides off to the right as the blind rises
                            // In its band under the list on a safe circle; inside the list's bottom right elsewhere.
                            let f_y = if filter_band > 0. { list_bottom + unit * 0.25 } else { list_bottom - f_h - unit * 0.25 };
                            // Only once there is something to filter (Nick 2026-10-01): a link established, or rows already in the stream — never on the barren CLUTCH screen.
                            let linked = is_self_contact || hdr.woven || hdr.owner_woven || !visible.is_empty();
                            if linked && f_x < buf_w as f32 {
                                super::draw_stub_pill(
                                    &mut canvas,
                                    ctx.text,
                                    &mut chrome.hit_test_map,
                                    buf_w,
                                    buf_h,
                                    fluor::region::Region::new(f_x, f_y, f_w, f_h),
                                    &f_label,
                                    if topbar_visible { self.conv_filter_hit } else { HIT_BLOCK },
                                    ctx.pressed_hit,
                                );
                            }
                        }
                        _rt.mark("pre-rows");
                        // The rows the walk lays out (each one's stamp and the bottom of its band) and the stamps they point at: what a page landing before the next frame is held to (`ConvView`).
                        let mut walked: Vec<(i64, isize)> = Vec::new();
                        let mut walked_refs: Vec<i64> = Vec::new();
                        for (vi, msg) in visible.iter().enumerate().rev() {
                            if y < list_top - line_h {
                                reached_oldest = false;
                                break; // this block's BOTTOM line is above the visible region; wrapped lines extend upward, and older messages sit higher still
                            }
                            if let Some((_, t)) = msg.reference {
                                walked_refs.push(t);
                            }
                            // Cached wrapped lines — scroll frames do zero shaping. `y` is the LAST line's baseline, earlier lines stack upward at `intra` spacing.
                            static EMPTY_LINES: Vec<String> = Vec::new();
                            let lines: &Vec<String> = wrap_cache.get(vi).unwrap_or(&EMPTY_LINES); // WHY/PROOF: the bubble wrap cache is rebuilt on a key change; until then a newly arrived row has no entry
                            // A reply row's reference snippet occupies one extra line ABOVE the body; a reacted row grows one BELOW (both counted into the wrap total). The reaction line sits at the block's bottom baseline, so the body shifts up by react_off.
                            let reply_target = msg.reference.and_then(|(k, t)| {
                                (k == crate::types::RefKind::Reply).then_some(t)
                            });
                            let reactions = react_line(msg.timestamp);
                            let react_off = if reactions.is_some() { intra } else { 0.0 };
                            // A live wave's card carries its waveform band under the header (two lines, matching the wrap total above).
                            let wave_band_h = if msg.wave.is_some_and(|w| w.outcome.was_live()) { 2.0 * intra } else { 0.0 };
                            // The image preview band above an image attachment's pill (typed attachments 2026-09-10).
                            let img_lines = super::viewer::img_band_lines_of(&self.img_cache, msg);
                            let img_band_h = img_lines as f32 * intra;
                            // A music pigeon's waveform band (audio rows that aren't wave recordings).
                            let audio_lines = super::viewer::audio_band_lines_of(msg);
                            let audio_band_h = audio_lines as f32 * intra;
                            // The decoded preview blob outranks the micro thumb; either way the band's picture is (w, h, pixels).
                            // A headed row whose head has not been read: ask for it (the render knows which rows are on screen).
                            if let Some(hh) = msg.head_pending() {
                                if !self.head_pending.contains(&hh) && !self.head_failed.contains(&hh) && !self.head_wants.iter().any(|(_, h)| *h == hh) {
                                    self.head_wants.push((peer_handle_hash, hh));
                                }
                            }
                            let preview_src = super::viewer::preview_source(msg);
                            let decoded: Option<(usize, usize, &Vec<Px>)> = preview_src.and_then(|(key, _)| match self.img_cache.get(&key) {
                                Some(Some((w, h, px))) => Some((*w, *h, px)),
                                _ => None,
                            });
                            // Ask for the picture once: held → decode (a preview blob, or a document's page one rendered from its original); a missing preview blob → fetch (drained on the tick).
                            if let Some((key, from_original)) = preview_src {
                                if !self.img_cache.contains_key(&key) && !self.img_pending.contains(&key) && !self.img_wants.iter().any(|(_, h, _, _)| *h == key) {
                                    // An original's presence must be KNOWN held before a render is asked for (an optimistic read would queue a decode of bytes that are not here).
                                    let held = if from_original { crate::storage::blob_present_known(&key) == Some(true) } else { crate::storage::blob_present_or_pending(&key) };
                                    if held || (!from_original && !self.core.attach_auto_fetched.contains(&key)) {
                                        self.img_wants.push((peer_handle_hash, key, held, from_original));
                                    }
                                }
                            }
                            let author = author_line(msg);
                            let author_off = if author.is_some() { intra } else { 0.0 };
                            let block_extra = (lines.len().max(1) as f32 - 1.0) * intra // WHY/PROOF: an empty bubble wraps to no lines; its extra is 0, never −1 line
                                + if reply_target.is_some() { intra } else { 0.0 }
                                + author_off
                                + react_off
                                + wave_band_h
                                + img_band_h
                                + audio_band_h;
                            // THE ROW'S HIT BAND — the WHOLE wrapped block, WHY/PROOF (a rect, not the paint): the gaps between a row's glyphs and lines are the row too — claimed BEFORE the row paints and only where nothing opaque already sits (the chrome's strip and orb, since the list runs to the window top on desktop): the stamp rides the paint decision (see claim_hit_rect_under). Clamped to the list region so header/compose never lose their own hits. MODULAR SLOTS, not a spend-down budget (Nick 2026-09-05, after the field bug where the walk's off-screen rows below the viewport exhausted a 64-id budget before any visible row got a target): the slot is the count of visible rows newer than this one, modulo MSG_HIT_SPAN (from the newest, so rows landing above the screen move no drawn row's slot), so every row HAS an id by construction and there is nothing to exhaust. The table write below happens on the same band test, which keeps map and table in lockstep.
                            let row_selected = sel_key.is_some_and(|(ts, out)| msg.timestamp == ts && msg.is_outgoing == out);
                            // A SELECTED row lifts its body above its details strip and its meta above that (the walk moves y up by detail_h at the strip, and by the meta at the row's end), so its band reaches up over both: the text and its links were outside every band and a tap on them hit nothing (Nick 2026-11-25).
                            // The meta's height is last frame's, as the extent walk takes it (one frame late on a selection change).
                            let lift = if row_selected { detail_h + self.sel_meta_h } else { 0.0 };
                            let band_top = ((y - lift - block_extra - line_h * 0.5).max(list_top)) as isize;
                            let band_bot = ((y + line_h * 0.5).min(list_bottom)) as isize;
                            walked.push((msg.timestamp, band_bot));
                            let slot = (n - 1 - vi) % super::MSG_HIT_SPAN as usize;
                            // On a frame drawn in part (a memmove, the strip's age alone) a row outside the damage keeps last frame's stamps (moved by the hit map's shift on a memmove); only rows touching the damage re-stamp (the read of every pixel in the band is the cost).
                            let band_in_damage = whole_frame || (band_bot > list_clip.y_start as isize && band_top < list_clip.y_end as isize);
                            // The SELECTED row's strip (its action pills, the reaction glyphs, the circled "+") paints inside this band further down the walk and is in front of it: there the band reads what is in front now and claims behind the strip at the row's end (FrontOpaque), so the strip's pills keep their own taps.
                            let mut band_front: Option<FrontOpaque> = None;
                            if band_bot > band_top && band_in_damage {
                                if row_selected {
                                    band_front = Some(FrontOpaque::take(canvas.pixels, buf_w, buf_h, 0, band_top, buf_w as isize, band_bot));
                                } else {
                                    claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, 0, band_top, buf_w as isize, band_bot, self.msg_hit_base + slot as HitId);
                                }
                            }
                            // Attachment transfer progress: a thin fill under the pill while a matching PT transfer runs (outbound for our un-confirmed sends, inbound for blobs we're missing). Matched loosely by direction — the throttled snapshot only ever contains big sharded transfers.
                            let mut bar_frac: Option<f32> = None;
                            // THE FINISH: a file whose bar showed this session and whose transfer is now complete (delivered outbound, held here inbound) — its row goes green, painted at the end of this row, and its bar spans the whole width.
                            let mut finished = false;
                            if let Some((hash, _, _)) =
                                msg.file_parts()
                            {
                                let want_outbound = msg.is_outgoing;
                                let relevant = if want_outbound {
                                    !self.core.attach_confirmed.contains(&hash)
                                } else {
                                    !crate::storage::blob_present_or_pending(&hash)
                                };
                                let complete = if want_outbound { self.core.attach_confirmed.contains(&hash) } else { crate::storage::blob_present_known(&hash) == Some(true) };
                                finished = complete && self.attach_bar_shown.contains(&hash);
                                // Chunk progress by HASH first (a chunked blob's own count), the direction-matched PT snapshot as the whole-value fallback. OUTBOUND chunked: (total − in flight) done, plus the in-flight transfers' own fractions, over the total we dispatched.
                                // Progress of THIS blob only: its own chunk count by hash first, then — outbound — the PT transfers tagged with its hash. A transfer nobody tagged is never guessed onto a bar (2026-09-25: the old direction-matched guess drew any concurrent send's progress onto every bar).
                                let chunk_frac = self.core.attach_chunk_progress.get(&hash).map(|(have, total)| frac_of(*have as u64, *total as u64)).or_else(|| {
                                    want_outbound.then(|| blob_send_frac(&self.core.attach_progress, self.core.attach_send_total.get(&hash).copied(), &hash)).flatten()
                                });
                                if relevant {
                                    bar_frac = chunk_frac;
                                    if chunk_frac.is_some() {
                                        self.attach_bar_shown.insert(hash);
                                    }
                                }
                            }
                            // A BRIDGE PIGEON'S BAR (Nick 2026-09-20: "we definitely need a progress bar when sending shit thru the bridge"): the row carries the file's name, the progress map carries the host's word (or, on the host, its own spool count) keyed by hash — matched by sibling device + name, the newest entry when a name was dropped twice. Drawn while chunks are still landing; a whole pigeon drops its bar and the host's "landed at …" row follows.
                            if matches!(msg.reference, Some((crate::types::RefKind::BridgePigeon, _))) {
                                if let Some(dev) = hdr.device_key {
                                    bar_frac = self
                                        .core
                                        .pigeon_progress
                                        .values()
                                        .filter(|pp| pp.device == dev && pp.name == msg.content && pp.got < pp.of)
                                        .max_by_key(|pp| pp.at)
                                        .map(|pp| frac_of(pp.got as u64, pp.of as u64));
                                }
                            }
                            if finished {
                                // Done: the bar loses its margins — edge to edge, full.
                                paint::fill_rect(&mut canvas, 0, (y + msg_size * 0.55) as isize, buf_w as isize, (hairline_px(ru) * 2.0) as isize, *theme::PROGRESS_FILL, Some(list_clip), None);
                            }
                            let finished_band = finished.then_some((band_top, band_bot));
                            if let Some(frac) = bar_frac {
                                // WHY/PROOF: the fraction is built from TRANSFER COUNTERS the far side reports (acks, pigeon receipts), which can momentarily lead the local total; the bar never draws past its track.
                                let frac = frac.clamp(0.0, 1.0);
                                let bar_w = (buf_w as f32 - pad_x * 2.0) * frac;
                                let (bx, bw) = if msg.is_outgoing {
                                    ((buf_w as f32 - pad_x - bar_w) as isize, bar_w as isize)
                                } else {
                                    (pad_x as isize, bar_w as isize)
                                };
                                paint::fill_rect(
                                    &mut canvas,
                                    bx,
                                    (y + msg_size * 0.55) as isize,
                                    bw,
                                    (hairline_px(ru) * 2.0) as isize,
                                    *theme::PROGRESS_FILL,
                                    Some(list_clip),
                                    None,
                                );
                            }
                            // Divider under this message (between it and the next-newer one).
                            // Full-bleed divider at the version-watermark treatment: pure white, α=1/8 (VERSION_COLOUR is exactly that, and darkness-0 white is channel-order invariant). Positioned at the MIDPOINT of the inter-message gap (0.8·msg_size below the baseline centre): at 0.5 it sat flush against the descenders — good padding above, none below.
                            paint::fill_rect(
                                &mut canvas,
                                0,
                                (y + msg_size * 0.8) as isize,
                                buf_w as isize,
                                hairline_px(ru) as isize,
                                theme::VERSION_COLOUR,
                                Some(list_clip),
                                None,
                            );
                            // Details strip for the SELECTED message: occupies this slot (directly under the message, above the newer row + divider); the message itself shifts up by detail_h. Direction + age + delivery on the left, the copy pill on the right (stamped msg_copy_id).
                            let mut sel_meta_extra = 0.0f32;
                            if sel_key.is_some_and(|(ts, out)| {
                                msg.timestamp == ts && msg.is_outgoing == out
                            }) {
                                // Dozenal mode shows the DMS age (how many times a second has doubled — one number, no units; the Dozenal page carries the legend); arabic mode the unit'd count. The detail style is Oxanium, so the glyphs resolve. A closure because the edit-history lines below stamp each prior version's age too.
                                let fmt_age = |ts: i64| -> String {
                                    // A row stamped by a peer's clock ahead of ours has a negative age; ago_label reads it as now. LIVE in dozenal (Nick 2026-10-01): the driver wakes at the next doubling while this row is selected.
                                    ago_label(vsf::eagle_time_oscillations() - ts)
                                };
                                let age = fmt_age(msg.timestamp);
                                // The delivery ladder (sending → replicated ∥ delivered): "delivered" = the friend's fleet ACKed (the line — nothing beyond it exists, ever; "seen" is only a human's explicit reaction); "replicated" = our own fleet holds it but their ACK hasn't landed yet.
                                let mut detail = if msg.is_outgoing {
                                    let state = tr(if msg.delivered {
                                        Msg::DeliveryDelivered
                                    } else if msg.replicated {
                                        Msg::DeliveryReplicated
                                    } else {
                                        Msg::DeliverySending
                                    });
                                    tr(Msg::SentDetail { age: &age, state: &state }).into_owned()
                                } else {
                                    tr(Msg::ReceivedDetail(&age)).into_owned()
                                };
                                // WHO HOLDS IT, one line per other person in the ring's order (the ring under the row says it at a glance; this names them).
                                if msg.is_outgoing {
                                    for p in ring_parties.iter().filter(|p| **p != ring_us) {
                                        let name = molecule_names
                                            .iter()
                                            .find(|(q, _)| q == p)
                                            .map(|(_, n)| n.clone())
                                            .or_else(|| self.core.contacts.iter().find(|c| !c.is_sibling && c.handle_hash == *p).map(|c| c.display_name()))
                                            .unwrap_or_else(|| tr(Msg::PendingMember).into_owned());
                                        let held = msg.delivered || msg.delivered_to.binary_search(p).is_ok();
                                        detail.push('\n');
                                        detail.push_str(&tr(if held { Msg::MemberHolds { name: &name } } else { Msg::MemberWaiting { name: &name } }));
                                    }
                                }
                                // WHEN, absolute, under the live age (Nick 2026-10-01): the WHOLE date every time — dozenal `year month-glyph day weekday .share`, hex the raw stamp, arabic the full date and clock. A bare share on its own line read as a decimal with no context.
                                detail.push('\n');
                                detail.push_str(&crate::fmt_when(msg.timestamp));
                                if msg.recovered {
                                    detail.push_str(&tr(Msg::RecoveredSuffix));
                                }
                                if msg.star_osc > 0 {
                                    detail.push_str(" \u{00B7} \u{2605}");
                                }
                                if msg.file_parts().is_none()
                                    && edit_over.contains_key(&(msg.timestamp, msg.is_outgoing))
                                {
                                    detail.push_str(&tr(Msg::EditedSuffix));
                                    // EDIT HISTORY (Nick 2026-09-14, "set it to remember history"): with chat.history on, the meta lists every prior version, oldest first — the rows all persist regardless (braid key material), so the toggle is a view, never storage.
                                    if self.chat_history {
                                        let mut vers: Vec<(i64, String)> = raw_msgs
                                            .iter()
                                            .filter(|x| !x.deleted && x.is_outgoing == msg.is_outgoing)
                                            .filter_map(|x| match x.reference {
                                                Some((crate::types::RefKind::Edit, t)) if t == msg.timestamp => Some((x.timestamp, x.content.clone())),
                                                _ => None,
                                            })
                                            .collect();
                                        vers.sort_unstable_by_key(|v| v.0);
                                        vers.pop(); // the newest IS the bubble
                                        vers.insert(0, (msg.timestamp, msg.content.clone()));
                                        for (vt, vtext) in vers {
                                            let vage = fmt_age(vt);
                                            let mut t: String = vtext.chars().take(120).collect();
                                            if vtext.chars().count() > 120 {
                                                t.push('\u{2026}');
                                            }
                                            detail.push('\n');
                                            detail.push_str(&tr(Msg::EditWasLine { age: &vage, text: &t }));
                                        }
                                    }
                                }
                                // Attachment blob state joins the meta line: held/confirmed vs still travelling.
                                if let Some((hash, _, _)) =
                                    msg.file_parts()
                                {
                                    if msg.is_outgoing {
                                        detail.push_str(&tr(
                                            if self.core.attach_confirmed.contains(&hash) {
                                                Msg::BlobDeliveredSuffix
                                            } else {
                                                Msg::BlobSendingSuffix
                                            },
                                        ));
                                    }
                                    // WHERE THE BYTES ARE (Nick 2026-10-07, "it shows it's sending but that doesn't tell me if it exists local or not"): every file row says whether THIS device holds the file — sending/delivered is about the friend, this is about here. Nothing while the probe is still out.
                                    match crate::storage::blob_present_known(&hash) {
                                        Some(true) => detail.push_str(&tr(Msg::BlobHereSuffix)),
                                        Some(false) => detail.push_str(&tr(Msg::BlobNotHereSuffix)),
                                        None => {}
                                    }
                                }
                                // STATS UP TOP (Nick 2026-09-12): an attachment row's meta line leads with name, type, size and dims; the age and delivery state follow.
                                if let (Some(a), Some((_, name, size))) = (msg.attach, msg.file_parts()) {
                                    let size_s = crate::types::size_label(size);
                                    let dims_s = a.dims.map(|(w, h): (u32, u32)| format!("{}\u{00D7}{}", crate::fmt_mag(w as u64), crate::fmt_mag(h as u64))).unwrap_or_default();
                                    let kind_s = tr(Msg::AttachKindName(a.kind));
                                    let stats = tr(Msg::AttachStats { name: &name, kind: &kind_s, size: &size_s, dims: &dims_s });
                                    detail = format!("{stats} \u{00B7} {detail}");
                                }
                                let detail_size = msg_size * 0.75;
                                let detail_style =
                                    TextStyle::new(detail_size, *theme::LABEL_COLOUR)
                                        .weight(500)
                                        .font("Oxanium");
                                // Reaction attribution joins the meta line — whose glyph is whose lives here, not on the bubble.
                                if let Some(slots) = react_over.get(&msg.timestamp) {
                                    if let Some(g) =
                                        slots[0].as_ref().map(|(_, g)| g).filter(|g| !g.is_empty())
                                    {
                                        detail.push_str(&tr(Msg::ReactTheySuffix(g)));
                                    }
                                    if let Some(g) =
                                        slots[1].as_ref().map(|(_, g)| g).filter(|g| !g.is_empty())
                                    {
                                        detail.push_str(&tr(Msg::ReactYouSuffix(g)));
                                    }
                                }
                                // SECTION 1, THE META, ABOVE THE MEDIA (Nick 2026-09-12, the four-section block): everything about the message — stats, kind, age, delivery, quality — wrapped to the width the user's window and zoom allow. Its measured height feeds the extent walk thru self.sel_meta_h (one frame late on a selection change; settles like any overshoot).
                                let meta_lh = detail_size * 1.3;
                                let meta_lines = wrap_text_lines(ctx.text, &detail, &detail_style, buf_w as f32 - pad_x * 2.0);
                                let meta_h = meta_lines.len() as f32 * meta_lh + msg_size * 0.4;
                                // A frame that drew only part of the screen and found the meta a different height (the age's words wrapped to another line) moved the rows under it: the next frame is whole.
                                if !whole_frame && meta_h != self.sel_meta_h {
                                    self.core.scene_dirty = true;
                                    super::RedrawAsk::here().note(&mut self.core.redraw_why, &mut self.core.frame_why);
                                    ctx.window.request_redraw();
                                }
                                self.sel_meta_h = meta_h;
                                sel_meta_extra = meta_h;
                                // The meta stacks DOWN from the block's top: above the message body and its media band.
                                let meta_bottom = y - detail_h - block_extra - msg_size * 1.1;
                                for (k, ml) in meta_lines.iter().enumerate() {
                                    let ly = meta_bottom - (meta_lines.len() - 1 - k) as f32 * meta_lh;
                                    ctx.text.draw_text_left(&mut canvas, ml, pad_x, ly, &detail_style, Some(list_clip), None);
                                }
                                // The meta's box, across the list and a line past its first and last lines' centres (each line's glyphs reach about half a line either side), cut to the list: the live age's change is drawn there alone.
                                // WHY/PROOF: a strip half scrolled out of the list reaches past its top or bottom, where the frame's header, compose bar or edge are, and a top past the frame's would cast a negative row to a huge usize; the host clears and converts the scratch over a rect's whole extent, so the box is cut to the list, which lies inside the frame, and its edges are floored and ceiled there.
                                {
                                    let top = (meta_bottom - meta_lines.len() as f32 * meta_lh).max(list_top).floor() as usize;
                                    let bot = (meta_bottom + meta_lh).min(list_bottom).ceil() as usize;
                                    if bot > top {
                                        self.strip_live_rect = Some(fluor::canvas::PixelRect::new(0, top, buf_w, bot));
                                    }
                                }
                                // SELECTED HIGHLIGHT, painted after the meta so the veil is uniform under topmost-first: the META section wears YELLOW on a development build (a layout debugging aid — the section boundary is visible) and the rail's white on release; the media + strip below always wear the rail's white.
                                // The veil's OUTER edges snap to the hairline dividers that bound this block: the one the older row drew above, and this row's own below — the sections fill divider to divider, no offset weirdness (Nick 2026-09-12).
                                let hl_meta_top = (y - detail_h - line_h - block_extra - sel_meta_extra + msg_size * 0.8 + hairline_px(ru)).max(list_top);
                                // On a media row the yellow ends exactly where the band begins and the cyan begins exactly where it ends (Nick 2026-09-12: max power must touch both).
                                let band_pad_v = msg_size * 0.1;
                                let media_edges = if audio_band_h > 0.0 {
                                    Some((y - detail_h - react_off - audio_band_h + band_pad_v, y - detail_h - react_off - band_pad_v))
                                } else {
                                    None
                                };
                                let hl_media_top = media_edges.map(|(t, _)| t).unwrap_or(meta_bottom + meta_lh * 0.6).max(list_top);
                                let hl_bot = (y + msg_size * 0.8).min(list_bottom);
                                // Development builds tint each SECTION its own colour so the boundaries are visible while the layout iterates (Nick 2026-09-12): meta yellow, media white, actions cyan, reactions red. Release wears the rail's white throughout.
                                let dev = cfg!(feature = "development");
                                let meta_tint = if dev { fluor::theme::fmt(fluor::theme::darkness_from_gamma2(0x20_00_00_FF)) } else { theme::RAIL_ACTIVE_COLOUR };
                                let action_tint = if dev { fluor::theme::fmt(fluor::theme::darkness_from_gamma2(0x20_FF_00_00)) } else { theme::RAIL_ACTIVE_COLOUR };
                                let react_tint = if dev { fluor::theme::fmt(fluor::theme::darkness_from_gamma2(0x20_00_FF_FF)) } else { theme::RAIL_ACTIVE_COLOUR };
                                // No media: the highlight's action region starts at the strip's own top — detail_h carries the wrapped action lines, so the veil grows with them.
                                let hl_actions_top = media_edges.map(|(_, b)| b).unwrap_or(y - detail_h + line_h * 0.5).max(list_top);
                                let hl_react_top = (y - line_h * 0.7).max(list_top);
                                // Each edge floored on its own (`as isize` of a row that is never negative), so a section cut at the list's edge keeps that edge's row however far the other edge has moved: the rows are rigid under the memmove.
                                // A height floored from the difference dropped the list's last row on frames where the moving edge's fraction passed the list edge's, and the memmove carried that bare row up the screen as a line (the 2026-11-21 render rig).
                                if hl_media_top > hl_meta_top {
                                    paint::fill_rect(&mut canvas, 0, hl_meta_top as isize, buf_w as isize, hl_media_top as isize - hl_meta_top as isize, meta_tint, Some(list_clip), None);
                                }
                                if hl_actions_top > hl_media_top {
                                    paint::fill_rect(&mut canvas, 0, hl_media_top as isize, buf_w as isize, hl_actions_top as isize - hl_media_top as isize, theme::RAIL_ACTIVE_COLOUR, Some(list_clip), None);
                                }
                                if hl_react_top > hl_actions_top {
                                    paint::fill_rect(&mut canvas, 0, hl_actions_top as isize, buf_w as isize, hl_react_top as isize - hl_actions_top as isize, action_tint, Some(list_clip), None);
                                }
                                if hl_bot > hl_react_top {
                                    paint::fill_rect(&mut canvas, 0, hl_react_top as isize, buf_w as isize, hl_bot as isize - hl_react_top as isize, react_tint, Some(list_clip), None);
                                }
                                // Lower strip line: the ACTION ROW — reply · edit · copy/copied · resend · delete. Conditional pills: edit only for outgoing (stub until the message-format rework), resend only for undelivered outgoing (manual re-fire on the chain), delete always (LOCAL until tombstones — fleet sync may resurrect it), reply always. Each pill stamps its own hit id with generous padding.
                                let (copy_label, copy_colour) = if self.selected_msg_copied.is_some() && self.selected_msg_copied == self.core.active_conversation.zip(sel_key).map(|(c, (ts, out))| (c, ts, out)) {
                                    (tr(Msg::CopiedPill), *theme::SEARCH_FOUND_COLOUR)
                                } else {
                                    (tr(Msg::CopyPill), *theme::COPY_PILL_COLOUR)
                                };
                                // A WAVE CARD's options (Nick 2026-09-09): wave back (place a wave to this contact) and beam back (a stub, greyed until video lands), then delete — reply/edit/copy make no sense on a wave.
                                let is_wave_row = msg.wave.is_some();
                                let mut pills: Vec<(std::borrow::Cow<'static, str>, u32, HitId)> = if is_wave_row {
                                    // PLAY IS A BUTTON ON THIS ROW (Nick 2026-09-12: "to play requires two steps and no scrolling"): select the row, then press play — the band itself never starts playback. Then wave back, beam back, export, and discard sits with delete below.
                                    let mut v: Vec<(std::borrow::Cow<'static, str>, u32, HitId)> = Vec::new();
                                    if let Some(rec) = rec_over.get(&msg.timestamp) {
                                        let (held, playing_this) = rec.file_parts().map(|(h, _, _)| (crate::storage::blob_present_or_pending(&h), self.wave_playback.is_some() && self.wave_playback_hash == Some(h))).unwrap_or((false, false));
                                        v.push((tr(if playing_this { Msg::StopPill } else if held { Msg::PlayPill } else { Msg::FetchPill }), if held { *theme::COPY_PILL_COLOUR } else { *theme::HOURGLASS_COLOUR }, (self.msg_action_base + 11)));
                                    }
                                    // Wave back needs a direct path too (Nick 2026-09-17): over the relay alone the pill is dimmed and says so.
                                    let wave_back_ok = peer.is_some_and(|c| c.validated_path.is_some_and(|(a, _)| a != crate::network::status::RELAY_ADDR));
                                    if wave_back_ok {
                                        v.push((tr(Msg::WaveBack), *theme::COPY_PILL_COLOUR, (self.msg_action_base + 6)));
                                    } else {
                                        v.push((tr(Msg::WaveBackNoPath), theme::dim_colour(*theme::LABEL_COLOUR), HIT_NONE));
                                    }
                                    v.push((tr(Msg::BeamBack), theme::dim_colour(*theme::LABEL_COLOUR), HIT_NONE));
                                    if let Some(rec) = rec_over.get(&msg.timestamp) {
                                        let held = rec.file_parts().is_some_and(|(h, _, _)| crate::storage::blob_present_or_pending(&h));
                                        if held {
                                            v.push((tr(Msg::ExportPill), *theme::SEARCH_FOUND_COLOUR, (self.msg_action_base + 7)));
                                            // The format choice, open under an Export press (slots 14..): one pill per flavour, labelled by the format's own name.
                                            if self.wave_export_choosing == Some(msg.timestamp) {
                                                for (i, f) in crate::wave::export::ExportFormat::ALL.iter().enumerate() {
                                                    v.push((std::borrow::Cow::Borrowed(f.label()), *theme::SEARCH_FOUND_COLOUR, (self.msg_action_base + 14 + i as HitId)));
                                                }
                                            }
                                        }
                                        v.push((tr(Msg::ReplicatePill), *theme::COPY_PILL_COLOUR, (self.msg_action_base + 8)));
                                    }
                                    v
                                } else {
                                    vec![(tr(Msg::ReplyPill), *theme::COPY_PILL_COLOUR, self.msg_action_base)]
                                };
                                if !is_wave_row
                                    && msg.is_outgoing
                                    && msg.file_parts()
                                        .is_none()
                                {
                                    pills.push((
                                        tr(Msg::EditPill),
                                        *theme::COPY_PILL_COLOUR,
                                        (self.msg_action_base + 1),
                                    ));
                                }
                                // Copy is for text: an attachment row's body is its visual, nothing to copy.
                                if !is_wave_row && msg.file_parts().is_none() {
                                    pills.push((copy_label, copy_colour, self.msg_copy_id));
                                }
                                if msg.is_outgoing && !msg.delivered {
                                    pills.push((
                                        tr(Msg::ResendPill),
                                        *theme::HOURGLASS_COLOUR,
                                        (self.msg_action_base + 2),
                                    ));
                                }
                                // Attachment rows: a wave recording PLAYS (blob held) or fetches; a file SAVES (blob held) or fetches. Same slot 4 — the click handler branches on wave.audio.
                                if let Some((hash, _, _)) =
                                    msg.file_parts()
                                {
                                    let held = crate::storage::blob_present_or_pending(&hash);
                                    let is_rec = msg.is_wave_recording();
                                    // Opening is a tap on the visual itself (2026-09-12); the strip's pill is the file verb: fetch it, play a standalone recording, or save it.
                                    // A held music pigeon gets PLAY/STOP in the action row itself, beside save and delete (Nick 2026-09-12: "same line as reply/save/delete") — the same glyphs the wave card's play wears.
                                    let is_music = msg.attach.is_some_and(|a| a.kind == crate::types::AttachKind::Audio) && !is_rec;
                                    if held && is_music {
                                        let playing_this = self.music_play.as_ref().is_some_and(|m| m.hash == hash && m.playing());
                                        let label = if playing_this { tr(Msg::StopPill) } else { tr(Msg::PlayPill) };
                                        pills.push((label, *theme::COPY_PILL_COLOUR, (self.msg_action_base + 9)));
                                    }
                                    let (label, colour) = if !held {
                                        (tr(Msg::FetchPill), *theme::HOURGLASS_COLOUR)
                                    } else if is_rec {
                                        (tr(Msg::PlayPill), *theme::COPY_PILL_COLOUR)
                                    } else {
                                        (tr(Msg::SavePill), *theme::SEARCH_FOUND_COLOUR)
                                    };
                                    pills.push((label, colour, (self.msg_action_base + 4)));
                                    // LOFT (Nick 2026-09-14, "keep it, but not here"): drop THIS device's copy of an incoming pigeon's bytes — the row, preview and fetch stay, and the sender's fleet holds the original. Incoming only in v1 (no custody proof exists yet for our own uploads — the device-sync phase), and never a wave recording (each fleet's archive is its own memory of the wave).
                                    if held && !msg.is_outgoing && !is_rec {
                                        pills.push((tr(Msg::LoftPill), *theme::HOURGLASS_COLOUR, (self.msg_action_base + 12)));
                                    }
                                }
                                // ★ — mark important, never prune (the retention design reads it; the glyph needs no translation).
                                {
                                    let starred = msg.star_osc > 0;
                                    pills.push(("\u{2605}".into(), if starred { *theme::SEARCH_RELAY_COLOUR } else { *theme::LABEL_COLOUR }, (self.msg_action_base + 10)));
                                }
                                let deleting =
                                    self.pending_delete.as_ref().is_some_and(|(k, _)| {
                                        Some(*k) == self.core.active_conversation.map(|id| (id, msg.timestamp, msg.is_outgoing))
                                    });
                                pills.push((
                                    tr(if deleting {
                                        Msg::DeletingPill
                                    } else if is_wave_row {
                                        Msg::DiscardPill
                                    } else {
                                        Msg::DeletePill
                                    }),
                                    *theme::ERROR_TEXT_COLOUR,
                                    (self.msg_action_base + 3),
                                ));
                                if deleting {
                                    // The feedback frame is on screen — the tick may do the heavy lift now.
                                    if let Some((_, painted)) = self.pending_delete.as_mut() {
                                        *painted = true;
                                    }
                                }
                                // ACTUAL BUTTONS (Nick 2026-09-12: "each option, like wave back, beam back, fetch, should be actual buttons"): every option is a filled pill thru the one pill renderer, tinted by its verb, a greyed one (no hit) for a stub like beam back.
                                // WRAPPED (Nick 2026-09-14, "buttons should wrap rather than going off the screen"): pills are measured into lines first, then drawn stacked UPWARD so the LAST line sits in the classic slot and earlier lines grow the strip (detail_h carries the extra thru self.sel_action_extra_h).
                                let pill_h = line_h * 0.9;
                                let pad_hit = detail_size;
                                let max_px = buf_w as f32 - pad_x;
                                let mut pill_lines: Vec<Vec<(std::borrow::Cow<'static, str>, u32, HitId, f32)>> = vec![Vec::new()];
                                let mut px_cursor = pad_x;
                                for (label, colour, hid) in pills {
                                    let style = TextStyle::new(detail_size, colour).weight(600).font("Oxanium");
                                    let w = ctx.text.measure_text(&label, &style) + pad_hit * 1.4;
                                    if px_cursor + w > max_px && !pill_lines.last().is_some_and(|l| l.is_empty()) {
                                        pill_lines.push(Vec::new());
                                        px_cursor = pad_x;
                                    }
                                    pill_lines.last_mut().expect("seeded above").push((label, colour, hid, w));
                                    px_cursor += w + pad_hit;
                                }
                                let pill_gap_v = pill_h * 0.35;
                                let n_lines = pill_lines.len();
                                self.sel_action_extra_h = (n_lines - 1) as f32 * (pill_h + pill_gap_v);
                                for (li, line) in pill_lines.into_iter().enumerate() {
                                    let ry = y - line_h * 1.4 - pill_h * 0.5 - (n_lines - 1 - li) as f32 * (pill_h + pill_gap_v);
                                    let mut px = pad_x;
                                    for (label, colour, hid, w) in line {
                                        let rect = fluor::region::Region::new(px, ry, w, pill_h);
                                        if rect.y + rect.h >= list_top && rect.y <= list_bottom {
                                            let fill = Some((theme::near_black(colour, 0.15), theme::near_black(colour, 0.3)));
                                            super::draw_stub_pill_banded(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, list_top, list_bottom, rect, &label, hid, ctx.pressed_hit, hid != HIT_NONE, fill, "Oxanium");
                                        }
                                        px += w + pad_hit;
                                    }
                                }
                                // Bottom strip line: the REACTION ROW — as many ranked glyphs as fit, our current one highlighted green (tap it again to retract; tap another to replace), then the circled "+" for anything the keyboard can type. Drawn order is snapshotted so the tap handler maps slot → glyph even as the ranking shifts.
                                let ours_now: Option<String> = raw_msgs
                                    .iter()
                                    .rev()
                                    .filter(|m| !m.deleted && m.is_outgoing)
                                    .find(|m| {
                                        m.reference
                                            == Some((crate::types::RefKind::React, msg.timestamp))
                                    })
                                    .map(|m| m.content.clone())
                                    .filter(|g| !g.is_empty());
                                let glyph_size = detail_size * 1.2;
                                let plus_r = glyph_size * 0.62;
                                let react_pill_h = line_h * 0.9;
                                let mut rx_cursor = pad_x;
                                self.react_strip_glyphs.clear();
                                for g in ranked_reactions.iter() {
                                    if self.react_strip_glyphs.len() >= 9 {
                                        break;
                                    }
                                    // DARK BUTTONS (Nick 2026-09-12, "text should be bright and colourful but the buttons should be DARK — on reactions specifically"): each glyph is a real pill in the action row's dim verb tint — cyan for react, green for the one that's ours — instead of the old full-brightness bare glyph.
                                    let verb = if ours_now.as_deref() == Some(g.as_str()) { *theme::SEARCH_FOUND_COLOUR } else { *theme::COPY_PILL_COLOUR };
                                    let style = TextStyle::new(glyph_size, verb).weight(500);
                                    let w = ctx.text.measure_text(g, &style) + pad_hit * 1.2;
                                    // Fit gate: always leave room for the circled "+" at the row's end.
                                    if rx_cursor + w + pad_hit + plus_r * 2.0 + pad_hit
                                        > buf_w as f32 - pad_x
                                    {
                                        break;
                                    }
                                    let rect = fluor::region::Region::new(rx_cursor, y - react_pill_h * 0.5, w, react_pill_h);
                                    if rect.y + rect.h >= list_top && rect.y <= list_bottom {
                                        let fill = Some((theme::near_black(verb, 0.15), theme::near_black(verb, 0.3)));
                                        super::draw_stub_pill_banded(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, list_top, list_bottom, rect, g, self.react_strip_base + self.react_strip_glyphs.len() as HitId, ctx.pressed_hit, true, fill, "Oxanium");
                                    }
                                    self.react_strip_glyphs.push(g.clone());
                                    rx_cursor += w + pad_hit;
                                }
                                // The circled "+": react with ANYTHING — arms the compose box, the system keyboard is the picker. Dim ring, bright glyph — a dark button like its siblings.
                                let plus_cx = rx_cursor + plus_r;
                                let plus_cy = y;
                                // WHY/PROOF (a rect, not the paint): its tap band, a line tall and padded round the circle (so wider than what shows), cut to the list as its paint is, claimed before it paints.
                                claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, (plus_cx - plus_r - pad_hit * 0.4) as isize, ((y - line_h * 0.5).max(list_top)) as isize, (plus_cx + plus_r + pad_hit * 0.4) as isize, ((y + line_h * 0.5).min(list_bottom)) as isize, self.react_strip_base + 9);
                                paint::draw_circle(
                                    &mut canvas,
                                    plus_cx,
                                    plus_cy,
                                    plus_r,
                                    theme::near_black(*theme::COPY_PILL_COLOUR, 0.3),
                                    Some(list_clip),
                                );
                                let plus_style =
                                    TextStyle::new(glyph_size, *theme::COPY_PILL_COLOUR)
                                        .weight(500);
                                let plus_w = ctx.text.measure_text("+", &plus_style);
                                ctx.text.draw_text_left(
                                    &mut canvas,
                                    "+",
                                    plus_cx - plus_w * 0.5,
                                    y + glyph_size * 0.35,
                                    &plus_style,
                                    Some(list_clip),
                                    None,
                                );
                                y -= detail_h;
                            }
                            // Dim outgoing until delivered; incoming always full. Self-as-contact: every message is ours (there is no other party), so everything sits on the right in the neutral grey — their_colour is already the anchor in that case, and the loopback "incoming" copy renders like a delivered outgoing.
                            let colour = if msg.is_outgoing {
                                if msg.delivered {
                                    our_colour
                                } else {
                                    theme::dim_colour(our_colour)
                                }
                            } else {
                                author_colour(msg)
                            };
                            // wave.audio rows render in Oxanium — matches the wrap-loop font so the dozenal size + ▶ glyph resolve (the default bubble font tofus both).
                            let msg_style = if msg.is_wave_recording() {
                                TextStyle::new(msg_size, colour).weight(500).font("Oxanium")
                            } else {
                                TextStyle::new(msg_size, colour).weight(500)
                            };
                            // The referenced message, resolved LIVE (so its own edits show) at HALF alpha in the REPLIER'S colour — the whole reply block is one party's utterance, so its reference line tints like its body (field ruling, 2026-08-09: the target-colour scheme made a friend's reply-to-us carry a grey reference, since our own colour is the neutral grey). Half vs full separates context from content; quarter stays the not-yet-ACKed signal. Missing target (not synced yet) renders as a bare ellipsis.
                            if let Some(t) = reply_target {
                                let ref_text = raw_msgs
                                    .iter()
                                    .find(|x| {
                                        x.timestamp == t
                                            && !x.deleted
                                            && !x.is_control()
                                            && !matches!(
                                                x.reference,
                                                Some((crate::types::RefKind::Edit, _))
                                            )
                                    })
                                    .map(|x| {
                                        // VERBATIM bytes, truncated only — no flatten, no substitution (the sender's newlines are the sender's message; the shaper renders them however it renders them).
                                        let d = body_of(x);
                                        let mut s: String = d.chars().take(48).collect();
                                        if d.chars().count() > 48 {
                                            s.push('\u{2026}');
                                        }
                                        format!("\u{00bb} {}", s)
                                    })
                                    .unwrap_or("\u{00bb} \u{2026}".to_string());
                                let ref_colour =
                                    theme::half_colour(if msg.is_outgoing || is_self_contact {
                                        our_colour
                                    } else {
                                        their_colour
                                    });
                                let ref_style = TextStyle::new(msg_size, ref_colour).weight(500);
                                let ref_y = y - react_off - lines.len() as f32 * intra;
                                if msg.is_outgoing || is_self_contact {
                                    ctx.text.draw_text_right(
                                        &mut canvas,
                                        &ref_text,
                                        buf_w as f32 - pad_x,
                                        ref_y,
                                        &ref_style,
                                        Some(list_clip),
                                        None,
                                    );
                                } else {
                                    ctx.text.draw_text_left(
                                        &mut canvas,
                                        &ref_text,
                                        pad_x,
                                        ref_y,
                                        &ref_style,
                                        Some(list_clip),
                                        None,
                                    );
                                }
                            }
                            // The AUTHOR line of an incoming group row (docs/molecules.md §10.5): the member's name in their colour, one line above the body (above the reply reference when both exist), left-aligned like the body it names.
                            if let Some(name) = author.as_ref() {
                                let reply_off = if reply_target.is_some() { intra } else { 0.0 };
                                let auth_y = y - react_off - lines.len() as f32 * intra - reply_off;
                                let auth_style = TextStyle::new(msg_size * 0.85, colour).weight(700).font("Oxanium");
                                ctx.text.draw_text_left(&mut canvas, name, pad_x, auth_y, &auth_style, Some(list_clip), None);
                            }
                            // Link projection: map validated marks onto the wrapped lines (each line = a contiguous source slice). Only when the drawn body IS the content (attachment/summary bodies differ, and their marks were never minted anyway).
                            let line_starts = if !msg.marks.is_empty() && body_of(msg) == msg.content {
                                super::line_source_starts(&msg.content, lines)
                            } else {
                                None
                            };
                            // ── WAVE CARD ── one event per wave: the header line, then (for a live wave) the waveform band that IS the seek bar. The recording row referencing this wave folds in here; until it lands the band says so.
                            let wave_slot = (n - 1 - vi) % super::MSG_HIT_SPAN as usize;
                            if let Some(w) = msg.wave {
                                let right_aligned = msg.is_outgoing || is_self_contact;
                                let hy = y - react_off - wave_band_h;
                                // THE WAVE IS THE ROW (Nick 2026-09-12: "only the wave itself should show when not selected"): the header line (☎ wave · duration) and the play glyph draw only while this row is selected; unselected, the band alone. A wave with no band (missed, declined, rejected) keeps its one-line header, or the row would be empty.
                                let wave_selected = sel_key.is_some_and(|(ts, out)| msg.timestamp == ts && msg.is_outgoing == out);
                                let show_head = !lines.is_empty();
                                // A rejected wave reads SMALL: it is a record for you, never a fuss.
                                let head_size = if w.outcome == crate::types::WaveOutcome::Rejected { msg_size * 0.75 } else { msg_size };
                                let head_style = TextStyle::new(head_size, colour).weight(500).font("Oxanium");
                                let head = lines.first().cloned().unwrap_or_default();
                                if show_head && right_aligned {
                                    ctx.text.draw_text_right(&mut canvas, &head, buf_w as f32 - pad_x, hy, &head_style, Some(list_clip), None);
                                } else if show_head {
                                    ctx.text.draw_text_left(&mut canvas, &head, pad_x, hy, &head_style, Some(list_clip), None);
                                }
                                if wave_band_h > 0.0 {
                                    let bx0 = pad_x;
                                    let bx1 = buf_w as f32 - pad_x;
                                    // The band spans its two lines from divider to divider: the row's top (the divider above) to the divider below, less a hair each side so the crests never touch the hairlines.
                                    let by0 = if show_head { hy + msg_size * 0.7 } else { y - react_off - wave_band_h - msg_size * 0.5 + hairline_px(ctx.viewport.ru) * 2.0 };
                                    let by1 = y - react_off + msg_size * 0.8 - hairline_px(ctx.viewport.ru) * 2.0;
                                    // No play glyph on the band (2026-09-12: play is a button on the action row; a tap on the band selects the row and nothing more). The band's left edge is the waveform's start.
                                    let glyph_x1 = bx0;
                                    let bcy = (by0 + by1) * 0.5;
                                    let half = (by1 - by0) * 0.5;
                                    let hair = hairline_px(ctx.viewport.ru);
                                    let dim = theme::dim_colour(colour);
                                    let small = TextStyle::new(msg_size * 0.8, dim).weight(500).font("Oxanium");
                                    match rec_over.get(&msg.timestamp).copied() {
                                        None => {
                                            // The keep transcode is still running (or the recording never reached this device): say so where the waveform will be.
                                            ctx.text.draw_text_left(&mut canvas, &tr(Msg::WaveKeeping), glyph_x1, bcy + msg_size * 0.35, &small, Some(list_clip), None);
                                        }
                                        Some(rec) => {
                                            let hash = rec.file_parts().map(|(h, _, _)| h).unwrap_or([0u8; 32]);
                                            let held = crate::storage::blob_present(&hash);
                                            let playing = self.wave_playback.is_some() && self.wave_playback_hash == Some(hash);
                                            // ENVELOPE SOURCES (the wave.env exchange, 2026-09-12): each half of the card comes from that party's OWN shared 3-channel tensor — ours from our blob, theirs from theirs — and a side whose blob hasn't landed (or was never minted: short waves) derives from the held audio, one decode, off-thread. Nothing reads the container's header any more.
                                            let (env_ours_h, env_theirs_h) = env_over.get(&msg.timestamp).copied().unwrap_or((None, None));
                                            let total_slots = if playing { self.wave_playback.as_ref().map(|h| h.total).unwrap_or(0) } else { w.secs as usize * 100 };
                                            let scrub = self.wave_scrub.filter(|s| s.band.hash == hash).map(|s| s.frac);
                                            let frac: Option<f32> = scrub.or_else(|| {
                                                playing.then(|| self.wave_playback.as_ref().map(|h| frac_of(h.position() as u64, h.total as u64)).unwrap_or(0.0))
                                            });
                                            let wx0 = glyph_x1;
                                            let cols = (bx1 - wx0).max(1.0) as usize; // WHY/PROOF: a bubble squeezed to nothing still gets one column of waveform, never a zero-width fold that divides by its columns
                                            let played_cols = frac.map(|f| (f * cols as f32) as usize).unwrap_or(0);
                                            // Loads on the render edge, one per hash: an env blob parses in the worker (vec of one); the audio derive decodes once and yields every channel. A far blob not yet held is queued for one fetch.
                                            if let Some(seed) = messenger_root {
                                                if self.wave_env_tx.is_none() {
                                                    let (tx, rx) = std::sync::mpsc::channel();
                                                    self.wave_env_tx = Some(tx);
                                                    self.wave_env_rx = Some(rx);
                                                }
                                                let tx0 = self.wave_env_tx.as_ref().unwrap().clone();
                                                let wake0 = self.core.event_proxy.clone();
                                                for eh in [env_ours_h, env_theirs_h].into_iter().flatten() {
                                                    if self.wave_env.contains_key(&eh) || self.wave_env_pending.contains(&eh) {
                                                        continue;
                                                    }
                                                    // Tri-state on purpose: a pending probe is neither a load nor a fetch want — the tick comes back once it lands.
                                                    let known = crate::storage::blob_present_known(&eh);
                                                    if known == Some(true) {
                                                        self.wave_env_pending.insert(eh);
                                                        let (tx, wake) = (tx0.clone(), wake0.clone());
                                                        crate::log_err!(std::thread::Builder::new().name("wave-env".into()).spawn(move || {
                                                            let res = crate::storage::blob_load(&seed, &eh).and_then(|b| crate::wave::wave_env::read(&b)).map(|e| vec![e]);
                                                            crate::log_err!(tx.send((eh, res)), "hand a wave envelope to the UI");
                                                            if let Some(wk) = wake.as_ref() {
                                                                wake_ui(wk);
                                                            }
                                                        }), "spawn the wave envelope reader");
                                                    } else if known == Some(false) {
                                                        if let Some(id) = self.core.active_conversation {
                                                            self.wave_env_wants.push((id, eh));
                                                        }
                                                    }
                                                }
                                                let side_unresolvable = |h: Option<[u8; 32]>| h.is_none_or(|x| crate::storage::blob_present_known(&x) == Some(false));
                                                if held && !self.wave_env.contains_key(&hash) && !self.wave_env_pending.contains(&hash) && (side_unresolvable(env_ours_h) || side_unresolvable(env_theirs_h)) {
                                                    self.wave_env_pending.insert(hash);
                                                    let (tx, wake) = (tx0.clone(), wake0.clone());
                                                    crate::log_err!(std::thread::Builder::new().name("wave-env-derive".into()).spawn(move || {
                                                        let res = crate::storage::blob_load(&seed, &hash).and_then(|b| crate::wave::record::envelopes_from_blob(&b));
                                                        crate::log_err!(tx.send((hash, res)), "hand derived wave envelopes to the UI");
                                                        if let Some(wk) = wake.as_ref() {
                                                            wake_ui(wk);
                                                        }
                                                    }), "spawn the wave envelope deriver");
                                                }
                                            }
                                            // Resolve each party: their own blob first, the audio-derived channel second (0 = us/mic, 1 = them/wire).
                                            let resolve = |blob_h: Option<[u8; 32]>, chn: usize| -> Option<([u8; 32], usize, std::sync::Arc<crate::wave::wave_env::WaveEnv>)> {
                                                if let Some(h) = blob_h {
                                                    if let Some(Some(v)) = self.wave_env.get(&h) {
                                                        if let Some(e) = v.first() {
                                                            return Some((h, 0, e.clone()));
                                                        }
                                                    }
                                                }
                                                if let Some(Some(v)) = self.wave_env.get(&hash) {
                                                    if let Some(e) = v.get(chn) { // WHY/PROOF: channel count comes from the envelope blob — file data
                                                        return Some((hash, chn, e.clone()));
                                                    }
                                                }
                                                None
                                            };
                                            let sides = [(resolve(env_ours_h, 0), false), (resolve(env_theirs_h, 1), true)];
                                            // No waveform for either side (neither party's envelope is held, and this build cannot derive one from the recording: ferros has no Opus decoder): the band says what the row is, dimmed, rather than stand empty.
                                            // Until 2026-11-21 such a band showed nothing but its faint centre line (the Pro: a blank band in a conversation).
                                            if sides.iter().all(|(s, _)| s.is_none()) && !show_head {
                                                ctx.text.draw_text_left(&mut canvas, &super::wave_ui::wave_header(w), glyph_x1, bcy + msg_size * 0.35, &small, Some(list_clip), None);
                                            }
                                            // THE CUMULATIVE STACK WITH OPACITY CONTRIBUTIONS (Nick 2026-09-12): wave_fold_coverage lands every bin in one column at its own height and tracks per-row coverage; the draw is one solid run plus a graded contour. Height reference −12 dBFS; the played/unplayed split rides the colour.
                                            const WAVE_FULL_HEIGHT_AMP: f32 = 0.25;
                                            let rows = half as usize;
                                            for (src, up) in sides {
                                                let Some((src_h, src_ch, e)) = src else { continue };
                                                if rows == 0 {
                                                    continue;
                                                }
                                                let key = (src_h, src_ch, cols, rows);
                                                let bars: std::rc::Rc<(Vec<f32>, Vec<u32>)> = {
                                                    let hit = self.wave_fold_cache.borrow().get(&key).cloned();
                                                    match hit {
                                                        Some(a) => a,
                                                        None => {
                                                            let a = std::rc::Rc::new((wave_fold_coverage(&e, cols, rows, WAVE_FULL_HEIGHT_AMP), wave_fold_colours(&e, cols)));
                                                            let mut cache = self.wave_fold_cache.borrow_mut();
                                                            if cache.len() >= 128 {
                                                                cache.clear();
                                                            }
                                                            cache.insert(key, a.clone());
                                                            a
                                                        }
                                                    }
                                                };
                                                let (cov, band_cols) = &*bars;
                                                let darker = |c: u32| {
                                                    let (a, d) = (c & 0xFF00_0000, c & 0x00FF_FFFF);
                                                    let dk = |dark: u32| (255 + dark) / 2;
                                                    a | (dk((d >> 16) & 0xFF) << 16) | (dk((d >> 8) & 0xFF) << 8) | dk(d & 0xFF)
                                                };
                                                let colour_of = move |px: usize| if held && frac.is_some() && px < played_cols { band_cols[px] } else { darker(band_cols[px]) };
                                                wave_draw_coverage(&mut canvas, cov, cols, rows, wx0, bcy, up, &colour_of, list_top, list_bottom, Some(list_clip));
                                            }
                                            // Centreline hairline, then the playhead.
                                            if bcy > list_top && bcy < list_bottom {
                                                paint::fill_rect(&mut canvas, wx0 as isize, bcy as isize, (bx1 - wx0) as isize, hair as isize, dim, Some(list_clip), None);
                                            }
                                            if let Some(f) = frac {
                                                let px = wx0 + f * (bx1 - wx0);
                                                let (py0, py1) = (by0.max(list_top), by1.min(list_bottom));
                                                if py1 > py0 {
                                                    paint::fill_rect(&mut canvas, px as isize, py0 as isize, hair.ceil() as isize, py1 as isize - py0 as isize, *theme::CONTACT_NAME_COLOUR, Some(list_clip), None);
                                                }
                                                // Elapsed / total beside the header, on the side the header left free.
                                                let pos_secs = (f * total_slots as f32 / 100.0) as i64;
                                                let pos_s = super::wave_ui::fmt_duration_secs(pos_secs);
                                                let tot_s = super::wave_ui::fmt_duration_secs((total_slots / 100) as i64);
                                                let pos_label = tr(Msg::WavePos { pos: &pos_s, total: &tot_s });
                                                if right_aligned {
                                                    ctx.text.draw_text_left(&mut canvas, &pos_label, pad_x, hy, &small, Some(list_clip), None);
                                                } else {
                                                    ctx.text.draw_text_right(&mut canvas, &pos_label, buf_w as f32 - pad_x, hy, &small, Some(list_clip), None);
                                                }
                                            }
                                            // Hand the band to the input path (slot-indexed beside the row hit).
                                            if wave_slot < self.msg_wave_bands.len() {
                                                self.msg_wave_bands[wave_slot] = Some(super::WaveBand { hash, held, selected: wave_selected, x0: bx0, glyph_x1, x1: bx1, y0: by0.max(list_top), y1: by1.min(list_bottom), total: total_slots });
                                            }
                                        }
                                    }
                                }
                            }
                            // IMAGE PREVIEW BAND: the row's micro thumb (gamma-2 VSF RGB, ≤24 px) drawn above the pill, aspect-preserved, on the bubble's side. Nearest-neighbour up-scale — this is the before-any-fetch tier; the preview blob replaces it when held (Phase 2).
                            if img_lines > 0 {
                                let micro_px = if decoded.is_none() { crate::types::parse_micro_image(&msg.preview).map(|(w, h, px)| (w, h, crate::ui::attach_preview::micro_to_display(px))) } else { None };
                                let picture: Option<(usize, usize, std::borrow::Cow<Vec<Px>>)> = match (decoded, micro_px) {
                                    (Some((w, h, px)), _) => Some((w, h, std::borrow::Cow::Borrowed(px))),
                                    (None, Some((w, h, px))) => Some((w, h, std::borrow::Cow::Owned(px))),
                                    _ => None,
                                };
                                let hash_of_row: [u8; 32] = msg.file_parts().map(|(h, _, _)| h).unwrap_or([0u8; 32]);
                                if let Some((tw, th, pixels)) = picture {
                                    // A picture row has no body text (the picture IS the row), so the band anchors straight off the baseline with symmetric insets — the text-row offset left dead padding under every image (Nick 2026-09-12, same fix as the audio band).
                                    let reply_off = if reply_target.is_some() { intra } else { 0.0 };
                                    let pad_v = msg_size * 0.35;
                                    let band_bot = y - react_off - reply_off - pad_v;
                                    let band_top = y - react_off - reply_off - img_band_h + pad_v;
                                    let bh = (band_bot - band_top).max(1.0); // WHY/PROOF: the picture band divides the image's fit by its height, and a squeezed row can leave it none
                                    let aspect = msg.attach.and_then(|a| a.dims).map_or(tw as f32 / th as f32, |(w, h): (u32, u32)| w as f32 / h.max(1) as f32); // WHY/PROOF: dims are the SENDER's claim — a 0 height would make an infinite aspect and a band of zero height
                                    let avail = buf_w as f32 - pad_x * 2.0;
                                    let bw = (bh * aspect).min(avail);
                                    let bh = if bw < bh * aspect { bw / aspect } else { bh };
                                    let right_aligned = msg.is_outgoing || is_self_contact;
                                    let cx = if right_aligned { buf_w as f32 - pad_x - bw * 0.5 } else { pad_x + bw * 0.5 };
                                    let cy = band_bot - bh * 0.5;
                                    if cy + bh * 0.5 >= list_top && cy - bh * 0.5 <= list_bottom {
                                        // A PIGEON IN FLIGHT FILLS IN (Nick 2026-09-14): an outgoing picture still being sent shows only the slice that has gone — the preview wipes in from the left as the chunks land, the rest of the band stays bare until it does.
                                        let send_frac = if msg.is_outgoing && !self.core.attach_confirmed.contains(&hash_of_row) {
                                            blob_send_frac(&self.core.attach_progress, self.core.attach_send_total.get(&hash_of_row).copied(), &hash_of_row)
                                        } else {
                                            None
                                        };
                                        let clip = match send_frac {
                                            Some(f) if f < 1.0 => fluor::paint::Clip::new(list_clip.x_start, list_clip.y_start, ((cx - bw * 0.5 + bw * f) as usize).min(list_clip.x_end), list_clip.y_end),
                                            _ => list_clip,
                                        };
                                        paint::draw_image(&mut canvas, &pixels, tw, th, cx, cy, bw, bh, Some(clip));
                                    }
                                    // The picture is its own tap target: inside opens the viewer, the rest of the row opens the actions.
                                    if let (Some(a), Some((hash, _, _))) = (msg.attach, msg.file_parts()) {
                                        let slot = (n - 1 - vi) % super::MSG_HIT_SPAN as usize;
                                        if slot < self.msg_attach_visuals.len() {
                                            self.msg_attach_visuals[slot] = Some(super::AttachVisual { hash, held: crate::storage::blob_present_or_pending(&hash), kind: a.kind, x0: cx - bw * 0.5, x1: cx + bw * 0.5, y0: (cy - bh * 0.5).max(list_top), y1: (cy + bh * 0.5).min(list_bottom) });
                                        }
                                    }
                                }
                            }
                            // PIGEONS CARRYING WAVES (Nick 2026-09-12): a dropped song's row IS its waveform — the same three-pyramid tensor and cumulative stack a wave card runs, derived off-thread from the held audio thru symphonia; L up, R down, the row's colour.
                            if audio_lines > 0 {
                                if let Some((ahash, _, _)) = msg.file_parts() {
                                    if !self.wave_env.contains_key(&ahash) && !self.wave_env_pending.contains(&ahash) {
                                        if let Some(seed) = messenger_root {
                                            if self.wave_env_tx.is_none() {
                                                let (tx, rx) = std::sync::mpsc::channel();
                                                self.wave_env_tx = Some(tx);
                                                self.wave_env_rx = Some(rx);
                                            }
                                            self.wave_env_pending.insert(ahash);
                                            let tx = self.wave_env_tx.as_ref().unwrap().clone();
                                            let wake = self.core.event_proxy.clone();
                                            crate::log_err!(std::thread::Builder::new().name("music-env".into()).spawn(move || {
                                                // The poison mark (storage::decode_mark): a song whose decode ended the process last launch is not decoded again, since this row is re-rendered at every start (the UPW-004 crash-loop shape).
                                                let res = if crate::storage::decode_poisoned(&ahash) {
                                                    crate::logf!("music: envelope decode of {}… skipped — a previous decode of this row did not finish (poison mark)", hex::encode(&ahash[..4]));
                                                    None
                                                } else {
                                                    let marked = crate::storage::decode_mark(&ahash);
                                                    let res = crate::storage::blob_load(&seed, &ahash).and_then(|b| crate::wave::music::envelopes_from_music(&b));
                                                    if marked {
                                                        crate::storage::decode_clear(&ahash);
                                                    }
                                                    res
                                                };
                                                crate::log_err!(tx.send((ahash, res)), "hand music envelopes to the UI");
                                                if let Some(wk) = wake.as_ref() {
                                                    wake_ui(wk);
                                                }
                                            }), "spawn the music envelope reader");
                                        }
                                    }
                                    if let Some(Some(envs)) = self.wave_env.get(&ahash).cloned() {
                                        // An audio row has no body text (the waveform IS the row), so the band anchors straight off the baseline with symmetric insets — the old text-row offset pushed it out of its box (Nick 2026-09-12).
                                        let pad_v = msg_size * 0.1;
                                        let band_bot = y - react_off - pad_v;
                                        let band_top = y - react_off - audio_band_h + pad_v;
                                        let (wx0, wx1) = (pad_x, buf_w as f32 - pad_x);
                                        let bcy = (band_top + band_bot) * 0.5;
                                        let half = (band_bot - band_top).max(2.0) * 0.5;
                                        let cols = (wx1 - wx0).max(1.0) as usize; // WHY/PROOF: as above, one column at least
                                        let rows = half as usize;
                                        let mfrac = self.music_play.as_ref().filter(|m| m.hash == ahash && m.playing()).map(|m| m.frac());
                                        // Playhead while playing.
                                        if let Some(f) = mfrac {
                                            let phx = wx0 + f * (wx1 - wx0);
                                            let (py0, py1) = (band_top.max(list_top), band_bot.min(list_bottom));
                                            if py1 > py0 {
                                                paint::fill_rect(&mut canvas, phx as isize, py0 as isize, 0, py1 as isize - py0 as isize, *theme::CONTACT_NAME_COLOUR, Some(list_clip), None);
                                            }
                                        }
                                        let played_cols = mfrac.map(|f| (f * cols as f32) as usize).unwrap_or(0);
                                        // WHY: a pigeon whose blob has not landed has no envelopes yet.
                                        // PROOF: the far channel's index is then 0, which `envs.get` answers with nothing — a plain subtraction would wrap to usize::MAX.
                                        let last = envs.len().saturating_sub(1);
                                        for (chn, up) in [(0usize, true), (last, false)] {
                                            let Some(e) = envs.get(chn) else { continue };
                                            if rows == 0 {
                                                continue;
                                            }
                                            let key = (ahash, chn + 4, cols, rows);
                                            // A song's height reference is its OWN peak column (full power = full band); the absolute wave reference told us only that masters are loud.
                                            let ref_amp = (e.peak_q48[0] as f32 * (1.0 / (1u64 << 48) as f32)).sqrt().max(1e-6); // WHY/PROOF: a silent song's peak is 0, and every column height divides by it
                                            let bars: std::rc::Rc<(Vec<f32>, Vec<u32>)> = {
                                                let hit = self.wave_fold_cache.borrow().get(&key).cloned();
                                                match hit {
                                                    Some(a) => a,
                                                    None => {
                                                        let a = std::rc::Rc::new((wave_fold_coverage(e, cols, rows, ref_amp), wave_fold_colours(e, cols)));
                                                        let mut cache = self.wave_fold_cache.borrow_mut();
                                                        if cache.len() >= 128 {
                                                            cache.clear();
                                                        }
                                                        cache.insert(key, a.clone());
                                                        a
                                                    }
                                                }
                                            };
                                            // Bright when idle (Nick: "when not playing always shows bright"); playing splits played bright / rest half. Hue is the AGB spectral balance of the three voice bands.
                                            let (cov, band_cols) = &*bars;
                                            let darker = |c: u32| {
                                                let (a, d) = (c & 0xFF00_0000, c & 0x00FF_FFFF);
                                                let dk = |dark: u32| (255 + dark) / 2;
                                                a | (dk((d >> 16) & 0xFF) << 16) | (dk((d >> 8) & 0xFF) << 8) | dk(d & 0xFF)
                                            };
                                            let playing = mfrac.is_some();
                                            let colour_of = move |px: usize| if !playing || px < played_cols { band_cols[px] } else { darker(band_cols[px]) };
                                            wave_draw_coverage(&mut canvas, cov, cols, rows, wx0, bcy, up, &colour_of, list_top, list_bottom, Some(list_clip));
                                        }
                                        if bcy > list_top && bcy < list_bottom {
                                            paint::fill_rect(&mut canvas, wx0 as isize, bcy as isize, (wx1 - wx0) as isize, 0, theme::dim_colour(colour), Some(list_clip), None);
                                        }
                                        // The band is the row's visual: the driver routes its taps (options / the play twelfth / seek-while-playing).
                                        if let Some(a) = msg.attach {
                                            let slot = (n - 1 - vi) % super::MSG_HIT_SPAN as usize;
                                            if slot < self.msg_attach_visuals.len() {
                                                self.msg_attach_visuals[slot] = Some(super::AttachVisual { hash: ahash, held: true, kind: a.kind, x0: wx0, x1: wx1, y0: band_top.max(list_top), y1: band_bot.min(list_bottom) });
                                            }
                                        }
                                    }
                                }
                            }
                            // A code or text row's preview lines are its visual: the body rect opens the reader, the margins open the actions.
                            if let (Some(a), Some((hash, _, _))) = (msg.attach, msg.file_parts()) {
                                if super::is_file_tile(msg) && (a.kind.is_text() || super::is_tuhinga_named(a.kind, &msg.file_parts().map(|(_, n, _)| n).unwrap_or_default())) && !lines.is_empty() {
                                    let slot = (n - 1 - vi) % super::MSG_HIT_SPAN as usize;
                                    let top = y - react_off - (lines.len() - 1) as f32 * intra - msg_size * 0.6;
                                    let bot = y - react_off + msg_size * 0.6;
                                    if slot < self.msg_attach_visuals.len() {
                                        self.msg_attach_visuals[slot] = Some(super::AttachVisual { hash, held: crate::storage::blob_present_or_pending(&hash), kind: a.kind, x0: pad_x, x1: buf_w as f32 - pad_x, y0: top.max(list_top), y1: bot.min(list_bottom) });
                                    }
                                }
                            }
                            static NO_LINES: Vec<String> = Vec::new();
                            let body_lines: &Vec<String> = if msg.wave.is_some() { &NO_LINES } else { lines };
                            // THE DELIVERY RING on our own rows, in the right margin beside the last line: one equal segment per person in join order, clockwise from 12 o'clock (Nick 2026-11-19: "unsent, black, sent, whatever the bright version of their colour is").
                            // A wedge nobody holds yet is solid BLACK, with no rim in anyone's colour, so a waiting wedge never reads like a held one; a person's wedge goes to the BRIGHT version of their colour once they hold the row (that member's ACK in a group, the friend's fleet ACK in a pair).
                            // Our own wedge is black until our FLEET holds the row (a sibling has it, or the friend's ACK, which outranks it), then our own colour, self's grey (Nick 2026-11-20: "it turns my slice my grey colour"); in a fleet of one it is our colour at once, since this device is the whole fleet.
                            // Rows from before the ring (delivered, but no per-member record) read as held by everyone.
                            if msg.is_outgoing && !msg.deleted && !msg.is_control() && !body_lines.is_empty() && !ring_parties.is_empty() {
                                let r = (pad_x * 0.28).min(msg_size * 0.3).max(3.0);
                                let stroke = (r * 0.42).max(1.5);
                                let gap = stroke * 0.9;
                                let wedges: Vec<u32> = ring_parties
                                    .iter()
                                    .map(|p| {
                                        let (lit, held) = if *p == ring_us {
                                            (self_colour(), msg.delivered || msg.replicated || ring_fleet_of_one)
                                        } else {
                                            let d = relationship_digest(p, &our_handle_hash);
                                            (party_colour_bright(&d), msg.delivered || msg.delivered_to.binary_search(p).is_ok())
                                        };
                                        if held { lit } else { *theme::RING_WAITING_COLOUR }
                                    })
                                    .collect();
                                let (cx, cy) = (buf_w as f32 - pad_x * 0.5, y - react_off);
                                paint::draw_ring_segments(&mut canvas, cx, cy, r, stroke, gap, &wedges, Some(list_clip));
                            }
                            // A FILE TILE: the name, the size and a text file's first lines in light text on a dark panel, a page icon with the extension beside them (owner 2026-12-16: an icon look, and "always dark background with light text").
                            // Front to back: the text and the icon first, the panel under them last.
                            let body_lines: &Vec<String> = if super::is_file_tile(msg) && body_lines.len() > 1 {
                                let (icon_h, icon_w) = super::file_tile_icon(msg_size);
                                let pad = super::file_tile_pad(msg_size);
                                let name_style = TextStyle::new(msg_size, *theme::CONTACT_NAME_COLOUR).weight(500);
                                let size_style = TextStyle::new(msg_size * 0.8, *theme::LABEL_COLOUR).weight(500).font("Oxanium");
                                let peek_style = TextStyle::new(msg_size * 0.8, *theme::CONTACT_NAME_COLOUR).weight(400);
                                // The name wraps like any body; the size is the first line after it that the body's own second line starts (the wrap keeps hard breaks, so the count of name lines is the lines less the size and the preview).
                                let peek_n = msg.attach.filter(|_| super::tile_has_lines(msg)).map_or(0, |_| String::from_utf8_lossy(&msg.preview).lines().filter(|l| !l.trim().is_empty()).take(3).count());
                                let style_of = |k: usize| {
                                    // WHY the comparison: a preview line that wrapped makes more drawn lines than `peek_n`; the name is then counted short, and at worst a name line draws in the size's style, never out of bounds.
                                    let after_name = body_lines.len() - k;
                                    if after_name <= peek_n { &peek_style } else if after_name == peek_n + 1 { &size_style } else { &name_style }
                                };
                                // The algorithm: the panel is as wide as its widest line.
                                let text_w = body_lines.iter().enumerate().map(|(k, l)| ctx.text.measure_text(l, style_of(k))).fold(0f32, f32::max);
                                let block_w = icon_w + pad * 3. + text_w;
                                let x0 = if msg.is_outgoing || is_self_contact { buf_w as f32 - pad_x - block_w } else { pad_x };
                                let first_ly = y - react_off - (body_lines.len() - 1) as f32 * intra;
                                let (top, bot) = (first_ly - msg_size * 0.75, y - react_off + msg_size * 0.75);
                                for (k, line) in body_lines.iter().enumerate() {
                                    ctx.text.draw_text_left(&mut canvas, line, x0 + pad * 2. + icon_w, first_ly + k as f32 * intra, style_of(k), Some(list_clip), None);
                                }
                                // The page: an outline with its corner folded, the extension written on it.
                                let (ix, iy) = (x0 + pad, first_ly + intra * 0.5 - icon_h * 0.5);
                                let stroke = hairline_px(ctx.viewport.ru) * 2.;
                                let ext = msg.file_parts().and_then(|(_, n, _)| n.rsplit_once('.').map(|(_, e)| e.chars().take(4).collect::<String>().to_uppercase())).unwrap_or_default();
                                let ext_style = TextStyle::new(icon_w * 0.34, *theme::CONTACT_NAME_COLOUR).weight(700).font("Oxanium");
                                ctx.text.draw_text_center(&mut canvas, &ext, ix + icon_w * 0.5, iy + icon_h * 0.62, &ext_style, Some(list_clip), None);
                                let fold = icon_w * 0.3;
                                paint::stroke_rect(&mut canvas, (ix + icon_w - fold) as isize, iy as isize, fold as isize, fold as isize, stroke as isize, *theme::CONTACT_NAME_COLOUR, Some(list_clip), None);
                                paint::stroke_rect(&mut canvas, ix as isize, iy as isize, icon_w as isize, icon_h as isize, stroke as isize, *theme::CONTACT_NAME_COLOUR, Some(list_clip), None);
                                paint::stroke_rect(&mut canvas, x0 as isize, top as isize, block_w as isize, (bot - top) as isize, hairline_px(ctx.viewport.ru) as isize, theme::VERSION_COLOUR, Some(list_clip), None);
                                paint::fill_rect(&mut canvas, x0 as isize, top as isize, block_w as isize, (bot - top) as isize, *theme::VIEWER_BG_COLOUR, Some(list_clip), None);
                                &NO_LINES
                            } else {
                                body_lines
                            };
                            for (k, line) in body_lines.iter().enumerate() {
                                let ly = y - react_off - (lines.len() - 1 - k) as f32 * intra;
                                let right_aligned = msg.is_outgoing || is_self_contact;
                                // Which marks intersect this line's source range?
                                let segs: Vec<(usize, usize, Option<&str>)> = match line_starts.as_ref() {
                                    Some(starts) => {
                                        let ls = starts[k];
                                        let le = ls + line.len();
                                        let mut cuts: Vec<(usize, usize, Option<&str>)> = Vec::new();
                                        let mut cur = 0usize; // byte offset within the LINE
                                        for m in &msg.marks {
                                            let s0 = m.start.max(ls);
                                            let s1 = (m.start + m.len).min(le);
                                            if s0 >= s1 {
                                                continue;
                                            }
                                            if s0 - ls > cur {
                                                cuts.push((cur, s0 - ls, None));
                                            }
                                            cuts.push((s0 - ls, s1 - ls, Some(m.dest.as_str())));
                                            cur = s1 - ls;
                                        }
                                        if cuts.is_empty() {
                                            Vec::new()
                                        } else {
                                            if cur < line.len() {
                                                cuts.push((cur, line.len(), None));
                                            }
                                            cuts
                                        }
                                    }
                                    None => Vec::new(),
                                };
                                if segs.is_empty() {
                                    if right_aligned {
                                        ctx.text.draw_text_right(
                                            &mut canvas,
                                            line,
                                            buf_w as f32 - pad_x,
                                            ly,
                                            &msg_style,
                                            Some(list_clip),
                                            None,
                                        );
                                    } else {
                                        ctx.text.draw_text_left(
                                            &mut canvas,
                                            line,
                                            pad_x,
                                            ly,
                                            &msg_style,
                                            Some(list_clip),
                                            None,
                                        );
                                    }
                                    continue;
                                }
                                // Segmented draw: link runs in LINK_COLOUR with an underline hairline + a tap rect; plain runs in the bubble style. Right-aligned lines anchor at (right − full width) so segments flow left→right identically.
                                let link_style = TextStyle::new(msg_size, *theme::LINK_PURPLE).weight(700);
                                let mut x = if right_aligned {
                                    buf_w as f32 - pad_x - ctx.text.measure_text(line, &msg_style)
                                } else {
                                    pad_x
                                };
                                for (b0, b1, dest) in segs {
                                    let run = &line[b0..b1];
                                    let style = if dest.is_some() { &link_style } else { &msg_style };
                                    let drawn = ctx.text.draw_text_left(
                                        &mut canvas,
                                        run,
                                        x,
                                        ly,
                                        style,
                                        Some(list_clip),
                                        None,
                                    );
                                    // A run outside a frame drawn in part is culled before it is shaped and reports no width; its link's tap target and the runs after it still need it, so it is measured.
                                    let w = if drawn == 0.0 && !run.is_empty() { ctx.text.measure_text(run, style) } else { drawn };
                                    if let Some(d) = dest {
                                        // Underline: one ru hairline just under the run, and the tap target (collected here, dispatched in driver — a tap inside opens the consent dialog).
                                        // Where the run sits, cut at the list like the run itself: an underline held at the list's floor stood still while the rows moved under the memmove.
                                        let uy = ly + msg_size * 0.55;
                                        if uy > list_top && uy < list_bottom {
                                            paint::fill_rect(
                                                &mut canvas,
                                                x as isize,
                                                uy as isize,
                                                w as isize,
                                                hairline_px(ctx.viewport.ru) as isize,
                                                *theme::LINK_PURPLE,
                                                Some(list_clip),
                                                None,
                                            );
                                        }
                                        if self.link_consent.is_none() {
                                            self.msg_link_hits.push((
                                                x,
                                                ly - msg_size * 0.6,
                                                x + w,
                                                ly + msg_size * 0.7,
                                                d.to_string(),
                                            ));
                                        }
                                    }
                                    x += w;
                                }
                            }
                            // The reaction line: theirs then ours under the bubble, EACH GLYPH IN ITS REACTOR'S COLOUR at half alpha (the reference treatment — and the emoji rasterize thru the style tint, so grey made every reaction read as nobody's). Bubble-side aligned; attribution words live in the details strip meta.
                            if let Some((r_theirs, r_ours)) = reactions.as_ref() {
                                let r_sz = msg_size * 0.8;
                                let r_gap = r_sz * 0.6;
                                let their_style =
                                    TextStyle::new(r_sz, theme::half_colour(their_colour))
                                        .weight(500);
                                let our_style =
                                    TextStyle::new(r_sz, theme::half_colour(our_colour))
                                        .weight(500);
                                if msg.is_outgoing || is_self_contact {
                                    let mut right_x = buf_w as f32 - pad_x;
                                    if let Some(o) = r_ours {
                                        ctx.text.draw_text_right(
                                            &mut canvas,
                                            o,
                                            right_x,
                                            y,
                                            &our_style,
                                            Some(list_clip),
                                            None,
                                        );
                                        right_x -= ctx.text.measure_text(o, &our_style) + r_gap;
                                    }
                                    if let Some(t) = r_theirs {
                                        ctx.text.draw_text_right(
                                            &mut canvas,
                                            t,
                                            right_x,
                                            y,
                                            &their_style,
                                            Some(list_clip),
                                            None,
                                        );
                                    }
                                } else {
                                    let mut left_x = pad_x;
                                    if let Some(t) = r_theirs {
                                        ctx.text.draw_text_left(
                                            &mut canvas,
                                            t,
                                            left_x,
                                            y,
                                            &their_style,
                                            Some(list_clip),
                                            None,
                                        );
                                        left_x += ctx.text.measure_text(t, &their_style) + r_gap;
                                    }
                                    if let Some(o) = r_ours {
                                        ctx.text.draw_text_left(
                                            &mut canvas,
                                            o,
                                            left_x,
                                            y,
                                            &our_style,
                                            Some(list_clip),
                                            None,
                                        );
                                    }
                                }
                            }
                            // The hit table entry for the band stamped above (same test, so map and table agree).
                            if band_bot > band_top {
                                // A reply row's reference line is its own tap target: the band + the referenced ts ride the hit row, and a tap inside it JUMPS to the source row instead of opening the strip.
                                let ref_band = reply_target.map(|t| {
                                    let ref_y = y - react_off - lines.len() as f32 * intra;
                                    (ref_y - line_h * 0.5, ref_y + line_h * 0.5, t)
                                });
                                self.msg_hit_rows[slot] =
                                    Some((msg.timestamp, msg.is_outgoing, ref_band));
                            }
                            // The finished row's green, painted LAST for this row so it sits under everything the row drew (fluor composes front to back: the first paint wins a pixel).
                            if let Some((t, b)) = finished_band {
                                if b > t {
                                    paint::fill_rect(&mut canvas, 0, t, buf_w as isize, b - t, *theme::ATTACH_DONE_TINT, Some(list_clip), None);
                                }
                            }
                            // The selected row's band, behind everything the row drew and claimed (see `band_front` above).
                            if let Some(front) = band_front {
                                front.claim_behind(&mut chrome.hit_test_map, buf_w, self.msg_hit_base + slot as HitId);
                            }
                            y -= line_h + block_extra + sel_meta_extra;
                        }
                        _rt.mark("rows");
                        self.conv_view = (!walked.is_empty()).then(|| super::ConvView { id: hdr.conv_id, list: fluor::canvas::PixelRect::new(0, list_top as usize, buf_w, list_bottom as usize), walked, reached_first: reached_oldest, refs: walked_refs });
                        // STREAM ENTRY #0 — avatar, name, optional ceremony/lifecycle status: drawn ONLY when the walk reached message 1 (genesis on screen); `y` then sits just above it and the entry is the stream's literal first item. Ordinary stream content: same clip as every message, no pinning, no slide. Off-screen anywhere but genesis.
                        if reached_oldest && y > list_top - header_block_h - line_h {
                            let (block_status, status_h) = match &status_wrapped {
                                Some((lines, colour)) => (
                                    Some((lines.clone(), *colour)),
                                    unit * 0.25 + unit * 0.75 * lines.len() as f32,
                                ),
                                None => (None, 0.0),
                            };
                            let block_name_y = y - unit * 0.2 - status_h;
                            let block_avatar_cy = block_name_y - header_name_extra - unit * 1.2 - avatar_r;
                            if safe_orb.is_none() {
                                draw_conv_avatar(&mut canvas, block_avatar_cy, Some(list_clip));
                            }
                            // Under a safe circle the name is under the orb already.
                            let header_name_lines: &[String] = if safe_orb.is_some() { &[] } else { &header_name_lines };
                            // Bottom-anchored like the status: the LAST name line sits at block_name_y, earlier lines stack upward at the name pitch.
                            for (k, line) in header_name_lines.iter().enumerate() {
                                ctx.text.draw_text_center(
                                    &mut canvas,
                                    line,
                                    buf_w as f32 * 0.5,
                                    block_name_y - unit * 0.9 * (header_name_lines.len() - 1 - k) as f32,
                                    &header_style,
                                    Some(list_clip),
                                    None,
                                );
                            }
                            if let Some((lines, colour)) = block_status {
                                // Bottom-anchored: the LAST wrapped line sits where the old single line sat; extra lines stack upward (the name above already yielded via status_h).
                                let pitch = unit * 0.75;
                                let mut ly = y - unit * 0.2 - pitch * (lines.len() as f32 - 1.0);
                                for line in &lines {
                                    ctx.text.draw_text_center(
                                        &mut canvas,
                                        line,
                                        buf_w as f32 * 0.5,
                                        ly,
                                        &TextStyle::new(unit * 0.6, colour)
                                            .weight(500)
                                            .font("Oxanium"),
                                        Some(list_clip),
                                        None,
                                    );
                                    ly += pitch;
                                }
                            }
                        }

                        // ── Armed reply/edit strip: the referenced message at HALF alpha (its sender's colour), in the reserved band. While editing, the strip shows what the row says NOW — the box holds the correction, so the pair reads as a before/after diff.
                        if digit_strip {
                            // The band sits just above the compose box: below the reply/bridge strip when one is up.
                            let strip_top = list_bottom + if compose_strip.is_some() || (bridge_strip_txt.is_some() || bridge_inflight) { unit * 0.9 } else { 0.0 };
                            let key_h = unit * 0.95;
                            let gap = unit * 0.12;
                            let avail = buf_w as f32 - pad_x * 2.0;
                            let key_w = ((avail - gap * 11.0) / 12.0).max(unit * 0.6);
                            for d in 0..12u8 {
                                let x = pad_x + d as f32 * (key_w + gap);
                                let rect = fluor::region::Region::new(x, strip_top + (digit_band_h - key_h) * 0.5, key_w, key_h);
                                let label = char::from(0x10 + d).to_string();
                                let hid = self.digit_strip_base + d as u16;
                                let fill = Some((theme::near_black(*theme::COPY_PILL_COLOUR, 0.15), theme::near_black(*theme::COPY_PILL_COLOUR, 0.3)));
                                draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, rect, &label, hid, ctx.pressed_hit, true, fill, "Oxanium");
                            }
                        }
                        if let Some((t, strip_kind)) = compose_strip {
                            let target = raw_msgs.iter().find(|x| {
                                x.timestamp == t
                                    && !x.deleted
                                    && !x.is_control()
                                    && !matches!(
                                        x.reference,
                                        Some((crate::types::RefKind::Edit, _))
                                    )
                            });
                            let snippet = target
                                .map(|x| {
                                    // VERBATIM bytes, truncated only — no flatten, no substitution.
                                    let d = body_of(x);
                                    let mut s: String = d.chars().take(56).collect();
                                    if d.chars().count() > 56 {
                                        s.push('\u{2026}');
                                    }
                                    s
                                })
                                .unwrap_or("\u{2026}".to_string());
                            let col = target
                                .map(|x| {
                                    if x.is_outgoing || is_self_contact {
                                        our_colour
                                    } else {
                                        their_colour
                                    }
                                })
                                .unwrap_or(*theme::LABEL_COLOUR);
                            let text = match strip_kind {
                                1 => tr(Msg::EditingSnippet(&snippet)).into_owned(),
                                2 => tr(Msg::ReactSnippet(&snippet)).into_owned(),
                                _ => format!("\u{00bb} {}", snippet),
                            };
                            ctx.text.draw_text_left(
                                &mut canvas,
                                &text,
                                pad_x,
                                list_bottom + unit * 0.55,
                                &TextStyle::new(msg_size * 0.85, theme::half_colour(col))
                                    .weight(500),
                                None,
                                None,
                            );
                        }
                        // ── BRIDGE locus strip: `host:cwd` in the reserved band, dim — the terminal finally says where it stands (a real prompt's job; field 2026-08-23: a pull meant for photon ran in keys/). While a command runs, the Stop pill sits at the band's right edge — the operator's lever, escalating INT → TERM → KILL per press. An armed reply/edit strip wins the band for its moment.
                        if compose_strip.is_none() && (bridge_strip_txt.is_some() || bridge_inflight)
                        {
                            let strip_y = list_bottom + unit * 0.55;
                            if let Some(loc) = &bridge_strip_txt {
                                ctx.text.draw_text_left(
                                    &mut canvas,
                                    loc,
                                    pad_x,
                                    strip_y,
                                    &TextStyle::new(
                                        msg_size * 0.8,
                                        theme::half_colour(*theme::LABEL_COLOUR),
                                    )
                                    .weight(500),
                                    None,
                                    None,
                                );
                            }
                            if bridge_inflight {
                                // A REAL pill (Nick 2026-08-31: "make that stop an actual button, not just text") — the shared fluor renderer, red fill from the destructiveness ramp; hover/press come free, hit-stamped shape-accurate by fluor itself.
                                let pill_h = unit * 1.15;
                                let pill_w = unit * 3.2;
                                let rect = fluor::region::Region::new(
                                    buf_w as f32 - pad_x - pill_w,
                                    strip_y - pill_h * 0.62,
                                    pill_w,
                                    pill_h,
                                );
                                draw_stub_pill_filled(
                                    &mut canvas,
                                    ctx.text,
                                    &mut chrome.hit_test_map,
                                    buf_w,
                                    buf_h,
                                    rect,
                                    &tr(Msg::StopPill),
                                    self.msg_action_base + 5,
                                    ctx.pressed_hit,
                                    true,
                                    Some(*theme::PILL_RED),
                                    "Oxanium",
                                );
                            }
                        }

                        // ── Compose box (pinned bottom) ──────────────────────────── Shown when THIS device can dispatch — the pre-chrome `compose_ready` snapshot, the same one definition the focus walk reads. No placeholder text: the box's position says what it's for (Nick, 2026-08-09 — the hint lingered after sends and earned nothing).
                        if compose_ready {
                            // LINK BUTTON (purple, chain link) beside send, only while the box holds a bare URL to convert.
                            if link_btn_visible {
                                if let Some(btn) = self.compose_link_btn.as_mut() {
                                    let id = btn.hit_id();
                                    btn.render_content_into(&mut canvas, 0., 0., ctx.text, None, Some(&mut chrome.hit_test_map), id);
                                }
                            }
                            // PAPERCLIP, always: the attachment picker (Android) / the drop hint (desktop).
                            if let Some(btn) = self.compose_attach_btn.as_mut() {
                                let id = btn.hit_id();
                                btn.render_content_into(&mut canvas, 0., 0., ctx.text, None, Some(&mut chrome.hit_test_map), id);
                            }
                            // Send GLYPH first, then its pill under it (fluor is front to back), each claiming the button's hits where it shows, before the textbox behind them.
                            if let Some(btn) = self.message_send_btn.as_mut() {
                                let id = btn.hit_id();
                                // The glyph is the button's too but is drawn here, outside its paint: where it shows it claims the button's id, so its opaque core falls neither to the textbox behind nor to nothing.
                                let mut glyph = paint::Shown::default();
                                glyph.before(canvas.pixels, buf_w, buf_h, paint::reach_rect((btn.center_x - btn.width * 0.5) as isize, (btn.center_y - btn.height * 0.5) as isize, (btn.center_x + btn.width * 0.5) as isize + 1, (btn.center_y + btn.height * 0.5) as isize + 1, buf_w, buf_h));
                                if self.compose_edit_of.is_some() {
                                    // EDIT armed: commit-the-correction — a green check, distinct from the send arrow by shape AND colour.
                                    draw_check_mark(
                                        &mut canvas,
                                        btn.center_x,
                                        btn.center_y,
                                        btn.height * 0.5,
                                        *theme::SEARCH_FOUND_COLOUR,
                                    );
                                } else {
                                    // THE PROMPT GATE, visually: a bridge command in flight dims the arrow (submit_message refuses the send until the final lands), same as a real terminal withholding its prompt. Friend conversations never gate. (bridge_held is the pre-chrome snapshot.)
                                    let arrow = if bridge_held {
                                        *theme::LABEL_COLOUR
                                    } else {
                                        *theme::SEND_ARROW_COLOUR
                                    };
                                    draw_up_arrowhead(
                                        &mut canvas,
                                        btn.center_x,
                                        btn.center_y,
                                        btn.height * 0.5,
                                        arrow,
                                    );
                                }
                                glyph.settle(canvas.pixels);
                                glyph.claim(&mut chrome.hit_test_map, id);
                                btn.render_content_into(
                                    &mut canvas,
                                    0.,
                                    0.,
                                    ctx.text,
                                    None,
                                    Some(&mut chrome.hit_test_map),
                                    id,
                                );
                            }
                            if let Some(tb) = self.message_textbox.as_mut() {
                                let id = tb.hit_id();
                                tb.render_content_into(
                                    &mut canvas,
                                    0.,
                                    0.,
                                    ctx.text,
                                    None,
                                    Some(&mut chrome.hit_test_map),
                                    id,
                                );
                            }
                        } else if let Some(gid) = active_gid {
                            // A GROUP conversation we cannot write in right now: the compose slot says WHY (binding, catching up, left) instead of a box that would swallow text — it used to promise a "next build" that had long shipped (Emma 2026-10-24).
                            let label_y = buf_h as f32 - conv_lift - compose_margin - unit * 0.9;
                            let why = match self.core.molecule_locals.iter().find(|(g, _)| g.0 == gid.0).map(|(_, l)| l.phase).unwrap_or_default() {
                                crate::storage::molecule::MoleculePhase::Joining => tr(Msg::JoiningStatus),
                                crate::storage::molecule::MoleculePhase::Left => tr(Msg::YouLeftNote),
                                _ => tr(Msg::CatchingUpStatus),
                            };
                            ctx.text.draw_text_center(&mut canvas, &why, buf_w as f32 * 0.5, label_y, &TextStyle::new(unit * 0.55, *theme::LABEL_COLOUR).weight(500).font("Oxanium"), None, None);
                        } // end chain-woven compose gate
                    } // end CLUTCH-Complete gate (message list + compose box)
                }
            }
        }

        // ── Add-device screen: this (existing) device shows the pairing secret words to type into the new device. ──
        if matches!(self.state, AppState::AddDevice) {
            let mut canvas = Canvas::new(target, buf_w, buf_h, ctx.damage);
            let cx = buf_w as f32 * 0.5;

            // Back affordance (top-left) — same "‹ Contacts" idiom + hit-id as the Conversation screen. Navigation is a dedicated control; the orb is reserved for settings and never carries context actions.
            {
                let unit = ReadyLayout::compute(buf_w, buf_h, ctx.viewport.ru).unit_height;
                let back_y = (buf_h as f32 * 0.06 + crate::ui::safe_top_px() as f32) + unit;
                let back_size = unit * 1.15;
                let back_x = unit.max(crate::ui::safe_left_px() as f32); // the padding, or a landscape left cutout where wider — never added
                let back_text = tr(Msg::BackToContacts);
                let back_w = ctx.text.measure_text(
                    &back_text,
                    &TextStyle::new(back_size, 0).weight(500).font("Oxanium"),
                );
                // WHY/PROOF (a rect, not the paint): its tap band, padded round the label (so wider than what shows), claimed before the label paints.
                claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, 0, (back_y - back_size) as isize, (back_x + back_w + unit) as isize, (back_y + back_size) as isize, self.back_btn_hit_id);
                ctx.text.draw_text_left(
                    &mut canvas,
                    &back_text,
                    back_x,
                    back_y,
                    &TextStyle::new(back_size, *theme::CONTACT_NAME_COLOUR)
                        .weight(500)
                        .font("Oxanium"),
                    None,
                    None,
                );
            }

            // All geometry hangs off the textbox rect (laid out by update_widget_layout from the ru-scaled attest slot), so the whole screen scales with zoom and nothing collides with the pill.
            let (tb_cy, tb_h) = self
                .textbox
                .as_ref()
                .map(|tb| (tb.center_y, tb.font_size / 0.75))
                .unwrap_or((buf_h as f32 * 0.45, 40.0));
            // ONE vertical RU block: every element is a stacked row of unit `u = tb_h`, positioned by a running top-edge cursor `y` so nothing tramples at any zoom or candidate count. The field/confirm slot stays at the textbox rect (tb_cy); the block is anchored so that slot lands in place, and title/subtitle flow above it, counter/list/status/hint below.
            let u = tb_h;
            let gap = u * 0.45;
            // Two header rows above the field.
            ctx.text.draw_text_center(
                &mut canvas,
                &tr(fgtw::text::Msg::AddDeviceTitle),
                cx,
                tb_cy - u * 2.5,
                &TextStyle::new(u * 0.85, *theme::STATUS_TEXT_COLOUR)
                    .weight(600)
                    .font("Oxanium"),
                None,
                None,
            );
            let subtitle = tr(fgtw::text::Msg::TypeWords);
            ctx.text.draw_text_center(
                &mut canvas,
                &subtitle,
                cx,
                tb_cy - u * 1.35,
                &TextStyle::new(u * 0.45, *theme::STATUS_TEXT_COLOUR).font("Oxanium"),
                None,
                None,
            );
            // Running cursor for everything BELOW the field slot (top edge of the next row).
            let mut y = tb_cy + u * 0.85;
            // Words-entry field (the launch textbox instance, at its rect); it stamps its hit id so click-to-focus works.
            if let Some(tb) = self.textbox.as_mut() {
                let id = tb.hit_id();
                tb.render_content_into(
                    &mut canvas,
                    0.,
                    0.,
                    ctx.text,
                    None,
                    None,
                    Some(&mut chrome.hit_test_map),
                    id,
                );
            }
            // Live word counter (n / 23).
            let typed: String = self
                .textbox
                .as_ref()
                .map(|tb| tb.chars.iter().collect())
                .unwrap_or_default();
            let count = crate::network::fgtw::fleet::pair_word_tokens(&typed);
            let full = count == crate::network::fgtw::fleet::PAIR_WORD_COUNT;
            let counter = format!(
                "{} / {}",
                crate::fmt_num(count as u32),
                crate::fmt_num(crate::network::fgtw::fleet::PAIR_WORD_COUNT as u32)
            );
            let counter_colour = if full {
                *theme::SEARCH_FOUND_COLOUR
            } else {
                fluor::theme::HINT_COLOUR
            };
            ctx.text.draw_text_center(
                &mut canvas,
                &counter,
                cx,
                y + u * 0.25,
                &TextStyle::new(u * 0.5, counter_colour)
                    .weight(500)
                    .font("Oxanium"),
                None,
                None,
            );
            y += u * 0.5 + gap;
            // Tappable candidate list — PROXIMITY POPULATION ONLY (docs/pairing-v2.md): only devices HEARD over the BLE announce beacon (later: NFC tap) become tap targets, NEVER the raw registry — a remote attacker who holds the handle can flood the identity-gated registry, so listing registry entries as taps would fill your finger's reach with decoys. Registry = sync only (the consent a tap binds with); proximity is what a remote attacker can't fake. Not-nearby devices don't appear — you type their words (reading them off the physical screen IS the proximity check). Index i = position in the HEARD-only subset; the tap dispatch filters identically.
            // A PICK is up (a touch on a row, owner 2026-11-10): the picked device's words to compare with its screen (its name is on the status line), then "Is your new device bright green?" with Yes and No. Nothing is bound until Yes; No does what Back does.
            // The Add machine's view (fgtw::flow::add), as its last step left it.
            let add_view = self.add_view.clone();
            let selected = add_view.as_ref().and_then(|v| v.selected.clone());
            if let Some((_, _, words)) = selected.as_ref() {
                let wsize = u * 0.4;
                let spaced: String = words.chars().fold(String::with_capacity(words.len() + 24), |mut s, c| {
                    if c.is_ascii_uppercase() && !s.is_empty() {
                        s.push(' ');
                    }
                    s.push(c);
                    s
                });
                ctx.text.draw_text_center(&mut canvas, &spaced, cx, y + wsize, &TextStyle::new(wsize, fluor::theme::HINT_COLOUR).font("Oxanium"), None, None);
                y += wsize * 2. + gap * 0.5;
                let qsize = u * 0.55;
                let qstyle = TextStyle::new(qsize, *theme::STATUS_TEXT_COLOUR).weight(600).font("Oxanium");
                y = centered_wrapped(&mut canvas, ctx.text, cx, buf_w as f32 * 0.84, y, &tr(fgtw::text::Msg::IsNewDeviceGreen), &qstyle, qsize * 1.25, None) + gap * 0.5;
                // Yes and No side by side, each sized to its label as flow_pills sizes the settings pills.
                let size = u * 0.45;
                let pill_h = size * 2.;
                let (yes, no) = (tr(fgtw::text::Msg::YesPill), tr(fgtw::text::Msg::NoPill));
                let measure = TextStyle::new(size, 0).weight(500).font("Oxanium");
                let wy = ctx.text.measure_text(&yes, &measure) + size * 2.;
                let wn = ctx.text.measure_text(&no, &measure) + size * 2.;
                let between = size * 2.;
                let x0 = cx - (wy + between + wn) * 0.5;
                draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, fluor::region::Region::new(x0, y, wy, pill_h), &yes, self.add_select_hit_id, ctx.pressed_hit, true, Some(*theme::PILL_GREEN), "Oxanium");
                draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, fluor::region::Region::new(x0 + wy + between, y, wn, pill_h), &no, self.add_select_no_hit_id, ctx.pressed_hit, true, Some(*theme::PILL_RED), "Oxanium");
                y += pill_h + gap;
            }
            // The machine's pickable rows (nearby, and over Bluetooth only while contended), hidden under a pick; the tap dispatch filters identically.
            let nearby: Vec<&fgtw::flow::add::Row> = add_view
                .iter()
                .flat_map(|v| v.rows.iter())
                .filter(|_| selected.is_none())
                .filter(|r| r.pickable)
                .take(7)
                .collect();
            if !nearby.is_empty() {
                ctx.text.draw_text_center(
                    &mut canvas,
                    &tr(fgtw::text::Msg::TapNearby),
                    cx,
                    y + u * 0.2,
                    &TextStyle::new(u * 0.4, fluor::theme::HINT_COLOUR).font("Oxanium"),
                    None,
                    None,
                );
                y += u * 0.4 + gap * 0.5;
                let row_h = u * 0.85;
                for (i, cand) in nearby.iter().enumerate() {
                    let label = tr(fgtw::text::Msg::AddDeviceNearby(&cand.name));
                    let held = ctx.pressed_hit != HIT_NONE
                        && ctx.pressed_hit
                            == (self.add_candidate_hit_base + i as HitId);
                    // WHY/PROOF (a rect, not the paint): the row's tap band, most of the width (so wider than its label), claimed before the label paints.
                    let half_w = buf_w as f32 * 0.42;
                    claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, (cx - half_w) as isize, y as isize, (cx + half_w) as isize, (y + row_h) as isize, self.add_candidate_hit_base + i as HitId);
                    ctx.text.draw_text_center(
                        &mut canvas,
                        &label,
                        cx,
                        y + row_h * 0.5,
                        &TextStyle::new(u * 0.55, *theme::SEARCH_FOUND_COLOUR)
                            .weight(if held { 700 } else { 500 })
                            .font("Oxanium"),
                        None,
                        None,
                    );
                    y += row_h;
                }
                y += gap;
            }
            // Status row, from the machine's view.
            let (status, typo) = super::app_core::Core::add_status_line(add_view.as_ref(), self.core.session.as_ref().map(|s| s.identity_seed));
            {
                let status_colour = if typo {
                    *theme::ERROR_TEXT_COLOUR // live matcher hit: names the diverging word in red
                } else {
                    *theme::STATUS_TEXT_COLOUR
                };
                ctx.text.draw_text_center(
                    &mut canvas,
                    &status,
                    cx,
                    y + u * 0.28,
                    &TextStyle::new(u * 0.5, status_colour).font("Oxanium"),
                    None,
                    None,
                );
                y += u * 0.56 + gap;
            }
            // Cancel hint (the orb cancels; matching words bind automatically).
            ctx.text.draw_text_center(
                &mut canvas,
                &tr(Msg::TapOrbCancel),
                cx,
                y + u * 0.22,
                &TextStyle::new(u * 0.4, *theme::STATUS_TEXT_COLOUR).font("Oxanium"),
                None,
                None,
            );
        }

        // Settings panel (STUB) — nav rail + selected page body. Controls render but wire nothing (a checkbox may flip its own visual state; every button / dropdown / slider is inert).
        if let AppState::Settings(page) = self.state {
            let layout = SettingsLayout::compute(&ctx.viewport);
            // The title arc (ferros): no rail; the page picker, while it is up, lays the rail's rows across the body.
            let arc = crate::ui::safe_circle().zip(title_arc.as_ref());
            let picker = arc.is_some() && self.settings_picker;
            let layout = if picker { SettingsLayout { rail: layout.content, ..layout } } else { layout };
            // Under the title arc (ferros) the page draws on the frame's rows down to the body's bottom alone, the circle's floor above the helm (SettingsLayout): a page scrolls within that band and whatever runs past it is cut there, the pills, boxes and wrapped prose included, none of which carries a clip of its own; elsewhere the whole frame, as before.
            // content.bottom() is the frame's height less bar_floor, which is never negative (safe_layout), so these rows are the frame's own.
            let page_rows = if arc.is_some() { layout.content.bottom() as usize } else { buf_h };
            let mut canvas = Canvas::new(&mut target[..page_rows * buf_w], buf_w, page_rows, ctx.damage);
            // The page's rows are the frame here: every pill, claim and hit below stops at the floor with the pixels; the frame's own height stays for what is sized by it (the About slab).
            let frame_h = buf_h;
            let buf_h = page_rows;

            // Open dropdown popup FIRST (under-blend: topmost content paints first) so it composites over everything painted after it, and its hits likewise: its rows claim theirs, its frame claims the rest of it (HIT_BLOCK), and nothing drawn after takes any of it.
            if page == SettingsPage::Appearance {
                if let Some(dd) = self.settings_theme_dropdown.as_mut() {
                    dd.render_popup_into(
                        &mut canvas,
                        ctx.text,
                        None,
                        Some(&mut chrome.hit_test_map),
                    );
                }
            }

            // Status toast ("Sending log (N KiB)…", "Log sent √", "Device removed √", ...) — the Ready screen draws `ready_toast` in its hint slot, but settings is a different AppState, so without this the toasts fired FROM settings pages (log submit, device remove) were invisible. Bottom of the content pane, painted early so under-blend keeps it above the page body; event-shown, cleared on the next interaction via clear_hints, never time-based.
            if let Some(msg) = &self.ready_toast {
                let ts = layout.unit * 0.72;
                let style = TextStyle::new(ts, *theme::SEARCH_FOUND_COLOUR).weight(600).font("Oxanium");
                draw_toast(&mut canvas, ctx.text, msg, layout.content.x + layout.content.w * 0.5, layout.content.w - ts * 2.0, (layout.content.bottom() - ts).min(toast_floor(buf_h, ts)), ts, &style);
            }

            // --- Header: the title LEFT-aligned beside the orb, level with its centre (Nick 2026-09-29) — the chrome title's own rule (orb right edge + a quarter button, the button being 8/9 of the orb radius), in the heading's style. Without an orb, the old place on the divider. ---
            if let Some((c, (titles, at))) = arc {
                draw_title_arc(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, c, layout.header, layout.unit * 1.05, titles, *at, self.settings_turn / buf_w as f32, self.settings_title_hit, *theme::CONTACT_NAME_COLOUR);
            } else {
                let hspan = (layout.unit * 1.05).min(layout.header.h * 0.72);
                let (title_x, title_y, title_left) = match chrome.orb_geometry() {
                    Some((ocx, ocy, r)) => ((ocx + r) as f32 + r as f32 * 2.0 / 9.0, ocy as f32, true),
                    None => (layout.content.x, layout.header.center_y(), false),
                };
                let title_style = TextStyle::new(hspan, *theme::CONTACT_NAME_COLOUR).weight(600).font("Oxanium");
                if title_left {
                    ctx.text.draw_text_left(&mut canvas, &tr(Msg::SettingsTitle), title_x, title_y, &title_style, None, None);
                } else {
                    ctx.text.draw_text_center(&mut canvas, &tr(Msg::SettingsTitle), title_x, title_y, &title_style, None, None);
                }
            }
            // --- Nav rail: Back is PINNED at the top (never scrolls — you never have to scroll up to go back); the nine page labels scroll BELOW it. Natural row height, no clamp-to-fit. Fills are painted AFTER the label so, under the settings pane's topmost-first (under-blend) compositing, the text sits in FRONT of the fill. ---
            let rail_inset = layout.rail_inset();
            let nav_h = layout.nav_row_h();
            let rspan = layout.unit * 0.58;
            // Pinned Back row at the very top of the rail (none under the title arc, ferros: the helm's Back closes the page, never the orb).
            if arc.is_none() {
                let r = fluor::region::Region::new(rail_inset.x, rail_inset.y, rail_inset.w, nav_h);
                let back_held =
                    ctx.pressed_hit != HIT_NONE && ctx.pressed_hit == self.back_btn_hit_id;
                // WHY/PROOF (a rect, not the paint): its hits first, over the fill's own rect (the label and the fill paint next, the fill covering the whole rect, so the rect is what shows).
                claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, layout.rail.x as isize, layout.rail.y as isize, layout.rail.right() as isize, r.bottom() as isize, self.back_btn_hit_id);
                // Text FIRST (topmost-first → in front), THEN the fill behind it. 50%-black (α = 0x80) in darkness space is 0x80_FF_FF_FF (visible black is 0xFFFFFF in the RGB bytes); brighter when held.
                ctx.text.draw_text_left(
                    &mut canvas,
                    &tr(Msg::SettingsBack),
                    r.x + rspan * 0.6,
                    r.center_y(),
                    &TextStyle::new(rspan, *theme::SEARCH_FOUND_COLOUR)
                        .weight(600)
                        .font("Oxanium"),
                    None,
                    None,
                );
                let fill = if back_held {
                    fluor::theme::BUTTON_HELD
                } else {
                    theme::BACK_BUTTON_IDLE_FILL
                };
                // Full rail column, and up to the rail's true top — the hint rectangles wear no padding (Nick 2026-09-02).
                paint::fill_rect(
                    &mut canvas,
                    layout.rail.x as isize,
                    layout.rail.y as isize,
                    layout.rail.w as isize,
                    (r.bottom() - layout.rail.y) as isize,
                    fill,
                    None,
                    None,
                );
            }
            // The page rows scroll within the region BELOW the pinned Back row — clipped so a scrolled row never paints over Back.
            let pages_top = rail_inset.y + if arc.is_none() { nav_h } else { 0.0 };
            let pages_clip = fluor::paint::Clip::new(
                layout.rail.x as usize,
                pages_top.max(layout.rail.y) as usize,
                layout.rail.right() as usize,
                layout.rail.bottom() as usize,
            );
            // Under the title arc the rail is the settings' root, drawn below in the circle's own grammar.
            for (i, p) in settings_pages.iter().enumerate().filter(|_| arc.is_none()) {
                let r = fluor::region::Region::new(
                    rail_inset.x,
                    pages_top - settings_rail_scroll + i as Coord * nav_h,
                    rail_inset.w,
                    nav_h,
                );
                // Skip rows scrolled fully out of the page-scroll region.
                if r.bottom() <= pages_top || r.y >= layout.rail.bottom() {
                    continue;
                }
                let active = *p == page;
                let held = ctx.pressed_hit != HIT_NONE
                    && ctx.pressed_hit == (self.settings_nav_base + i as HitId);
                let colour = if active {
                    *theme::CONTACT_NAME_COLOUR
                } else {
                    *theme::LABEL_COLOUR
                };
                // WHY/PROOF (a rect, not the paint): the row's tap band, cut to the pages region as its paint is, before the row paints; an idle row paints only its label there, so the band reaches past what shows.
                claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, r.x as isize, r.y.max(pages_top) as isize, r.right() as isize, r.bottom().min(layout.rail.bottom()) as isize, self.settings_nav_base + i as HitId);
                // Label FIRST (in front), then the highlight fill behind it.
                ctx.text.draw_text_left(
                    &mut canvas,
                    &tr(Msg::PageName(*p)),
                    r.x + rspan * 0.6,
                    r.center_y(),
                    &TextStyle::new(rspan, colour)
                        .weight(if active { 600 } else { 400 })
                        .font("Oxanium"),
                    Some(pages_clip),
                    None,
                );
                if held {
                    // Held (pointer down, release switches to this page) reads brightest — FULL rail column, edge to edge (Nick 2026-09-02).
                    paint::fill_rect(
                        &mut canvas,
                        layout.rail.x as isize,
                        r.y as isize,
                        layout.rail.w as isize,
                        r.h as isize,
                        fluor::theme::BUTTON_HELD,
                        Some(pages_clip),
                        None,
                    );
                } else if active {
                    // Active-row backing bar — full rail column, at HALF the old separator opacity (it read too bright).
                    paint::fill_rect(
                        &mut canvas,
                        layout.rail.x as isize,
                        r.y as isize,
                        layout.rail.w as isize,
                        r.h as isize,
                        theme::RAIL_ACTIVE_COLOUR,
                        Some(pages_clip),
                        None,
                    );
                }
            }

            // THE SETTINGS' ROOT (ferros, the title arc; owner 2026-11-20): every page's name, a row each, centred on the circle's axis under the "Settings" title, a tap opening that page; the rows are the rail's own hit ids, so the rail's tap handler opens them.
            // A row is the rail's height and a name a body heading's size, fitted to three quarters of the width softly as the titles are (safe_layout::soft_cap, C∞); the list sits centred in the body while it fits and scrolls from its top once it does not (SettingsLayout::list_inset).
            if let (Some((c, _)), true) = (arc, picker) {
                let band = layout.content;
                let pitch = layout.nav_row_h();
                let size = layout.unit * 0.72;
                let top = band.y + layout.list_inset(band.h, pitch * settings_pages.len() as Coord) - settings_rail_scroll;
                let clip = fluor::paint::Clip::new(band.x as usize, band.y as usize, band.right() as usize, band.bottom() as usize);
                for (i, p) in settings_pages.iter().enumerate() {
                    let y = top + i as Coord * pitch;
                    // A row scrolled wholly out of the body is not drawn.
                    if y + pitch <= band.y || y >= band.bottom() {
                        continue;
                    }
                    let hid = self.settings_nav_base + i as HitId;
                    let held = ctx.pressed_hit != HIT_NONE && ctx.pressed_hit == hid;
                    let name = tr(Msg::PageName(*p));
                    let fit = crate::ui::safe_layout::soft_cap(size, size * buf_w as f32 * (3. / 4.) / ctx.text.measure_text(&name, &TextStyle::new(size, 0).weight(600).font("Oxanium")));
                    // WHY/PROOF (a rect, not the paint): the row's whole band takes the tap, cut to the body as its paint is, so a row scrolled under the title never takes the title's taps.
                    claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, band.x as isize, y.max(band.y) as isize, band.right() as isize, (y + pitch).min(band.bottom()) as isize, hid);
                    ctx.text.draw_text_center(&mut canvas, &name, c.cx, y + pitch * 0.5, &TextStyle::new(fit, *theme::CONTACT_NAME_COLOUR).weight(600).font("Oxanium"), Some(clip), None);
                    if held {
                        paint::fill_rect(&mut canvas, band.x as isize, y as isize, band.w as isize, pitch as isize, fluor::theme::BUTTON_HELD, Some(clip), None);
                    }
                }
            }
            // Hairline between rail and content (none under the title arc).
            if arc.is_none() {
                paint::fill_rect(&mut canvas, layout.content.x as isize, layout.content.y as isize, 1, layout.content.h as isize, theme::SEPARATOR_COLOUR, None, None);
            }

            // --- Selected page body ---
            // (page body is computed per-arm as a scrolled, natural-height region — see `layout.content_scrolled`) Everything sizes off layout.unit — the ONE span·ru harmonic unit — so text, pills, rows, and controls all scale together with window shape AND zoom. (The old mix — text × ru inside fixed rows, controls off bare region fractions — is what made zoom hit-or-miss.)
            let tspan = layout.unit * 0.72;
            let hspan2 = tspan * 0.75;
            // Draw a labelled action pill; stamps `settings_btn_base + slot` and returns nothing (stub). `n` rows must match update_widget_layout's split where widgets coexist.
            let btn_base = self.settings_btn_base;
            // Immediate-mode stub pill helper — captured as a closure over the canvas/text/hit-map isn't possible (multiple &mut borrows), so pills are drawn inline per page below via `draw_stub_pill`.
            // THE PAGES SIDE BY SIDE (ferros, the title arc; owner 2026-11-20: "the main text needs to swipe and snap in place left/right like it does in ferros"): the open page's body sits the turn left of its place and the neighbour on that side beside it, a frame's width apart, as ferros's own settings draw their strip; at rest the open page alone, and with no arc the page as it always was.
            // The settings' root draws no page.
            let turn = if arc.is_some() { self.settings_turn } else { 0.0 };
            let mut strip: Vec<(SettingsPage, Coord)> = Vec::new();
            if !picker {
                strip.push((page, -turn));
                if turn != 0.0 {
                    // The page the turn brings in: the next from the right while the turn is forward, the one before from the left while it is back (the pages go round).
                    let side = turn.signum();
                    let n = settings_pages.len() as isize;
                    if let Some(at) = settings_pages.iter().position(|p| *p == page) {
                        strip.push((settings_pages[(at as isize + side as isize).rem_euclid(n) as usize], buf_w as Coord * side - turn));
                    }
                }
            }
            // While the pages move the body takes no tap: one landing mid-snap would reach a page on its way out, or the neighbour's controls under hit ids the open page's handler reads as its own.
            if strip.len() > 1 {
                claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, layout.content.x as isize, layout.content.y as isize, layout.content.right() as isize, layout.content.bottom() as isize, HIT_BLOCK);
            }
            let open_layout = layout;
            let open_scroll = settings_content_scroll;
            let mut open_extent = None;
            for (k, (page, dx)) in strip.into_iter().enumerate() {
            // Each page thru the same rows at rest and in motion: the panes moved across, and a neighbour from its top, as a page opens.
            let layout = open_layout.shifted(dx);
            let settings_content_scroll = if k == 0 { open_scroll } else { 0.0 };
            match page {
                SettingsPage::You => {
                    // A dynamic profile form: standard fields grouped by taxonomy tier, each an editable box prefilled from its `profile.<id>` setting, then an add-a-custom-field row, the identity read-out, and the action pills. Handle strings live at rest NOWHERE (docs/identity-profile.md) — this page shows names + the identity FINGERPRINT, never a handle. All rows are optional: your handle IS your identity.
                    // Everything clips to the content pane so a scrolled-up row can't bleed into the header band (this page is far taller than the viewport). Rows fully outside the visible band are culled (perf + the pills carry no clip of their own).
                    let inset = layout.content_inset();
                    let content_clip = fluor::paint::Clip::new(
                        inset.x as usize,
                        inset.y as usize,
                        inset.right() as usize,
                        inset.bottom() as usize,
                    );
                    // Textboxes clip to the FULL content pane, not the reading inset — the focus glow blooms a few px past the pill, so the tighter inset clip was shaving it at the edges. Still bounded to the content pane, so it never bleeds into the rail or header.
                    let glow_clip = fluor::paint::Clip::new(
                        layout.content.x as usize,
                        layout.content.y as usize,
                        layout.content.right() as usize,
                        layout.content.bottom() as usize,
                    );
                    let content_top = inset.y;
                    let content_bot = inset.bottom();
                    let plan = you_rows_plan(&self.you_fields);
                    for (i, row) in plan.iter().enumerate() {
                        let r = you_row_rect(&layout, settings_content_scroll, i);
                        if r.bottom() <= content_top || r.y >= content_bot {
                            // Culled: reset the row's textboxes to never-painted so they report NO damage while hidden — a culled box otherwise keeps dirty-from-birth caches (or a stale prev-rect from before the scroll) and leaks phantom damage every blink frame. The scroll frame that culled it was a full scene repaint, so its old pixels are already gone.
                            match row {
                                YouRow::FieldBox(idx) => {
                                    self.you_fields[*idx].tb.reset_paint_tracking();
                                }
                                YouRow::FieldLabel(idx) => {
                                    if let Some(tag) = self.you_fields[*idx].tag_tb.as_mut() {
                                        tag.reset_paint_tracking();
                                    }
                                }
                                YouRow::AddInput => {
                                    if let Some(tb) = self.you_add_textbox.as_mut() {
                                        tb.reset_paint_tracking();
                                    }
                                }
                                _ => {}
                            }
                            continue;
                        }
                        match row {
                            YouRow::Header(tier) => {
                                // The plan carries the tier ID; the label translates at this draw edge (unknown ids can't happen, the raw id is the guard fallback).
                                let title = profile_tier_label(tier)
                                    .unwrap_or(std::borrow::Cow::Borrowed(*tier));
                                ctx.text.draw_text_left(
                                    &mut canvas,
                                    &title,
                                    r.x + tspan * 0.3,
                                    r.center_y(),
                                    &TextStyle::new(tspan, *theme::CONTACT_NAME_COLOUR)
                                        .weight(600)
                                        .font("Oxanium"),
                                    Some(content_clip),
                                    None,
                                );
                            }
                            YouRow::ShareHint(n) => {
                                // What the box means, on its own lines under the tier title (Nick 2026-09-10: below, not beside; a line return where the semicolon was).
                                let hint = tr(Msg::YouShareHint);
                                if let Some(line) = hint.split('\n').nth(*n) {
                                    ctx.text.draw_text_left(
                                        &mut canvas,
                                        line,
                                        r.x + tspan * 0.3,
                                        r.center_y(),
                                        &TextStyle::new(hspan2 * 0.8, *theme::LABEL_COLOUR).font("Oxanium"),
                                        Some(content_clip),
                                        None,
                                    );
                                }
                            }
                            YouRow::FieldLabel(idx) => {
                                // Label line (Nick 2026-09-10): the title sits LEFT-CENTRED — centred on the pane's one-third mark, "an average of left aligned and centre aligned", so left edges deliberately do not line up; the tag box rides the right end (laid out in input.rs on the same rect).
                                let label = self.you_fields[*idx].label.clone();
                                // The text's OWN one-third point lands on the pane's one-third mark (not its centre): x = pane third − text width / 3.
                                let style = TextStyle::new(hspan2, *theme::LABEL_COLOUR).font("Oxanium");
                                let tw = ctx.text.measure_text(&label, &style);
                                // Vertically: a quarter of the way up from the box top toward the hairline above (the row's top edge), not the row centre — it sat too high.
                                let box_top = r.bottom() + r.h * 0.44 - layout.unit * 0.6;
                                let label_y = box_top - (box_top - r.y) * 0.25;
                                ctx.text.draw_text_left(
                                    &mut canvas,
                                    &label,
                                    r.x + r.w / 3.0 - tw / 3.0,
                                    label_y,
                                    &style,
                                    Some(content_clip),
                                    None,
                                );
                                let pf = &mut self.you_fields[*idx];
                                if let Some(tag) = pf.tag_tb.as_mut() {
                                    let tid = tag.hit_id();
                                    tag.render_content_into(&mut canvas, 0., 0., ctx.text, Some(glow_clip), None, Some(&mut chrome.hit_test_map), tid);
                                }
                            }
                            YouRow::FieldBox(idx) => {
                                // Value line: the box with its share checkbox touching its right end, then the chat screen's hairline (pure white at α=1/8, one ru thick) across the WHOLE content pane — edge to edge, no inset.
                                let pf = &mut self.you_fields[*idx];
                                let id = pf.tb.hit_id();
                                pf.tb.render_content_into(&mut canvas, 0., 0., ctx.text, Some(glow_clip), None, Some(&mut chrome.hit_test_map), id);
                                if let Some(cb) = pf.share_cb.as_mut() {
                                    cb.render_content_into(&mut canvas, ctx.text, Some(content_clip), Some(&mut chrome.hit_test_map));
                                }
                                let ru = hairline_px(ctx.viewport.ru);
                                pane_hairline(&mut canvas, &layout, r.bottom() - ru, ru, Some(glow_clip));
                            }
                            YouRow::AddHeader => {
                                ctx.text.draw_text_left(
                                    &mut canvas,
                                    &tr(Msg::YouAddCustomField),
                                    r.x + tspan * 0.3,
                                    r.center_y(),
                                    &TextStyle::new(tspan, *theme::CONTACT_NAME_COLOUR)
                                        .weight(600)
                                        .font("Oxanium"),
                                    Some(content_clip),
                                    None,
                                );
                            }
                            YouRow::AddInput => {
                                if let Some(tb) = self.you_add_textbox.as_mut() {
                                    let id = tb.hit_id();
                                    tb.render_content_into(
                                        &mut canvas,
                                        0.,
                                        0.,
                                        ctx.text,
                                        Some(glow_clip),
                                        None,
                                        Some(&mut chrome.hit_test_map),
                                        id,
                                    );
                                }
                            }
                            YouRow::AddPill => {
                                let cols = r.split_h([0.38, 0.62]);
                                draw_stub_pill(
                                    &mut canvas,
                                    ctx.text,
                                    &mut chrome.hit_test_map,
                                    buf_w,
                                    buf_h,
                                    cols[0].center_h(0.72),
                                    &tr(Msg::Add),
                                    btn_base + 2,
                                    ctx.pressed_hit,
                                );
                            }
                        }
                    }
                }
                SettingsPage::Fleet => {
                    // FLEET, Flow rework (Nick 2026-09-02: "shit overlaps like crazy... much more vertical layout... air top/bottom of each device"): one VERTICAL card per device — name (tap-to-copy), status line, build line, then its action pills on their own band — with real air between cards. Hit-id bands unchanged (copy 16+i · bridge 8+i · release 24+i · lock 32+i · unlock 40+i · approve 48+i · rename 56+i · add 0), so the dispatch arm stays band-shaped. Extent is MEASURED from the flow cursor.
                    let locked_set = &fleet_locked_set;
                    let devices = &fleet_devices;
                    let inset = layout.content_inset();
                    let mut flow = Flow::new(inset, settings_content_scroll);
                    flow.page_title(&mut canvas, ctx.text, &tr(Msg::FleetTitle), tspan, *theme::CONTACT_NAME_COLOUR, 600);
                    flow.line(&mut canvas, ctx.text, &tr(Msg::FleetTapToCopy), hspan2 * 0.82, *theme::LABEL_COLOUR, 400);
                    // SIGNATURE FLOOR — the migration from one egg to the basket, fleet-wide: the floor every member has proved (what every op is held to), and how many have declared the full three-family basket. The floor reaches the basket the moment the last live member declares; a chain-locked member is left out of that count.
                    if let Some(fs) = fleet_schemes.as_ref() {
                        let floor_words = super::scheme_words(fs.floor);
                        let at_basket = super::FleetSchemes::is_basket(fs.floor);
                        let (colour, weight) = if at_basket { (*theme::CONTACT_NAME_COLOUR, 600) } else { (*theme::LABEL_COLOUR, 400) };
                        flow.line(&mut canvas, ctx.text, &tr(Msg::FleetSigFloor(&floor_words, fs.full_count(), fs.members)), hspan2 * 0.82, colour, weight);
                    }
                    flow.gap(hspan2 * 0.8);
                    // THE DEPARTURE REQUEST, first on the page (owner, 2026-11-10: "go right to the fleet page and have the unbind request 'Approve' or 'Deny' screen ready to go"): which device asks to leave, what it declared, and the two answers. Slots 1 and 2.
                    if let Some((leaver, intent, _)) = self.depart.as_ref().and_then(|m| m.asked()) {
                        // `departing_name`, spelled on the fields (`self` is mutably borrowed thru `chrome` here): the name every fleet surface gives the device (machine_name), never a contact row's pseudonym.
                        let name = self
                            .core
                            .session
                            .as_ref()
                            .map(|s| super::machine_name(&leaver, &s.identity_seed, self.core.fleet_settings.as_ref()))
                            .unwrap_or_else(|| tr(fgtw::text::Msg::ADevice).into_owned());
                        flow.line(&mut canvas, ctx.text, &tr(fgtw::text::Msg::DepartRequestLine(&name)), hspan2 * 1.1, *theme::CONTACT_NAME_COLOUR, 600);
                        if intent != 0 {
                            flow.line(
                                &mut canvas,
                                ctx.text,
                                &tr(if intent == 1 { fgtw::text::Msg::DepartFreesHardware } else { fgtw::text::Msg::DepartKeepsHardware }),
                                hspan2 * 0.85,
                                if intent == 1 { theme::PILL_YELLOW.1 } else { *theme::LABEL_COLOUR },
                                600,
                            );
                        }
                        let (approve, deny) = (tr(fgtw::text::Msg::DepartApprovePill), tr(fgtw::text::Msg::DepartDenyPill));
                        flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2, &[
                            (approve.as_ref(), btn_base + 1, true, Some(*theme::PILL_GREEN)),
                            (deny.as_ref(), btn_base + 2, true, Some(*theme::PILL_RED)),
                        ], "Oxanium");
                        flow.gap(hspan2 * 0.8);
                        let ru = hairline_px(ctx.viewport.ru);
                        let hl = flow.band(ru as Coord);
                        pane_hairline(&mut canvas, &layout, hl.y, ru, None);
                        flow.gap(hspan2 * 0.8);
                    }
                    for (i, (pk, is_self, online, retired, name, link, tier, about)) in
                        devices.iter().enumerate()
                    {
                        let row_locked = locked_set.contains(pk);
                        let tier_colour = super::shown_tier_colour(*tier);
                        let tier_word = super::tier_label(*tier);
                        // NAME band — tap-to-copy stamped over it. The NAME's colour is the transport state (Nick 2026-09-10: no dot — LAN / WFD / WAN / relay in the path colours, offline in the label grey).
                        let name_band = flow.band(hspan2 * 1.7);
                        let name_colour = tier_colour.unwrap_or(*theme::LABEL_COLOUR);
                        // Renaming THIS card: the name band IS the textbox (prefilled, focused); no tap-to-copy stamp while editing. Enter commits, Esc cancels (driver).
                        let renaming_here = self.fleet_rename.as_ref().is_some_and(|(rpk, _)| rpk == pk);
                        if renaming_here {
                            if let Some((_, tb)) = self.fleet_rename.as_mut() {
                                // set_rect takes CENTER x — passing the text's LEFT edge (as this did) centred the box there and threw half its width back across the nav rail, which is why renaming looked like it spanned the whole window. Span exactly the column the name and pills occupy: from the name's left edge to the card's right margin.
                                let tb_left = name_band.x + hspan2 * 0.3;
                                let tb_w = (name_band.right() - hspan2 * 0.5 - tb_left).max(hspan2 * 6.0);
                                tb.set_rect(tb_left + tb_w * 0.5, name_band.center_y(), tb_w, name_band.h * 0.9);
                                tb.set_font_size(hspan2, ctx.text);
                                let id = tb.hit_id();
                                tb.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, Some(&mut chrome.hit_test_map), id);
                            }
                        } else {
                            // WHY/PROOF (a rect, not the paint): the whole name band is the tap target (so more than the name shows), claimed before the name paints.
                            claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, name_band.x as isize, name_band.y as isize, name_band.right() as isize, name_band.bottom() as isize, btn_base + 16 + i as HitId);
                            ctx.text.draw_text_left(
                                &mut canvas,
                                name,
                                name_band.x + hspan2 * 0.3,
                                name_band.center_y(),
                                &TextStyle::new(hspan2 * 1.05, name_colour)
                                    .weight(600)
                                    .font("Oxanium"),
                                None,
                                None,
                            );
                        }
                        // The name is the card's headline — let it breathe before the status beneath it (Nick 2026-09-08).
                        flow.gap(hspan2 * 0.35);
                        // STATUS line: state + the PATH NAMED, not merely coloured — the dot's colour and this word come from the same resolution (path_tier_shown), so they can't drift apart.
                        let (status, status_colour) = if *is_self {
                            (tr(fgtw::text::Msg::ThisDevice), *theme::LABEL_COLOUR)
                        } else if *retired {
                            (tr(Msg::RetiredStillYours), *theme::LABEL_COLOUR)
                        } else if row_locked {
                            (tr(Msg::RevokedBadge), theme::PILL_RED.1)
                        } else if *online {
                            // The status word wears the SAME colour as the name — the path's colour (cyan LAN, green WAN, amber relay), never a flat "online" green (Nick 2026-09-18: "my pixel is online thru LAN but it's green. Should be cyan. Device name however is the correct colour").
                            (
                                match tier_word.as_deref() {
                                    Some(w) => tr(Msg::OnlineVia(w)),
                                    None => tr(Msg::Online),
                                },
                                tier_colour.unwrap_or(*theme::SEARCH_FOUND_COLOUR),
                            )
                        } else {
                            (tr(Msg::Offline), *theme::LABEL_COLOUR)
                        };
                        flow.line(&mut canvas, ctx.text, &status, hspan2 * 0.85, status_colour, 400);
                        // The CLUTCH ladder detail is its own sentence — it used to be smuggled into the status line, which is why the transport never had room to be named.
                        if !link.is_empty() && !*is_self {
                            flow.line(&mut canvas, ctx.text, link, hspan2 * 0.75, *theme::LABEL_COLOUR, 400);
                        }
                        // SIGNING line — what the chain knows this device signs with, and whether the chain has locked it out. "Ed25519" alone here is the device that still needs a build past the basket; three names is one that has declared.
                        if let Some(fs) = fleet_schemes.as_ref() {
                            if let Some(mask) = fs.declared.get(pk) {
                                let words = super::scheme_words(*mask);
                                let colour = if super::FleetSchemes::is_basket(*mask) { *theme::CONTACT_NAME_COLOUR } else { *theme::LABEL_COLOUR };
                                flow.line(&mut canvas, ctx.text, &tr(Msg::DeviceSigns(&words)), hspan2 * 0.7, colour, 400);
                            }
                            // HARDWARE line — what the device says its root and plate are, and the level that states (fgtw::fleet::plate::level). A statement, said so in the words; a proven level waits for PIPE.
                            match fs.kinds.get(pk).copied() {
                                Some(kind) => {
                                    let (hw, lvl) = (super::plate_kind_words(kind), fgtw::fleet::plate::level(kind).unwrap_or(0));
                                    let colour = if lvl >= 3 { *theme::CONTACT_NAME_COLOUR } else { *theme::LABEL_COLOUR };
                                    flow.line(&mut canvas, ctx.text, &tr(Msg::DeviceLevel(hw, lvl)), hspan2 * 0.7, colour, 400);
                                }
                                None => flow.line(&mut canvas, ctx.text, &tr(Msg::DeviceLevelUnstated), hspan2 * 0.7, *theme::LABEL_COLOUR, 400),
                            }
                            if fs.locked.contains(pk) {
                                flow.line(&mut canvas, ctx.text, &tr(Msg::ChainLocked), hspan2 * 0.7, *theme::LABEL_COLOUR, 600);
                            }
                        }
                        // BUILD line — version · commit · os arch off the sealed pong tail (self shows its own build). A stale version here IS the not-updated indicator.
                        if !about.is_empty() {
                            flow.line(&mut canvas, ctx.text, &super::about_line_display(about), hspan2 * 0.7, *theme::LABEL_COLOUR, 400);
                        }
                        // ACTION pills — flow_pills sizes each to its label and WRAPS to the next band when the column runs out (Nick 2026-09-08: "if the user scales it such that Bridge / Rename / Revoke are too wide, revoke should wrap to the next line"). Same helper everywhere, so no page hand-rolls a row that can overflow.
                        if *retired {
                            let armed = self.fleet_release_armed.as_ref() == Some(pk);
                            flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &[
                                (&tr(Msg::ReleasePill { armed }), (btn_base + 24 + i as HitId), true, Some(*theme::PILL_RED)),
                            ], "Oxanium");
                        } else if *is_self {
                            // The self card's one action: Rename — this machine's name is the one most worth setting.
                            flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &[
                                (&tr(Msg::RenamePill), (btn_base + 56 + i as HitId), true, None),
                            ], "Oxanium");
                        } else {
                            // Bridge + Rename + the row's state pill (Revoke / Reinstate; a departure request's Approve and Deny sit at the top of the page). Revoke wears PILL_RED unarmed as well as armed: it is the hostile verb on this page and shouldn't have to be tapped once to look like it.
                            let mut pills: Vec<(std::borrow::Cow<'static, str>, HitId, bool, Option<(u32, u32)>)> = Vec::with_capacity(3);
                            let bridge_fill = if *online { Some(*theme::PILL_GREEN) } else { Some(*theme::PILL_GREY) };
                            pills.push((tr(Msg::BridgePill), (btn_base + 8 + i as HitId), true, bridge_fill));
                            pills.push((tr(Msg::RenamePill), (btn_base + 56 + i as HitId), true, None));
                            // A Photon on the alias alone (a ferros one) is locked out by the chain for good (LockListed has no reversal), so its locked row offers nothing, and its live row says Lock out (the owner 2026-11-18).
                            let alias_only = alias_only_set.contains(pk);
                            if row_locked {
                                if !alias_only {
                                    let armed = self.fleet_unlock_armed.as_ref() == Some(pk);
                                    pills.push((tr(Msg::ReinstatePill { armed }), (btn_base + 40 + i as HitId), true, if armed { Some(*theme::PILL_RED) } else { None }));
                                }
                            } else if alias_only {
                                let armed = self.fleet_lock_armed.as_ref() == Some(pk);
                                pills.push((tr(Msg::LockOutPill { armed }), (btn_base + 32 + i as HitId), true, Some(*theme::PILL_RED)));
                            } else {
                                let armed = self.fleet_lock_armed.as_ref() == Some(pk);
                                pills.push((tr(Msg::RevokePill { armed }), (btn_base + 32 + i as HitId), true, Some(*theme::PILL_RED)));
                            }
                            let refs: Vec<(&str, HitId, bool, Option<(u32, u32)>)> = pills.iter().map(|(l, h, e, f)| (l.as_ref(), *h, *e, *f)).collect();
                            flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &refs, "Oxanium");
                        }
                        // AIR between device cards — the whole point. Between cards (never after the last) the conversation's white hairline rides the midpoint (Nick 2026-09-03: "same white hairlines between messages"): pure white α=1/8 = VERSION_COLOUR, the between-messages divider treatment.
                        flow.gap(hspan2 * 0.6);
                        if i + 1 < devices.len() {
                            let ru = hairline_px(ctx.viewport.ru);
                            let hl = flow.band(ru as Coord);
                            pane_hairline(&mut canvas, &layout, hl.y, ru, None);
                            flow.gap(hspan2 * 0.6);
                        }
                    }
                    // No Remove pill: expulsion is not a verb (sovereign records) — a device leaves by its own signed departure. And leaving never frees the hardware: the brand outlives the membership until the owner releases it.
                    let single_copy = !devices
                        .iter()
                        .any(|(_, is_self, _, retired, ..)| !*is_self && !*retired);
                    if single_copy {
                        flow.prose(&mut canvas, ctx.text, &tr(Msg::SingleCopyWarning), hspan2, theme::PILL_RED.1, 500);
                    } else {
                        flow.prose(&mut canvas, ctx.text, &tr(Msg::DeviceSignsItselfOut), hspan2, *theme::LABEL_COLOUR, 400);
                    }
                    flow.gap(hspan2 * 0.5);
                    // Rename is per-card now (band 56+i) — the page-level stub pill retired with it.
                    let add_device_label = tr(fgtw::text::Msg::AddDevicePill);
                    flow_pills(
                        &mut flow,
                        &mut canvas,
                        ctx.text,
                        &mut chrome.hit_test_map,
                        buf_w,
                        buf_h,
                        ctx.pressed_hit,
                        hspan2,
                        &[(add_device_label.as_ref(), btn_base, true, None)],
                        "Open Sans",
                    );
                    flow.gap(hspan2);
                    measured_extent = Some((flow.used(), inset.h));
                }
                SettingsPage::Language => {
                    // LANGUAGE (Nick 2026-09-03: "separate Language page at the bottom of settings but above About... buttons for each language, rather than a dropdown that's hard to find"): one button per language, labelled in ITSELF (autonyms — a lost user must always recognise their own tongue). The current choice is the filled pill; a tap persists device-local display.lang and the whole UI re-renders thru tr().
                    let inset = layout.content_inset();
                    let mut flow = Flow::new(inset, settings_content_scroll);
                    flow.page_title(&mut canvas, ctx.text, &tr(Msg::LanguageLabel), tspan, *theme::CONTACT_NAME_COLOUR, 600);
                    flow.gap(hspan2 * 0.8);
                    let current = crate::ui::lang::lang();
                    for (i, l) in crate::ui::lang::Lang::ALL.iter().enumerate() {
                        let band = flow.band(hspan2 * 2.6);
                        let selected = *l == current;
                        draw_stub_pill_filled(
                            &mut canvas,
                            ctx.text,
                            &mut chrome.hit_test_map,
                            buf_w,
                            buf_h,
                            fluor::region::Region::new(band.x + hspan2 * 0.3, band.y + band.h * 0.08, (band.w * 0.6).max(hspan2 * 10.0).min(band.w - hspan2 * 0.6), band.h * 0.84),
                            l.autonym(),
                            btn_base + i as HitId,
                            ctx.pressed_hit,
                            true,
                            if selected { Some(*theme::PILL_GREEN) } else { None },
                            "Oxanium",
                        );
                        flow.gap(hspan2 * 0.5);
                    }
                    measured_extent = Some((flow.used(), inset.h));
                }
                SettingsPage::Security => {
                    // SECURITY on the shared model (fgtw::security, owner 2026-11-24: "I'd like to get it synchronized in the FGTW crate so ferros and Photon render the same"): the rows, their order, their words, when each is enabled and why not come from fgtw, drawn as one pill each with what it does (or why not) under it; Photon's own rows follow. The destructiveness ramp is the row's tone: green, yellow, orange, red.
                    let inset = layout.content_inset();
                    let mut flow = Flow::new(inset, settings_content_scroll);
                    flow.page_title(&mut canvas, ctx.text, &tr(Msg::PageName(page)), tspan, *theme::CONTACT_NAME_COLOUR, 600);
                    // Before attest the model gives no row and says why (owner, 2026-11-24: "if you cannot attest, there's ZERO reason my shit should get wiped"): nothing on this device can be changed or destroyed without the identity's handle or its fleet's consent.
                    let (intro, rows, names, status) = security_view.as_ref().expect("the Security page's model is gathered whenever the Security page is drawn");
                    let present = self.core.session.is_some();
                    flow.prose(&mut canvas, ctx.text, &tr(*intro), hspan2, *theme::LABEL_COLOUR, 400);
                    flow.gap(hspan2 * 0.6);
                    // One pill + its hint, flowed. Armed actions turn their hint red + bold — the confirm state IS the explanation.
                    let action = |flow: &mut Flow,
                                      canvas: &mut Canvas,
                                      text: &mut fluor::text::TextRenderer,
                                      hit_map: &mut [HitId],
                                      label: &str,
                                      hint: &str,
                                      slot: HitId,
                                      fill: (u32, u32),
                                      armed: bool,
                                      enabled: bool| {
                        let band = flow.band(hspan2 * 2.4);
                        let pill_h = band.h * 0.8;
                        let w = text
                            .measure_text(label, &TextStyle::new(pill_h * 0.5, 0))
                            + pill_h * 0.8
                            + hspan2 * 0.4;
                        let rect = fluor::region::Region::new(
                            band.x + hspan2 * 0.3,
                            band.y + (band.h - pill_h) * 0.5,
                            w.min(band.w - hspan2 * 0.6),
                            pill_h,
                        );
                        // A disabled pill stamps NO hit id (draw_stub_pill_filled's contract), so a fleet-of-one can't arm what it could never complete — the greying is the gate, not decoration.
                        draw_stub_pill_filled(canvas, text, hit_map, buf_w, buf_h, rect, label, btn_base + slot, ctx.pressed_hit, enabled, Some(if enabled { fill } else { *theme::PILL_GREY }), "Open Sans");
                        let (hc, hw) = if armed { (*theme::ERROR_TEXT_COLOUR, 600) } else { (*theme::LABEL_COLOUR, 400) };
                        let region = fluor::region::Region::new(flow.x, flow.y, flow.w, hspan2 * 1.6);
                        let n = settings_prose(canvas, text, region, hint, hspan2 * 0.85, hc, hw);
                        flow.y += (n.max(1) as Coord) * hspan2 * 0.85 * 1.25 + hspan2 * 0.9; // design: an empty hint still advances one line
                    };
                    for (i, row) in rows.iter().enumerate() {
                        // What a revoke is, once, before the first device.
                        if let Some(lead) = row.lead {
                            flow.prose(&mut canvas, ctx.text, &tr(lead), hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                            flow.gap(hspan2 * 0.4);
                        }
                        if let Some(line) = row.line(&names[i]) {
                            flow.line(&mut canvas, ctx.text, &tr(line), hspan2, *theme::CONTACT_NAME_COLOUR, 600);
                        }
                        let asked = status.as_ref().is_some_and(|(s, _)| *s == fgtw::security::Status { act: row.act, phase: fgtw::security::Phase::Asked });
                        let armed = self.security_page.armed(row.act);
                        // Asked, the same pill puts it back.
                        let label = if asked { tr(Msg::SecurityCancel) } else { tr(row.button(armed)) };
                        let note = row.note.map(tr).unwrap_or_default();
                        action(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, &label, &note, super::security::SECURITY_ROW_SLOT0 + i as HitId, super::security::tone_fill(row.tone), armed || asked, row.enabled);
                        if let Some(warn) = row.warn {
                            flow.prose(&mut canvas, ctx.text, &tr(warn), hspan2 * 0.9, *theme::ERROR_TEXT_COLOUR, 600);
                            flow.gap(hspan2 * 0.6);
                        }
                        // A shred asked: the handle typed here, its proof matched, then the shred.
                        if asked && row.act == fgtw::security::Act::Shred {
                            let checking = self.security_verify.is_some();
                            flow.prose(&mut canvas, ctx.text, &tr(Msg::ShredTypeHandle), hspan2, *theme::ERROR_TEXT_COLOUR, 600);
                            let tb_band = flow.band(hspan2 * 2.2);
                            if let Some(tb) = self.release_confirm_tb.as_mut() {
                                tb.set_font_size(hspan2, ctx.text);
                                tb.set_rect(tb_band.center_x(), tb_band.center_y(), tb_band.w * 0.9, tb_band.h * 0.85);
                                let id = tb.hit_id();
                                tb.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, Some(&mut chrome.hit_test_map), id);
                            }
                            if checking {
                                flow.line(&mut canvas, ctx.text, &tr(fgtw::text::Msg::RemoveChecking), hspan2, *theme::LABEL_COLOUR, 600);
                            } else if self.security_wrong {
                                flow.prose(&mut canvas, ctx.text, &tr(Msg::UnattendedMismatch), hspan2, *theme::ERROR_TEXT_COLOUR, 600);
                            }
                            flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &[
                                (&tr(row.button(false)), self.release_confirm_base, !checking, Some(super::security::tone_fill(row.tone))),
                            ], "Open Sans");
                            flow.gap(hspan2 * 0.6);
                        }
                    }
                    // The act under way or just ended, in the model's words.
                    if let Some(line) = status.as_ref().and_then(|(s, name)| s.msg(name)) {
                        flow.prose(&mut canvas, ctx.text, &tr(line), hspan2, *theme::SEARCH_FOUND_COLOUR, 600);
                        flow.gap(hspan2 * 0.6);
                    }
                    if !present {
                        flow.gap(hspan2);
                        measured_extent = Some((flow.used(), inset.h));
                    } else {
                        // THE OWNER'S REMOVAL (2026-11-22): after the first press the handle is typed here and Unbind sends the removal; the Depart machine checks the typed handle's proof and sends nothing on a mismatch. The warnings below say what the person releases past.
                        if self.settings_removeshred_armed {
                            let checking = self.release_verify.is_some();
                            let wrong = matches!(self.depart.as_ref().map(|m| m.removal()), Some(fgtw::flow::depart::Removal::TypeHandle { wrong: true }));
                            flow.prose(&mut canvas, ctx.text, &tr(fgtw::text::Msg::RemoveTypeHandle), hspan2, *theme::ERROR_TEXT_COLOUR, 600);
                            let tb_band = flow.band(hspan2 * 2.2);
                            if let Some(tb) = self.release_confirm_tb.as_mut() {
                                tb.set_font_size(hspan2, ctx.text);
                                tb.set_rect(tb_band.center_x(), tb_band.center_y(), tb_band.w * 0.9, tb_band.h * 0.85);
                                let id = tb.hit_id();
                                tb.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, Some(&mut chrome.hit_test_map), id);
                            }
                            if checking {
                                flow.line(&mut canvas, ctx.text, &tr(fgtw::text::Msg::RemoveChecking), hspan2, *theme::LABEL_COLOUR, 600);
                            } else if wrong {
                                flow.prose(&mut canvas, ctx.text, &tr(fgtw::text::Msg::RemoveHandleWrong), hspan2, *theme::ERROR_TEXT_COLOUR, 600);
                            }
                            flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &[
                                (&tr(fgtw::text::Msg::UnbindPill), self.release_confirm_base, !checking, Some(*theme::PILL_RED)),
                            ], "Open Sans");
                            flow.gap(hspan2 * 0.6);
                        }
                        // DEVICE-REMOVAL SAFETY (holdings.rs): while Release is armed or a copy-then-release is pending, what exists only on this device — so the second tap is an informed one — and the pill that copies it away first.
                        if self.settings_removeshred_armed || self.core.release_when_copied {
                            // Messages first (owner 2026-11-22: a release is never blocked by them, only warned about): what this device holds past every sibling's testimony.
                            let (rows, conversations) = self.core.release_unsynced;
                            if rows > 0 {
                                let (rows, conversations) = (crate::fmt_num64(rows), crate::fmt_num64(conversations));
                                flow.prose(&mut canvas, ctx.text, &tr(Msg::ReleaseRowsOnlyHere { rows: &rows, conversations: &conversations }), hspan2 * 0.9, *theme::ERROR_TEXT_COLOUR, 600);
                                flow.gap(hspan2 * 0.6);
                            }
                            if let Some(holdings::HoldingsShown { view, waiting, target }) = holdings::view(self.core.holdings_check.as_ref(), &self.core.contacts) {
                                let at_risk = matches!(view, holdings::HoldingsView::AtRisk { .. });
                                let (line, colour) = match view {
                                    holdings::HoldingsView::Checking => (tr(Msg::HoldingsChecking).into_owned(), *theme::LABEL_COLOUR),
                                    holdings::HoldingsView::NoKey => (tr(Msg::HoldingsNoKey).into_owned(), *theme::ERROR_TEXT_COLOUR),
                                    holdings::HoldingsView::Safe => (tr(Msg::HoldingsAllSafe).into_owned(), *theme::SEARCH_FOUND_COLOUR),
                                    holdings::HoldingsView::AtRisk { files, recordings, bytes } => {
                                        let (files, recordings, size) = (crate::fmt_num64(files), crate::fmt_num64(recordings), human_bytes(bytes));
                                        (tr(Msg::HoldingsAtRisk { files: &files, recordings: &recordings, size: &size }).into_owned(), *theme::ERROR_TEXT_COLOUR)
                                    }
                                };
                                flow.prose(&mut canvas, ctx.text, &line, hspan2 * 0.9, colour, 600);
                                if !waiting.is_empty() {
                                    flow.prose(&mut canvas, ctx.text, &tr(Msg::HoldingsWaiting(&waiting.join(", "))), hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                                }
                                flow.gap(hspan2 * 0.6);
                                // Phase 3: copy what exists only here to the most complete sibling, then release by itself — or stop waiting.
                                if let Some(name) = target.filter(|_| at_risk || self.core.release_when_copied) {
                                    if self.core.release_when_copied {
                                        action(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map,
                                            &tr(Msg::HoldingsStopWaiting),
                                            &tr(Msg::HoldingsCopyingTo(&name)),
                                            6, *theme::PILL_ORANGE, false, true);
                                    } else {
                                        action(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map,
                                            &tr(Msg::HoldingsCopyThenRelease),
                                            &tr(Msg::HoldingsCopyHint(&name)),
                                            6, *theme::PILL_GREEN, false, true);
                                    }
                                }
                            }
                        }
                        // THE HANDLE GATE (Nick 2026-12-08: "check the user identity presence by typing the handle and pressing enable or disable"): one panel for every switch that turns on or off only behind a typed handle, drawn where its switch is.
                        // Inline, never a floating overlay: the words that ask, the handle box, the mismatch line, then the yes pill and cancel.
                        macro_rules! handle_gate {
                            ($ask:expr, $yes:expr) => {{
                                let gate_ask = $ask;
                                let gate_yes = $yes;
                            flow.prose(&mut canvas, ctx.text, &gate_ask, hspan2, *theme::ERROR_TEXT_COLOUR, 600);
                            let tb_band = flow.band(hspan2 * 2.2);
                            if let Some(tb) = self.unattended_confirm_tb.as_mut() {
                                // Page-scale glyphs like every other box — without this it kept the constructor's placeholder 12.0 (field 2026-09-07: "itty bitty, half the size").
                                tb.set_font_size(hspan2, ctx.text);
                                tb.set_rect(tb_band.center_x(), tb_band.center_y(), tb_band.w * 0.9, tb_band.h * 0.85);
                                let id = tb.hit_id();
                                tb.render_content_into(
                                    &mut canvas,
                                    0.,
                                    0.,
                                    ctx.text,
                                    None,
                                    None,
                                    Some(&mut chrome.hit_test_map),
                                    id,
                                );
                            }
                            // The proof takes about a second: the line says it is being checked and the pill waits, so one press is seen to have landed.
                            let gate_checking = self.unattended_verify.is_some();
                            if gate_checking {
                                flow.line(&mut canvas, ctx.text, &tr(fgtw::text::Msg::RemoveChecking), hspan2, *theme::LABEL_COLOUR, 600);
                            } else if self.unattended_confirm_failed {
                                flow.line(&mut canvas, ctx.text, &tr(Msg::UnattendedMismatch), hspan2, *theme::ERROR_TEXT_COLOUR, 600);
                            }
                            flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &[
                                (&gate_yes, self.unattended_confirm_base, !gate_checking, Some(*theme::PILL_RED)),
                                (&tr(Msg::SecurityCancel), (self.unattended_confirm_base + 1), true, None),
                            ], "Open Sans");
                            }};
                        }
                        // Photon's own rows, after the shared ones.
                        // KILL (Nick 2026-09-10): Lock plus the process ending — one tap, no arm state. The hint carries the whole contract.
                        action(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map,
                            &tr(Msg::SecurityKill),
                            &tr(Msg::SecurityKillHint),
                            4, *theme::PILL_RED, false, true);
                        // DEVICE REMOTE CONTROL (Nick 2026-12-08: terminal access and bridge-device access are one setting): this device answering a sibling's commands, and this device signing a hello for the local bridge to work another.
                        // Off by default, device-local, never synced (docs/bridge.md Law 3; security audit UPW-027), and it turns on or off only behind the typed handle.
                        #[cfg(all(unix, not(target_os = "android")))]
                        if let Some(target_on) = self.unattended_confirm.filter(|_| self.confirm_switch == super::GatedSwitch::RemoteControl) {
                            handle_gate!(
                                tr(if target_on { fgtw::text::Msg::SecRemoteEnableAsk } else { fgtw::text::Msg::SecRemoteDisableAsk }),
                                tr(if target_on { fgtw::text::Msg::SecEnable } else { fgtw::text::Msg::SecDisable })
                            );
                        } else {
                            action(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map,
                                &tr(fgtw::text::Msg::SecRemote { on: self.core.bridge_shell }),
                                &tr(fgtw::text::Msg::SecRemoteHint),
                                5, if self.core.bridge_shell { *theme::PILL_GREEN } else { *theme::PILL_GREY }, false, true);
                        }
                        // THE REMOTE SHELL (owner 2026-12-30; fgtw BRIDGE.md section 8): a sibling's shell commands, apart from the other verbs remote control covers, because a shell hands over this user account.
                        // It can be turned on only while remote control is on, and off at any time. While a sibling has a shell running here, a line under the switch names it.
                        #[cfg(all(unix, not(target_os = "android")))]
                        if let Some(target_on) = self.unattended_confirm.filter(|_| self.confirm_switch == super::GatedSwitch::Shell) {
                            handle_gate!(
                                tr(if target_on { fgtw::text::Msg::SecShellEnableAsk } else { fgtw::text::Msg::SecShellDisableAsk }),
                                tr(if target_on { fgtw::text::Msg::SecEnable } else { fgtw::text::Msg::SecDisable })
                            );
                        } else {
                            action(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map,
                                &tr(fgtw::text::Msg::SecShell { on: self.core.remote_shell }),
                                &tr(fgtw::text::Msg::SecShellHint),
                                super::security::SECURITY_SHELL_SLOT, if self.core.remote_shell { *theme::PILL_GREEN } else { *theme::PILL_GREY }, false, self.core.bridge_shell || self.core.remote_shell);
                            for name in Self::remote_shells_open(&self.core, self.bridge_fg.as_ref()) {
                                flow.line(&mut canvas, ctx.text, &tr(fgtw::text::Msg::SecShellOpen(&name)), hspan2, *theme::SEARCH_FOUND_COLOUR, 600);
                            }
                        }
                        // ROOT FOR REMOTE COMMANDS (owner 2026-12-17): a sudo in a sibling's command runs as root here, each one under that device's signed grant.
                        // It can be turned on only while remote control is on, and off at any time.
                        #[cfg(any(target_os = "linux", target_os = "macos"))]
                        if let Some(target_on) = self.unattended_confirm.filter(|_| self.confirm_switch == super::GatedSwitch::Root) {
                            handle_gate!(
                                tr(if target_on { fgtw::text::Msg::SecRootEnableAsk } else { fgtw::text::Msg::SecRootDisableAsk }),
                                tr(if target_on { fgtw::text::Msg::SecEnable } else { fgtw::text::Msg::SecDisable })
                            );
                        } else {
                            action(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map,
                                &tr(fgtw::text::Msg::SecRoot { on: self.core.bridge_root }),
                                &tr(fgtw::text::Msg::SecRootHint),
                                7, if self.core.bridge_root { *theme::PILL_GREEN } else { *theme::PILL_GREY }, false, self.core.shell_allowed() || self.core.bridge_root);
                        }
                        flow.gap(hspan2 * 0.4);
                        // LEAVER's pending departure (owner, 2026-11-10): it is asking the person's devices, approve on any of them. No words, and nothing about which devices answered or how they are reached. A denied request says so; asking again (Release) makes a new request.
                        if self.depart.as_ref().is_some_and(|m| m.asking()) {
                            flow.prose(&mut canvas, ctx.text, &tr(fgtw::text::Msg::DepartWaitingLine), hspan2 * 1.1, *theme::SEARCH_FOUND_COLOUR, 600);
                            flow.gap(hspan2 * 0.6);
                        } else if self.depart_was_denied {
                            flow.prose(&mut canvas, ctx.text, &tr(fgtw::text::Msg::DepartDenied), hspan2 * 1.1, *theme::ERROR_TEXT_COLOUR, 600);
                            flow.gap(hspan2 * 0.6);
                        }
                        flow.line(&mut canvas, ctx.text, &tr(Msg::SecurityStatusLine), hspan2, *theme::LABEL_COLOUR, 400);
                        flow.gap(hspan2 * 0.8);
                        // ── Load on startup (Nick 2026-09-03: auto-attest does no good unless the app also LOADS on reboot — the two belong side by side). The OS artifact IS the setting (platform::autostart, default-ON); the dispatch in protocol.rs works from any page, only the render lives here.
                        #[cfg(not(target_os = "android"))]
                        {
                            let cb_band = flow.band(hspan2 * 2.0);
                            if let Some(cb) = self.settings_background_check.as_mut() {
                                let label = tr(Msg::LoadOnStartup);
                                cb.set_label(&*label);
                                cb.set_font_size(hspan2);
                                let cb_h = hspan2 * 1.3;
                                let label_w = ctx.text.measure_text(&label, &TextStyle::new(hspan2, 0));
                                let w = cb_h + hspan2 * 0.5 + label_w + hspan2 * 0.3;
                                cb.set_rect(cb_band.x + w * 0.5, cb_band.center_y(), w, cb_h);
                                cb.render_content_into(
                                    &mut canvas,
                                    ctx.text,
                                    None,
                                    Some(&mut chrome.hit_test_map),
                                );
                            }
                            flow.prose(&mut canvas, ctx.text, &tr(Msg::LoadOnStartupExplainer), hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                            flow.gap(hspan2 * 0.8);
                        }
                        // ── Bulletproof bridge (Nick 2026-09-07): the headless-lifeline watcher (docs/headless-lifeline.md) as a checkbox — the OS artifact IS the setting (platform::lifeline); the toggle dispatch rides protocol.rs like every settings checkbox.
                        #[cfg(any(target_os = "linux", target_os = "macos"))]
                        {
                            if let Some(cb) = self.settings_lifeline_check.as_mut() {
                                flow_checkbox(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, cb, &tr(Msg::LifelineCheckbox), hspan2);
                            }
                            flow.prose(&mut canvas, ctx.text, &tr(Msg::LifelineExplainer), hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                            flow.gap(hspan2 * 0.8);
                        }
                        // ── DANGEROUS: unattended auto-attest-on-reboot. Off by default. Two states, both INLINE (no floating overlay — an over-content modal drawn after chrome.flatten_into never composited its glyphs): the checkbox+disclaimer, OR (while a flip is pending) a handle-entry confirmation that re-proves the operator before arming/disarming.
                        flow.line(&mut canvas, ctx.text, &tr(Msg::UnattendedTitle), hspan2, *theme::CONTACT_NAME_COLOUR, 600);
                        if let Some(target_on) = self.unattended_confirm.filter(|_| self.confirm_switch == super::GatedSwitch::Unattended) {
                            handle_gate!(tr(if target_on { Msg::UnattendedArmExplainer } else { Msg::UnattendedDisarmExplainer }), tr(if target_on { Msg::Arm } else { Msg::Disarm }));
                        } else {
                            let armed = self
                                .settings_unattended_check
                                .as_ref()
                                .map(|c| c.is_checked())
                                .unwrap_or(false);
                            if let Some(cb) = self.settings_unattended_check.as_mut() {
                                let label = cb.label().to_string();
                                flow_checkbox(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, cb, &label, hspan2);
                            }
                            let (dc, dw) = if armed { (*theme::ERROR_TEXT_COLOUR, 600) } else { (*theme::LABEL_COLOUR, 400) };
                            flow.prose(&mut canvas, ctx.text, &tr(Msg::UnattendedWarning), hspan2 * 0.9, dc, dw);
                        }
                        flow.gap(hspan2);
                        measured_extent = Some((flow.used(), inset.h));
                    }
                }
                SettingsPage::Recovery => {
                    // RECOVERY, Flow rework (ticket queue 2026-09-02): everything wraps at the pane edge, the checkbox positions inline (the About-checkbox pattern), and the measured extent replaces the hand-counted 8-row estimate.
                    let inset = layout.content_inset();
                    let mut flow = Flow::new(inset, settings_content_scroll);
                    flow.page_title(&mut canvas, ctx.text, &tr(Msg::PageName(page)), tspan, *theme::CONTACT_NAME_COLOUR, 600);
                    flow.line(&mut canvas, ctx.text, &tr(Msg::Custodians), hspan2, *theme::CONTACT_NAME_COLOUR, 600);
                    flow.gap(hspan2 * 0.4);
                    if let Some(cb) = self.settings_custodian_check.as_mut() {
                        flow_checkbox(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, cb, &tr(Msg::CustodianCheckbox), hspan2);
                    }
                    flow.gap(hspan2 * 0.6);
                    // Why ONE tick box and nothing else: you volunteer as a custodian, but nobody — including you — sees WHOSE recoveries you hold a share of, and an owner never learns which friends hold theirs. Not knowing who to lean on is the anti-collusion property: shares that can't be enumerated can't be gathered.
                    flow.prose(
                        &mut canvas,
                        ctx.text,
                        &tr(Msg::CustodianExplainer),
                        hspan2,
                        *theme::LABEL_COLOUR,
                        400,
                    );
                    // Identity-backup section COMMENTED OUT (Nick 2026-09-01) — custodians are the recovery story; a portable identity backup file re-creates the very honeypot the register model removed.
                    measured_extent = Some((flow.used(), inset.h));
                }
                SettingsPage::Appearance => {
                    let rows = layout
                        .content_scrolled(8, settings_content_scroll)
                        .split_v([1.0; 8]);
                    settings_line(
                        &mut canvas,
                        ctx.text,
                        rows[0],
                        &tr(Msg::PageName(page)),
                        tspan,
                        *theme::CONTACT_NAME_COLOUR,
                        600,
                    );
                    settings_line(
                        &mut canvas,
                        ctx.text,
                        rows[1],
                        &tr(Msg::Theme),
                        hspan2,
                        *theme::LABEL_COLOUR,
                        400,
                    );
                    if let Some(dd) = self.settings_theme_dropdown.as_mut() {
                        dd.render_content_into(
                            &mut canvas,
                            0.,
                            0.,
                            ctx.text,
                            None,
                            Some(&mut chrome.hit_test_map),
                        );
                    }
                    settings_line(
                        &mut canvas,
                        ctx.text,
                        rows[3],
                        &tr(Msg::PartyColours),
                        hspan2,
                        *theme::LABEL_COLOUR,
                        400,
                    );
                    settings_line(
                        &mut canvas,
                        ctx.text,
                        rows[4],
                        &tr(Msg::ZoomTextSize),
                        hspan2,
                        *theme::LABEL_COLOUR,
                        400,
                    );
                    if let Some(sl) = self.settings_zoom_slider.as_mut() {
                        sl.render_content_into(
                            &mut canvas,
                            Some(&mut chrome.hit_test_map),
                            sl.hit_id(),
                        );
                    }
                    settings_line(
                        &mut canvas,
                        ctx.text,
                        rows[6],
                        &tr(Msg::ColourCalibration),
                        hspan2,
                        *theme::LABEL_COLOUR,
                        400,
                    );
                }
                SettingsPage::Notifications => {
                    // NOTIFICATIONS, Flow rework: one checkbox per flowed band (left-aligned, widths measured per label), everything wraps, measured extent replaces the row estimate. Presence stays COMMENTED OUT (Nick 2026-09-01) — field + dispatch compiled for a one-line restore.
                    let inset = layout.content_inset();
                    let mut flow = Flow::new(inset, settings_content_scroll);
                    flow.page_title(&mut canvas, ctx.text, &tr(Msg::NotificationsTitle), tspan, *theme::CONTACT_NAME_COLOUR, 600);
                    flow.gap(hspan2 * 0.4);
                    // The background/load-on-startup toggle MOVED to Security (Nick 2026-09-03) — it belongs beside the auto-attest arm it enables, not among the alert sounds.
                    // The wave toggles (ring, vibrate on incoming, hold every wave) moved home to the Wave page (Nick 2026-09-16).
                    let chime = tr(Msg::ChimeNewMessage);
                    let vib_msg = tr(Msg::VibrateNewMessage);
                    let edit_hist = tr(Msg::KeepEditHistory);
                    let boxes: [(Option<&mut fluor::widgets::Checkbox>, &str); 3] = [
                        (self.settings_chime_check.as_mut(), &*chime),
                        (self.settings_vibrate_msg_check.as_mut(), &*vib_msg),
                        (self.settings_history_check.as_mut(), &*edit_hist),
                    ];
                    for (cb, label) in boxes {
                        let Some(cb) = cb else { continue };
                        flow_checkbox(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, cb, label, hspan2);
                    }
                    flow.gap(hspan2 * 0.6);
                    flow.prose(
                        &mut canvas,
                        ctx.text,
                        &tr(Msg::PerContactOverride),
                        hspan2,
                        *theme::LABEL_COLOUR,
                        400,
                    );
                    measured_extent = Some((flow.used(), inset.h));
                }
                SettingsPage::Updates => {
                    // UPDATES on the Flow (2026-09-09): everything wraps at the pane edge — title, version, the auto-check box, the two channel pills as a wrapping pill row, then the status line or the download bar.
                    let inset = layout.content_inset();
                    let mut flow = Flow::new(inset, settings_content_scroll);
                    flow.page_title(&mut canvas, ctx.text, &tr(Msg::UpdatesTitle), tspan, *theme::CONTACT_NAME_COLOUR, 600);
                    flow.line(&mut canvas, ctx.text, &tr(Msg::PhotonVersion(&version_dozenal_glyphs())), hspan2, *theme::CONTACT_NAME_COLOUR, 400);
                    flow.gap(hspan2 * 0.5);
                    // ORDER (Nick 2026-09-09): version, then the GREEN release pill with what's new IN THAT RELEASE beneath it (the offered version's notes, fetched beside the manifest — not the running build's), then the AMBER dev pill with its beta invitation (and, on a dev build, what is coming). Each pill sizes to its label and wraps onto its own line when the pane is narrow.
                    let ours = crate::network::updates::our_version();
                    let pill_state = |kind: &str, avail_fill: (u32, u32), state: &ChannelCheck, busy: bool| -> (String, (u32, u32), bool) {
                        match state {
                            ChannelCheck::Idle | ChannelCheck::Checking => (tr(Msg::UpdateChecking(kind)).into_owned(), *theme::PILL_GREY, false),
                            ChannelCheck::Failed => (tr(Msg::UpdateUnavailable(kind)).into_owned(), *theme::PILL_GREY, false),
                            ChannelCheck::Ready(None) => (tr(Msg::UpdateNoBuild(kind)).into_owned(), *theme::PILL_GREY, false),
                            // Tuple equality IS the truth: patch 0 is the release marker and the version scheme guarantees a dev build never wears it.
                            ChannelCheck::Ready(Some(row)) if row.version == ours => {
                                let ver = dozenal_version_tuple(row.version);
                                (tr(Msg::UpdateAlreadyOn { kind, ver: &ver }).into_owned(), *theme::PILL_GREY, false)
                            }
                            ChannelCheck::Ready(Some(row)) => {
                                let ver = dozenal_version_tuple(row.version);
                                (tr(Msg::UpdateGet { kind, ver: &ver }).into_owned(), avail_fill, !busy)
                            }
                        }
                    };
                    // Status: the download bar while bytes stream (label flips "Downloading" → "Updating…" at the end), else the last APPLY outcome — drawn RIGHT UNDER the channel pill that started it (Nick 2026-09-10), at the page bottom only for an auto-update nobody pressed.
                    let update_progress = self.core.update_progress;
                    let update_status = self.update_status.clone();
                    let update_active_dev = self.core.update_active_dev;
                    let draw_update_status = |flow: &mut Flow, canvas: &mut Canvas, text: &mut fluor::text::TextRenderer| {
                        if let Some((done, total)) = update_progress {
                            let finishing = total > 0 && done >= total;
                            let label = if finishing {
                                tr(Msg::Updating)
                            } else if total > 0 {
                                tr(Msg::Downloading)
                            } else {
                                tr(Msg::DownloadingSize(&crate::unit_size(done as u64, crate::SizeUnit::MiB)))
                            };
                            flow.gap(hspan2 * 0.3);
                            flow.line(canvas, text, &label, hspan2, *theme::CONTACT_NAME_COLOUR, 500);
                            let bar = flow.band(hspan2 * 0.6);
                            // The bar: proportional fill THEN full-width track. fluor is under-blend (FIRST paint wins), so the fill MUST be painted before the track.
                            let bar_w = bar.w as isize;
                            let bar_y = bar.y as isize;
                            let bar_h = (bar.h * 0.6) as isize;
                            if total > 0 {
                                let fill_w = (bar.w as f64 * (done as f64 / total as f64)) as isize;
                                // WHY/PROOF: done/total are reported counters, as above — the fill is held inside its track.
                                paint::fill_rect(canvas, bar.x as isize, bar_y, fill_w.clamp(0, bar_w), bar_h, *theme::PROGRESS_FILL, None, None);
                            }
                            paint::fill_rect(canvas, bar.x as isize, bar_y, bar_w, bar_h, *theme::PROGRESS_TRACK, None, None);
                        } else if let Some(status) = &update_status {
                            flow.gap(hspan2 * 0.3);
                            flow.line(canvas, text, status, hspan2, *theme::CONTACT_NAME_COLOUR, 500);
                        }
                    };
                    let (rl, rf, re) = pill_state("release", *theme::PILL_GREEN, &self.core.update_release, self.core.update_busy);
                    flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &[
                        (&rl, (btn_base + 1), re, Some(rf)),
                    ], "Oxanium");
                    if update_active_dev == Some(false) {
                        draw_update_status(&mut flow, &mut canvas, ctx.text);
                    }
                    {
                        // The release the green pill names: its minor is the notes section. Fetched notes first (they describe releases newer than this build); the compiled-in copy covers the case where the offered release IS this build (or the fetch hasn't landed).
                        let offered_minor: Option<usize> = match &self.core.update_release {
                            ChannelCheck::Ready(Some(row)) => Some(row.version.1),
                            _ => None,
                        };
                        if let Some(minor) = offered_minor {
                            let sect = format!("v{minor}");
                            let mut items = self
                                .core
                                .update_notes
                                .as_deref()
                                .map(|t| crate::ui::release_notes::section_of(t, &sect))
                                .unwrap_or_default();
                            if items.is_empty() {
                                items = crate::ui::release_notes::section(&sect);
                            }
                            if !items.is_empty() {
                                flow.gap(hspan2 * 0.3);
                                flow.line(&mut canvas, ctx.text, &tr(Msg::WhatsNew(&crate::fmt_num(minor as u32))), hspan2, *theme::CONTACT_NAME_COLOUR, 600);
                                for item in &items {
                                    flow.prose(&mut canvas, ctx.text, &format!("• {item}"), hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                                }
                            }
                        }
                    }
                    flow.gap(hspan2 * 0.6);
                    let (dl, df, de) = pill_state("dev", *theme::PILL_AMBER, &self.core.update_dev, self.core.update_busy);
                    flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &[
                        (&dl, (btn_base + 2), de, Some(df)),
                    ], "Oxanium");
                    if update_active_dev == Some(true) {
                        draw_update_status(&mut flow, &mut canvas, ctx.text);
                    }
                    flow.gap(hspan2 * 0.3);
                    flow.prose(&mut canvas, ctx.text, &tr(Msg::DevChannelHint), hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                    // Notes belong to releases only (Nick 2026-11-06): a dev build shows none of its own.
                    flow.gap(hspan2 * 0.6);
                    if let Some(cb) = self.settings_autoupdate_check.as_mut() {
                        let label = cb.label().to_string();
                        flow_checkbox(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, cb, &label, hspan2);
                    }
                    flow.gap(hspan2 * 0.4);
                    if update_active_dev.is_none() {
                        draw_update_status(&mut flow, &mut canvas, ctx.text);
                    }
                    measured_extent = Some((flow.used(), inset.h));
                }
                SettingsPage::Diagnostics if self.diag_log_view => {
                    // The in-app log viewer: two full-height header rows PINNED (unscrolled — the Back pill must stay reachable while the view opens at the bottom of a 30k-row log), then the decoded records at HALF line height (dense), scrolling UNDER a clip that starts below the header. Culled to the visible slice — drawing ~40 rows is one frame's work. Row geometry mirrors diag_log_row_rect / the extent math exactly.
                    let inset = layout.content_inset();
                    let line = layout.content_line_h();
                    // Records clip BELOW the pinned header band.
                    let content_clip = fluor::paint::Clip::new(
                        inset.x as usize,
                        (inset.y + 2. * line) as usize,
                        inset.right() as usize,
                        inset.bottom() as usize,
                    );
                    let header = layout.content_scrolled(2, 0.0).split_v([1.0; 2]);
                    let hr = header[0].split_h([2.0, 1.0]);
                    settings_line(
                        &mut canvas,
                        ctx.text,
                        hr[0],
                        &tr(Msg::LogTitle),
                        tspan,
                        *theme::CONTACT_NAME_COLOUR,
                        600,
                    );
                    draw_stub_pill(
                        &mut canvas,
                        ctx.text,
                        &mut chrome.hit_test_map,
                        buf_w,
                        buf_h,
                        hr[1].center_h(0.85),
                        &tr(Msg::DiagBack),
                        btn_base + 3,
                        ctx.pressed_hit,
                    );
                    let meta = if let Some((idx, lines)) = &self.diag_log_inspect {
                        let ts = self
                            .diag_log_rows
                            .get(*idx)
                            .filter(|r| r.osc != 0)
                            .map(|r| {
                                vsf::types::EagleTime::from_oscillations(r.osc)
                                    .to_datetime()
                                    .format("%m-%d %H:%M:%S%.3f")
                                    .to_string()
                            })
                            .unwrap_or_default();
                        tr(Msg::DiagRecordInspect { ts: &ts, lines: lines.len() }).into_owned()
                    } else if self.diag_log_rx.is_some() {
                        tr(Msg::DiagDecoding).into_owned()
                    } else if self.diag_log_rows.is_empty() {
                        tr(Msg::LogEmpty).into_owned()
                    } else {
                        let size = crate::unit_size(crate::log_size_bytes() as u64, crate::SizeUnit::KiB);
                        let mut m = tr(Msg::DiagMeta {
                            count: self.diag_log_rows.len(),
                            size: &size,
                        })
                        .into_owned();
                        if self.diag_log_rows.len() >= DIAG_LOG_MAX_ROWS {
                            m.push_str(&tr(Msg::DiagTrimmed));
                        }
                        m
                    };
                    settings_line(
                        &mut canvas,
                        ctx.text,
                        header[1],
                        &meta,
                        hspan2,
                        *theme::LABEL_COLOUR,
                        400,
                    );

                    let row_h = line * 0.5;
                    // INSPECTOR: the tapped record's coloured VSF pretty-print, span by span (the same output vsfinfo pipes to a terminal, ANSI parsed to fluor colours). Same culling/extent math as the list — one branch, then done.
                    if let Some((_, ins_lines)) = &self.diag_log_inspect {
                        let first = ((settings_content_scroll / row_h).floor()) as usize;
                        let visible = (inset.h / row_h).ceil() as usize + 2;
                        let size = row_h * 0.62;
                        for i in first..(first + visible).min(ins_lines.len()) { // the algorithm: the last page of the list is shorter than a full view
                            let r = diag_log_row_rect(&layout, settings_content_scroll, i);
                            if r.y > inset.y + inset.h {
                                break;
                            }
                            let mut x = r.x;
                            for (span, colour) in &ins_lines[i] {
                                ctx.text.draw_text_left(
                                    &mut canvas,
                                    span,
                                    x,
                                    r.center_y(),
                                    &TextStyle::new(size, *colour).font("Oxanium"),
                                    Some(content_clip),
                                    None,
                                );
                                x += ctx
                                    .text
                                    .measure_text(span, &TextStyle::new(size, 0).font("Oxanium"));
                            }
                        }
                        // The list rendering below is the OTHER mode.
                    } else {
                        // First visible record: the band's top scrolls as inset.y + 2·line − scroll, the clip top sits at inset.y + 2·line, so the first index is simply scroll/row_h. +2 rows of slack covers the fractional edges.
                        let first = ((settings_content_scroll / row_h).floor()) as usize;
                        let visible = (inset.h / row_h).ceil() as usize + 2;
                        let size = row_h * 0.62;
                        for i in first..(first + visible).min(self.diag_log_rows.len()) { // the last page is shorter, as above
                            let r = diag_log_row_rect(&layout, settings_content_scroll, i);
                            if r.y > inset.y + inset.h {
                                break;
                            }
                            let rec = &self.diag_log_rows[i];
                            // Display-edge time render (records store eagle time binary).
                            // Wall-clock coordinate for correlating with photonlog and adb, not a quantity: arabic clock time in every base.
                            let ts = if rec.osc != 0 {
                                vsf::types::EagleTime::from_oscillations(rec.osc)
                                    .to_datetime()
                                    .format("%m-%d %H:%M:%S%.3f")
                                    .to_string()
                            } else {
                                "\u{2014}".to_string()
                            };
                            let (lvl, colour) = match rec.level {
                                4 => ("E", (*theme::ERROR_TEXT_COLOUR)),
                                3 => ("W", (*theme::HOURGLASS_COLOUR)),
                                2 => ("I", (*theme::CONTACT_NAME_COLOUR)),
                                1 => ("D", (*theme::LABEL_COLOUR)),
                                0 => ("T", (*theme::LABEL_COLOUR)),
                                _ => ("?", (*theme::LABEL_COLOUR)),
                            };
                            ctx.text.draw_text_left(
                                &mut canvas,
                                &format!("{ts} {lvl}  {}", rec.msg),
                                r.x,
                                r.center_y(),
                                &TextStyle::new(size, colour).font("Oxanium"),
                                Some(content_clip),
                                None,
                            );
                        }
                    }
                }
                SettingsPage::Wave => {
                    // THE WAVE PAGE (Nick 2026-09-16, "a wave config screen"): this device's hearing (the earpiece trim in STOPS — "ideally not dB"), its voice (the per-mic profiles the calibration learned, forget / measure now), the last wave's stats, and the wave preferences. Everything but the trim and the ritual is data the app already held and used to let die in the log.
                    let inset = layout.content_inset();
                    let mut flow = Flow::new(inset, settings_content_scroll);
                    flow.page_title(&mut canvas, ctx.text, &tr(Msg::PageName(page)), tspan, *theme::CONTACT_NAME_COLOUR, 600);
                    flow.prose(&mut canvas, ctx.text, &tr(Msg::WaveIntro), hspan2, *theme::LABEL_COLOUR, 400);
                    // ── Hearing: the trim.
                    flow.gap(hspan2 * 0.6);
                    flow.line(&mut canvas, ctx.text, &tr(Msg::WaveHearingHead), hspan2 * 1.05, *theme::CONTACT_NAME_COLOUR, 600);
                    {
                        let stops = crate::platform::audio::rx_trim_stops();
                        // Stops are a signed doubling count, so in dozenal they take the arrows, always shown (↑Zil at nominal); hex and arabic keep +/−.
                        let stops_s = match (stops.signum(), crate::dozenal_ui()) {
                            (-1, true) => format!("{}{}", crate::DMS_DOWN, crate::fmt_num((-stops) as u32)),
                            (_, true) => format!("{}{}", crate::DMS_UP, crate::fmt_num(stops as u32)),
                            (-1, false) => format!("\u{2212}{}", crate::fmt_num((-stops) as u32)),
                            (1, false) => format!("+{}", crate::fmt_num(stops as u32)),
                            _ => crate::fmt_num(0),
                        };
                        let route = crate::platform::audio::route_id();
                        // WHY: the volume is the PLATFORM's report, and some devices report a boost above unity (dB > 0).
                        // PROOF: a share is part of its whole and `fmt_share` asserts it — the external value is bounded here, where it enters, so a boosting device reads as full rather than crashing the page.
                        let rocker = crate::platform::audio::current_volume_db().map(|db| crate::fmt_share(((10f32.powf(db / 20.0) * 1000.0).round() as u64).min(1000), 1000)).unwrap_or_else(|| "?".into());
                        flow.line(&mut canvas, ctx.text, &tr(Msg::WaveHearingLine { stops: &stops_s, route: &route, rocker: &rocker }), hspan2 * 0.95, *theme::LABEL_COLOUR, 400);
                        // THE TRIM BAR (Nick 2026-09-16): a track with a tick per stop from quiet-min (−Lun) to loud-max (+Lun), the current stop a bright marker with its dozenal doubling count above it, the ends labelled — so the ear can see how much room it has left either way.
                        {
                            let max = crate::platform::audio::RX_TRIM_MAX_STOPS;
                            let band = flow.band(hspan2 * 3.2);
                            let margin = hspan2 * 1.2;
                            let (x0, x1) = (band.x + margin, band.x + band.w - margin);
                            let ty = band.y + band.h * 0.55;
                            let step = (x1 - x0) / (2 * max) as f32;
                            paint::fill_rect(&mut canvas, x0 as isize, ty as isize, (x1 - x0) as isize, 0, *theme::LABEL_COLOUR, None, None);
                            for k in -max..=max {
                                let x = x0 + (k + max) as f32 * step;
                                let (h, colour) = if k == stops {
                                    (hspan2 * 1.1, *theme::SEARCH_FOUND_COLOUR)
                                } else if k == 0 {
                                    (hspan2 * 0.7, *theme::CONTACT_NAME_COLOUR)
                                } else {
                                    (hspan2 * 0.45, *theme::LABEL_COLOUR)
                                };
                                let wpx = if k == stops { (hspan2 * 0.18).max(2.0) } else { 1.0 };
                                paint::fill_rect(&mut canvas, (x - wpx * 0.5) as isize, (ty - h * 0.5) as isize, wpx as isize, h as isize, colour, None, None);
                            }
                            let glyph_style = TextStyle::new(hspan2 * 0.9, *theme::SEARCH_FOUND_COLOUR).weight(600).font("Oxanium");
                            let mx = x0 + (stops + max) as f32 * step;
                            ctx.text.draw_text_center(&mut canvas, &crate::dms_doublings_glyphs(stops), mx, band.y + hspan2 * 0.9, &glyph_style, None, None);
                            let end_style = TextStyle::new(hspan2 * 0.75, *theme::LABEL_COLOUR).weight(500);
                            let ly = band.y + band.h - hspan2 * 0.15;
                            ctx.text.draw_text_left(&mut canvas, &tr(Msg::WaveTrimQuietMin), band.x, ly, &end_style, None, None);
                            ctx.text.draw_text_right(&mut canvas, &tr(Msg::WaveTrimLoudMax), band.x + band.w, ly, &end_style, None, None);
                        }
                        flow.prose(&mut canvas, ctx.text, &tr(Msg::WaveTrimWhy), hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                        let can_down = stops > -crate::platform::audio::RX_TRIM_MAX_STOPS;
                        let can_up = stops < crate::platform::audio::RX_TRIM_MAX_STOPS;
                        flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &[
                            (&tr(Msg::WaveQuieter), (btn_base + 0), can_down, None),
                            (&tr(Msg::WaveLouder), (btn_base + 1), can_up, None),
                        ], "Open Sans");
                    }
                    // ── TEST YOUR MICROPHONE (Nick 2026-10-31: "for waves, probably show the waveform and/or levels and allow to cycle thru devices"): the microphone opened on the page and nothing sent, its level in stops below full scale and the last ~1.3 s as a waveform, the microphone and speaker pickers beside it (the same picks a wave uses).
                    {
                        flow.gap(hspan2 * 0.6);
                        flow.line(&mut canvas, ctx.text, &tr(Msg::WaveTestHead), hspan2 * 1.05, *theme::CONTACT_NAME_COLOUR, 600);
                        let (mic_pick, out_pick) = crate::platform::audio::picks();
                        let (mic_open, out_open) = crate::platform::audio::opened();
                        let test_label = tr(if self.mic_test { Msg::WaveTestStop } else { Msg::WaveTestStart }).into_owned();
                        let mic_label = super::app_core::Core::device_label("\u{1F3A4}", mic_pick, mic_open);
                        let out_label = super::app_core::Core::device_label("\u{1F50A}", out_pick, out_open);
                        let green = |on: bool| if on { Some(*theme::PILL_GREEN) } else { None };
                        let mut row: Vec<(&str, HitId, bool, Option<(u32, u32)>)> = vec![(test_label.as_str(), btn_base + 20, true, green(self.mic_test)), (mic_label.as_str(), btn_base + 21, true, None)];
                        // A phone's output is its route (the wave screen's route pill), not a named device.
                        if cfg!(not(target_os = "android")) {
                            row.push((out_label.as_str(), btn_base + 22, true, None));
                        }
                        flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &row, "Open Sans");
                        if self.mic_test {
                            // Level in stops below the 24-bit full scale (1 stop = ×2), from the newest frame; halves, so a talker's swing reads.
                            let full = (1u32 << 23) as f32;
                            let stops_of = |m: u32| if m == 0 { 24.0 } else { (full / m as f32).log2() };
                            let now = self.mic_levels.back().copied().unwrap_or(0);
                            let level = crate::fmt_halves((2.0 * stops_of(now)).round() as i32);
                            flow.line(&mut canvas, ctx.text, &tr(Msg::WaveTestLevel(&level)), hspan2 * 0.95, *theme::LABEL_COLOUR, 400);
                            // The waveform: one column per 5 ms frame, oldest at the left, height by stops — full scale fills it, 12 stops down is the floor.
                            let band = flow.band(hspan2 * 4.0);
                            let n = super::settings::MIC_LEVEL_FRAMES;
                            let page_clip = Some(fluor::paint::Clip::new(inset.x as usize, inset.y as usize, (inset.x + inset.w) as usize, (inset.y + inset.h) as usize));
                            let colw = band.w / n as f32;
                            let floor_stops = (1u32 << 3) as f32 + (1u32 << 2) as f32;
                            for (i, &m) in self.mic_levels.iter().enumerate() {
                                let fill = 1.0 - stops_of(m) / floor_stops;
                                if fill <= 0.0 {
                                    continue;
                                }
                                // The capture is clamped to the 24-bit rails, so a frame's mean is at most full scale: 0 stops, a full column.
                                let hgt = band.h * fill;
                                let x = band.x + (n - self.mic_levels.len() + i) as f32 * colw;
                                paint::fill_rect(&mut canvas, x as isize, (band.y + band.h - hgt) as isize, colw.ceil() as isize, hgt as isize, *theme::SEARCH_FOUND_COLOUR, page_clip, None);
                            }
                            // The meter moves: the next frame draws the next audio.
                            ctx.window.request_redraw();
                        }
                    }
                    // ── Voice: the profiles.
                    flow.gap(hspan2 * 0.6);
                    flow.line(&mut canvas, ctx.text, &tr(Msg::WaveVoiceHead), hspan2 * 1.05, *theme::CONTACT_NAME_COLOUR, 600);
                    flow.prose(&mut canvas, ctx.text, &tr(Msg::WaveVoiceWhy), hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                    let profiles = self.wave_profiles.clone();
                    if profiles.is_empty() {
                        flow.line(&mut canvas, ctx.text, &tr(Msg::WaveNoProfiles), hspan2 * 0.95, *theme::LABEL_COLOUR, 400);
                    }
                    for (i, (mic, voiced, floor, n)) in profiles.iter().enumerate().take(6) {
                        let v = crate::fmt_num(voiced.round() as u32);
                        // The quiet floor is a fraction of a coarse unit on every phone we have met — shown as a share of one.
                        // WHY: the floor is a LEARNED profile value synced from the fleet's settings, not our own arithmetic this frame.
                        // PROOF: bounded at the edge, so a stored value above full scale reads as full instead of tripping `fmt_share`'s assert.
                        let f = crate::fmt_share(((*floor * 1000.0).round() as u64).min(1000), 1000);
                        let ns = crate::fmt_num(*n);
                        flow.line(&mut canvas, ctx.text, &tr(Msg::WaveMicLine { mic, voiced: &v, floor: &f, n: &ns }), hspan2 * 0.95, *theme::LABEL_COLOUR, 400);
                        flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.8, &[
                            (&tr(Msg::WaveForget), (btn_base + 8 + i as u16), true, None),
                        ], "Open Sans");
                    }
                    if self.wave_measure_rx.is_some() {
                        flow.line(&mut canvas, ctx.text, &tr(Msg::WaveListening), hspan2 * 0.95, *theme::SEARCH_FOUND_COLOUR, 500);
                    } else {
                        if let Some(m) = self.wave_measured.as_ref() {
                            let line = if m.voiced_frames >= 600 {
                                let v = crate::fmt_num(m.voiced);
                                let f = crate::fmt_share(((m.floor * 1000.0).round() as u64).min(1000), 1000); // learned floor, bounded at the edge as above
                                tr(Msg::WaveMeasured { voiced: &v, floor: &f }).into_owned()
                            } else {
                                tr(Msg::WaveMeasuredQuiet).into_owned()
                            };
                            flow.line(&mut canvas, ctx.text, &line, hspan2 * 0.95, *theme::LABEL_COLOUR, 400);
                        }
                        let idle = self.core.active_wave.is_none();
                        flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &[
                            (&tr(Msg::WaveMeasureNow), (btn_base + 2), idle, None),
                        ], "Open Sans");
                    }
                    // ── The last wave.
                    flow.gap(hspan2 * 0.6);
                    flow.line(&mut canvas, ctx.text, &tr(Msg::WaveLastHead), hspan2 * 1.05, *theme::CONTACT_NAME_COLOUR, 600);
                    match crate::wave::last_wave() {
                        Some(w) => {
                            let dur = super::wave_ui::fmt_duration_secs(w.seconds as i64);
                            let path = tr(if w.lan_path { Msg::WavePathLan } else { Msg::WavePathWan });
                            let (fl, em, mx) = (crate::fmt_num(w.rtt_floor_ms), crate::fmt_num(w.rtt_ema_ms), crate::fmt_num(w.rtt_max_ms));
                            flow.line(&mut canvas, ctx.text, &tr(Msg::WaveLastLink { dur: &dur, path: &path, floor: &fl, ema: &em, max: &mx }), hspan2 * 0.95, *theme::LABEL_COLOUR, 400);
                            let (lost, of, filled) = (crate::fmt_num64(w.windows_lost), crate::fmt_num64(w.windows_in), crate::fmt_num64(w.fills_got));
                            flow.line(&mut canvas, ctx.text, &tr(Msg::WaveLastLoss { lost: &lost, of: &of, filled: &filled }), hspan2 * 0.95, *theme::LABEL_COLOUR, 400);
                            let rate = if w.tier_end + 1 == crate::wave::engine::TIER_RATES.len() { "plaid".to_string() } else { format!("{} kbps", crate::fmt_num((crate::wave::engine::TIER_RATES[w.tier_end] / 1000) as u32)) };
                            let (ups, downs, peer) = (crate::fmt_num(w.tier_ups), crate::fmt_num(w.tier_downs), crate::fmt_num(w.peer_lost_max));
                            flow.line(&mut canvas, ctx.text, &tr(Msg::WaveLastLadder { rate: &rate, ups: &ups, downs: &downs, peer: &peer }), hspan2 * 0.95, *theme::LABEL_COLOUR, 400);
                            let x10 = |v: u32| format!("{}.{}", crate::fmt_num(v / 10), crate::fmt_num(v % 10));
                            let (st, en, vo) = (x10(w.makeup_start_x10), x10(w.makeup_end_x10), crate::fmt_num(w.measured_voiced));
                            flow.line(&mut canvas, ctx.text, &tr(Msg::WaveLastLevel { start: &st, end: &en, voiced: &vo }), hspan2 * 0.95, *theme::LABEL_COLOUR, 400);
                            for (voiced, from, to) in &w.reaims {
                                let (v, f, t) = (crate::fmt_num(*voiced), x10(*from), x10(*to));
                                flow.line(&mut canvas, ctx.text, &tr(Msg::WaveLastReaim { voiced: &v, from: &f, to: &t }), hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                            }
                            let (un, tr_) = (crate::fmt_num64(w.underruns), crate::fmt_num64(w.trims));
                            flow.line(&mut canvas, ctx.text, &tr(Msg::WaveLastJitter { underruns: &un, trims: &tr_ }), hspan2 * 0.95, *theme::LABEL_COLOUR, 400);
                        }
                        None => {
                            flow.line(&mut canvas, ctx.text, &tr(Msg::WaveNoWaveYet), hspan2 * 0.95, *theme::LABEL_COLOUR, 400);
                        }
                    }
                    // ── Preferences.
                    flow.gap(hspan2 * 0.6);
                    flow.line(&mut canvas, ctx.text, &tr(Msg::WavePrefsHead), hspan2 * 1.05, *theme::CONTACT_NAME_COLOUR, 600);
                    let ring_wave = tr(Msg::RingIncomingWave);
                    let vib_wave = tr(Msg::VibrateIncomingWave);
                    let wave_hold = tr(Msg::HoldWavesOnDevice);
                    let voice_dsp = tr(Msg::VoiceDsp);
                    let in_call = tr(Msg::InCallMode);
                    let boxes: [(Option<&mut fluor::widgets::Checkbox>, &str); 5] = [
                        (self.settings_ring_wave_check.as_mut(), &*ring_wave),
                        (self.settings_vibrate_wave_check.as_mut(), &*vib_wave),
                        (self.settings_wave_hold_check.as_mut(), &*wave_hold),
                        (self.settings_voice_dsp_check.as_mut(), &*voice_dsp),
                        (self.settings_in_call_check.as_mut(), &*in_call),
                    ];
                    for (cb, label) in boxes {
                        let Some(cb) = cb else { continue };
                        flow_checkbox(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, cb, label, hspan2);
                    }
                    flow.gap(hspan2);
                    measured_extent = Some((flow.used(), inset.h));
                }
                SettingsPage::Vault => {
                    // THE VAULT'S PHYSIQUE (Nick 2026-09-14: "would be nice to see the stats"). Read-only; the snapshot is fetched off-thread on page entry and on Refresh (the librarian's mailbox queues behind commits). Sizes ride dms_size (DMS dozenal / hex bits / arabic), counts ride fmt_num64 — the number doctrine end to end.
                    let inset = layout.content_inset();
                    let mut flow = Flow::new(inset, settings_content_scroll);
                    flow.page_title(&mut canvas, ctx.text, &tr(Msg::PageName(page)), tspan, *theme::CONTACT_NAME_COLOUR, 600);
                    flow.prose(&mut canvas, ctx.text, &tr(Msg::VaultIntro), hspan2, *theme::LABEL_COLOUR, 400);
                    flow.gap(hspan2 * 0.4);
                    match self.vault_stats.as_ref() {
                        Some(v) => {
                            let bb = v.engine.block_bytes;
                            // manifestus invariants, read in one librarian call: the plow never trails the reap, and live blocks are a subset of the occupied ones.
                            let occupied_blocks = v.engine.plow - v.engine.reap;
                            let dead_blocks = occupied_blocks - v.engine.live_blocks;
                            // Each size as its doubling count and its exact byte count (Nick 2026-11-17: "doesn't show sizes in bytecounts").
                            let sized = |n: u64| format!("{} ({})", crate::dms_size(n), crate::byte_count(n));
                            let cap = sized(v.engine.tract_blocks * bb);
                            let odo = sized(v.engine.plow * bb);
                            let now = sized(occupied_blocks * bb);
                            let live = sized(v.engine.live_blocks * bb);
                            let dead = sized(dead_blocks * bb);
                            let entries = crate::fmt_num64(v.engine.live_entries);
                            let commits = crate::fmt_num64(v.engine.generation);
                            for line in [
                                tr(Msg::VaultCapacity(&cap)),
                                tr(Msg::VaultOccupied { now: &now, live: &live, dead: &dead }),
                                tr(Msg::VaultLiveEntries(&entries)),
                                tr(Msg::VaultOdometer(&odo)),
                                tr(Msg::VaultCommits(&commits)),
                            ] {
                                flow.line(&mut canvas, ctx.text, &line, hspan2 * 0.95, *theme::LABEL_COLOUR, 400);
                            }
                            flow.gap(hspan2 * 0.3);
                            let (health, colour) = if v.degraded {
                                (tr(Msg::VaultDegraded), *theme::DEGRADED_TEXT)
                            } else if v.repaired > 0 {
                                let n = crate::fmt_num64(v.repaired as u64);
                                (std::borrow::Cow::Owned(tr(Msg::VaultHealed(&n)).into_owned()), *theme::CONTACT_NAME_COLOUR)
                            } else {
                                (tr(Msg::VaultHealthOk), *theme::LABEL_COLOUR)
                            };
                            flow.line(&mut canvas, ctx.text, &health, hspan2 * 0.95, colour, 400);
                        }
                        None => {
                            flow.line(&mut canvas, ctx.text, &tr(Msg::VaultReading), hspan2, *theme::LABEL_COLOUR, 400);
                        }
                    }
                    // WHERE THE KEY SALT LIVES (owner, 2026-12-24): what the open recorded, one atomic load, never a vault read.
                    {
                        let chip = crate::storage::salt_chip_name();
                        let said = match crate::storage::salt_place() {
                            crate::storage::SaltPlace::Chip => Some((tr(Msg::VaultSaltChip(chip)), *theme::LABEL_COLOUR)),
                            crate::storage::SaltPlace::Trial => Some((tr(Msg::VaultSaltTrial(chip)), *theme::LABEL_COLOUR)),
                            crate::storage::SaltPlace::Vault => Some((tr(Msg::VaultSaltVault), *theme::LABEL_COLOUR)),
                            crate::storage::SaltPlace::Unreadable => Some((tr(Msg::VaultSaltLost), *theme::DEGRADED_TEXT)),
                            crate::storage::SaltPlace::Unasked => None,
                        };
                        if let Some((line, colour)) = said {
                            flow.gap(hspan2 * 0.3);
                            flow.line(&mut canvas, ctx.text, &line, hspan2 * 0.95, colour, 400);
                        }
                    }
                    // WHAT HOLDS THE SPACE (Nick 2026-09-14): per-conversation totals for the active filter, largest first — a row-record walk, no disk. The active pill wears the found-green fill; the sizes ride dms_size like everything above.
                    flow.gap(hspan2 * 0.6);
                    flow.line(&mut canvas, ctx.text, &tr(Msg::VaultSpaceHead), hspan2 * 1.05, *theme::CONTACT_NAME_COLOUR, 600);
                    // Each pill's slot as driver.rs dispatches it: beams came later (slot 7) and draws beside waves.
                    let fvals = [
                        (super::VaultFilter::All, 1),
                        (super::VaultFilter::Waves, 2),
                        (super::VaultFilter::Beams, 7),
                        (super::VaultFilter::Pictures, 3),
                        (super::VaultFilter::Songs, 4),
                        (super::VaultFilter::Files, 5),
                        (super::VaultFilter::Kept, 6),
                    ];
                    let labels: [String; 7] = [
                        tr(Msg::VaultFilterAll).into_owned(),
                        tr(Msg::VaultFilterWaves).into_owned(),
                        tr(Msg::VaultFilterBeams).into_owned(),
                        tr(Msg::VaultFilterPictures).into_owned(),
                        tr(Msg::VaultFilterSongs).into_owned(),
                        tr(Msg::VaultFilterFiles).into_owned(),
                        tr(Msg::VaultFilterKept).into_owned(),
                    ];
                    let active_fill = (theme::near_black(*theme::SEARCH_FOUND_COLOUR, 0.35), theme::near_black(*theme::SEARCH_FOUND_COLOUR, 0.5));
                    let pills: Vec<(&str, HitId, bool, Option<(u32, u32)>)> = fvals
                        .iter()
                        .zip(labels.iter())
                        .map(|((f, slot), l)| (l.as_str(), (btn_base + *slot), true, (self.vault_filter == *f).then_some(active_fill)))
                        .collect();
                    flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.8, &pills, "Open Sans");
                    match self.vault_breakdown.as_ref() {
                        Some(rows) if !rows.is_empty() => {
                            for (name, bytes, count) in rows {
                                let size = format!("{} ({})", crate::dms_size(*bytes), crate::byte_count(*bytes));
                                let n = crate::fmt_num64(*count);
                                flow.line(&mut canvas, ctx.text, &tr(Msg::VaultConvLine { size: &size, name, count: &n }), hspan2 * 0.95, *theme::LABEL_COLOUR, 400);
                            }
                        }
                        _ => {
                            flow.line(&mut canvas, ctx.text, &tr(Msg::VaultBinEmpty), hspan2 * 0.95, *theme::LABEL_COLOUR, 400);
                        }
                    }
                    flow.gap(hspan2 * 0.6);
                    flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &[
                        (&tr(Msg::VaultRefresh), (btn_base + 0), true, None),
                    ], "Open Sans");
                    // WHAT THIS DEVICE KEEPS (keep.rs, Nick 2026-11-17): this device's limits or the fleet's, then an age and a size slider per kind, each labelled from where its handle sits now (so the label follows a drag before the release writes it).
                    flow.gap(hspan2 * 0.8);
                    flow.line(&mut canvas, ctx.text, &tr(Msg::KeepHead), hspan2 * 1.05, *theme::CONTACT_NAME_COLOUR, 600);
                    flow.prose(&mut canvas, ctx.text, &tr(Msg::KeepIntro), hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                    flow.gap(hspan2 * 0.3);
                    let follows = keep_follows;
                    flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.85, &[
                        (&tr(Msg::BeamThisDevice), (btn_base + 8), true, (!follows).then_some(active_fill)),
                        (&tr(Msg::BeamFollowFleet), (btn_base + 9), true, follows.then_some(active_fill)),
                    ], "Open Sans");
                    for (k, kind) in super::keep::KeepKind::ALL.iter().enumerate() {
                        flow.gap(hspan2 * 0.5);
                        let head = match kind {
                            super::keep::KeepKind::Wave => tr(Msg::KeepWaves),
                            super::keep::KeepKind::Beam => tr(Msg::KeepBeams),
                            super::keep::KeepKind::Pigeon => tr(Msg::KeepPigeons),
                        };
                        flow.line(&mut canvas, ctx.text, &head, hspan2 * 0.95, *theme::CONTACT_NAME_COLOUR, 600);
                        for (j, age) in [true, false].into_iter().enumerate() {
                            let i = k * 2 + j;
                            let v = self.keep_sliders[i].value();
                            let line = match (age, super::keep::limit_from_slider(age, v)) {
                                (true, Some(osc)) => tr(Msg::KeepAge(&super::keep::age_label(osc))).into_owned(),
                                (true, None) => tr(Msg::KeepAgeForever).into_owned(),
                                (false, Some(n)) => tr(Msg::KeepSize(&format!("{} ({})", crate::dms_size(n), crate::byte_count(n)))).into_owned(),
                                (false, None) => tr(Msg::KeepSizeAny).into_owned(),
                            };
                            flow.line(&mut canvas, ctx.text, &line, hspan2 * 0.85, *theme::LABEL_COLOUR, 400);
                            let band = flow.band(hspan2 * 1.4);
                            let sl = &mut self.keep_sliders[i];
                            sl.set_rect(band.center_x(), band.center_y(), band.w * 0.9, hspan2 * 0.8);
                            let id = sl.hit_id();
                            sl.render_content_into(&mut canvas, Some(&mut chrome.hit_test_map), id);
                        }
                    }
                    flow.gap(hspan2);
                    measured_extent = Some((flow.used(), inset.h));
                }
                SettingsPage::Diagnostics => {
                    // DIAGNOSTICS on the Flow (2026-09-09): the log line and the note prompt wrap at the pane edge like every other page; the four actions are a wrapping pill row; the note box and the hard-logs box sit inline.
                    let inset = layout.content_inset();
                    let mut flow = Flow::new(inset, settings_content_scroll);
                    flow.page_title(&mut canvas, ctx.text, &tr(Msg::PageName(page)), tspan, *theme::CONTACT_NAME_COLOUR, 600);
                    // The live size, not just the cap: "how much have I got to send" is the question this page exists to answer.
                    let used = crate::log_size_bytes();
                    let cap = crate::LOG_CAP_BYTES;
                    let pct = if cap > 0 { used * 100 / cap } else { 0 };
                    flow.prose(&mut canvas, ctx.text, &tr(Msg::DiagInfo { used: &human_bytes(used), cap: &human_bytes(cap), pct: pct as u64 }), hspan2, *theme::LABEL_COLOUR, 400);
                    // The last wave's link (Nick 2026-09-10): the round trip as a dozenal-metric FREQUENCY (Zila = 1 Hz, Zilor = 2 Hz, Ter = 4 Hz, each digit a doubling), the loss ring, the buffer target.
                    {
                        let rtt = crate::wave::LAST_LINK_RTT_MS.load(std::sync::atomic::Ordering::Relaxed);
                        let line = if rtt == 0 {
                            tr(Msg::NoWaveYet).into_owned()
                        } else {
                            let loss = crate::fmt_num(crate::wave::LAST_LINK_LOSS.load(std::sync::atomic::Ordering::Relaxed));
                            let buffer = crate::fmt_num(crate::wave::LAST_LINK_TARGET.load(std::sync::atomic::Ordering::Relaxed));
                            tr(Msg::LastWave { link: &crate::link_rtt_label(rtt), loss: &loss, buffer: &buffer }).into_owned()
                        };
                        flow.line(&mut canvas, ctx.text, &line, hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                    }
                    flow.gap(hspan2 * 0.4);
                    // Submit greys while an upload is in flight or the log hasn't grown past the last successful submit — a resend then would be a byte-identical dup.
                    let submit_disabled = self.log_submit_inflight || self.log_submitted_len == Some(crate::log_size_bytes());
                    flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &[
                        (&tr(Msg::DiagClear), (btn_base + 0), true, None),
                        (&tr(Msg::DiagSubmit), (btn_base + 2), !submit_disabled, None),
                        (&tr(Msg::DiagView), (btn_base + 3), true, None),
                    ], "Open Sans");
                    flow.gap(hspan2 * 0.6);
                    flow.prose(&mut canvas, ctx.text, &tr(Msg::OptionalNote), hspan2, *theme::LABEL_COLOUR, 400);
                    let tb_band = flow.band(hspan2 * 2.2);
                    if let Some(tb) = self.settings_note_textbox.as_mut() {
                        tb.set_font_size(hspan2, ctx.text);
                        tb.set_rect(tb_band.center_x(), tb_band.center_y(), tb_band.w * 0.95, tb_band.h * 0.85);
                        let id = tb.hit_id();
                        tb.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, Some(&mut chrome.hit_test_map), id);
                    }
                    flow.gap(hspan2 * 0.6);
                    if let Some(cb) = self.settings_hardlogs_check.as_mut() {
                        let label = cb.label().to_string();
                        flow_checkbox(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, cb, &label, hspan2);
                    }
                    // THE DEBUG ROW (Nick 2026-10-03, "you can't chord on Android"): the bracket-chord toggles as pills, on a dev-line Android build only (a desktop has the keyboard). Slots 10.. of the settings pill block, dispatched on the Diagnostics page; the destructive chords (nuke, un-attest, the x) are left to the keyboard.
                    if cfg!(target_os = "android") && crate::is_dev_build() && !self.diag_log_view {
                        flow.gap(hspan2 * 0.6);
                        flow.line(&mut canvas, ctx.text, "[ ] chords", hspan2 * 0.9, *theme::LABEL_COLOUR, 600);
                        let labels: Vec<String> = DEBUG_PILL_CHORDS.iter().map(|k| {
                            let hint = super::CHORD_HINTS.iter().find(|(key, _)| key == k).map(|(_, h)| *h).unwrap_or("");
                            format!("{k} · {hint}")
                        }).collect();
                        let pills: Vec<(&str, HitId, bool, Option<(u32, u32)>)> = labels.iter().enumerate().map(|(i, l)| (l.as_str(), btn_base + DEBUG_PILL_SLOT0 + i as HitId, true, None)).collect();
                        flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &pills, "Open Sans");
                    }
                    flow.gap(hspan2);
                    measured_extent = Some((flow.used(), inset.h));
                }
                SettingsPage::Octopus => {
                    // THE OCTOPUS PAGE (octopus.rs, Nick 2026-11-10): fgtw.org's buckets as pills (the first tap arms, the second clears), Nuke all the same way, then the worker's activity log and this device's phonebook.
                    // Admin text for the one person who opened it, in English only.
                    let inset = layout.content_inset();
                    let mut flow = Flow::new(inset, settings_content_scroll);
                    flow.page_title(&mut canvas, ctx.text, &tr(Msg::PageName(page)), tspan, *theme::CONTACT_NAME_COLOUR, 600);
                    let busy = self.octopus_rx.is_some();
                    if let Some(status) = self.octopus_status.as_deref() {
                        flow.prose(&mut canvas, ctx.text, status, hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                    }
                    // The handle box: Filter turns what is typed into its proof on this device and narrows everything below to that identity; All lifts the filter.
                    flow.prose(&mut canvas, ctx.text, "A handle here filters everything below to that identity", hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                    let tb_band = flow.band(hspan2 * 2.2);
                    if let Some(tb) = self.octopus_search_textbox.as_mut() {
                        tb.set_font_size(hspan2, ctx.text);
                        tb.set_rect(tb_band.center_x(), tb_band.center_y(), tb_band.w * 0.95, tb_band.h * 0.85);
                        let id = tb.hit_id();
                        tb.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, Some(&mut chrome.hit_test_map), id);
                    }
                    let nuke_armed = self.octopus_armed == Some(OCTOPUS_PILL_NUKE);
                    let nuke_label = match (self.octopus_who.is_some(), nuke_armed) {
                        (false, false) => "Nuke all",
                        (false, true) => "Really nuke all?",
                        (true, false) => "Clear this identity",
                        (true, true) => "Really clear this identity?",
                    };
                    let mut top: Vec<(&str, HitId, bool, Option<(u32, u32)>)> = vec![("Filter", btn_base + OCTOPUS_PILL_FILTER, !busy, None)];
                    if self.octopus_who.is_some() {
                        top.push(("All", btn_base + OCTOPUS_PILL_ALL, !busy, None));
                    }
                    top.push(("Refresh", btn_base + OCTOPUS_PILL_REFRESH, !busy, None));
                    top.push((nuke_label, btn_base + OCTOPUS_PILL_NUKE, !busy, Some(*theme::PILL_RED)));
                    flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &top, "Open Sans");
                    if let Some(view) = self.octopus_view.as_ref() {
                        flow.gap(hspan2 * 0.6);
                        flow.line(&mut canvas, ctx.text, if self.octopus_who.is_some() { "fgtw.org buckets, this identity's objects only" } else { "fgtw.org buckets" }, hspan2 * 0.9, *theme::LABEL_COLOUR, 600);
                        let labels: Vec<(String, HitId)> = view.buckets.iter().take(OCTOPUS_BUCKET_SLOTS as usize).enumerate().map(|(i, b)| {
                            let slot = OCTOPUS_PILL_BUCKET0 + i as HitId;
                            let label = if self.octopus_armed == Some(slot) { format!("Really clear {}?", b.name) } else { format!("{} · {}", b.name, crate::fmt_num64(b.count)) };
                            (label, slot)
                        }).collect();
                        let pills: Vec<(&str, HitId, bool, Option<(u32, u32)>)> = labels.iter().map(|(l, slot)| (l.as_str(), btn_base + *slot, !busy, (self.octopus_armed == Some(*slot)).then(|| *theme::PILL_RED))).collect();
                        flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.8, &pills, "Open Sans");
                        flow.gap(hspan2 * 0.6);
                        flow.line(&mut canvas, ctx.text, "fgtw.org activity, newest first", hspan2 * 0.9, *theme::LABEL_COLOUR, 600);
                        for e in view.entries.iter().rev() {
                            let mut line = format!("{}  {}  {}", crate::fmt_when(e.t), e.kind, e.msg);
                            if let Some(hp) = e.hp {
                                line.push_str(&format!("  id {}", crate::fp(&hp)));
                            }
                            if let Some(dev) = e.dev {
                                line.push_str(&format!("  dev {}", crate::fp(&dev)));
                            }
                            if let Some(ip) = e.ip {
                                line.push_str(&format!("  {ip}"));
                            }
                            flow.prose(&mut canvas, ctx.text, &line, hspan2 * 0.75, *theme::LABEL_COLOUR, 400);
                        }
                    }
                    flow.gap(hspan2 * 0.6);
                    flow.line(&mut canvas, ctx.text, "This device's phonebook", hspan2 * 0.9, *theme::LABEL_COLOUR, 600);
                    for p in self.octopus_peers.iter().filter(|p| self.octopus_who.is_none_or(|w| p.handle_proof == w)) {
                        let line = format!("id {}  dev {}  {}  seen {}", crate::fp(&p.handle_proof), crate::fp(p.device_pubkey.as_bytes()), p.ip, crate::fmt_when(p.local_seen));
                        flow.prose(&mut canvas, ctx.text, &line, hspan2 * 0.75, *theme::LABEL_COLOUR, 400);
                    }
                    flow.gap(hspan2);
                    measured_extent = Some((flow.used(), inset.h));
                }
                SettingsPage::Ideas => {
                    // IDEAS & FIXES (ideas.rs, docs/ideas.md): the explainer, the box, the two pills, then everything this device sent with its status.
                    let inset = layout.content_inset();
                    let mut flow = Flow::new(inset, settings_content_scroll);
                    flow.page_title(&mut canvas, ctx.text, &tr(Msg::PageName(page)), tspan, *theme::CONTACT_NAME_COLOUR, 600);
                    flow.gap(hspan2 * 0.4);
                    flow.prose(&mut canvas, ctx.text, &tr(Msg::IdeasIntro), hspan2, *theme::LABEL_COLOUR, 400);
                    flow.gap(hspan2 * 0.4);
                    let tb_band = flow.band(hspan2 * 2.2);
                    if let Some(tb) = self.ideas_textbox.as_mut() {
                        tb.set_font_size(hspan2, ctx.text);
                        tb.set_rect(tb_band.center_x(), tb_band.center_y(), tb_band.w * 0.95, tb_band.h * 0.85);
                        let id = tb.hit_id();
                        tb.render_content_into(&mut canvas, 0., 0., ctx.text, None, None, Some(&mut chrome.hit_test_map), id);
                    }
                    flow.gap(hspan2 * 0.4);
                    flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &[
                        (&tr(Msg::IdeasSendIdea), (btn_base + IDEAS_PILL_IDEA), true, None),
                        (&tr(Msg::IdeasSendFix), (btn_base + IDEAS_PILL_FIX), true, None),
                    ], "Open Sans");
                    // Everyone's ideas are public (Nick 2026-10-28): while words are in the box the ones sharing them show right here — is it already in the bucket? — and with the box empty the whole list closes the page.
                    // The state leads, in plain words (Nick 2026-10-28: "so they can see if it's in the works, done or whatever"), then the kind and the id it is known by.
                    let gripe_row = |kind: &str, state: &str, version: &str, id: &[u8; 32]| format!("{}{} · {} · {}", tr(Msg::IdeaState(state)), if version.is_empty() { String::new() } else { format!(" {}", version) }, kind, hex::encode(&id[..4]));
                    let typing = self.ideas_textbox.as_ref().is_some_and(|tb| !tb.chars.is_empty());
                    let typed_now: String = self.ideas_textbox.as_ref().map(|tb| tb.chars.iter().collect()).unwrap_or_default();
                    let everyone: Vec<(String, String, String)> = super::app_core::Core::ranked_public_gripes(&self.public_gripes, &typed_now).into_iter().map(|g| (gripe_row(&g.kind, &g.state, &g.version, &g.id), g.text.clone(), g.note.clone())).collect();
                    let list_rows = |flow: &mut Flow, canvas: &mut Canvas, text: &mut fluor::text::TextRenderer, rows: &[(String, String, String)]| {
                        for (head, body, note) in rows {
                            flow.gap(hspan2 * 0.3);
                            flow.line(canvas, text, head, hspan2 * 0.9, *theme::SEARCH_FOUND_COLOUR, 600);
                            flow.prose(canvas, text, body, hspan2 * 0.95, *theme::LABEL_COLOUR, 400);
                            if !note.is_empty() {
                                flow.prose(canvas, text, note, hspan2 * 0.9, *theme::CONTACT_NAME_COLOUR, 400);
                            }
                        }
                    };
                    if typing {
                        flow.gap(hspan2 * 0.8);
                        flow.line(&mut canvas, ctx.text, &tr(Msg::IdeasLikeYours), hspan2 * 1.05, *theme::CONTACT_NAME_COLOUR, 600);
                        if everyone.is_empty() {
                            flow.prose(&mut canvas, ctx.text, &tr(Msg::IdeasNothingLikeIt), hspan2, *theme::LABEL_COLOUR, 400);
                        }
                        list_rows(&mut flow, &mut canvas, ctx.text, &everyone);
                    }
                    flow.gap(hspan2 * 0.6);
                    if let Some(cb) = self.settings_ideas_ticker_check.as_mut() {
                        flow_checkbox(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, cb, &tr(Msg::IdeasTicker), hspan2);
                    }
                    flow.gap(hspan2 * 0.8);
                    flow.line(&mut canvas, ctx.text, &tr(Msg::IdeasYours), hspan2 * 1.05, *theme::CONTACT_NAME_COLOUR, 600);
                    if self.my_gripes.is_empty() {
                        flow.prose(&mut canvas, ctx.text, &tr(Msg::IdeasNone), hspan2, *theme::LABEL_COLOUR, 400);
                    }
                    let rows: Vec<(String, String, String)> = self.my_gripes.iter().map(|g| (gripe_row(&g.kind, &g.state, &g.version, &g.id), g.text.clone(), g.note.clone())).collect();
                    list_rows(&mut flow, &mut canvas, ctx.text, &rows);
                    if !typing {
                        flow.gap(hspan2 * 0.8);
                        flow.line(&mut canvas, ctx.text, &tr(Msg::IdeasEveryone), hspan2 * 1.05, *theme::CONTACT_NAME_COLOUR, 600);
                        if everyone.is_empty() {
                            flow.prose(&mut canvas, ctx.text, &tr(Msg::IdeasEveryoneNone), hspan2, *theme::LABEL_COLOUR, 400);
                        }
                        list_rows(&mut flow, &mut canvas, ctx.text, &everyone);
                    }
                    flow.gap(hspan2);
                    measured_extent = Some((flow.used(), inset.h));
                }
                SettingsPage::Conversations => {
                    // CONVERSATIONS (docs/molecules.md §10, Nick 2026-09-15: the explanation belongs in the doc AND somewhere easily viewable in the app): how groups work in plain words, the default newcomer-history policy for groups this identity founds (a fleet setting, born linked), then every group we stand in with a Mute pill (this device only).
                    let inset = layout.content_inset();
                    let line_h = layout.content_line_h();
                    let cx = inset.x + inset.w * 0.5;
                    let wrap_w = inset.w - line_h;
                    let page_clip = Some(fluor::paint::Clip::new(inset.x as usize, inset.y as usize, (inset.x + inset.w) as usize, (inset.y + inset.h) as usize));
                    let prose_style = TextStyle::new(hspan2 * 0.75, *theme::LABEL_COLOUR).weight(400).font("Oxanium");
                    let head_style = TextStyle::new(hspan2, *theme::CONTACT_NAME_COLOUR).weight(600).font("Oxanium");
                    let mut y = inset.y - settings_content_scroll;
                    // The page's own name, but under the title arc (ferros), which already names it.
                    if arc.is_none() {
                        ctx.text.draw_text_center(&mut canvas, &tr(Msg::PageName(page)), cx, y + line_h * 0.5, &head_style, page_clip, None);
                        y += line_h * 1.4;
                    }
                    y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::MoleculesExplainHead), &TextStyle::new(hspan2, *theme::SEARCH_FOUND_COLOUR).weight(600).font("Oxanium"), line_h, page_clip);
                    for line in tr(Msg::MoleculesExplainProse).lines() {
                        y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, line, &prose_style, line_h * 0.8, page_clip);
                        y += line_h * 0.3;
                    }
                    y += line_h * 0.4;
                    // The default newcomer-history policy for groups WE found — the founding picker reads it; a fleet setting, born linked.
                    y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::DefaultHistoryHead), &head_style, line_h, page_clip);
                    y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::DefaultHistoryNote), &prose_style, line_h * 0.8, page_clip);
                    y += line_h * 0.3;
                    {
                        let from_gen = self.core.fleet_settings.as_ref().and_then(|fs| fs.effective("molecule.history_from_genesis")).and_then(|v| v.as_u64()).map_or(false, |v| v != 0);
                        let labels = [tr(Msg::HistoryFromJoin), tr(Msg::HistoryFromGenesis)];
                        let pills = [
                            (labels[0].as_ref(), btn_base, true, if from_gen { None } else { Some(*theme::PILL_GREEN) }),
                            (labels[1].as_ref(), (btn_base + 1), true, if from_gen { Some(*theme::PILL_GREEN) } else { None }),
                        ];
                        let mut flow = Flow::new(fluor::region::Region::new(inset.x, y + settings_content_scroll, inset.w, inset.h), settings_content_scroll);
                        flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &pills, "Oxanium");
                        y += flow.used();
                    }
                    y += line_h * 0.6;
                    y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::YourMolecules), &head_style, line_h, page_clip);
                    if self.core.molecule_rosters.is_empty() {
                        y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::NoAtomsYet), &prose_style, line_h * 0.8, page_clip);
                    }
                    for (gi, (gid, roster)) in self.core.molecule_rosters.iter().enumerate().take(30) {
                        let muted = self.core.molecule_locals.iter().find(|(g, _)| g == gid).map_or(false, |(_, l)| l.muted);
                        let n = roster.standing().len();
                        let row = fluor::region::Region::new(inset.x, y, inset.w, line_h);
                        ctx.text.draw_text_left(&mut canvas, &format!("{} \u{00b7} {}", roster.display_title(), crate::fmt_num64(n as u64)), row.x + line_h * 0.3, row.center_y(), &TextStyle::new(hspan2 * 0.85, party_colour(&molecule_digest(gid, &own_pid.unwrap_or([0u8; 32])))).weight(500).font("Oxanium"), page_clip, None);
                        let pill = fluor::region::Region::new(row.x + row.w * 0.62, row.y + row.h * 0.08, row.w * 0.34, row.h * 0.84);
                        draw_stub_pill_filled(&mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, pill, &tr(Msg::MutePill { muted }), btn_base + 2 + gi as HitId, ctx.pressed_hit, true, muted.then_some(*theme::PILL_GREEN), "Oxanium");
                        y += line_h * 1.1;
                    }
                }
                SettingsPage::Beam => {
                    // THE BEAM PAGE (Nick 2026-10-26): what this device asks of the beams it sends — this device only or following the fleet, HDR (greyed out where the cameras are 8-bit SDR), the largest size, the frame rate, quality, the data ceiling, what a busy link sheds — then test patterns painted straight into the buffer as g2t codes, so this screen's white, its brightest and its banding can be judged by eye.
                    let inset = layout.content_inset();
                    let mut flow = Flow::new(inset, settings_content_scroll);
                    flow.page_title(&mut canvas, ctx.text, &tr(Msg::PageName(page)), tspan, *theme::CONTACT_NAME_COLOUR, 600);
                    flow.prose(&mut canvas, ctx.text, &tr(Msg::BeamIntro), hspan2, *theme::LABEL_COLOUR, 400);
                    let bs = crate::wave::beam_settings::current();
                    let capable = crate::wave::beam_settings::hdr_capable();
                    let green = |on: bool| if on { Some(*theme::PILL_GREEN) } else { None };
                    // Each control: a heading, an optional line of prose, a row of pills (slot = btn_base + n; driver.rs on_beam_pill maps them back).
                    let sections: Vec<(String, Option<String>, Vec<(String, u16, bool, bool)>)> = {
                        use crate::wave::beam_settings::{BITRATE_CAPS, FPS_CAPS, QUALITIES, SIZE_CAPS};
                        let follows = beam_follows;
                        let mut size = vec![(tr(Msg::BeamAuto).into_owned(), 4u16, true, bs.size_cap.is_none())];
                        size.extend(SIZE_CAPS.iter().enumerate().map(|(i, &w)| (crate::fmt_num(w), 5 + i as u16, true, bs.size_cap == Some(w))));
                        let fps = FPS_CAPS.iter().enumerate().map(|(i, &f)| (crate::fmt_num(f), 9 + i as u16, true, bs.tuning.fps_cap == f)).collect();
                        let q_names = [Msg::BeamQualityLean, Msg::BeamQualityStandard, Msg::BeamQualityRich];
                        let quality = QUALITIES.iter().zip(q_names).enumerate().map(|(i, (&q, m))| (tr(m).into_owned(), 12 + i as u16, true, bs.tuning.bpp_milli == q)).collect();
                        let mut rate = vec![(tr(Msg::BeamAuto).into_owned(), 15u16, true, bs.tuning.bitrate_cap.is_none())];
                        rate.extend(BITRATE_CAPS.iter().enumerate().map(|(i, &b)| (tr(Msg::BeamKbit(&crate::fmt_num(b / 1000))).into_owned(), 16 + i as u16, true, bs.tuning.bitrate_cap == Some(b))));
                        let mut v = vec![
                            (tr(Msg::BeamFollowHead).into_owned(), None, vec![(tr(Msg::BeamThisDevice).into_owned(), 0, true, !follows), (tr(Msg::BeamFollowFleet).into_owned(), 1, true, follows)]),
                            (
                                tr(Msg::BeamHdrHead).into_owned(),
                                Some(tr(if capable { Msg::BeamHdrProse } else { Msg::BeamHdrUnavailable }).into_owned()),
                                vec![(tr(Msg::BeamOff).into_owned(), 2, true, !(bs.hdr && capable)), (tr(Msg::BeamOn).into_owned(), 3, capable, bs.hdr && capable)],
                            ),
                            (tr(Msg::BeamSizeHead).into_owned(), None, size),
                            (tr(Msg::BeamFpsHead).into_owned(), None, fps),
                            (tr(Msg::BeamQualityHead).into_owned(), Some(tr(Msg::BeamQualityProse).into_owned()), quality),
                            (tr(Msg::BeamBitrateHead).into_owned(), None, rate),
                            (tr(Msg::BeamShedHead).into_owned(), None, vec![(tr(Msg::BeamShedSmooth).into_owned(), 20, true, !bs.tuning.keep_detail), (tr(Msg::BeamShedSharp).into_owned(), 21, true, bs.tuning.keep_detail)]),
                        ];
                        // CAMERA TURNS (Nick 2026-10-31, a camera mounted upside down): the camera this device beams from, turned clockwise — this device only, whatever the fleet follows.
                        if let Some(cam) = crate::wave::beam_session::camera_name() {
                            let t = crate::wave::beam_settings::turns_for(&cam);
                            v.push((tr(Msg::BeamRotateHead(&cam)).into_owned(), None, (0..4u16).map(|q| (format!("{}\u{00B0}", crate::fmt_num(q as u32 * 90)), 22 + q, true, t as u16 == q)).collect()));
                        }
                        v
                    };
                    for (head, prose, pills) in &sections {
                        flow.gap(hspan2 * 0.6);
                        flow.line(&mut canvas, ctx.text, head, hspan2 * 1.05, *theme::CONTACT_NAME_COLOUR, 600);
                        if let Some(p) = prose {
                            flow.prose(&mut canvas, ctx.text, p, hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                        }
                        let row: Vec<(&str, HitId, bool, Option<(u32, u32)>)> = pills.iter().map(|(l, s, en, on)| (l.as_str(), btn_base + *s, *en, green(*on))).collect();
                        flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &row, "Oxanium");
                    }
                    // ── SAVE BEAM VIDEO (Nick 2026-11-01: "Checkbox in beam settings, unchecked by default"): a wave's beams kept beside its audio, for the replayed wave screen.
                    {
                        flow.gap(hspan2 * 0.6);
                        flow.line(&mut canvas, ctx.text, &tr(Msg::BeamSaveHead), hspan2 * 1.05, *theme::CONTACT_NAME_COLOUR, 600);
                        let label = tr(Msg::BeamSaveVideo);
                        if let Some(cb) = self.settings_beam_save_check.as_mut() {
                            flow_checkbox(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, cb, &label, hspan2);
                        }
                    }
                    // ── YOUR CAMERA (Nick 2026-10-31: "a video preview/calibration on the beam settings page"): the camera previewed on the page, the next camera, and Calibrate with its outcome — the picture shows the turn and the calibration exactly as a beam would carry them.
                    {
                        flow.gap(hspan2 * 0.6);
                        flow.line(&mut canvas, ctx.text, &tr(Msg::BeamPreviewHead), hspan2 * 1.05, *theme::CONTACT_NAME_COLOUR, 600);
                        if let Some(cam) = crate::wave::beam_session::camera_name() {
                            flow.prose(&mut canvas, ctx.text, &cam, hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                        }
                        let running = self.settings_preview;
                        use crate::wave::beam_calibrate::Status;
                        let (cal_status, _) = crate::wave::beam_calibrate::status();
                        let cal_ok = running && crate::wave::beam_calibrate::available() && cal_status != Status::Scanning;
                        let preview_label = tr(if running { Msg::BeamPreviewStop } else { Msg::BeamPreviewStart }).into_owned();
                        let next_label = tr(Msg::BeamNextCamera).into_owned();
                        let cal_label = tr(Msg::Calibrate).into_owned();
                        let row: Vec<(&str, HitId, bool, Option<(u32, u32)>)> = vec![
                            (preview_label.as_str(), btn_base + 26, crate::wave::beam_session::can_send(), green(running)),
                            (next_label.as_str(), btn_base + 27, true, None),
                            (cal_label.as_str(), btn_base + 28, cal_ok, None),
                        ];
                        flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &row, "Oxanium");
                        let cal_line = match cal_status {
                            Status::Scanning => Some(tr(Msg::CalScanning).into_owned()),
                            Status::Done { serial, warning } => {
                                let line = tr(Msg::Calibrated(&serial.to_string())).into_owned();
                                Some(match warning.lines().map(str::trim).find(|l| !l.is_empty()) {
                                    Some(w) => format!("{line} \u{00B7} \u{26A0} {w}"),
                                    None => line,
                                })
                            }
                            Status::Failed(why) => Some(tr(Msg::CalFailed(why.lines().next().unwrap_or("").trim())).into_owned()),
                            Status::Idle => None,
                        };
                        if let Some(line) = cal_line.filter(|_| running) {
                            flow.prose(&mut canvas, ctx.text, &line, hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                        }
                        if running {
                            let band = flow.band(hspan2 * 14.0);
                            // Drawn only while the whole box is inside the page: the blit has no clip, and a scrolled-off box must not paint over the page header.
                            if band.y >= inset.y && band.y + band.h <= inset.y + inset.h {
                                if let Some(me) = crate::wave::beam_session::self_picture() {
                                    super::wave_field::paint_picture_rect(&mut canvas, band.x as usize, band.y as usize, band.w as usize, band.h as usize, &me, false);
                                }
                            }
                            // The picture moves: the next frame paints the next one.
                            ctx.window.request_redraw();
                        }
                    }
                    // ── TEST PATTERNS: the buffer's own codes (g2t: white at 194, 9.7× at 255), so what shows is exactly what the display path makes of them.
                    flow.gap(hspan2 * 1.2);
                    flow.line(&mut canvas, ctx.text, &tr(Msg::BeamTestHead), hspan2 * 1.05, *theme::CONTACT_NAME_COLOUR, 600);
                    #[cfg(target_os = "android")]
                    let hdr = fluor::host::android::hdr_surface::status();
                    #[cfg(not(target_os = "android"))]
                    let hdr: Option<(f32, f32, f32)> = None;
                    let stops = |r: f32| crate::fmt_halves((2.0 * r.max(1.0).log2()).round() as i32);
                    let status = match hdr {
                        Some((granted, _, desired)) if granted > 1.01 => tr(Msg::BeamScreenHdr { allowed: &stops(granted), asked: &stops(desired) }).into_owned(),
                        Some(_) => tr(Msg::BeamScreenHdrNone).into_owned(),
                        None => tr(Msg::BeamScreenSdr).into_owned(),
                    };
                    flow.prose(&mut canvas, ctx.text, &status, hspan2 * 0.9, *theme::LABEL_COLOUR, 400);
                    let page_clip = Some(fluor::paint::Clip::new(inset.x as usize, inset.y as usize, (inset.x + inset.w) as usize, (inset.y + inset.h) as usize));
                    let margin = hspan2 * 0.6;
                    let (px0, pw) = (flow.x + margin, (flow.w - 2.0 * margin).max(8.0));
                    let ramp_h = hspan2 * 2.4;
                    let label_size = hspan2 * 0.85;
                    // A ramp across the pane: column i gets `code(i, columns)` as its (R, G, B) codes.
                    let ramp = |canvas: &mut Canvas, y: Coord, code: &dyn Fn(usize, usize) -> (u32, u32, u32)| {
                        let n = pw as usize;
                        for i in 0..n {
                            let (r, g, b) = code(i, n);
                            paint::fill_rect(canvas, (px0 as usize + i) as isize, y as isize, 1, ramp_h as isize, beam_test_colour(r, g, b), page_clip, None);
                        }
                    };
                    flow.gap(hspan2 * 0.4);
                    flow.line(&mut canvas, ctx.text, &tr(Msg::BeamRampBlackWhite), label_size, *theme::LABEL_COLOUR, 500);
                    let y = flow.band(ramp_h).y;
                    ramp(&mut canvas, y, &|i, n| {
                        let c = (i * 194 / n.saturating_sub(1).max(1)) as u32;
                        (c, c, c)
                    });
                    flow.gap(hspan2 * 0.5);
                    flow.line(&mut canvas, ctx.text, &tr(Msg::BeamRampWhiteBrightest), label_size, *theme::LABEL_COLOUR, 500);
                    let y = flow.band(ramp_h).y;
                    ramp(&mut canvas, y, &|i, n| {
                        let c = 194 + (i * 61 / n.saturating_sub(1).max(1)) as u32;
                        (c, c, c)
                    });
                    // Ticks under it at each whole stop above white (1×, 2×, 4×, 8×) and, on an HDR screen, the light it allows right now.
                    {
                        let band = flow.band(hspan2 * 1.8);
                        let at = |code: u32| px0 + (code.saturating_sub(194) as f32 / 61.0) * (pw - 1.0);
                        let tick_style = TextStyle::new(hspan2 * 0.7, *theme::LABEL_COLOUR).weight(500).font("Oxanium");
                        for k in 0..4u32 {
                            let x = at(fluor::theme::g2t_code(65536 << k));
                            paint::fill_rect(&mut canvas, x as isize, band.y as isize, 0, (hspan2 * 0.45) as isize, *theme::LABEL_COLOUR, page_clip, None);
                            ctx.text.draw_text_center(&mut canvas, &crate::fmt_halves(2 * k as i32), x, band.y + hspan2 * 1.05, &tick_style, page_clip, None);
                        }
                        if let Some((granted, _, _)) = hdr.filter(|h| h.0 > 1.01) {
                            let x = at(fluor::theme::g2t_code((granted * 65536.0) as u32));
                            paint::fill_rect(&mut canvas, (x - 1.0) as isize, band.y as isize, 3, (hspan2 * 0.6) as isize, *theme::SEARCH_FOUND_COLOUR, page_clip, None);
                        }
                    }
                    flow.prose(&mut canvas, ctx.text, &tr(Msg::BeamRampStops), hspan2 * 0.7, *theme::LABEL_COLOUR, 400);
                    // Patches: white, the brightest the screen allows now, the brightest the buffer holds — side by side, the comparison Nick asked for.
                    flow.gap(hspan2 * 0.5);
                    flow.line(&mut canvas, ctx.text, &tr(Msg::BeamPatches), label_size, *theme::LABEL_COLOUR, 500);
                    {
                        let side = (pw / 3.6).min(hspan2 * 6.0);
                        let band = flow.band(side + hspan2 * 1.4);
                        let allowed = hdr.filter(|h| h.0 > 1.01).map_or(194, |h| fluor::theme::g2t_code((h.0 * 65536.0) as u32));
                        let gap = (pw - 3.0 * side) / 2.0;
                        let name_style = TextStyle::new(hspan2 * 0.75, *theme::LABEL_COLOUR).weight(500);
                        for (i, (code, name)) in [(194u32, Msg::BeamPatchWhite), (allowed, Msg::BeamPatchAllowed), (255, Msg::BeamPatchTop)].into_iter().enumerate() {
                            let x = px0 + i as f32 * (side + gap);
                            paint::fill_rect(&mut canvas, x as isize, band.y as isize, side as isize, side as isize, beam_test_colour(code, code, code), page_clip, None);
                            ctx.text.draw_text_center(&mut canvas, &tr(name), x + side * 0.5, band.y + side + hspan2 * 0.75, &name_style, page_clip, None);
                        }
                    }
                    // Near black: one code per band, where too few bits (or a crushed curve) shows first.
                    flow.gap(hspan2 * 0.5);
                    flow.line(&mut canvas, ctx.text, &tr(Msg::BeamShadows), label_size, *theme::LABEL_COLOUR, 500);
                    let y = flow.band(ramp_h).y;
                    ramp(&mut canvas, y, &|i, n| {
                        let c = (i * 25 / n.max(1)) as u32;
                        (c, c, c)
                    });
                    // Each Rec.2020 primary alone, from black up past white to the top code.
                    flow.gap(hspan2 * 0.5);
                    flow.line(&mut canvas, ctx.text, &tr(Msg::BeamColourRamps), label_size, *theme::LABEL_COLOUR, 500);
                    for ch in 0..3 {
                        let y = flow.band(ramp_h * 0.7).y;
                        ramp(&mut canvas, y, &|i, n| {
                            let c = (i * 255 / n.saturating_sub(1).max(1)) as u32;
                            [(c, 0, 0), (0, c, 0), (0, 0, c)][ch]
                        });
                        flow.gap(hspan2 * 0.2);
                    }
                    flow.gap(hspan2);
                    measured_extent = Some((flow.used(), inset.h));
                }
                SettingsPage::Dozenal => {
                    // THE BASE PAGE (Nick 2026-09-09: "a distinct dozenal tab that reads Dozenal or Arabic depending on their choice"): the fleet-wide toggle, why (or the tin-foil answer in arabic mode), the digit cheat sheet with the custodian riddle behind it, and the DMS time-ago legend. A centred card like About, manual cursor, measured extent.
                    let inset = layout.content_inset();
                    let line_h = layout.content_line_h();
                    let cx = inset.x + inset.w * 0.5;
                    let wrap_w = inset.w - line_h;
                    let page_clip = Some(fluor::paint::Clip::new(
                        inset.x as usize,
                        inset.y as usize,
                        (inset.x + inset.w) as usize,
                        (inset.y + inset.h) as usize,
                    ));
                    let prose_style = TextStyle::new(hspan2 * 0.75, *theme::LABEL_COLOUR).weight(400).font("Oxanium");
                    let head_style = TextStyle::new(hspan2, *theme::CONTACT_NAME_COLOUR).weight(600).font("Oxanium");
                    let cell_style = TextStyle::new(hspan2 * 0.85, *theme::LABEL_COLOUR).weight(400).font("Oxanium");
                    let mut y = inset.y - settings_content_scroll;
                    // The page's own name, but under the title arc (ferros), which already names it.
                    if arc.is_none() {
                        ctx.text.draw_text_center(&mut canvas, &tr(Msg::PageName(page)), cx, y + line_h * 0.5, &head_style, page_clip, None);
                        y += line_h * 1.4;
                    }
                    // The person's base pills (the identity space's number base, so the choice follows the identity): dozenal, hexadecimal, arabic, the chosen one filled green whichever it is (Nick 2026-09-15: "no arabic shaming").
                    let base = crate::num_base();
                    {
                        // Flow-aware pills (the Security-page helper): each sizes to its label and they wrap onto further lines when the pane is narrow or the zoom is big (Nick 2026-09-09: "base choice buttons don't wrap upon scale").
                        let fill_for = |this: crate::NumBase| -> Option<(u32, u32)> {
                            // EVERY base gets the same green when it is the chosen one (Nick 2026-09-15: "no arabic shaming"). Arabic used to light up a colour literally named SCOLD, which marked the user's own choice as a fault — the one place photon told a category of person that a mode was not for them.
                            if this != base {
                                None
                            } else {
                                Some(*theme::PILL_GREEN)
                            }
                        };
                        // HISTORICAL ORDER (Nick 2026-09-30): arabic came first, then hex, then dozenal — so that is the order a newcomer reads them in, dozenal still the default. Slots 0..=2 in driver.rs follow this order.
                        let labels = [tr(Msg::Arabic), tr(Msg::Hexadecimal), tr(Msg::Dozenal)];
                        let pills = [
                            (labels[0].as_ref(), btn_base, true, fill_for(crate::NumBase::Arabic)),
                            (labels[1].as_ref(), (btn_base + 1), true, fill_for(crate::NumBase::Hex)),
                            (labels[2].as_ref(), (btn_base + 2), true, fill_for(crate::NumBase::Dozenal)),
                        ];
                        // A local Flow anchored at the current cursor (its inset.y is pre-scrolled so the flow's y lands exactly at `y`).
                        let mut flow = Flow::new(fluor::region::Region::new(inset.x, y + settings_content_scroll, inset.w, inset.h), settings_content_scroll);
                        flow_pills(&mut flow, &mut canvas, ctx.text, &mut chrome.hit_test_map, buf_w, buf_h, ctx.pressed_hit, hspan2 * 0.9, &pills, "Oxanium");
                        y += flow.used();
                    }
                    y += line_h * 0.4;
                    // The accent heading (the "why" of each base's own page); every lesson section uses head_style.
                    let accent_head_style = TextStyle::new(hspan2, *theme::SEARCH_FOUND_COLOUR).weight(600).font("Oxanium");
                    // THE LIVE BLOCK (Nick 2026-10-01), every base: the clock as a share of today (six digits in dozenal, ticking thirty-five times a second — "something to visually count by"), and the time since this page opened as a magnitude. Both are pure functions of now; the driver's live_digit_edge wakes at each next digit change.
                    {
                        // Layout (Nick 2026-10-01): the value big on its own line, its label under it, a bigger space, then the counter the same way.
                        let clock = crate::fmt_clock(&chrono::Local::now());
                        let since = self.base_opened_osc.map(|t0| crate::live_since(vsf::eagle_time_oscillations() - t0));
                        let live_style = TextStyle::new(hspan2 * 1.3, *theme::CONTACT_NAME_COLOUR).weight(600).font("Oxanium");
                        ctx.text.draw_text_center(&mut canvas, &clock, cx, y + line_h * 0.6, &live_style, page_clip, None);
                        y += line_h * 1.2;
                        ctx.text.draw_text_center(&mut canvas, &tr(Msg::LiveClockLabel), cx, y + line_h * 0.5, &prose_style, page_clip, None);
                        y += line_h;
                        if let Some(since) = since {
                            y += line_h * 0.8;
                            ctx.text.draw_text_center(&mut canvas, &since, cx, y + line_h * 0.6, &live_style, page_clip, None);
                            y += line_h * 1.2;
                            ctx.text.draw_text_center(&mut canvas, &tr(Msg::LiveSinceLabel), cx, y + line_h * 0.5, &prose_style, page_clip, None);
                            y += line_h;
                        }
                        if base == crate::NumBase::Dozenal {
                            y = base_section(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::LiveHead), &tr(Msg::LiveProse), &head_style, &prose_style, line_h, page_clip);
                        }
                    }
                    // PER-PAGE UNITS (Nick 2026-09-10): the dozenal page speaks dozenal, the hex page hex, whatever the base setting — each page's own examples never change base. So the dozenal legends use dozenal_glyphs directly, the hex legends hex_linear directly, and only the cheat sheet (every base, one column each) is shared.
                    match base {
                        crate::NumBase::Dozenal => {
                            // THE LESSON (Nick 2026-09-30: "a good formal edgumacation … nobody has dealt with another base"), in reading order. This arm is the opening: the one-line note, why dozenal, the digits and how their names carry their values — the cheat sheet follows straight after, shared with every base, and the rest of the lesson continues beneath it.
                            for line in tr(Msg::BaseLogNote).lines() {
                                y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, line, &prose_style, line_h * 0.8, page_clip);
                                y += line_h * 0.3;
                            }
                            y = base_section(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::WhyDozenal), &tr(Msg::WhyDozenalProse), &accent_head_style, &prose_style, line_h, page_clip);
                            y = base_section(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::DigitsHead), &tr(Msg::DigitsNamingProse), &head_style, &prose_style, line_h, page_clip);
                        }
                        crate::NumBase::Hex => {
                            // The coder's page: no dozenal sermon here.
                            y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::WhyHex), &TextStyle::new(hspan2, *theme::SEARCH_FOUND_COLOUR).weight(600).font("Oxanium"), line_h, page_clip);
                            for line in tr(Msg::WhyHexProse).lines() {
                                y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, line, &prose_style, line_h * 0.8, page_clip);
                                y += line_h * 0.3;
                            }
                        }
                        crate::NumBase::Arabic => {
                            y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::BaseTenHead), &TextStyle::new(hspan2, *theme::SEARCH_FOUND_COLOUR).weight(600).font("Oxanium"), line_h, page_clip);
                            for line in tr(Msg::BaseTenProse).lines() {
                                y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, line, &prose_style, line_h * 0.8, page_clip);
                                y += line_h * 0.3;
                            }
                        }
                    }
                    y += line_h * 0.6;
                    // THE DIGIT CHEAT SHEET, every base (Nick 2026-09-10): three columns — dozenal, hexadecimal, arabic — each counting 0 to F in its own numerals, the dozenal column with its digit names. The same table whatever base is chosen.
                    let index_top = y;
                    // WHY/PROOF (a rect, not the paint): the whole sheet is one tap target, claimed before it paints: its bottom is where the rows below end (the same steps, in the same order, so the same float), and it is cut to the pane, where the sheet shows (its text is clipped there), so a sheet scrolled up under the header claims none of it; it reaches past the glyphs, between the columns.
                    let mut index_bot = index_top;
                    if base != crate::NumBase::Dozenal {
                        index_bot += line_h;
                    }
                    index_bot += line_h;
                    for _ in 0..16u32 {
                        index_bot += line_h * 0.9;
                    }
                    claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, inset.x as isize, index_top.max(inset.y) as isize, (inset.x + inset.w) as isize, index_bot.min(inset.y + inset.h) as isize, btn_base + 5);
                    // The dozenal arm titles the sheet itself (the digits section leads straight into it); the other bases title it here.
                    if base != crate::NumBase::Dozenal {
                        y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::DigitsHead), &head_style, line_h, page_clip);
                    }
                    let cols = [inset.x + inset.w * 0.2, inset.x + inset.w * 0.5, inset.x + inset.w * 0.8];
                    // Columns in the same historical order as the pills: arabic, hexadecimal, dozenal.
                    let heads = [tr(Msg::Arabic), tr(Msg::Hexadecimal), tr(Msg::Dozenal)];
                    for (k, h) in heads.iter().enumerate() {
                        ctx.text.draw_text_center(&mut canvas, h, cols[k], y + line_h * 0.5, &TextStyle::new(hspan2 * 0.8, *theme::CONTACT_NAME_COLOUR).weight(600).font("Oxanium"), page_clip, None);
                    }
                    y += line_h;
                    // Each column ends where its own base does (Nick 2026-09-30): arabic at 9, hexadecimal at F, dozenal at Stelor — a column that ran past its last digit would be showing two-digit numbers, which is the very thing the sheet is not about.
                    for n in 0..16u32 {
                        if n < 10 {
                            ctx.text.draw_text_center(&mut canvas, &n.to_string(), cols[0], y + line_h * 0.5, &cell_style, page_clip, None);
                        }
                        ctx.text.draw_text_center(&mut canvas, &crate::hex_glyphs(n), cols[1], y + line_h * 0.5, &cell_style, page_clip, None);
                        if n < 12 {
                            let doz = format!("{}  {}", crate::dozenal_glyphs(n), crate::dozenal_spell(n));
                            ctx.text.draw_text_center(&mut canvas, &doz, cols[2], y + line_h * 0.5, &cell_style, page_clip, None);
                        }
                        y += line_h * 0.9;
                    }
                    y += line_h * 0.3;
                    if self.about_riddle_revealed && base == crate::NumBase::Dozenal {
                        y += line_h * 0.4;
                        ctx.text.draw_text_center(&mut canvas, &crate::dozenal_glyphs(42), cx, y + line_h * 0.5, &TextStyle::new(hspan2, *theme::SEARCH_FOUND_COLOUR).weight(400).font("Oxanium"), page_clip, None);
                        y += line_h;
                        let s = tr(Msg::AboutRiddle);
                        for line in s.lines() {
                            ctx.text.draw_text_center(&mut canvas, line, cx, y + line_h * 0.4, &prose_style, page_clip, None);
                            y += line_h * 0.8;
                        }
                    }
                    y += line_h * 0.6;
                    match base {
                        crate::NumBase::Dozenal => {
                            // THE LESSON, continued (Nick 2026-09-30): counting in plain digits (one and one), then THE SCALE, its arithmetic with real sizes, its precision to four digits, its anchor, the three ladders photon shows today, the imagined scales off the same atom, and last what the scaling is FOR: reputation.
                            let sect = |canvas: &mut Canvas, text: &mut fluor::text::TextRenderer, y: Coord, head: Msg, prose: Msg| -> Coord {
                                base_section(canvas, text, cx, wrap_w, y, &tr(head), &tr(prose), &head_style, &prose_style, line_h, page_clip)
                            };
                            let ladder = |canvas: &mut Canvas, text: &mut fluor::text::TextRenderer, y: Coord, rows: &[String]| -> Coord { base_rows(canvas, text, cx, y, rows, &cell_style, line_h, page_clip) };
                            y = sect(&mut canvas, ctx.text, y, Msg::CountHead, Msg::CountProse);
                            y = sect(&mut canvas, ctx.text, y, Msg::DmsScaleHead, Msg::DmsScaleProse);
                            y = sect(&mut canvas, ctx.text, y, Msg::MagArithHead, Msg::MagArithProse);
                            // THE ADD LADDER, from real bit counts: a megabyte is 2^23 bits, a kilobyte 2^13, a count of three is a magnitude like any other. One fraction digit, so the nudge shows.
                            let mb = 8_388_608.0f64;
                            let rows: Vec<String> = [mb, 2.0 * mb, 1.5 * mb, 3.0, 3.0 * mb, mb + 8192.0].iter().enumerate().map(|(i, bits)| format!("{}  {}", crate::dms_fine(*bits, 1), tr(Msg::MagAddRow(i as u32)))).collect();
                            y = ladder(&mut canvas, ctx.text, y, &rows);
                            y = sect(&mut canvas, ctx.text, y, Msg::FineHead, Msg::FineProse);
                            // FOUR DIGITS: masses in hydrogens, two fraction digits. The teenager is Nick's own example, Luna Stela.Luna Lun — 2^94.625 atoms, fifty-one kilograms.
                            let rows: Vec<String> = [3.5f64, 20.0, 51.2, 70.0, 1500.0].iter().enumerate().map(|(i, kg)| format!("{}  {}", crate::dms_fine(kg / crate::PROTIUM_KG, 2), tr(Msg::FineReading(i as u32)))).collect();
                            y = ladder(&mut canvas, ctx.text, y, &rows);
                            y = sect(&mut canvas, ctx.text, y, Msg::DmsUnitsHead, Msg::DmsUnitsProse);
                            // TIME AGO: zero has no logarithm, so the first row is the word.
                            y = sect(&mut canvas, ctx.text, y, Msg::DmsHead, Msg::DmsIntro);
                            let mut rows = vec![tr(Msg::DmsNow).into_owned()];
                            // Rungs are doublings of ONE OSCILLATION (2026-09-30): a second lands at 30, a minute 36, an hour 42, a day 46, a year 55, the universe 89.
                            rows.extend([0u32, 20, 24, 30, 36, 42, 46, 51, 55, 61, 89].iter().map(|&k| format!("{}  {}  {}", crate::dozenal_glyphs(k), crate::dozenal_spell(k), tr(Msg::DmsReading(k)))));
                            y = ladder(&mut canvas, ctx.text, y, &rows);
                            y = sect(&mut canvas, ctx.text, y, Msg::DmsSizeHead, Msg::DmsSizeIntro);
                            let mut rows = vec![tr(Msg::DmsEmpty).into_owned()];
                            rows.extend([0u32, 3, 7, 10, 13, 16, 19, 23, 26, 29, 33, 43].iter().map(|&bits| format!("{}  {}  {}", crate::dozenal_glyphs(bits), crate::dozenal_spell(bits), tr(Msg::DmsSizeReading(bits)))));
                            y = ladder(&mut canvas, ctx.text, y, &rows);
                            // LENGTH (Nick 2026-09-11): doublings of the hydrogen line's wavelength, a minus for halvings.
                            y = sect(&mut canvas, ctx.text, y, Msg::DmsLengthHead, Msg::DmsLengthIntro);
                            let rows: Vec<String> = [-11i32, -6, -4, -1, 0, 2, 3, 7, 8, 12, 15, 24, 30, 39, 55, 91].iter().map(|&k| format!("{}  {}  {}", crate::dms_doublings_glyphs(k), crate::dms_doublings_spell(k), tr(Msg::DmsLengthReading(k)))).collect();
                            y = ladder(&mut canvas, ctx.text, y, &rows);
                            // LET'S IMAGINE (Nick 2026-09-30): the scales photon does not show yet, every value computed off the one atom's anchors in lib.rs — light is Zil by definition, a room Zila Zil, a person Luna Stelor hydrogens. Rows keyed by index, so a reading can never drift from its value.
                            y = sect(&mut canvas, ctx.text, y, Msg::ImagineHead, Msg::ImagineProse);
                            let signed = |ratio: f64| format!("{}  {}", crate::dms_doublings_glyphs(crate::doublings_of(ratio)), crate::dms_doublings_spell(crate::doublings_of(ratio)));
                            y = sect(&mut canvas, ctx.text, y, Msg::ImagineSpeedHead, Msg::ImagineSpeedIntro);
                            let rows: Vec<String> = [crate::LIGHT_METRES_PER_SECOND, 230_000.0, 29_800.0, 7_800.0, 343.0, 27.8, 1.4].iter().enumerate().map(|(i, v)| format!("{}  {}", signed(v / crate::LIGHT_METRES_PER_SECOND), tr(Msg::ImagineSpeedReading(i as u32)))).collect();
                            y = ladder(&mut canvas, ctx.text, y, &rows);
                            y = sect(&mut canvas, ctx.text, y, Msg::ImagineTempHead, Msg::ImagineTempIntro);
                            let rows: Vec<String> = [1.416784e32f64, 5772.0, 373.15, 293.15, 273.15, 77.0, 2.7255, 1e-7].iter().enumerate().map(|(i, k)| format!("{}  {}", signed(k / crate::HYDROGEN_LINE_KELVIN), tr(Msg::ImagineTempReading(i as u32)))).collect();
                            y = ladder(&mut canvas, ctx.text, y, &rows);
                            y = sect(&mut canvas, ctx.text, y, Msg::ImagineMassHead, Msg::ImagineMassIntro);
                            let rows: Vec<String> = [9.1093837e-31f64, 1.67262192e-27, crate::PROTIUM_KG, 2.9915e-26, 1e-15, 2.5e-5, 70.0, 1500.0, 5.972e24].iter().enumerate().map(|(i, kg)| format!("{}  {}", signed(kg / crate::PROTIUM_KG), tr(Msg::ImagineMassReading(i as u32)))).collect();
                            y = ladder(&mut canvas, ctx.text, y, &rows);
                            // WHAT THE SCALING IS FOR (Nick 2026-09-15): reputation. The three sections before the ladder say what a grade is and how one fills; the two after say why the set never totals and what stands behind each grade.
                            // The ladder sits INSIDE the fill section because it is the argument, not an illustration of it: a spotless reading equals its support, a ding costs a doubling whoever you are, and the share form the page used to print could not show the big restaurant's ding at all.
                            for (head, prose) in [(Msg::RepHead, Msg::RepProse), (Msg::RepOneHead, Msg::RepOneProse), (Msg::RepFillHead, Msg::RepFillProse)] {
                                y = sect(&mut canvas, ctx.text, y, head, prose);
                            }
                            // THE LADDER (Nick 2026-09-30): reading · support · what it is. Spotless rungs first (the reading IS the evidence), then the two restaurants — twenty thousand reviews lose one doubling to a ding, four reviews lose half their standing — then even, then dings outweighing.
                            let rows: Vec<String> = [(0u64, 0u64), (1, 0), (3, 0), (7, 0), (143, 0), (20_000, 0), (20_000, 1), (20_000, 2), (4, 0), (4, 1), (4, 2), (4, 4), (1, 4)].iter().enumerate().map(|(i, &(p, n))| format!("{}  {}  {}", crate::rep_reading(p, n), crate::rep_support(p, n), tr(Msg::RepRow(i as u32)))).collect();
                            y = ladder(&mut canvas, ctx.text, y, &rows);
                            for (head, prose) in [(Msg::RepNoTotalHead, Msg::RepNoTotalProse), (Msg::RepBehindHead, Msg::RepBehindProse)] {
                                y = sect(&mut canvas, ctx.text, y, head, prose);
                            }
                        }
                        crate::NumBase::Hex => {
                            // LINEAR legends: the seconds count and the bit count in hex, no scaling.
                            y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::DmsHead), &head_style, line_h, page_clip);
                            y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::HexTimeIntro), &prose_style, line_h * 0.8, page_clip);
                            y += line_h * 0.6;
                            for secs in [1u64, 60, 3600, 86400, 2592000, 31536000] {
                                let row = format!("{}  {}", crate::hex_linear(secs), tr(Msg::HexTimeReading(secs)));
                                ctx.text.draw_text_center(&mut canvas, &row, cx, y + line_h * 0.5, &cell_style, page_clip, None);
                                y += line_h * 0.9;
                            }
                            y += line_h * 0.6;
                            y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::DmsSizeHead), &head_style, line_h, page_clip);
                            y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::HexSizeIntro), &prose_style, line_h * 0.8, page_clip);
                            y += line_h * 0.6;
                            for bits in [8u64, 8192, 8388608, 8589934592] {
                                let row = format!("{}  {}", crate::hex_linear(bits), tr(Msg::HexSizeReading(bits)));
                                ctx.text.draw_text_center(&mut canvas, &row, cx, y + line_h * 0.5, &cell_style, page_clip, None);
                                y += line_h * 0.9;
                            }
                            y += line_h * 0.6;
                            y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::HexLengthNote), &prose_style, line_h * 0.8, page_clip);
                        }
                        crate::NumBase::Arabic => {}
                    }
                    measured_extent = Some((y + settings_content_scroll - inset.y + line_h, inset.h));
                }
                SettingsPage::About => {
                    // An About CARD, not a settings list: the Photon wordmark over its chromatic wave up top, then the two headline properties (killswitch-ready, passless), then the version — tap it to reveal both the spelled-out form AND the dozenal cheat sheet. No feedback line — photon is owned by everyone. All centred under the logo; a manual vertical cursor (elements are variable-height, not equal rows).
                    let inset = layout.content_inset();
                    let line_h = layout.content_line_h();
                    let cx = inset.x + inset.w * 0.5;
                    // Every About text line runs thru centered_wrapped: authored stanzas keep their line breaks but wrap at THIS width instead of clipping at the pane edge when zoomed big.
                    let wrap_w = inset.w - line_h;
                    // Pane clip for the CONTENT-pass text — the bg-pass slab crops at the pane top, and unclipped card text scrolling over the title band beside a trimmed logo read as a layer glitch (Nick 2026-09-02).
                    let about_clip = Some(fluor::paint::Clip::new(
                        inset.x as usize,
                        inset.y as usize,
                        (inset.x + inset.w) as usize,
                        (inset.y + inset.h) as usize,
                    ));
                    let mut y = inset.y - settings_content_scroll;
                    // The wave + wordmark now paint in the BG pass (see about_slab in the bg closure): the attest screen's proportions at pane width, never zoom-scaled, scrolled with the card. The card just advances past the slab.
                    let (_, slab_h) = about_slab(buf_w, frame_h, inset.w);
                    y += slab_h + line_h * 0.4;
                    // The two headline properties — the whole pitch in two words each.
                    ctx.text.draw_text_center(
                        &mut canvas,
                        &tr(Msg::AboutKillswitchReady),
                        cx,
                        y + line_h * 0.5,
                        &TextStyle::new(hspan2, *theme::SEARCH_FOUND_COLOUR)
                            .weight(600)
                            .font("Oxanium"),
                        about_clip,
                        None,
                    );
                    y += line_h;
                    ctx.text.draw_text_center(
                        &mut canvas,
                        &tr(Msg::AboutPasslessHead),
                        cx,
                        y + line_h * 0.5,
                        &TextStyle::new(hspan2, *theme::SEARCH_FOUND_COLOUR)
                            .weight(600)
                            .font("Oxanium"),
                        about_clip,
                        None,
                    );
                    y += line_h;
                    // Clickable weblink under the passless headline (slot 4 — opens https://passless.org/ in the system browser).
                    let lead_style = TextStyle::new(hspan2 * 0.8, *theme::LABEL_COLOUR)
                        .weight(400)
                        .font("Oxanium");
                    y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::AboutPasslessLead), &lead_style, line_h * 0.8, about_clip);
                    // The link itself: primary VSF blue, bigger, BOLD + hand cursor on hover (cursor_for), the openey thing on click (slot 4). Hit rect fits the MEASURED text exactly — the old full-width band is why the hitmap didn't line up.
                    let link_hovered = stub_hover() == (btn_base + 4);
                    let link_style = TextStyle::new(hspan2 * 1.15, *theme::LINK_COLOUR)
                        .weight(if link_hovered { 700 } else { 500 })
                        .font("Oxanium");
                    let link_w = ctx.text.measure_text("passless.org", &link_style);
                    // WHY/PROOF (a rect, not the paint): its tap rect, padded round the measured text and cut to the pane as the text is, claimed before the text paints.
                    claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, (cx - link_w * 0.5 - hspan2 * 0.4) as isize, y.max(inset.y) as isize, (cx + link_w * 0.5 + hspan2 * 0.4) as isize, ((y + line_h * 1.2).min(inset.y + inset.h)) as isize, btn_base + 4);
                    ctx.text.draw_text_center(
                        &mut canvas,
                        "passless.org",
                        cx,
                        y + line_h * 0.6,
                        &link_style,
                        about_clip,
                        None,
                    );
                    y += line_h * 1.3;
                    // The phonebook in one line (owner 2026-12-17: "would be nice to get a peer count in our about page"): people, their devices, and how many answer now.
                    let (peers, nodes, answering) = self.core.phonebook_counts();
                    y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, &tr(Msg::AboutPhonebook { peers, nodes, answering }), &lead_style, line_h * 0.8, about_clip);
                    y += line_h * 1.4;
                    // The no-servers pitch — what passless actually buys you. Deletion parity with speech: with genuinely two ends and no third copy, mutual deletion is total and silent while unilateral deletion is cryptographically loud (the chain breaks and the other side sees it) — tamper-evidence and consensual ephemerality aren't in tension.
                    let prose_style = TextStyle::new(hspan2 * 0.75, *theme::LABEL_COLOUR)
                        .weight(400)
                        .font("Oxanium");
                    let s = tr(Msg::AboutPasslessProse);
                    for line in s.lines() {
                        y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, line, &prose_style, line_h * 0.8, about_clip);
                        y += line_h * 0.3;
                    }
                    y += line_h * 0.3;
                    // CONSENT — the third pillar: every lifecycle edge is bilateral (mutual-consent clutch, two-signature add/depart, no expulsion), so nothing happens to an identity without its own key signing.
                    ctx.text.draw_text_center(
                        &mut canvas,
                        &tr(Msg::AboutConsentHead),
                        cx,
                        y + line_h * 0.5,
                        &TextStyle::new(hspan2, *theme::SEARCH_FOUND_COLOUR)
                            .weight(600)
                            .font("Oxanium"),
                        about_clip,
                        None,
                    );
                    y += line_h;
                    let s = tr(Msg::AboutConsentProse);
                    for line in s.lines() {
                        y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, line, &prose_style, line_h * 0.8, about_clip);
                        y += line_h * 0.3;
                    }
                    y += line_h * 0.6;
                    // TOKEN — the recovery story, mirroring the Recovery page's anti-collusion prose so the pitch and the tick box tell one tale.
                    ctx.text.draw_text_center(
                        &mut canvas,
                        &tr(Msg::AboutTokenHead),
                        cx,
                        y + line_h * 0.5,
                        &TextStyle::new(hspan2, *theme::SEARCH_FOUND_COLOUR)
                            .weight(600)
                            .font("Oxanium"),
                        about_clip,
                        None,
                    );
                    y += line_h;
                    let s = tr(Msg::AboutTokenProse);
                    for line in s.lines() {
                        y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, line, &prose_style, line_h * 0.8, about_clip);
                        y += line_h * 0.3;
                    }
                    y += line_h * 0.6;
                    // WAVE + BEAM — why photon has no "calls": waves/beams are honestly recorded and never touch a third party (Nick 2026-09-03).
                    ctx.text.draw_text_center(
                        &mut canvas,
                        &tr(Msg::AboutWaveBeamHead),
                        cx,
                        y + line_h * 0.5,
                        &TextStyle::new(hspan2, *theme::SEARCH_FOUND_COLOUR)
                            .weight(600)
                            .font("Oxanium"),
                        about_clip,
                        None,
                    );
                    y += line_h;
                    let s = tr(Msg::AboutWaveBeamProse);
                    for line in s.lines() {
                        y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, line, &prose_style, line_h * 0.8, about_clip);
                        y += line_h * 0.3;
                    }
                    y += line_h * 0.6;
                    // Version — dozenal glyphs (weight 400 → the Oxanium +glyphs face draws the reserved control bytes as dozenal digits), NEVER arabic. Tap toggles the reveal (spelled form + cheat sheet). Whole row is the tap target (btn_base + 3).
                    let ver_glyphs = version_dozenal_glyphs();
                    let ver = tr(Msg::AboutVersion(&ver_glyphs));
                    // WHY/PROOF (a rect, not the paint): the whole row, cut to the pane as the text is, claimed before the text paints (so more than the version shows).
                    claim_hit_rect_under(&mut chrome.hit_test_map, canvas.pixels, buf_w, buf_h, inset.x as isize, y.max(inset.y) as isize, (inset.x + inset.w) as isize, (y + line_h).min(inset.y + inset.h) as isize, btn_base + 3);
                    ctx.text.draw_text_center(
                        &mut canvas,
                        &ver,
                        cx,
                        y + line_h * 0.5,
                        &TextStyle::new(hspan2, *theme::CONTACT_NAME_COLOUR)
                            .weight(400)
                            .font("Oxanium"),
                        about_clip,
                        None,
                    );
                    y += line_h;
                    // The standing clock correction (Nick 2026-09-03): photon orders messages on consensus-corrected time, so the curious should be able to see how far their own clock sits from it. Purely informational — the system clock is never touched, and a deliberately-fast clock is a preference, not a fault.
                    let clock_line = match crate::network::time_base::offset_now() {
                        Some((offset_osc, conf_osc)) => {
                            let ms = |o: i64| o * 1000 / crate::OSC_PER_SEC;
                            let (o, c) = (ms(offset_osc), ms(conf_osc));
                            let sign = if o < 0 { "-" } else { "+" };
                            // Hex is seconds with a hex fraction; the other bases keep linear milliseconds with the unit.
                            let (off, conf) = if crate::hex_ui() {
                                (format!("{sign}{} s", crate::hex_seconds_ms(o.unsigned_abs() as u64)), format!("{} s", crate::hex_seconds_ms(c.unsigned_abs() as u64)))
                            } else {
                                (format!("{sign}{} ms", crate::fmt_num(o.unsigned_abs() as u32)), format!("{} ms", crate::fmt_num(c.unsigned_abs() as u32)))
                            };
                            tr(Msg::AboutClockOffset { ms: &off, conf: &conf })
                            .into_owned()
                        }
                        None => tr(Msg::AboutClockUnknown).into_owned(),
                    };
                    ctx.text.draw_text_center(
                        &mut canvas,
                        &clock_line,
                        cx,
                        y + line_h * 0.5,
                        &TextStyle::new(hspan2 * 0.8, *theme::LABEL_COLOUR)
                            .weight(400)
                            .font("Oxanium"),
                        about_clip,
                        None,
                    );
                    y += line_h;
                    // Version, spelled out (voca words) on tap. The base toggle, the digit cheat sheet, and the time-ago legend live on the Dozenal page now (Nick 2026-09-09) — About keeps the pitch and the version.
                    if self.about_version_spelled {
                        let main = crate::dozenal_spell(deploy_version());
                        let patch = (dev_patch() > 0).then(|| crate::dozenal_spell(dev_patch()));
                        let spelled = tr(Msg::AboutVersionSpelled { main: &main, patch: patch.as_deref() });
                        ctx.text.draw_text_center(
                            &mut canvas,
                            &spelled,
                            cx,
                            y + line_h * 0.5,
                            &TextStyle::new(hspan2 * 0.85, *theme::LABEL_COLOUR)
                                .weight(400)
                                .font("Oxanium"),
                            about_clip,
                            None,
                        );
                        y += line_h * 1.4;
                    }
                    // SIGN OUT (the owner 2026-11-18): Photon on the alias alone (a ferros one) shows no Fleet or Security page, so its own sign out lives here; a fleet member's is Release on the Security page.
                    if alias_alone {
                        y += line_h * 0.6;
                        let s = tr(Msg::SignOutHint);
                        for line in s.lines() {
                            y = centered_wrapped(&mut canvas, ctx.text, cx, wrap_w, y, line, &prose_style, line_h * 0.8, about_clip);
                            y += line_h * 0.3;
                        }
                        let label = tr(Msg::SignOutPill { armed: self.alias_sign_out_armed });
                        let pill_w = ctx.text.measure_text(&label, &TextStyle::new(hspan2 * 0.9, *theme::LABEL_COLOUR).font("Oxanium")) + hspan2 * 2.;
                        let pill_h = line_h * 1.1;
                        draw_stub_pill_filled(
                            &mut canvas,
                            ctx.text,
                            &mut chrome.hit_test_map,
                            buf_w,
                            buf_h,
                            fluor::region::Region::new(cx - pill_w * 0.5, y, pill_w, pill_h),
                            &label,
                            btn_base + 5,
                            ctx.pressed_hit,
                            true,
                            Some(*theme::PILL_RED),
                            "Oxanium",
                        );
                        y += pill_h + line_h * 0.4;
                    }
                    // MEASURED extent (Flow doctrine): the card's true height from the final cursor — retires the hand-counted row arithmetic next frame.
                    measured_extent = Some((y + settings_content_scroll - inset.y + line_h, inset.h));
                }
            }
            // The scroll extent is the open page's: a neighbour's measure does not outlive its pass.
            if k == 0 {
                open_extent = measured_extent;
            } else {
                measured_extent = open_extent;
            }
            }
        }

        } // end !wave_fullscreen — per-screen bodies skipped while the ring panel owns the surface
        _rt.mark("body");

        // Apply the frame's MEASURED extent (Flow pages) — next frame's clamp reads it.
        if let Some((content_h, pane_h)) = measured_extent {
            self.settings_content_extent = (content_h - pane_h).max(0.0); // (no scroll when it fits)
        }

        // JOINER SELECTED — the green flood (docs/lifecycle.md): from the moment a device of the fleet picks this one (the join screen says who) until the fleet key arrives (bound, the confirm held: "Selected"), the whole screen is VSF primary green, which the person at the other device is asked to see. A HOLD, not an interstitial — stray taps must not kill a ceremony mid-confirm, so presses are simply ignored while it's up (the poller or a relaunch are the exits).
        // Front to back: the hold's words go in first, then the green under them and under everything the body drew (the flood used to go in first and hid its own words).
        if self.joiner_selected || (self.launch_add_mode && self.join_selected_by.is_some()) {
            let mut canvas = Canvas::new(target, buf_w, buf_h, ctx.damage);
            if self.joiner_selected {
                let span = 2. * buf_w as f32 * buf_h as f32 / (buf_w + buf_h) as f32;
                let cx = buf_w as f32 * 0.5;
                let ink = *theme::FLOOD_INK;
                ctx.text.draw_text_center(&mut canvas, &tr(fgtw::text::Msg::JoinerSelected), cx, buf_h as f32 * 0.4, &TextStyle::new(span / 8., ink).weight(800).font("Oxanium"), None, None);
                ctx.text.draw_text_center(&mut canvas, &tr(fgtw::text::Msg::JoinerConfirmOther), cx, buf_h as f32 * 0.58, &TextStyle::new(span / 24., ink).weight(500).font("Oxanium"), None, None);
            }
            paint::fill_rect(&mut canvas, 0, 0, buf_w as isize, buf_h as isize, *theme::SELECTED_FLOOD, None, None);
        }

        let mark_content = std::time::Instant::now();
        // Outside the damage the buffer already holds last frame's composite, opaque wherever the noise lay (a memmove frame's moved rows, a widget frame's untouched ones), and anything put under an opaque pixel changes nothing: the bg layer and the noise go in over the damage only.
        let damage = fluor::paint::Clip::new(ctx.damage_clip.x0, ctx.damage_clip.y0, ctx.damage_clip.x1, ctx.damage_clip.y1);
        if bg_layer_used {
            chrome.flatten_bg_into(target, buf_w, buf_h, Some(damage));
        }
        // THE NOISE, last and under everything: generated where it is drawn, one field for the whole screen at the one offset taken above, mirrored about the screen's centre.
        // Laid over each of the frame's rects alone (a memmove frame names several): the rows between them are last frame's and opaque, and generating under them would draw nothing at the cost of the walk.
        // Ready for the pane-composite model (panes drawn past the viewport and scrolled by their offset): there the noise is this same plain under, at whatever offset the field then takes.
        // Laid thru the host (fluor `Context::lay_noise`, ferros GPU-COMPOSE.md 3.2): `noise_under` over each rect on the desktop and Android, and on a ferros display that composes layers handed over as parameters, generated there under the window.
        ctx.lay_noise(target, fluor::paint::NoiseLayer::new(buf_w / 2, noise_scroll, bg_fullscreen, None, noise_base));
        self.scroll_shift = 0;
        self.scroll_hint_armed = None;
        // The idle whole-frame hunt (damage_rect's log): a flag this render raised for the next frame, and the asks this frame answered.
        self.dirty_after_render = self.core.scene_dirty;
        self.dirty_event = "";
        self.core.frame_why.clear();

        // Development builds get the amber debug theme (orange bg tint / window hairline / title) via fluor's `amber` feature — pure theme-CONSTANT swaps, zero extra drawing steps. The old post-composite amber wash is gone: it wrote straight-RGB into fluor's α+darkness buffer, which inverted to blue.

        // Hit-mask overlay (`[]h`): replace every pixel with the opaque random colour for its hit_test_map ID. Drawn LAST over everything (including chrome + chord hint) — hit testing is per-final-pixel anyway, so the overlay shows exactly what `hit_at` would return. `.get` keeps the index lookup safe for any stale stamp at an unregistered high ID.
        if show_hitmask && !self.debug_hit_colours.is_empty() {
            let map = chrome.hit_test_map();
            let n = map.len().min(target.len()); // WHY/PROOF: the map is built for last frame's layout; a resize this frame can shorten the target it indexes
            for i in 0..n {
                target[i] = self
                    .debug_hit_colours
                    .get(map[i] as usize)
                    .map_or(Px::EMPTY, |&c| Px::from_g2t8(c));
            }
        }

        // The stage breakdown, only when the frame is a felt hang: which of the four coarse stages ate it. `content` covers every per-screen paint block (rows, text shaping, avatars) — when it dominates on Conversation, the next split goes inside that block.
        let total_ms = _rt.0.elapsed().as_millis();
        if total_ms > 1000 {
            crate::logf!(
                "PERF: render breakdown — pre {}ms, bg+chrome {}ms, content {}ms, flatten {}ms",
                mark_pre.duration_since(_rt.0).as_millis() as u64,
                mark_chrome.duration_since(mark_pre).as_millis() as u64,
                mark_content.duration_since(mark_chrome).as_millis() as u64,
                mark_content.elapsed().as_millis() as u64
            );
        }
        // The dirty flag was cleared at the top of this render; whatever raised it since (a measurement that moved content) keeps the next frame full.
    }
}

impl PhotonApp {
    /// The STANDING bands along the bottom of the contact screen and the attest screen (Nick 2026-09-09: stack every alert, keep the update one persistent). Bottom-most first. Toasts are a different thing: transient, keystroke-cleared, drawn in the hint slot. These never clear on interaction — each disappears only when its condition does.
    pub(super) fn standing_bands(&self) -> Vec<(String, u32)> {
        let mut v: Vec<(String, u32)> = Vec::new();
        // Storage, two severities (2026-09-03): RED lost data, amber degraded.
        if self.core.vault_data_lost {
            v.push((tr(Msg::StorageDataLost).into_owned(), *theme::ERROR_TEXT_COLOUR));
        } else if self.core.vault_degraded {
            v.push((tr(Msg::StorageDegraded).into_owned(), *theme::DEGRADED_TEXT));
        }
        // Auto-attest armed: a standing security posture the operator must never be allowed to forget (Nick 2026-08-25).
        if self.unattended_on {
            v.push((tr(Msg::AutoAttestBadge).into_owned(), *theme::CLOCK_TEXT));
        }
        // Clock off (nunc-time consensus): warn only, Photon never corrects the clock.
        if let Some(offset_secs) = self.core.clock_off {
            let mag = offset_secs.unsigned_abs();
            // Hex is linear: the plain seconds count, no hour or minute rung.
            let pretty = tr(if crate::hex_ui() {
                Msg::SecondsShort(mag)
            } else if mag >= 3600 {
                Msg::HoursShort(mag / 3600)
            } else if mag >= 60 {
                Msg::MinutesShort(mag / 60)
            } else {
                Msg::SecondsShort(mag)
            });
            v.push((tr(Msg::ClockOff { pretty: &pretty, ahead: offset_secs < 0 }).into_owned(), *theme::CLOCK_TEXT));
        }
        // Update available: persistent, and ONLY while automatic checking is on — a user who turned the check off asked not to be told (Nick 2026-09-09).
        if let Some(ver) = self.core.update_available {
            if self.core.auto_updates_enabled() && ver != crate::network::updates::our_version() {
                v.push((tr(Msg::UpdateAvailableToast(&dozenal_version_tuple(ver))).into_owned(), *theme::SEARCH_FOUND_COLOUR));
            }
        }
        v
    }

}

/// A contact row's line step for a wrapped name: the name size is half the layout row, and lines stack at a quarter more than that.
fn contact_line_step(row_h: isize) -> f32 {
    row_h as f32 * 0.5 * 1.25
}

/// Split a region into `n` equal vertical bands (the runtime-count twin of `Region::split_v`); the last band absorbs rounding.
fn rows_n(r: fluor::region::Region, n: usize) -> Vec<fluor::region::Region> {
    let n = n.max(1); // WHY/PROOF: the region is divided into n rows, and a page with no rows asks for zero
    let band_h = r.h / n as f32;
    (0..n).map(|i| fluor::region::Region::new(r.x, r.y + band_h * i as f32, r.w, if i + 1 == n { r.bottom() - (r.y + band_h * i as f32) } else { band_h })).collect()
}

/// One entry of the Ready list (docs/molecules.md §10.5): a contact row, a group row, or an INVITATION waiting on us (docs/conversations.md: a conversation we were offered, with its Bind and Decline), in ONE sorted list.
#[derive(Clone, Copy, Debug, PartialEq)]
enum ReadyRow {
    Contact(usize),
    Group(usize),
    /// Our own row, at the top of the member picker while naming a new atom — always checked, never a tap target.
    Me,
    /// An index into `bond_offers` — an open offer, not yet answered.
    Offer(usize),
    /// A row of the front page (front.rs): the list a launch draws before its contacts are loaded. For the eye alone: it takes no tap and wears no presence.
    Front(usize),
}

/// A front row's face at the row's diameter, once the row loop has scaled it.
fn front_face(front: Option<&super::front::FrontShown>, fi: usize) -> Option<&Vec<u8>> {
    let front = front?;
    let key = front.rows[fi].face?;
    front.faces.iter().find(|f| f.key == key)?.scaled.as_ref()
}

/// Whose presence ring a Ready row wears: a contact's or a group's (our own row and an invitation wear none that presence moves).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RingKey {
    Contact(crate::types::ContactId),
    Group(crate::types::molecule::MoleculeId),
}

/// A Ready row's presence ring as a frame drew it: whose, its colour, and the box its ring and avatar fill (the stroke's extent, the hover's wider stroke and the antialiasing round it).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DrawnRing {
    pub(super) key: RingKey,
    pub(super) ring: u32,
    pub(super) rect: fluor::canvas::PixelRect,
}

/// The boxes a change of presence asks the Ready list to draw again: each drawn row whose ring is not the colour it was drawn in.
/// None when a drawn row no longer resolves (it left the list), which a whole frame redraws; an empty list when every drawn ring is as drawn (a change off the screen, or none of a drawn row's).
pub(super) fn ring_rects(drawn: &[DrawnRing], now: impl Fn(&RingKey) -> Option<u32>) -> Option<Vec<fluor::canvas::PixelRect>> {
    let mut rects = Vec::new();
    for d in drawn {
        if now(&d.key)? != d.ring {
            rects.push(d.rect);
        }
    }
    Some(rects)
}

impl PhotonApp {
    /// Whether the rows' rings are all the screen draws of presence: the contacts list, nothing over it (the title's count is the chrome's own damage).
    pub(super) fn ring_carries_presence(&self) -> bool {
        matches!(self.state, AppState::Ready) && !self.wave_screen() && self.viewer.is_none() && self.reader.is_none()
    }

    /// A Ready row's ring as the row loop would draw it now (`RowView`), or None when the row is gone.
    fn ready_row_ring(&self, key: &RingKey) -> Option<u32> {
        let rctx = ReadyCtx {
            contacts: &self.core.contacts,
            conversations: &self.core.conversations,
            contact_row_lines: &self.contact_row_lines,
            molecule_rosters: &self.core.molecule_rosters,
            molecule_locals: &self.core.molecule_locals,
            molecule_row_lines: &self.molecule_row_lines,
            bond_offers: &self.core.bond_offers,
            offer_row_lines: &self.offer_row_lines,
            contact_hit_base: self.contact_hit_base,
            molecule_hit_base: self.molecule_hit_base,
        };
        // The same party id the row loop colours by (`own_pid`, zero before a session).
        let us = self.core.own_party_id().unwrap_or([0u8; 32]);
        Some(match key {
            RingKey::Contact(id) => RowView::of_contact(&rctx, self.core.ci_of(id)?, &us).ring,
            RingKey::Group(gid) => RowView::of_group(&rctx, self.core.molecule_rosters.iter().position(|(g, _)| g == gid)?, &us).ring,
        })
    }

    /// The boxes a change of the rows' rings needs while the list shows them (`ring_rects` over the last frame's rings); None anywhere else, or for a row that left, where the caller draws whole.
    pub(super) fn ready_ring_damage(&self) -> Option<Vec<fluor::canvas::PixelRect>> {
        if !self.ring_carries_presence() {
            return None;
        }
        ring_rects(&self.ready_rings, |k| self.ready_row_ring(k))
    }
}

/// What the Ready row loop needs to paint a row, resolved once per row from either source so the geometry below is source-blind.
struct RowView {
    name_lines: Vec<String>,
    has_real_name: bool,
    colour: u32,
    unread: bool,
    ring: u32,
    hit: HitId,
    /// A conversation row's pie: the gradient seed of each standing member other than us — the very gradient that person's own row wears (D3, docs/conversations.md: a person looks the same in every conversation on our devices), painted at the row diameter in the loop; `None` = a contact's scaled cache or the gradient seed.
    pie: Option<Vec<PieSlice>>,
    gradient_seed: u64,
    /// A group's own picture (group_avatar.rs), drawn instead of its pie once it is read and scaled.
    face: Option<[u8; 32]>,
}

/// The field-precise slice of the app the row views read — disjoint from the chrome borrow the row loop holds.
struct ReadyCtx<'a> {
    contacts: &'a [crate::types::Contact],
    conversations: &'a [crate::types::Conversation],
    contact_row_lines: &'a [Vec<String>],
    molecule_rosters: &'a [(crate::types::molecule::MoleculeId, crate::types::molecule::Roster)],
    molecule_locals: &'a [(crate::types::molecule::MoleculeId, crate::storage::molecule::MoleculeLocal)],
    molecule_row_lines: &'a [Vec<String>],
    bond_offers: &'a [crate::storage::molecule::BondOffer],
    offer_row_lines: &'a [Vec<String>],
    contact_hit_base: HitId,
    molecule_hit_base: HitId,
}

impl RowView {
    /// OUR OWN ROW in the member picker: our name in our own colour, our face (drawn from the row-diameter cache) or our gradient; no ring tier, no tap — we are always in the atom we found.
    fn of_me(lines: &[String], own_proof: [u8; 32]) -> Self {
        RowView {
            has_real_name: lines.first().is_some_and(|l| !l.is_empty() && *l != tr(Msg::PendingMember)),
            name_lines: lines.to_vec(),
            colour: self_colour(),
            unread: false,
            ring: ring_colour_of(ConnTier::Lan),
            hit: HIT_NONE,
            pie: None,
            gradient_seed: proof_gradient_seed(&own_proof),
            face: None,
        }
    }

    /// An INVITATION row (docs/conversations.md): the offered conversation's title and who invited us, sheared like any name not yet ours, its members' pie as the avatar; the row body takes no tap — its Join and Not now pills do.
    fn of_offer(app: &ReadyCtx, oi: usize, our_handle_hash: &[u8; 32]) -> Self {
        let o = &app.bond_offers[oi];
        let members: Vec<[u8; 32]> = o.snapshot.standing().into_iter().filter(|p| p != our_handle_hash).collect();
        RowView {
            name_lines: app.offer_row_lines.get(oi).cloned().unwrap_or_default(), // (stale wrap cache — see above)
            has_real_name: false,
            colour: party_colour(&molecule_digest(&o.molecule_id, our_handle_hash)),
            unread: true,
            ring: *theme::RING_OFFLINE_COLOUR,
            hit: HIT_NONE,
            pie: Some(members.iter().map(|p| PieSlice { seed: proof_gradient_seed(&o.snapshot.members.get(p).map_or(*p, |m| m.handle_proof)), who: *p }).collect()),
            gradient_seed: proof_gradient_seed(&o.molecule_id.0),
            face: None,
        }
    }

    /// A FRONT ROW (front.rs): what the row drew when the front page was written, with no tap and the ring of someone not yet heard from, which is what every row wears at a launch.
    fn of_front(row: &crate::storage::front::FrontRow, lines: &[String]) -> Self {
        RowView {
            name_lines: lines.to_vec(),
            has_real_name: row.real_name,
            colour: row.digest.map_or_else(self_colour, |d| party_colour(&d)),
            unread: row.unread,
            ring: *theme::RING_OFFLINE_COLOUR,
            hit: HIT_NONE,
            pie: row.pie.clone(),
            gradient_seed: row.gradient_seed,
            face: None,
        }
    }

    fn of_contact(app: &ReadyCtx, ci: usize, our_handle_hash: &[u8; 32]) -> Self {
        let c = &app.contacts[ci];
        let colour = if c.remote_count(our_handle_hash) == 0 {
            self_colour()
        } else {
            party_colour(&relationship_digest(&c.handle_hash, our_handle_hash))
        };
        RowView {
            name_lines: app.contact_row_lines.get(ci).cloned().unwrap_or_default(), // (stale wrap cache — see above)
            has_real_name: c.has_real_name(),
            colour,
            unread: dm_conversation(app.conversations, our_handle_hash, c).is_some_and(|v| v.unread_count > 0),
            ring: row_ring_tier_in(app.contacts, c, c.remote_count(our_handle_hash) > 0),
            hit: if ci < 256 { app.contact_hit_base + ci as HitId } else { HIT_NONE },
            pie: None,
            gradient_seed: proof_gradient_seed(&c.handle_proof),
            face: None,
        }
    }

    /// A group row: title lines, the group's colour (its digest with us — one colour per group per viewer, the header uses the same), unread from its conversation, the ring = the best connectivity tier over its standing members' contact rows (a member we never friended contributes nothing until the MoleculePeer fold lands), the members' gradient pie as the avatar. Joining/Left phases read as a pending name (shear) so a row that cannot yet carry a message never looks like one that can.
    fn of_group(app: &ReadyCtx, gi: usize, our_handle_hash: &[u8; 32]) -> Self {
        let (gid, roster) = &app.molecule_rosters[gi];
        let standing = roster.standing();
        let members: Vec<[u8; 32]> = standing.iter().filter(|p| *p != our_handle_hash).copied().collect();
        let phase = app.molecule_locals.iter().find(|(g, _)| g == gid).map(|(_, l)| l.phase).unwrap_or_default();
        let conv = app.conversations.iter().find(|v| v.id().as_bytes() == &gid.0);
        let ring = match phase {
            crate::storage::molecule::MoleculePhase::Standing => members
                .iter()
                .filter_map(|p| app.contacts.iter().find(|c| !c.is_sibling && c.handle_hash == *p))
                .map(|c| (contact_conn_tier(c), c))
                .min_by_key(|(t, _)| *t)
                .map(|(_, c)| ring_tier_colour(c, true))
                .unwrap_or(*theme::RING_OFFLINE_COLOUR),
            _ => *theme::RING_OFFLINE_COLOUR,
        };
        RowView {
            name_lines: app.molecule_row_lines.get(gi).cloned().unwrap_or_default(), // (stale wrap cache — see above)
            has_real_name: matches!(phase, crate::storage::molecule::MoleculePhase::Standing | crate::storage::molecule::MoleculePhase::CatchingUp),
            colour: party_colour(&molecule_digest(gid, our_handle_hash)),
            unread: conv.is_some_and(|v| v.unread_count > 0),
            ring,
            hit: if gi < 64 { app.molecule_hit_base + gi as HitId } else { HIT_NONE },
            pie: Some(members.iter().map(|p| PieSlice { seed: proof_gradient_seed(&roster.members.get(p).map_or(*p, |m| m.handle_proof)), who: *p }).collect()),
            gradient_seed: proof_gradient_seed(&gid.0),
            face: roster.avatar_image(),
        }
    }
}

/// A contact row's height: the layout row for a one-line name, plus one line step per extra wrapped line. The extent clamp and the row walk share it.
fn contact_row_height(row_h: isize, lines: usize) -> isize {
    // WHY: an empty name wraps to zero lines, and one caller passes that count straight through.
    // PROOF: a zero-line name still occupies one row — saturating gives no extra step where a plain subtraction would wrap to 2^64 extra lines.
    row_h + (lines.saturating_sub(1) as f32 * contact_line_step(row_h)).round() as isize
}

/// Paint the standing bands stacked up from the screen bottom — `band_h` per LINE, the span-based unit of the page that calls (zoom-aware, no pixel floor). A long band word-wraps at the window width and takes as many lines as it needs (Nick 2026-09-09), so the bands above it ride up by the same amount.
fn draw_standing_bands(bands: &[(String, u32)], canvas: &mut Canvas, text: &mut fluor::text::TextRenderer, buf_w: usize, buf_h: usize, band_h: f32) {
    let cx = buf_w as f32 * 0.5;
    let font_size = band_h * 0.6;
    let style_of = |colour: u32| TextStyle::new(font_size, colour).weight(600).font("Oxanium");
    let max_w = (buf_w as f32 - band_h * 2.0).max(band_h);
    let mut bottom = buf_h as f32;
    for (label, colour) in bands.iter() {
        let lines = wrap_text_lines(text, label, &style_of(*colour), max_w);
        let n = lines.len().max(1); // WHY/PROOF: an empty label wraps to no lines but still occupies one
        // Lines stack top-down within the band; the band's bottom sits on the previous band's top.
        for (k, line) in lines.iter().enumerate() {
            let cy = bottom - band_h * (n as f32 - k as f32 - 0.5);
            text.draw_text_center(canvas, line, cx, cy, &style_of(*colour), None, None);
        }
        bottom -= band_h * n as f32;
    }
}

/// DOWNSCALE WITH OPACITY CONTRIBUTIONS (Nick 2026-09-12, "are we downscaling and tracking opacity contributions?"): fold one envelope channel to per-column VERTICAL COVERAGE — every bin lands in exactly one column with its OWN bar height, and a row's value is the fraction of that column's bins whose bar reaches it. Coverage is monotone non-increasing upward, solid where the bins agree and graded where they don't, so the contour anti-aliases from the true within-column distribution with no oversampling.
pub(super) fn wave_fold_coverage(e: &crate::wave::wave_env::WaveEnv, cols: usize, rows: usize, ref_amp: f32) -> Vec<f32> {
    let lsb0 = e.lsb(0);
    let mut h_lut = [0f32; 256];
    for (b, h) in h_lut.iter_mut().enumerate() {
        // WHY/PROOF: a bin louder than the reference amplitude fills its column and no more — the bar's height is capped by the rows it has.
        *h = ((b as f32 * lsb0).max(0.0).sqrt() / ref_amp).clamp(0.0, 1.0) * rows as f32; // the algorithm: the lowest bin's level sits a hair under zero after calibration
    }
    let bins = e.bins.max(1); // WHY/PROOF: the envelope's bin count is the blob's header — file data; the column walk divides by it
    let mut cov = vec![0f32; cols * rows.max(1)]; // WHY/PROOF: a band too short for one row still needs one row of coverage to index
    let mut n = vec![0u32; cols];
    for b in 0..e.bins {
        let px = (b * cols / bins).min(cols - 1);
        n[px] += 1;
        let h = h_lut[e.data[b] as usize];
        let full = (h.floor() as usize).min(rows);
        let base = px * rows;
        for r in 0..full {
            cov[base + r] += 1.0;
        }
        if full < rows {
            cov[base + full] += h - full as f32;
        }
    }
    for px in 0..cols {
        if n[px] > 1 {
            let inv = 1.0 / n[px] as f32;
            for r in 0..rows {
                cov[px * rows + r] *= inv;
            }
        }
    }
    cov
}

/// Per-column colours from the three band tracks, THE AGB WAY (Nick: each band's power over the geometric mean of the three, the top ratio pinned at full — hue from the ratios, brightness constant): the same integer bin→column stack as the coverage fold, means per band, colour thru the VSF path once per fold.
pub(super) fn wave_fold_colours(e: &crate::wave::wave_env::WaveEnv, cols: usize) -> Vec<u32> {
    let bins = e.bins.max(1); // WHY/PROOF: the envelope's bin count is the blob's header — file data; the column walk divides by it
    let mut acc = vec![[0u64; 3]; cols];
    let mut n = vec![0u32; cols];
    for b in 0..e.bins {
        let px = (b * cols / bins).min(cols - 1);
        n[px] += 1;
        for c in 0..3 {
            acc[px][c] += e.data[(c + 1) * e.bins + b] as u64;
        }
    }
    let lsb = [e.lsb(1), e.lsb(2), e.lsb(3)];
    (0..cols)
        .map(|px| {
            if n[px] == 0 {
                return theme::rgb_colour(0, 0, 0);
            }
            let p = |c: usize| acc[px][c] as f32 / n[px] as f32 * lsb[c];
            let [r, g, b] = agb_bytes([p(0), p(1), p(2)]);
            theme::rgb_colour(r, g, b)
        })
        .collect()
}

/// The lowest a toast's centre may sit (Nick 2026-09-30, "toast messages need to render above navbar buttons"): its text clear of the Android navigation bar. `ts` = the toast's text size.
fn toast_floor(buf_h: usize, ts: f32) -> f32 {
    buf_h as f32 - crate::ui::safe_bottom_px() as f32 - ts
}

/// One toast, wrapped to `max_w` and centred on `cx` (owner 2026-11-10: toasts clipped on the left and right).
/// A '\n' in the message is a line return; the last row sits at `last_cy` and earlier rows stack upward from it.
/// Returns the row count, so a caller reserving the toast's band knows how tall it is.
#[allow(clippy::too_many_arguments)]
fn draw_toast(canvas: &mut Canvas, text: &mut fluor::text::TextRenderer, msg: &str, cx: f32, max_w: f32, last_cy: f32, ts: f32, style: &TextStyle) -> usize {
    let rows = wrap_text_lines(text, msg, style, max_w);
    let step = ts * 1.25;
    let mut cy = last_cy - (rows.len() - 1) as f32 * step;
    for row in &rows {
        text.draw_text_center(canvas, row, cx, cy, style, None, None);
        cy += step;
    }
    rows.len()
}

/// THE CONVERSATION BLIND (Nick 2026-09-29): the top bar's pieces are slats — the orb (top-left), Beam (right, above Wave, a little left of it), and the row of "‹ Contacts" (left) with Wave (right) — each with a rest band, and each remembering how far it is hidden (`h`, index 0 orb, 1 Beam, 2 row).
/// RAISING (scrolling toward the newest) moves every slat up WITH the text, all at once, each stopping once its bottom edge reaches the screen's top.
/// DROPPING (toward the past) is the blind unrolling: one shared edge falls from the highest slat's bottom, every slat above it is carried down on it, and each stops at its own rest — the orb first, the row last ("bottoms of all elements should be the same height until the first one gets clamped and so on").
pub(super) struct ConvBlind {
    /// Centre of the "‹ Contacts" / Wave row.
    pub row_cy: f32,
    /// Centre of the Beam pill.
    pub beam_cy: f32,
    /// The orb's slide from its rest place (negative = up).
    pub orb_dy: f32,
}

/// The row's rest centre: under the status bar with the old breathing room, and on desktop low enough that Beam (a pill and a half above) clears the chrome controls strip.
fn conv_row_rest_cy(buf_h: usize, unit: f32, strip_floor: f32) -> f32 {
    (buf_h as f32 * 0.06 + crate::ui::safe_top_px() as f32 + unit).max(strip_floor + unit * 2.5)
}

/// How far the blind can rise: the row's rest bottom edge.
pub(super) fn conv_blind_extent(buf_h: usize, unit: f32, strip_floor: f32) -> f32 {
    conv_row_rest_cy(buf_h, unit, strip_floor) + unit * 0.5
}

/// Each slat's rest BOTTOM edge, pixels from the top: the orb's (when there is one; `orb_rest_b` from the chrome at rest), Beam's, the row's.
pub(super) fn conv_blind_rests(buf_h: usize, unit: f32, strip_floor: f32, orb_rest_b: Option<f32>) -> [f32; 3] {
    let row = conv_row_rest_cy(buf_h, unit, strip_floor);
    [orb_rest_b.unwrap_or(0.0).max(0.0), row - unit, row + unit * 0.5]
}

/// One move of the filters' slat on the contacts screen (ferros, a safe circle) for the list moving `step` pixels toward its end (negative: back toward its top), the slat `slat_h` tall and the list now at `scroll`: hidden by as much more as the list rose, shown again by as much as it fell, as the conversation's blind moves its slats (conv_blind_step).
/// WHY/PROOF (the bounds are the slat's travel, not a guard): it cannot hide more than its own height nor show more than all of itself, and it is hidden no more than the list has moved from its top, so at the top it is wholly shown.
pub(super) fn ready_blind_step(hide: f32, step: f32, slat_h: f32, scroll: f32) -> f32 {
    (hide + step).min(slat_h.min(scroll)).max(0.0)
}

/// The filters' slat for the list now at `scroll` (its end at `extent`), from its hidden part `hide` when the list was at `seen`: the new hidden part, and how far the slat sits above its rest, the hidden part or, in the rubber band past the list's top, the list's own pull (it rides the list there, wholly shown).
/// WHY/PROOF (the min): past the list's end the rubber band stretches the list beyond its travel; the slat follows the list's travel only, so a stretch the band takes back moves it neither way.
pub(super) fn ready_slat_at(hide: f32, seen: f32, scroll: f32, extent: f32, slat_h: f32) -> (f32, f32) {
    let travel = scroll.min(extent);
    let hide = ready_blind_step(hide, travel - seen, slat_h, travel);
    (hide, if scroll < 0.0 { scroll } else { hide })
}

/// One scroll step of `step` pixels (positive = toward the newest = raising) on the blind's state.
pub(super) fn conv_blind_step(h: &mut [f32; 3], edge: &mut f32, rests: [f32; 3], extent: f32, step: f32) {
    if step > 0.0 {
        // Raise: all together, each only until its bottom meets the top.
        for i in 0..3 {
            h[i] = (h[i] + step).min(rests[i]);
        }
        // The drop that follows starts from the highest bottom now on screen.
        *edge = (0..3).map(|i| rests[i] - h[i]).fold(f32::MAX, f32::min).max(0.0);
    } else if step < 0.0 {
        // Drop: the shared edge falls; every slat above it rides it, each stopping at its rest.
        *edge = (edge.min(extent) - step).min(extent);
        for i in 0..3 {
            h[i] = h[i].min((rests[i] - *edge).max(0.0));
        }
    }
}

/// Lay the blind out from its state.
pub(super) fn conv_blind(buf_h: usize, unit: f32, strip_floor: f32, h: [f32; 3], orb_on: bool) -> ConvBlind {
    let rests = conv_blind_rests(buf_h, unit, strip_floor, None);
    ConvBlind { row_cy: rests[2] - h[2] - unit * 0.5, beam_cy: rests[1] - h[1] - unit * 0.5, orb_dy: if orb_on { -h[0] } else { 0.0 } }
}

/// THE AGB COLOUR (Nick: each band's power over the geometric mean of the three, the top ratio pinned at full — hue from the ratios, brightness constant), as authored VSF RGB bytes. The ONE colour function behind the kept card and the live wave field, so the two can never drift.
/// `p` = red, green, blue band powers (any common scale).
pub(super) fn agb_bytes(p: [f32; 3]) -> [u8; 3] {
    let p = p.map(|v| v.max(1e-12)); // WHY/PROOF: a silent frame has zero energy in every band, and the colour divides by the geometric mean and the loudest
    let g = (p[0] * p[1] * p[2]).cbrt();
    let r = [p[0] / g, p[1] / g, p[2] / g];
    let top = r[0].max(r[1]).max(r[2]).max(1e-12); // WHY/PROOF: as above — the divisor is the loudest band
    r.map(|v| ((v / top) * 255.0).round() as u8) // `top` is the max of these three, so v/top ∈ [0, 1] — and the u8 cast saturates regardless
}

/// Draw one half-band from a coverage fold: one solid run where coverage saturates, then per-pixel alpha up the graded contour (coverage is monotone, so the first near-zero row ends the column). `colour_of` picks the column's colour (the played/unplayed split).
#[allow(clippy::too_many_arguments)]
pub(super) fn wave_draw_coverage(canvas: &mut Canvas, cov: &[f32], cols: usize, rows: usize, wx0: f32, bcy: f32, up: bool, colour_of: &dyn Fn(usize) -> u32, list_top: f32, list_bottom: f32, clip: Option<fluor::paint::Clip>) {
    for px in 0..cols {
        let base = px * rows;
        let c = colour_of(px);
        let x = (wx0 + px as f32) as isize;
        let mut solid = 0usize;
        while solid < rows && cov[base + solid] >= 0.999 {
            solid += 1;
        }
        if solid > 0 {
            let (ty, th) = if up { (bcy - solid as f32, solid as f32) } else { (bcy, solid as f32) };
            let run_top = ty.max(list_top);
            let run_bot = (ty + th).min(list_bottom);
            if run_bot > run_top {
                paint::fill_rect(canvas, x, run_top as isize, 1, (run_bot - run_top) as isize, c, clip, None);
            }
        }
        for r in solid..rows {
            let a = cov[base + r];
            if a <= 0.004 {
                break;
            }
            let ac = (c & 0x00FF_FFFF) | (((a * 255.0) as u32) << 24);
            let ry = if up { bcy - r as f32 - 1.0 } else { bcy + r as f32 };
            if ry >= list_top && ry < list_bottom {
                paint::fill_rect(canvas, x, ry as isize, 1, 1, ac, clip, None);
            }
        }
    }
}

/// A stroke measured in render units, never thinner than one device pixel.
/// WHY: the render unit shrinks below a pixel on a small window, and a hairline scaled by it would round to zero rows and vanish.
/// PROOF: the design's thinnest line is one pixel — this floor is that rule, stated once for every hairline instead of at each stroke.
fn hairline_px(ru: f32) -> f32 {
    ru.max(1.0)
}

/// An avatar disk's diameter in whole pixels, at least one.
/// WHY: a row's avatar radius scales with the window and drops below half a pixel on the smallest layouts.
/// PROOF: the gradient raster and its cache are sized by this diameter, and a 0-pixel disk would be a zero-length buffer that the painter still indexes — one pixel is the smallest disk there is.
pub(super) fn disk_px(diameter: f32) -> usize {
    diameter.max(1.0) as usize
}

/// How far `done` is thru `total`, as a fraction for a bar or a playhead.
/// WHY: the counters are transfer and playback totals, and a zero total is real — an empty file, a recording with no frames yet.
/// PROOF: nothing of nothing is done: 0 rather than the NaN `0 / 0` would give, which would poison every coordinate derived from it. One place divides, and it says so.
fn frac_of(done: u64, total: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    done as f32 / total as f32
}

/// How far ONE outgoing blob has gone, from the PT transfers tagged with its content hash.
/// Chunked (`chunks` = how many it set off with): the chunks no longer in flight or queued are done, plus each in-flight chunk's own fraction. Unchunked: its one tagged transfer's fraction.
/// None when nothing tagged with this blob is moving — an unchunked send that finished, or one that never went through PT's sharded path.
fn blob_send_frac(progress: &[crate::network::pt::TransferProgress], chunks: Option<u32>, hash: &[u8; 32]) -> Option<f32> {
    let mine: Vec<&crate::network::pt::TransferProgress> = progress.iter().filter(|p| p.outbound && p.tag.as_ref() == Some(hash)).collect();
    match chunks {
        Some(total) => {
            let moving = mine.len() as u32;
            let partial: f32 = mine.iter().map(|p| frac_of(p.done as u64, p.total as u64)).sum();
            // WHY: every tagged transfer is one of THIS blob's chunks — but a resume (the friend's attach_req naming chunks it still lacks) can re-send a chunk whose first copy is still in flight.
            // PROOF: then `moving` can pass `total`; saturating reads that as nothing finished yet rather than wrapping to ~2^32 chunks done.
            let finished = total.saturating_sub(moving);
            Some((frac_of(finished as u64, total as u64) + partial / total.max(1) as f32).min(1.0)) // total.max(1): an empty file's manifest has zero chunks; `.min(1.0)`: the duplicate's partial can lift the sum past whole
        }
        None => mine.first().map(|p| frac_of(p.done as u64, p.total as u64)),
    }
}

#[cfg(test)]
mod noise_tests {
    use super::around_pane;
    use fluor::canvas::PixelRect;

    /// A memmove frame draws again everything outside the pane (the noise under it moved with the pane): with the pane, those rects cover every pixel of the frame exactly once, so no row the move did not carry keeps last frame's noise.
    #[test]
    fn the_frame_less_the_pane_is_drawn_again() {
        let (vw, vh) = (40, 30);
        for pane in [PixelRect::new(0, 0, vw, vh), PixelRect::new(0, 7, vw, vh), PixelRect::new(0, 7, vw, 22), PixelRect::new(0, 0, vw, 22), PixelRect::new(5, 7, 33, 22)] {
            let around = around_pane(pane, vw, vh);
            for y in 0..vh {
                for x in 0..vw {
                    let inside = |r: &PixelRect| (r.x0..r.x1).contains(&x) && (r.y0..r.y1).contains(&y);
                    let n = inside(&pane) as usize + around.iter().filter(|r| inside(r)).count();
                    assert_eq!(n, 1, "pane {pane:?} at {x},{y}");
                }
            }
        }
    }
}

#[cfg(test)]
mod blind_tests {
    use super::conv_blind_step;

    /// Raising moves every slat by the scroll, together, each stopping at the top; dropping from fully raised carries them all down on one edge, the orb stopping first and the row last (Nick 2026-09-29).
    #[test]
    fn raise_together_drop_unrolls() {
        let rests = [100.0, 200.0, 300.0];
        let (mut h, mut edge) = ([0.0f32; 3], f32::MAX);
        conv_blind_step(&mut h, &mut edge, rests, 300.0, 50.0);
        assert_eq!(h, [50.0, 50.0, 50.0], "raised together, with the text");
        conv_blind_step(&mut h, &mut edge, rests, 300.0, 1000.0);
        assert_eq!(h, rests, "each bottom at the top edge");
        conv_blind_step(&mut h, &mut edge, rests, 300.0, -150.0);
        assert_eq!(h, [0.0, 50.0, 150.0], "the orb has landed; Beam and the row ride the edge at 150");
        conv_blind_step(&mut h, &mut edge, rests, 300.0, -150.0);
        assert_eq!(h, [0.0; 3], "the row lands last");
    }

    /// The contacts' filters' slat (ferros): the list going toward its end carries it up under the search box with the text, pixel for pixel, until it is hidden; coming back drops it with the text from wherever the list is; at the top it is wholly shown, riding the list in the rubber band past the top, and a stretch past the end moves it neither way.
    #[test]
    fn the_filters_ride_up_with_the_list_and_drop_back_with_it() {
        use super::ready_slat_at;
        let (slat, extent) = (100.0, 1000.0);
        // (hidden, the list's travel it last moved for)
        let mut s = (0.0f32, 0.0f32);
        let at = |s: &mut (f32, f32), scroll: f32| -> f32 {
            let (hide, off) = ready_slat_at(s.0, s.1, scroll, extent, slat);
            *s = (hide, scroll.min(extent));
            off
        };
        assert_eq!(at(&mut s, 40.0), 40.0, "up 40 with the list");
        assert_eq!(at(&mut s, 90.0), 90.0, "still with the list");
        assert_eq!(at(&mut s, 400.0), slat, "hidden, and no further");
        assert_eq!(at(&mut s, 370.0), 70.0, "back 30: 30 of it shows, mid-list");
        assert_eq!(at(&mut s, 300.0), 0.0, "back 70 more: wholly shown");
        assert_eq!(at(&mut s, 250.0), 0.0, "resting, the list moving under it");
        assert_eq!(at(&mut s, 0.0), 0.0, "at the top, wholly shown");
        assert_eq!(at(&mut s, -30.0), -30.0, "past the top it rides the list down");
        assert_eq!(at(&mut s, 0.0), 0.0);
        assert_eq!(at(&mut s, 1000.0), slat);
        assert_eq!(at(&mut s, 1060.0), slat, "a stretch past the end moves it neither way");
        assert_eq!(at(&mut s, 1000.0), slat, "nor does the band taking it back");
        assert_eq!(at(&mut s, 980.0), 80.0, "then back 20 shows 20");
    }
}

/// A test-pattern colour from the buffer's own g2t codes (the Beam page): stored darkness-inverted, opaque, in the platform's byte order.
fn beam_test_colour(r: u32, g: u32, b: u32) -> u32 {
    fluor::theme::dark(fluor::theme::fmt((r.min(255) << 16) | (g.min(255) << 8) | b.min(255)))
}

/// THE TITLE ARC (ferros, a safe circle; ferros COMPOSITOR.md "Titles ride the circle", owner: "rotate around with the circle"): the open page's title centred in `header` under the orb, its neighbours the angle apart whose arc is the frame's width, each standing on the arc about the circle's centre thru the title's place with its baseline the arc's tangent there.
/// `turn` is how far the pages have turned toward the next, in pages; each title shows at α = cos²(π · its offset), gone at half a page with the slope 0 there (C¹).
/// The open title claims `title_hit` over its band while it is the nearer, so its tap opens the picker; the turned ones claim nothing.
#[allow(clippy::too_many_arguments)]
fn draw_title_arc(canvas: &mut Canvas, text: &mut fluor::text::TextRenderer, hit_map: &mut [HitId], buf_w: usize, buf_h: usize, c: crate::ui::SafeCircle, header: fluor::region::Region, size: f32, titles: &[String], at: usize, turn: f32, title_hit: HitId, colour: u32) {
    let n = titles.len() as isize;
    let ty = header.center_y();
    let arc = c.cy - ty;
    let step = buf_w as f32 / arc;
    for k in -1isize..=1 {
        let o = k as f32 - turn;
        if o.abs() >= 0.5 {
            continue;
        }
        let a = (std::f32::consts::PI * o).cos().powi(2);
        let theta = o * step;
        let (x, y) = (c.cx + arc * theta.sin(), c.cy - arc * theta.cos());
        let title = &titles[(at as isize + k).rem_euclid(n) as usize];
        let alpha = (((colour >> 24) & 0xFF) as f32 * a) as u32;
        // Each title fitted to three quarters of the width, softly (safe_layout::soft_cap, C∞): at 400% a long one ("Notifications") shrinks to stay on the glass instead of running off both sides; a short one keeps the header's size.
        let flat = TextStyle::new(size, 0).weight(600).font("Oxanium");
        let fit = crate::ui::safe_layout::soft_cap(size, size * buf_w as f32 * (3. / 4.) / text.measure_text(title, &flat));
        let style = TextStyle::new(fit, (colour & 0x00FF_FFFF) | (alpha << 24)).weight(600).font("Oxanium").rotation(theta);
        if o.abs() < 0.25 {
            let w = text.measure_text(title, &style);
            claim_hit_rect_under(hit_map, canvas.pixels, buf_w, buf_h, (x - w * 0.5 - fit) as isize, (y - fit) as isize, (x + w * 0.5 + fit) as isize, (y + fit) as isize, title_hit);
        }
        // fluor turns a styled line about the frame's origin, not its anchor (its glyphs' places go thru the rotation as they are), so the anchor goes in turned back by θ and comes out at (x, y).
        let (s, k) = theta.sin_cos();
        text.draw_text_center(canvas, title, k * x + s * y, k * y - s * x, &style, None, None);
    }
}

/// The Wave bead's mark (ferros, a safe circle): a sine wave (U+223F, Noto Sans Math), the wave a voice makes; a mark, not a word, so no language carries it.
const WAVE_MARK: &str = "\u{223F}";
/// The Beam bead's mark: the video camera in its monochrome face (U+1F4F9 with U+FE0E, Noto Sans Symbols 2), so a dimmed bead greys it as it greys the wave.
const BEAM_MARK: &str = "\u{1F4F9}\u{FE0E}";
/// A bead's mark size as a fraction of its radius: the font's em, about one and a quarter radii (`1 + 1/4`), so the glyph's ink sits well inside the circle.
const BEAD_MARK: f32 = 1. + 1. / 4.;

#[cfg(test)]
mod ring_rects_tests {
    use super::*;
    use fluor::canvas::PixelRect;

    fn key(b: u8) -> RingKey {
        RingKey::Group(crate::types::molecule::MoleculeId([b; 32]))
    }

    /// Presence chatter that leaves every drawn ring as drawn asks for no frame; one ring that changed asks for exactly its own box; a drawn row that left the list asks for the whole frame (None).
    #[test]
    fn only_a_changed_ring_draws_and_only_its_box() {
        let (on, off) = (0xFF00_FF00u32, 0xFF00_00FFu32);
        let a = DrawnRing { key: key(1), ring: on, rect: PixelRect::new(1 << 3, 1 << 3, 1 << 5, 1 << 5) };
        let b = DrawnRing { key: key(2), ring: off, rect: PixelRect::new(1 << 3, 1 << 6, 1 << 5, 1 << 7) };
        let drawn = [a, b];
        let as_drawn = |k: &RingKey| drawn.iter().find(|d| d.key == *k).map(|d| d.ring);
        assert_eq!(ring_rects(&drawn, as_drawn), Some(Vec::new()), "nothing visible changed");
        assert_eq!(ring_rects(&drawn, |k| Some(if *k == key(2) { on } else { as_drawn(k).unwrap() })), Some(vec![b.rect]), "b came online");
        assert_eq!(ring_rects(&drawn, |k| (*k != key(1)).then_some(off)), None, "a left the list");
        assert_eq!(ring_rects(&[], |_| None), Some(Vec::new()), "no row drawn, nothing owed");
    }
}
