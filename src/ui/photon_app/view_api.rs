//! The view's commands (docs/headless-cli.md, "Driving the window"): what is on the glass, said and changed from a terminal, so the window can be put in a known state and looked at without a hand on it.
//! They ride the command socket of `headless_api` under the same switch (device remote control), and only a Photon with a window answers them: a lifeline has no glass to drive.
//! Each one does what a person at the window could do and undo with a press: open a screen, scroll its pane, zoom, size and place the window. None reaches the Security page's acts, a send, or anything a handle gates.
//! `frame` answers with the window as it was just drawn, a complete VSF file holding one `image` section: the pixels are the display codes handed to the screen, so a picture of the window is exactly the window.

// The command socket is unix's (platform::control); the words and numbers below are the command line's too, which Windows builds.
#[cfg(unix)]
use super::headless_api::{f, refuse, reply_doc, reply_head, uint, verb, Request};
use super::*;
#[cfg(unix)]
use vsf::types::Tensor;
#[cfg(unix)]
use vsf::VsfType;

/// The screens `show` opens, the request's typed `screen` field.
pub mod screen {
    pub const LIST: u64 = 0;
    pub const CONVERSATION: u64 = 1;
    pub const SETTINGS: u64 = 2;
}

/// The layers `frame` answers with, the request's typed `layer` field.
pub mod layer {
    /// The window as drawn: display codes, three bytes a pixel.
    pub const FRAME: u64 = 0;
    /// The hit map: which element owns each pixel, one u16 a pixel (0 is nothing).
    pub const HITS: u64 = 1;
}

/// A scale travels as a whole number of 1024ths: 1024 is the natural size, a scale of 1.
pub const SCALE_ONE: u64 = 1 << 10;
/// The host's own zoom range (fluor `Viewport::set_zoom`): an eighth to three times.
#[cfg(unix)]
const SCALE_MIN: u64 = SCALE_ONE >> 3;
#[cfg(unix)]
const SCALE_MAX: u64 = 3 * SCALE_ONE;
/// The sides a window may be asked for, in pixels.
#[cfg(unix)]
const SIDE_MIN: u64 = 1 << 6;
#[cfg(unix)]
const SIDE_MAX: u64 = 1 << 14;

/// The section a `frame` answer carries its pixels in.
pub const IMAGE_SECTION: &str = "image";

/// The settings pages by the word typed at a terminal. A page's place in this list is its number on the wire, so the list only ever grows at its end.
const PAGES: [(&str, SettingsPage); 17] = [
    ("you", SettingsPage::You),
    ("fleet", SettingsPage::Fleet),
    ("security", SettingsPage::Security),
    ("recovery", SettingsPage::Recovery),
    ("appearance", SettingsPage::Appearance),
    ("conversations", SettingsPage::Conversations),
    ("wave", SettingsPage::Wave),
    ("beam", SettingsPage::Beam),
    ("notifications", SettingsPage::Notifications),
    ("updates", SettingsPage::Updates),
    ("diagnostics", SettingsPage::Diagnostics),
    ("ideas", SettingsPage::Ideas),
    ("vault", SettingsPage::Vault),
    ("language", SettingsPage::Language),
    ("base", SettingsPage::Dozenal),
    ("about", SettingsPage::About),
    ("octopus", SettingsPage::Octopus),
];

/// A settings page's wire number from its word.
pub fn page_number(word: &str) -> Option<u64> {
    PAGES.iter().position(|(w, _)| w.eq_ignore_ascii_case(word)).map(|i| i as u64)
}

/// Every page word, for the usage line.
pub fn page_words() -> String {
    PAGES.iter().map(|(w, _)| *w).collect::<Vec<_>>().join(" ")
}

#[cfg(unix)]
fn page_word(p: SettingsPage) -> &'static str {
    PAGES.iter().find(|(_, q)| *q == p).map_or("a page", |(w, _)| w)
}

