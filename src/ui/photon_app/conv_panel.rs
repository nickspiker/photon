//! The conversation panel's behaviour — ONE panel for every conversation at any size (docs/conversations.md Phase 1): opening it from the orb, leaving it (Back / Escape), and its taps. The render arm lives in render.rs and stamps the ids this file reads.

use super::*;
use crate::ui::state::ConversationPage;

/// Pill and row slots under `conv_panel_btn_base` (the render arm stamps the same numbers).
const SLOT_LEAVE: HitId = 0;
const SLOT_MUTE: HitId = 1;
const SLOT_RENAME: HitId = 2;
const SLOT_BOOT: HitId = 3;
const SLOT_CLEAR_WAVES: HitId = 4;
const SLOT_CLEAR_ALL: HitId = 5;
const SLOT_MESSAGE: HitId = 6;
/// A group's big avatar on its Manage page (group_avatar.rs): Android picks a picture, the desktop's hover hint says to drop one.
pub(super) const SLOT_AVATAR: HitId = 7;
pub(super) const SLOT_AVATAR_REMOVE: HitId = 8;
pub(super) const SLOT_BONDS: HitId = 9;
/// The switches of our card's fields on a person's page (card.rs person_card), after the 40 Bonds rows.
pub(super) const SLOT_SHARE: HitId = SLOT_BONDS + 40;
/// How many of our card's fields a person's page lists as switches: the slots reserved for them.
pub(super) const SHARE_ROWS: usize = 40;
/// The slot span reserved in init: the pills, 40 Bonds rows, then the card's switches.
pub(super) const CONV_PANEL_SLOTS: HitId = SLOT_SHARE + SHARE_ROWS as HitId;

impl super::app_core::Core {
    /// The one other person the open conversation is with — None for a group, our own notes, or a sibling's row. Such a conversation's panel IS that person's page (Nick 2026-11-01: "the person management page is distinct from the one in a conversation, can we combine those?").
    /// The rows `page` leaves out ahead of its own (`page_skip`), for the open conversation.
    pub(super) fn conversation_page_skip(&self, page: crate::ui::state::ConversationPage) -> usize {
        let own_pair = matches!(page, crate::ui::state::ConversationPage::Person(p) if self.pair_person() == Some(p));
        page_skip(page, own_pair)
    }

    pub(super) fn pair_person(&self) -> Option<[u8; 32]> {
        if self.active_molecule().is_some() {
            return None;
        }
        let c = self.contacts.get(self.active_contact()?)?;
        if c.is_sibling || self.our_party_id(c).is_none_or(|us| c.remote_count(&us) == 0) {
            return None;
        }
        Some(c.handle_hash)
    }

    /// The rail's pages for the open conversation: a two-person conversation's are the person (About) and its numbers; every other conversation's are Bonds · In numbers · Manage. The render arm draws this list and the tap reads it back by index.
    pub(super) fn conversation_rail(&self) -> Vec<ConversationPage> {
        match self.pair_person() {
            Some(p) => vec![ConversationPage::Person(p), ConversationPage::Stats],
            None => ConversationPage::RAIL.to_vec(),
        }
    }
}

impl PhotonApp {

    /// The orb inside a conversation opens its panel: a two-person conversation on the person's own page, any other on Bonds.
    pub(super) fn open_conversation_panel(&mut self, text: &mut fluor::text::TextRenderer) -> bool {
        if self.core.active_conversation.is_none() {
            return false;
        }
        self.change_focus(None);
        self.disarm_conversation_panel();
        self.settings_content_scroll = 0.0;
        if let Some(gi) = self.core.active_molecule() {
            let title = self.core.molecule_rosters[gi].1.title();
            if let Some(tb) = self.molecule_title_textbox.as_mut() {
                tb.set_text(&title, text);
            }
        }
        self.person_return = PersonReturn::Conversation;
        self.state = AppState::ConversationPanel(self.core.conversation_rail()[0]);
        true
    }

    /// Every two-tap arm drops (event-shown, interaction-cleared).
    fn disarm_conversation_panel(&mut self) {
        self.contact_boot_armed = false;
        self.contact_clear_armed = None;
        self.molecule_leave_armed = false;
    }

    /// Show one page of the panel, fresh from its top (the settings rule).
    pub(super) fn goto_conversation_page(&mut self, page: ConversationPage) {
        // A group member's page reached from Bonds returns to Bonds only while it is open; any other page of a group's panel returns to the conversation. A two-person conversation's panel keeps where it was opened from across its pages (About and In numbers are both the person's).
        if self.person_return == PersonReturn::Bonds {
            self.person_return = PersonReturn::Conversation;
        }
        self.settings_picker = false;
        self.change_focus(None);
        self.disarm_conversation_panel();
        self.settings_content_scroll = 0.0;
        self.state = AppState::ConversationPanel(page);
    }