#[cfg(unix)]
impl PhotonApp {
    /// One of the view's verbs. `None` = the answer comes with the next frame drawn (`frame`).
    pub(super) fn view_command(&mut self, req: &Request) -> Option<Vec<u8>> {
        if crate::platform::control::is_headless() {
            return Some(refuse("this Photon has no window: the view's commands need one"));
        }
        match req.verb {
            Some(verb::VIEW) => Some(self.view_report()),
            Some(verb::SHOW) => Some(self.view_show(req)),
            Some(verb::SCALE) => Some(self.view_scale(req.scale)),
            Some(verb::WINDOW) => Some(self.view_window(req)),
            Some(verb::SCROLL) => Some(self.view_scroll(req)),
            Some(verb::FRAME) => self.view_frame(req.layer),
            _ => Some(refuse("unknown verb")),
        }
    }

    /// What is on the glass: the screen, the window's size, the scale, and the open pane's scroll.
    fn view_report(&mut self) -> Vec<u8> {
        let (w, h) = self.chrome.as_ref().map_or((0, 0), |c| c.dims());
        let screen = match &self.state {
            AppState::Launch(_) => "the attest screen".to_string(),
            AppState::Ready => "the list".to_string(),
            AppState::Searching => "the list, searching".to_string(),
            AppState::Conversation => {
                let open = self.core.active_conversation;
                let name = self.core.places().into_iter().find(|p| p.id.is_some() && p.id == open).map(|p| p.name);
                match name {
                    Some(n) => format!("conversation {n}"),
                    None => "a conversation".to_string(),
                }
            }
            AppState::AddDevice => "adding a device".to_string(),
            AppState::Settings(p) => format!("settings, {}", page_word(*p)),
            AppState::ConversationPanel(_) => "a conversation's panel".to_string(),
            AppState::Connected { .. } => "connected".to_string(),
        };
        let wave = if self.wave_screen() { ", under the wave screen" } else { "" };
        let scale = (self.last_ru * SCALE_ONE as f32) as u64;
        let mut msg = format!("{screen}{wave}; window {w}×{h} px; scale {}", self.last_ru);
        let mut more = vec![f("width", uint(w as u64)), f("height", uint(h as u64)), f("scale", uint(scale))];
        if let Some((at, max)) = self.pane_offset_and_max() {
            msg.push_str(&format!("; scroll {} of {}", at as i64, max as i64));
            more.push(f("offset", VsfType::i6(at as i64)));
            more.push(f("extent", VsfType::i6(max as i64)));
        }
        reply_head(true, &msg, more, Vec::new())
    }

    /// Bring the list up from wherever the window is, as Back does from each screen.
    fn view_to_list(&mut self) {
        self.change_focus(None);
        if matches!(self.state, AppState::ConversationPanel(_)) {
            self.person_return = PersonReturn::Ready;
            self.leave_conversation_panel();
        }
        if matches!(self.state, AppState::Conversation) {
            self.core.broadcast_focus_claim(false);
            self.set_active_conversation(None);
            self.wave_playback = None;
            self.wave_playback_hash = None;
        }
        self.state = AppState::Ready;
    }

    fn view_show(&mut self, req: &Request) -> Vec<u8> {
        if matches!(self.state, AppState::Launch(_)) || !self.core.signed_in() {
            return refuse("not attested yet");
        }
        if matches!(self.state, AppState::AddDevice) {
            return refuse("a device is being added in the window: finish or cancel it there");
        }
        if self.wave_screen() {
            return refuse("a wave has the screen");
        }
        match req.screen {
            Some(screen::LIST) => self.view_to_list(),
            Some(screen::CONVERSATION) => {
                let places = self.core.places();
                let pi = match super::app_core::Core::place_at(&places, req.index, req.to.as_deref()) {
                    Ok(pi) => pi,
                    Err(e) => return refuse(&e),
                };
                let Some(id) = places[pi].id else {
                    return refuse("that conversation is not founded yet");
                };
                self.view_to_list();
                if !self.enter_conversation(id) {
                    return refuse("that conversation could not be opened");
                }
            }
            Some(screen::SETTINGS) => {
                // WHY the `.get`: the page number comes off the socket, and one past the list would index out of it.
                let Some(&(_, page)) = req.page.and_then(|n| PAGES.get(n as usize)) else {
                    return refuse("no such settings page");
                };
                if !self.settings_pages().contains(&page) {
                    return refuse("this device's settings have no such page");
                }
                self.view_to_list();
                self.you_fields_loaded = false;
                self.settings_picker = false;
                self.open_settings_page(page);
            }
            _ => return refuse("show what? the list, a conversation or a settings page"),
        }
        self.core.mark_dirty();
        crate::logf!("VIEW: the command line opened {}", match req.screen {
            Some(screen::LIST) => "the list",
            Some(screen::CONVERSATION) => "a conversation",
            _ => "a settings page",
        });
        self.view_report()
    }