    /// THE PERSON, from the People list (docs/conversations.md D8, revised 2026-10-29: "people shows atoms and molecules"): their page — who they are, what they share, Message, Boot — instead of the conversation itself.
    /// The page draws inside the panel, which reads the active conversation, so the pair conversation is held active WITHOUT the open's side effects: no clearer claim, no unread cleared — looking at a person is not reading your conversation with them.
    pub(super) fn open_person_page(&mut self, ci: usize) {
        let Some(id) = self.core.contacts.get(ci).and_then(|c| self.core.our_party_id(c).map(|us| c.conversation(&us).id())) else {
            return;
        };
        if !self.core.ensure_conversation(id) {
            return;
        }
        self.set_active_conversation(Some(id));
        // Looking at someone makes their presence matter now, as entering a conversation does.
        self.core.contacts[ci].ping_backoff = 0;
        self.core.contacts[ci].last_pinged = None;
        self.core.ping_contact(ci);
        self.core.want_avatar_peers_first(ci);
        let party = self.core.contacts[ci].handle_hash;
        self.goto_conversation_page(ConversationPage::Person(party));
        self.person_return = PersonReturn::Ready;
    }

    /// Back / Escape returns to where the page was opened from: the People list (nothing read), a group's Bonds, or the conversation, which is front-of-eyes again (clear any unread that slipped in).
    pub(super) fn leave_conversation_panel(&mut self) {
        match self.person_return {
            PersonReturn::Ready => {
                self.person_return = PersonReturn::Conversation;
                self.change_focus(None);
                self.disarm_conversation_panel();
                self.state = AppState::Ready;
                self.set_active_conversation(None);
                return;
            }
            PersonReturn::Bonds if matches!(self.state, AppState::ConversationPanel(ConversationPage::Person(_))) => {
                self.goto_conversation_page(ConversationPage::Bonds);
                return;
            }
            _ => {}
        }
        self.change_focus(None);
        self.disarm_conversation_panel();
        self.state = AppState::Conversation;
        if let Some(id) = self.core.active_conversation {
            self.core.clear_unread_of(id);
        }
        self.core.reset_contact_ping_backoff();
    }