    fn view_scale(&mut self, scale: Option<u64>) -> Vec<u8> {
        let Some(q) = scale else {
            return refuse("scale to what? a ratio, 1 being the natural size");
        };
        // WHY the range: the number is typed at a terminal, and the host holds a zoom past its own range to the nearest end without a word; saying so here is the refusal the person reads.
        if !(SCALE_MIN..=SCALE_MAX).contains(&q) {
            return refuse("the scale runs from 0.125 to 3");
        }
        let ru = q as f32 / SCALE_ONE as f32;
        // The host's own absolute-zoom request, the one a launch restores the saved zoom thru; and saved as a settled zoom is, since the request marks itself as already on disk.
        self.pending_zoom_restore = Some(ru);
        self.core.save_zoom_setting(ru);
        self.core.mark_dirty();
        crate::logf!("VIEW: the command line set the scale to {}", ru);
        reply_doc(true, &format!("scale {ru}"), Vec::new())
    }

    fn view_window(&mut self, req: &Request) -> Vec<u8> {
        let (Some(w), Some(h)) = (req.width, req.height) else {
            return refuse("window: a width and a height in pixels, then where its corner goes if it should move");
        };
        // WHY the range: the numbers are typed at a terminal and become a window's sides; nothing under 64 pixels holds the window's own edges and nothing past 16384 fits a screen.
        if !(SIDE_MIN..=SIDE_MAX).contains(&w) || !(SIDE_MIN..=SIDE_MAX).contains(&h) {
            return refuse("a window's side runs from 64 to 16384 pixels");
        }
        // WHY the conversions: the corner comes off the socket as a 64-bit number and the window's place is 32-bit; one past that range is refused in words, not wrapped onto another screen.
        let asked = match (req.x, req.y) {
            (Some(x), Some(y)) => match (i32::try_from(x), i32::try_from(y)) {
                (Ok(x), Ok(y)) => Some((x, y)),
                _ => return refuse("that corner is off every screen"),
            },
            _ => None,
        };
        let held = self.core.fleet_settings.as_ref().and_then(|fs| fs.device_local("display.window.pos")).and_then(crate::storage::fleet_settings::as_i32_pair);
        let Some((x, y)) = asked.or(held) else {
            return refuse("this window has no saved place yet: say where its corner goes too (window <w> <h> <x> <y>)");
        };
        // The host's own geometry request, the one a launch restores the saved window thru (held inside the live screens), and saved as a settled drag is.
        self.pending_geometry_restore = Some((x, y, w as u32, h as u32));
        self.core.save_window_geometry(x, y, w as u32, h as u32);
        self.core.mark_dirty();
        crate::logf!("VIEW: the command line set the window to {}x{} at ({}, {})", w, h, x, y);
        reply_doc(true, &format!("window {w}×{h} px at ({x}, {y})"), Vec::new())
    }