    /// A press inside the panel: the rail switches page, the pills act, a Bonds row opens a person or toggles a staged invite. Returns whether the press was the panel's.
    pub(super) fn on_conversation_panel_hit(&mut self, hit_id: HitId) -> bool {
        let AppState::ConversationPanel(page) = self.state else {
            return false;
        };
        let base = self.conv_panel_btn_base;
        // Any press other than the armed pill disarms it.
        if self.contact_boot_armed && hit_id != base + SLOT_BOOT {
            self.contact_boot_armed = false;
            self.core.mark_dirty();
        }
        if let Some(all) = self.contact_clear_armed {
            if hit_id != base + if all { SLOT_CLEAR_ALL } else { SLOT_CLEAR_WAVES } {
                self.contact_clear_armed = None;
                self.core.mark_dirty();
            }
        }
        if self.molecule_leave_armed && hit_id != base + SLOT_LEAVE {
            self.molecule_leave_armed = false;
            self.core.mark_dirty();
        }
        let rail = self.core.conversation_rail();
        if self.conv_nav_base != HIT_NONE && hit_id >= self.conv_nav_base && hit_id < self.conv_nav_base + rail.len() as HitId {
            let p = rail[(hit_id - self.conv_nav_base) as usize];
            self.goto_conversation_page(p);
            return true;
        }
        if base == HIT_NONE || hit_id < base || hit_id >= base + CONV_PANEL_SLOTS {
            return false;
        }
        let gid = self.core.active_molecule().map(|gi| self.core.molecule_rosters[gi].0);
        match hit_id - base {
            SLOT_LEAVE => {
                if !self.molecule_leave_armed {
                    self.molecule_leave_armed = true;
                } else {
                    self.molecule_leave_armed = false;
                    // Leaving means gone from the list: back to the contacts, nothing to look at here any more. A conversation with only us in it that is still a contact row leaves by removing that row.
                    let left = match gid {
                        Some(gid) => self.core.leave_molecule(gid),
                        None => {
                            self.boot_active_contact();
                            true
                        }
                    };
                    if left {
                        self.change_focus(None);
                        self.set_active_conversation(None);
                        self.state = AppState::Ready;
                    }
                }
            }
            SLOT_MUTE => {
                if let Some(gid) = gid {
                    self.core.toggle_molecule_mute(gid);
                }
            }
            SLOT_RENAME => {
                if let Some(gid) = gid {
                    let title: String = self.molecule_title_textbox.as_ref().map(|t| t.chars.iter().collect()).unwrap_or_default();
                    self.core.rename_molecule(gid, &title);
                    self.change_focus(None);
                }
            }
            SLOT_AVATAR => {
                // Android: the system picker, its pick routed to this group (set_avatar_from_file). Desktop: a picture is dropped, never picked — say so.
                if let Some(gid) = gid.filter(|g| !self.core.molecule_is_left(g)) {
                    #[cfg(target_os = "android")]
                    {
                        self.change_focus(None);
                        self.avatar_pick_for = Some(gid);
                        self.pending_picker_request = true;
                    }
                    #[cfg(not(target_os = "android"))]
                    {
                        let _ = gid;
                        self.core.say(tr(Msg::DragDropAvatar).into_owned());
                    }
                }
            }
            SLOT_AVATAR_REMOVE => {
                if let Some(gid) = gid {
                    self.core.remove_molecule_avatar(gid);
                }
            }
            SLOT_MESSAGE => {
                // Message: the conversation of exactly the two of you, founded over the bond when there is none yet (the tap a person row used to make).
                let ConversationPage::Person(party) = page else {
                    return true;
                };
                // Already the conversation of the two of you, opened from it: Message goes back to it.
                if self.person_return == PersonReturn::Conversation && self.core.pair_person() == Some(party) {
                    self.leave_conversation_panel();
                    return true;
                }
                if let Some(ci) = self.core.contacts.iter().position(|c| c.handle_hash == party && !c.is_sibling) {
                    self.person_return = PersonReturn::Conversation;
                    self.disarm_conversation_panel();
                    if self.core.contacts[ci].friendship_id.is_none() {
                        self.core.found_pair_conversation(ci);
                    }
                    self.enter_pair_conversation(ci);
                }
            }
            SLOT_BOOT => {
                // Boot (two-tap) the person this page shows: first press arms, second fires. Removal is unilateral and local-plus-fleet only — ostracism, not erasure.
                let ConversationPage::Person(party) = page else {
                    return true;
                };
                if !self.contact_boot_armed {
                    self.contact_boot_armed = true;
                } else {
                    self.contact_boot_armed = false;
                    if let Some(ci) = self.core.contacts.iter().position(|c| c.handle_hash == party && !c.is_sibling) {
                        let was_open = self.core.active_contact() == Some(ci) && gid.is_none();
                        if self.core.boot_contact(ci) {
                            if was_open {
                                // The conversation was the friendship (until pair conversations outlive their bonds, docs/conversations.md Phase 3): it went with them.
                                self.set_active_conversation(None);
                                self.state = AppState::Ready;
                            } else {
                                self.goto_conversation_page(ConversationPage::Bonds);
                            }
                        }
                    }
                }
            }
            slot @ (SLOT_CLEAR_WAVES | SLOT_CLEAR_ALL) => {
                // Clear waves or all history, two-tap like Boot: across our fleet, recordings discarded, the other members' copies untouched (manage.rs).
                let all = slot == SLOT_CLEAR_ALL;
                if self.contact_clear_armed == Some(all) {
                    self.contact_clear_armed = None;
                    self.clear_active_history(!all);
                } else {
                    self.contact_clear_armed = Some(all);
                }
            }
            // A BONDS row (Nick 2026-10-24): a member opens their Person page; a friend toggles a STAGED invite, and nothing is sent until the page is left (commit_bonds_if_left), so selecting and unselecting is free. A sent invite is settled — it cannot be undone (Nick 2026-11-02), so its row has no checkbox and takes no tap.
            // A field of our card on this person's page: the tap hands it to them or takes it back (card.rs; taking it back gives the field a new key).
            k if k >= SLOT_SHARE => {
                if let Some((contact, label, on)) = self.share_rows.get((k - SLOT_SHARE) as usize).cloned() {
                    self.core.set_card(vec![crate::network::fgtw::card::Change::Share { contact, label, on: !on }]);
                }
            }
            k if k >= SLOT_BONDS => {
                let Some(row) = self.bond_rows.get((k - SLOT_BONDS) as usize).cloned() else {
                    return true;
                };
                match row.kind {
                    super::BondKind::You | super::BondKind::Member => {
                        self.goto_conversation_page(ConversationPage::Person(row.party));
                        self.person_return = PersonReturn::Bonds;
                    }
                    // A sent invite cannot be undone (Nick 2026-11-02) — its row takes no tap.
                    super::BondKind::Invited => {}
                    super::BondKind::Friend => {
                        if let Some(gid) = gid {
                            let key = (gid, row.party);
                            if let Some(i) = self.bonds_staged.iter().position(|s| *s == key) {
                                self.bonds_staged.remove(i);
                            } else {
                                self.bonds_staged.push(key);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        self.core.mark_dirty();
        true
    }
}

/// The rows the person page's picture takes at its top (render: the avatar block spans the first five).
pub(super) const PERSON_FACE_ROWS: usize = 5;

/// The rows a panel page leaves out ahead of its own on a safe circle (ferros), where the orb and the title arc above already say what they said: the person page of a two-person conversation draws no big picture (the orb is that person's face), so its five face rows go, and Bonds, In numbers and Manage draw no title of their own (the arc names the page), so their title row goes. `own_pair`: the page is the person of the open two-person conversation. 0 everywhere off a safe circle.
/// The render shifts the page's rows by these, standing empty rows ahead so every row keeps its number, and the scroll extent counts without them.
pub(super) fn page_skip(page: crate::ui::state::ConversationPage, own_pair: bool) -> usize {
    use crate::ui::state::ConversationPage;
    if crate::ui::safe_circle().is_none() {
        return 0;
    }
    match page {
        ConversationPage::Person(_) if own_pair => PERSON_FACE_ROWS,
        ConversationPage::Person(_) => 0,
        ConversationPage::Bonds | ConversationPage::Stats | ConversationPage::Manage => 1,
    }
}