    fn view_scroll(&mut self, req: &Request) -> Vec<u8> {
        let Some((_, max)) = self.pane_offset_and_max() else {
            return refuse("this screen has no pane that scrolls");
        };
        let want = match (req.offset, req.edge) {
            (Some(o), _) => o as f32,
            (None, Some(_)) => max,
            _ => return refuse("scroll to what? a number of pixels, top or end"),
        };
        // WHY the comparison: the offset is typed at a terminal, and one past the pane's end would draw it past its last row; the person is told the range.
        if want > max {
            return refuse(&format!("this pane scrolls from 0 to {}", max as i64));
        }
        match self.state {
            AppState::Ready => self.contacts_scroll = want as isize,
            AppState::Settings(_) | AppState::ConversationPanel(_) => self.settings_content_scroll = want,
            AppState::Conversation => {
                let open = self.core.active_conversation;
                if let Some(c) = self.core.conversations.iter_mut().find(|v| Some(v.id()) == open) {
                    c.scroll_offset = want;
                }
            }
            _ => {}
        }
        self.core.mark_dirty();
        self.view_report()
    }

    /// Ask for the window as its next frame draws it. The connection is held and `answer_frame_ask` answers it from the render.
    fn view_frame(&mut self, layer: Option<u64>) -> Option<Vec<u8>> {
        let layer = layer.unwrap_or(layer::FRAME);
        if layer > layer::HITS {
            return Some(refuse("no such layer"));
        }
        if crate::platform::control::reply_held() {
            if self.frame_ask.is_none() {
                return Some(refuse("another command is still being answered: try again"));
            }
            // An earlier `frame` whose window never drew (hidden, minimised): its caller has gone, so its connection is let go and this ask takes its place.
            drop(crate::platform::control::take_held_reply());
        }
        self.frame_ask = Some(layer);
        // A whole frame, so every pixel answered is this frame's.
        self.core.mark_dirty();
        if let Some(chrome) = self.chrome.as_mut() {
            chrome.invalidate_bg();
            chrome.invalidate_chrome();
        }
        None
    }

    /// The render's end: the frame just drawn, or its hit map, to the command that asked.
    pub(super) fn answer_frame_ask(&mut self, layer: u64, target: &[crate::ui::Px], ctx: &Context) {
        let image = |w: usize, h: usize, data: VsfType| reply_doc(true, "", vec![(IMAGE_SECTION, vec![f("width", uint(w as u64)), f("height", uint(h as u64)), f("layer", uint(layer)), f("data", data)])]);
        let answer = if layer == layer::HITS {
            match self.chrome.as_mut().map(|c| c.hit_map_mut()) {
                Some((map, w, h)) => image(w, h, VsfType::t_u4(Tensor::new(vec![h, w], map.to_vec()))),
                None => refuse("the window has no hit map yet"),
            }
        } else {
            let (w, h) = (ctx.viewport.width_px as usize, ctx.viewport.height_px as usize);
            let mut rgb = Vec::with_capacity(w * h * 3);
            let mut row = vec![0u32; w];
            // The target and the clip are the window's own size (the host sized both for this render): a shorter one is a host bug and the slice panics on it.
            for y in 0..h {
                <crate::ui::Px as fluor::paint::Finalize>::finalize_run(&target[y * w..(y + 1) * w], &ctx.clip_mask[y * w..(y + 1) * w], &mut row, 0, y, false);
                for p in &row {
                    rgb.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
                }
            }
            image(w, h, VsfType::t_u3(Tensor::new(vec![h, w, 3], rgb)))
        };
        if let Some(mut stream) = crate::platform::control::take_held_reply() {
            crate::log_err!(std::io::Write::write_all(&mut stream, &answer), "VIEW: the frame's reply");
        }
        crate::logf!("VIEW: the command line took {}", if layer == layer::HITS { "the hit map" } else { "a frame" });
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_page_keeps_its_number() {
        // The numbers are the wire contract: a page added goes at the end.
        assert_eq!(page_number("you"), Some(0));
        assert_eq!(page_number("About"), Some(15));
        assert_eq!(page_number("octopus"), Some(16));
        assert_eq!(page_number("nope"), None);
    }

    #[test]
    fn every_settings_page_has_a_word() {
        for p in SettingsPage::ALL {
            assert_ne!(page_word(p), "a page", "{p:?} cannot be opened from the command line");
        }
    }

    #[test]
    fn the_scale_range_is_the_hosts() {
        assert_eq!(SCALE_MIN, 1 << 7);
        assert_eq!(SCALE_MAX, 3 << 10);
    }
}
