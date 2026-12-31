//! The command surface of a running Photon (docs/headless-cli.md): every Photon, with a window or without, serves command documents on its control socket and `photon-cli` is their client.
//! Both directions are COMPLETE VSF files (AGENT.md transport rule): a request is one `cmd` section whose KIND is the typed `verb` field, never a word to parse; a reply is one `reply` section (`ok`, optional `msg`) followed by one section per listed item.
//! A conversation is named by what it publishes (a contact's name, else the voca pseudonym; a group's title) or by its list index — the handle string exists at rest nowhere (docs/identity-profile.md), so it can never be a way to address anyone.

use super::*;
use crate::storage::record::Rec;
use vsf::VsfType;

/// Request verbs. A typed field, so a rename can never turn into a different command.
pub mod verb {
    pub const STATUS: u64 = 1;
    pub const CONTACTS: u64 = 2;
    pub const MESSAGES: u64 = 3;
    pub const SEND: u64 = 4;
    /// Every conversation, any size: the pairs in contact order, then the groups.
    pub const CONVERSATIONS: u64 = 8;
    /// Save one file row to Downloads as the window's Save does, or export a kept wave recording as the window's Export does.
    pub const SAVE: u64 = 9;
    /// Mark a conversation read.
    pub const READ: u64 = 10;
    /// The view's verbs (view_api.rs), answered only by a Photon with a window: what is on the glass, open a screen, set the scale, size and place the window, scroll the open pane, and the frame as drawn.
    pub const VIEW: u64 = 11;
    pub const SHOW: u64 = 12;
    pub const SCALE: u64 = 13;
    pub const WINDOW: u64 = 14;
    pub const SCROLL: u64 = 15;
    pub const FRAME: u64 = 16;
    // 5, 6 and 7 were `login`, `confirm` and `contact-add`: each took a handle typed at a shell, which leaves it in the shell's history and in the process list (owner, 2026-12-08: "typing the handle in at the shell is super not a good idea"; "I don't see any reason to automate adding handles in any way").
    // The numbers are retired and never reused; a handle is typed only in Photon's window.
}

const CMD_SECTION: &str = "cmd";
const REPLY_SECTION: &str = "reply";
pub const CONTACT_SECTION: &str = "contact";
pub const ROW_SECTION: &str = "row";
pub const PLACE_SECTION: &str = "conversation";

pub(super) fn uint(v: u64) -> VsfType {
    VsfType::u(v as usize, false) // WHY/PROOF: every photon target is 64-bit, so usize holds a u64 whole
}

pub(super) fn f(name: &str, v: VsfType) -> (String, VsfType) {
    (name.to_string(), v)
}

fn stamp(osc: i64) -> VsfType {
    VsfType::e(vsf::types::EtType::e6(osc))
}

/// What a request may carry beside its verb. `to` names a conversation by its name and `index` by its place in the list (a number is a typed field, never digits in the name), `text` is the words of a message, `file` is the path of a file on this computer to send as it is, `count` bounds a listing, `since` and `until` bound it in Eagle time (oscillations), `files` keeps only the rows that are files, `row` and `out` name one row by its stamp and its direction (a row's identity), `format` is the export flavour by its place in `ExportFormat::ALL`.
/// No field ever carries a handle.
#[derive(Default, Clone, Copy)]
pub struct Ask<'a> {
    pub to: Option<&'a str>,
    pub index: Option<u64>,
    pub text: Option<&'a str>,
    pub file: Option<&'a str>,
    pub count: Option<u64>,
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub files: bool,
    pub row: Option<i64>,
    pub out: Option<bool>,
    pub format: Option<u64>,
    /// The view's fields (view_api.rs): the screen to show and a settings page's number, a scale in 1024ths, a window's sides and corner in pixels, a pane's offset in pixels or its far end, and the layer a frame is asked for.
    pub screen: Option<u64>,
    pub page: Option<u64>,
    pub scale: Option<u64>,
    pub width: Option<u64>,
    pub height: Option<u64>,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub offset: Option<u64>,
    pub edge: bool,
    pub layer: Option<u64>,
}

/// Build a request document from a verb and what it carries.
pub fn build_ask(verb: u64, ask: Ask) -> Result<Vec<u8>, String> {
    let Ask { to, index, text, file, count, since, until, files, row, out, format, screen, page, scale, width, height, x, y, offset, edge, layer } = ask;
    let mut fields = vec![f("verb", uint(verb))];
    if let Some(t) = to {
        fields.push(f("to", VsfType::x(t.to_string())));
    }
    if let Some(i) = index {
        fields.push(f("index", uint(i)));
    }
    if let Some(t) = text {
        fields.push(f("text", VsfType::x(t.to_string())));
    }
    if let Some(p) = file {
        fields.push(f("file", VsfType::x(p.to_string())));
    }
    if let Some(c) = count {
        fields.push(f("count", uint(c)));
    }
    if let Some(t) = since {
        fields.push(f("since", stamp(t)));
    }
    if let Some(t) = until {
        fields.push(f("until", stamp(t)));
    }
    if files {
        fields.push(f("files", uint(1)));
    }
    if let Some(t) = row {
        fields.push(f("row", stamp(t)));
    }
    if let Some(o) = out {
        fields.push(f("out", uint(o as u64)));
    }
    if let Some(n) = format {
        fields.push(f("format", uint(n)));
    }
    for (name, v) in [("screen", screen), ("page", page), ("scale", scale), ("width", width), ("height", height), ("offset", offset), ("layer", layer)] {
        if let Some(n) = v {
            fields.push(f(name, uint(n)));
        }
    }
    for (name, v) in [("x", x), ("y", y)] {
        if let Some(n) = v {
            fields.push(f(name, VsfType::i5(n)));
        }
    }
    if edge {
        fields.push(f("edge", uint(1)));
    }
    vsf::VsfBuilder::new().creation_time_oscillations(vsf::eagle_time_oscillations()).provenance_only().add_section(CMD_SECTION, fields).build()
}

/// Build a request document with no time bounds.
pub fn build_request(verb: u64, to: Option<&str>, text: Option<&str>, count: Option<u64>) -> Result<Vec<u8>, String> {
    build_ask(verb, Ask { to, text, count, ..Ask::default() })
}

/// A reply document, read: whether Photon did it, what it said, whether the Photon that answered has no window, and the item sections after.
pub struct Reply {
    pub ok: bool,
    pub msg: String,
    pub headless: bool,
    pub items: Vec<vsf::VsfSection>,
}

pub fn parse_reply(bytes: &[u8]) -> Result<Reply, String> {
    let sections = crate::storage::record::verified_sections(bytes, None).map_err(|e| format!("reply failed verified read: {e}"))?;
    let head = sections.iter().find(|s| s.name == REPLY_SECTION).map(Rec).ok_or("reply has no reply section")?;
    let ok = head.uint("ok").is_some_and(|v| v != 0);
    let msg = head.text("msg").unwrap_or_default();
    let headless = head.uint("headless").is_some_and(|v| v != 0);
    Ok(Reply { ok, msg, headless, items: sections.into_iter().filter(|s| s.name != REPLY_SECTION).collect() })
}

#[cfg(any(test, all(unix, not(any(target_os = "android", target_os = "ferros")))))]
pub(super) fn reply_doc(ok: bool, msg: &str, items: Vec<(&str, Vec<(String, VsfType)>)>) -> Vec<u8> {
    reply_head(ok, msg, Vec::new(), items)
}

/// A reply whose head carries typed fields beside `ok` and `msg`.
#[cfg(any(test, all(unix, not(any(target_os = "android", target_os = "ferros")))))]
pub(super) fn reply_head(ok: bool, msg: &str, more: Vec<(String, VsfType)>, items: Vec<(&str, Vec<(String, VsfType)>)>) -> Vec<u8> {
    let mut head = vec![f("ok", uint(ok as u64))];
    if !msg.is_empty() {
        head.push(f("msg", VsfType::x(msg.to_string())));
    }
    head.extend(more);
    let mut doc = vsf::VsfBuilder::new().creation_time_oscillations(vsf::eagle_time_oscillations()).provenance_only().add_section(REPLY_SECTION, head);
    for (name, fields) in items {
        doc = doc.add_section(name, fields);
    }
    // A reply that cannot be built is a bug in this file, not a runtime condition: the client sees the closed connection.
    doc.build().expect("reply document builds")
}

#[cfg(any(test, all(unix, not(any(target_os = "android", target_os = "ferros")))))]
pub(super) fn refuse(msg: &str) -> Vec<u8> {
    reply_doc(false, msg, Vec::new())
}

/// The answer to a `save` that was an export, once its thread has reported where the file went.
#[cfg(all(unix, not(any(target_os = "android", target_os = "ferros"))))]
pub(super) fn export_reply(landed: &Option<String>) -> Vec<u8> {
    match landed {
        Some(dest) => reply_doc(true, &format!("exported to {dest}"), Vec::new()),
        None => refuse("the export failed (Photon's log says why)"),
    }
}

/// The device remote control switch (Security page, handle-gated, off on a new device) covers the command socket: with it off only `status` answers, so a process running as this user reads no contact and no message and sends nothing.
/// `status` stays open because it is how a person at the terminal learns why the rest is refused.
#[cfg(any(test, all(unix, not(any(target_os = "android", target_os = "ferros")))))]
fn switch_allows(verb: Option<u64>, remote_control_on: bool) -> Result<(), &'static str> {
    if remote_control_on || verb == Some(verb::STATUS) {
        Ok(())
    } else {
        Err("remote control is off on this device: turn it on in Photon, on the Security page")
    }
}

/// A request document, read: the typed fields of its `cmd` section.
#[cfg(any(test, all(unix, not(any(target_os = "android", target_os = "ferros")))))]
pub(super) struct Request {
    pub(super) verb: Option<u64>,
    pub(super) to: Option<String>,
    pub(super) index: Option<u64>,
    text: Option<String>,
    file: Option<String>,
    count: Option<u64>,
    since: Option<i64>,
    until: Option<i64>,
    files: bool,
    row: Option<i64>,
    out: Option<u64>,
    format: Option<u64>,
    // The view's fields (view_api.rs).
    pub(super) screen: Option<u64>,
    pub(super) page: Option<u64>,
    pub(super) scale: Option<u64>,
    pub(super) width: Option<u64>,
    pub(super) height: Option<u64>,
    pub(super) x: Option<i64>,
    pub(super) y: Option<i64>,
    pub(super) offset: Option<u64>,
    pub(super) edge: Option<u64>,
    pub(super) layer: Option<u64>,
}

/// One conversation as the command line lists it: a pair by its contact, a group by its roster.
/// `id` is absent for a contact whose conversation cannot be derived yet (nobody attested).
#[cfg(any(test, all(unix, not(any(target_os = "android", target_os = "ferros")))))]
pub(super) struct Place {
    pub(super) id: Option<crate::types::ConversationId>,
    pub(super) name: String,
    /// The contact a pair rides; `None` for a group.
    ci: Option<usize>,
    sibling: bool,
    people: usize,
    /// The device a sibling's conversation is with: what tells two machines of one name apart.
    device: Option<[u8; 32]>,
}

/// Verify and read a request. The refusal is the words the client is shown.
#[cfg(any(test, all(unix, not(any(target_os = "android", target_os = "ferros")))))]
fn decode_request(request: &[u8]) -> Result<Request, &'static str> {
    let sections = crate::storage::record::verified_sections(request, None).map_err(|_| "request is not a verified VSF document")?;
    let cmd = sections.iter().find(|s| s.name == CMD_SECTION).map(Rec).ok_or("request has no cmd section")?;
    Ok(Request { verb: cmd.uint("verb"), to: cmd.text("to"), index: cmd.uint("index"), text: cmd.text("text"), file: cmd.text("file"), count: cmd.uint("count"), since: cmd.osc("since"), until: cmd.osc("until"), files: cmd.uint("files").is_some_and(|v| v != 0), row: cmd.osc("row"), out: cmd.uint("out"), format: cmd.uint("format"), screen: cmd.uint("screen"), page: cmd.uint("page"), scale: cmd.uint("scale"), width: cmd.uint("width"), height: cmd.uint("height"), x: cmd.osc("x"), y: cmd.osc("y"), offset: cmd.uint("offset"), edge: cmd.uint("edge"), layer: cmd.uint("layer") })
}

impl PhotonApp {
    /// Drain and answer every queued command, on the thread that owns the app.
    /// Called from `drain_core_channels`, which the draw tick and the headless pump both run: a Photon with a window answers exactly as one without (owner, 2026-12-30: "go for stage 0").
    pub fn serve_headless_commands(&mut self) {
        // The command socket is the desktop control socket's (platform::control): unix, and neither Android nor ferros has one.
        #[cfg(all(unix, not(any(target_os = "android", target_os = "ferros"))))]
        {
            for mut cmd in crate::platform::control::take_commands() {
                match self.run_headless_command(&cmd.request) {
                    Some(answer) => {
                        crate::log_err!(std::io::Write::write_all(&mut cmd.stream, &answer), "HEADLESS: command reply");
                    }
                    // The work runs on its own thread: the connection waits for it (`drain_wave_export` answers).
                    None => crate::platform::control::hold_reply(cmd.stream),
                }
            }
            // The draw tick drains a finished export itself; a Photon with no window has only this call to do it.
            if crate::platform::control::reply_held() {
                self.drain_wave_export();
            }
        }
    }

    #[cfg(any(test, all(unix, not(any(target_os = "android", target_os = "ferros")))))]
    /// `None` = the answer comes later, on the connection the caller then holds.
    fn run_headless_command(&mut self, request: &[u8]) -> Option<Vec<u8>> {
        let req = match decode_request(request) {
            Ok(r) => r,
            Err(why) => return Some(refuse(why)),
        };
        let to = req.to.clone();
        // ON THE RECORD (fgtw BRIDGE.md section 8, rule 9): the verb, and that a program on this computer asked (the socket takes this user's processes only).
        // `status` is left out: it is how a terminal polls, it changes nothing and it reads no contact.
        let name = match req.verb {
            Some(verb::STATUS) => None,
            Some(verb::CONTACTS) => Some("contacts"),
            Some(verb::MESSAGES) => Some("messages"),
            Some(verb::SEND) => Some("send"),
            Some(verb::CONVERSATIONS) => Some("conversations"),
            Some(verb::SAVE) => Some("save"),
            Some(verb::READ) => Some("read"),
            Some(verb::VIEW) => Some("view"),
            Some(verb::SHOW) => Some("show"),
            Some(verb::SCALE) => Some("scale"),
            Some(verb::WINDOW) => Some("window"),
            Some(verb::SCROLL) => Some("scroll"),
            Some(verb::FRAME) => Some("frame"),
            _ => Some("a verb this Photon does not have"),
        };
        if let Err(why) = switch_allows(req.verb, self.core.bridge_shell) {
            if let Some(name) = name {
                crate::logf!("HEADLESS: a program on this computer asked for {}: refused, {}", name, why);
            }
            return Some(refuse(why));
        }
        if let Some(name) = name {
            crate::logf!("HEADLESS: a program on this computer asks for {}", name);
        }
        #[cfg(all(unix, not(any(target_os = "android", target_os = "ferros"))))]
        if req.verb.is_some_and(|v| (verb::VIEW..=verb::FRAME).contains(&v)) {
            return self.view_command(&req);
        }
        if req.verb == Some(verb::SAVE) {
            return self.cmd_save(to.as_deref(), req.index, req.row, req.out, req.format);
        }
        Some(match req.verb {
            Some(verb::STATUS) => self.cmd_status(),
            Some(verb::CONTACTS) => self.core.cmd_contacts(),
            Some(verb::MESSAGES) => {
                let (answer, heads) = self.core.cmd_messages(to.as_deref(), req.index, req.count, req.since, req.until, req.files);
                // A file's name, kind and pixels live in its head, read when its row is first shown; a row the window never showed is asked for here, exactly as the render asks (`drain_head_wants` dedupes and reads off-thread), so the next answer carries them.
                for (peer, head) in heads {
                    if !self.head_pending.contains(&head) && !self.head_failed.contains(&head) && !self.head_wants.iter().any(|(_, h)| *h == head) {
                        self.head_wants.push((peer, head));
                    }
                }
                answer
            }
            Some(verb::SEND) => self.cmd_send(to.as_deref(), req.index, req.text.as_deref(), req.file.as_deref()),
            Some(verb::CONVERSATIONS) => self.core.cmd_conversations(),
            Some(verb::READ) => self.core.cmd_read(to.as_deref(), req.index),
            _ => refuse("unknown verb"),
        })
    }

    /// Save one file row as the window does: a file to Downloads under its own name (`attach_save`, the Save pill), a kept wave recording decoded to the chosen flavour (`wave_export_start`, the Export pills). Both writers are the window's own; this adds none.
    /// A file not on this device is asked for from the devices that hold it, and the answer says to try again. An export answers when its thread reports.
    #[cfg(any(test, all(unix, not(any(target_os = "android", target_os = "ferros")))))]
    fn cmd_save(&mut self, to: Option<&str>, index: Option<u64>, row: Option<i64>, out: Option<u64>, format: Option<u64>) -> Option<Vec<u8>> {
        let places = self.core.places();
        let pi = match super::app_core::Core::place_at(&places, index, to) {
            Ok(pi) => pi,
            Err(e) => return Some(refuse(&e)),
        };
        let (Some(id), Some(row)) = (places[pi].id, row) else {
            return Some(refuse("no row named"));
        };
        let out = out.is_some_and(|o| o != 0);
        let found = self.core.conv_by_id(id).and_then(|v| v.messages.iter().find(|m| m.timestamp == row && m.is_outgoing == out && !m.deleted && m.file.is_some())).map(|m| (m.file_parts(), m.is_wave_recording(), m.reference));
        let Some((Some((hash, name, _)), recording, reference)) = found else {
            return Some(refuse("no file row with that stamp in that conversation"));
        };
        if recording {
            // WHY `.get`: the flavour is a number a program sent; one past the list is refused in words.
            let Some(fmt) = crate::wave::export::ExportFormat::ALL.get(format.unwrap_or(0) as usize).copied() else {
                return Some(refuse("no such export format"));
            };
            let Some((crate::types::RefKind::Wave, wave)) = reference else {
                return Some(refuse("that recording row does not name its wave"));
            };
            if self.wave_export_rx.is_some() || crate::platform::control::reply_held() {
                return Some(refuse("an export is already running — try again when it has finished"));
            }
            self.wave_export_start(id, wave, fmt);
            // No receiver means the export stopped before its thread started; its own log line says why.
            if self.wave_export_rx.is_none() {
                return Some(refuse("the export did not start (Photon's log says why)"));
            }
            return None;
        }
        Some(match self.core.attach_save(&name, &hash) {
            Ok(dest) => reply_doc(true, &format!("saved to {dest}"), Vec::new()),
            Err(super::attachments::SaveMiss::Cancelled) => refuse("the save was cancelled in Photon's window"),
            Err(super::attachments::SaveMiss::Failed) => {
                if crate::storage::blob_present_known(&hash) == Some(true) {
                    refuse("the save failed (Photon's log says why)")
                } else {
                    self.core.attach_fetch_conversation(id, &hash);
                    refuse("that file is not on this device yet: it has been asked for from the devices that hold it — try again shortly")
                }
            }
        })
    }

    /// Where the launch flow stands, in words for a person at a terminal.
    #[cfg(any(test, all(unix, not(any(target_os = "android", target_os = "ferros")))))]
    fn launch_words(&self) -> String {
        match &self.state {
            AppState::Launch(LaunchState::Fresh) => "nobody is attested on this device: attest in Photon's window, where auto-attest on reboot can also be turned on".into(),
            AppState::Launch(LaunchState::Confirm) => "a new handle waits for its second entry in Photon's window".into(),
            AppState::Launch(LaunchState::KnownHandle) => "this handle has a fleet and this device is not in it — joining a device is not available from the CLI yet".into(),
            AppState::Launch(LaunchState::Attesting) => "attesting…".into(),
            AppState::Launch(LaunchState::Error(e)) => format!("refused: {e}"),
            AppState::Launch(LaunchState::Locked) => "this device is fleet-locked".into(),
            AppState::Launch(LaunchState::Opening) => "opening the vault…".into(),
            AppState::Launch(LaunchState::WaitingForIdentity) => "waiting for an identity service".into(),
            _ => "ready".into(),
        }
    }

    #[cfg(any(test, all(unix, not(any(target_os = "android", target_os = "ferros")))))]
    fn cmd_status(&self) -> Vec<u8> {
        let mut msg = format!("{}; attested: {}, remote control: {}, contacts: {}", self.launch_words(), if tohu::session().is_some() { "yes" } else { "no" }, if self.core.bridge_shell { "on" } else { "off" }, self.core.contacts.len());
        msg.push_str(&format!("; unsent: {}", self.core.pending_sends.len()));
        // `headless` is how `photon-cli stop` tells a lifeline, which it may stop, from a Photon with a window, which it must not.
        reply_head(true, &msg, vec![f("headless", uint(crate::platform::control::is_headless() as u64))], Vec::new())
    }

}

#[cfg(any(test, all(unix, not(any(target_os = "android", target_os = "ferros")))))]
impl super::app_core::Core {
    fn cmd_contacts(&self) -> Vec<u8> {
        let items = self
            .contacts
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let unread = self.our_party_id(c).and_then(|us| self.conv_by_id(c.conversation(&us).id())).map_or(0, |v| v.unread_count);
                let clutch = match c.clutch_state {
                    crate::types::ClutchState::Pending => 0,
                    crate::types::ClutchState::AwaitingProof => 1,
                    crate::types::ClutchState::Complete => 2,
                };
                (
                    CONTACT_SECTION,
                    vec![
                        f("index", uint(i as u64)),
                        f("name", VsfType::x(self.listed_name(c))),
                        f("clutch", uint(clutch)),
                        f("online", uint(c.is_online as u64)),
                        f("sibling", uint(c.is_sibling as u64)),
                        f("unread", uint(unread as u64)),
                    ],
                )
            })
            .collect();
        reply_doc(true, "", items)
    }

    /// The name the command line lists a contact by: one of your own devices by its machine name, as the window shows it; a person by the name they published, else their voca pseudonym (never the window's "Pending…", which names nobody).
    fn listed_name(&self, c: &crate::types::Contact) -> String {
        if c.is_sibling {
            super::contact_visible_name(c, self.session.as_ref().map(|se| &se.identity_seed), self.fleet_settings.as_ref())
        } else {
            c.display_name()
        }
    }

    /// Every conversation the list shows, in an order a command can count on: one per contact in contact order (so a pair's index is its contact's), then the groups we stand in, in roster order.
    pub(super) fn places(&self) -> Vec<Place> {
        let mut out: Vec<Place> = self
            .contacts
            .iter()
            .enumerate()
            .map(|(ci, c)| {
                let us = self.our_party_id(c);
                Place { id: us.map(|us| c.conversation(&us).id()), name: self.listed_name(c), ci: Some(ci), sibling: c.is_sibling, people: us.map_or(0, |us| c.remote_count(&us)), device: if c.is_sibling { c.device_key() } else { None } }
            })
            .collect();
        let us = self.own_party_id();
        for (gid, roster) in &self.molecule_rosters {
            let id = crate::types::friendship::FriendshipId(gid.0);
            // A roster that stands behind a conversation already listed by its contact is that conversation, not a second one.
            if self.molecule_is_left(gid) || out.iter().any(|p| p.id == Some(id)) {
                continue;
            }
            let title = roster.display_title();
            let people = roster.standing().into_iter().filter(|p| Some(*p) != us).count();
            out.push(Place { id: Some(id), name: if title.is_empty() { "unnamed group".to_string() } else { title }, ci: None, sibling: false, people, device: None });
        }
        out
    }

    /// The one conversation a request names: by its typed list index, else by exact name (case and the space around it ignored); a name two conversations share is refused rather than guessed.
    pub(super) fn place_at(places: &[Place], index: Option<u64>, to: Option<&str>) -> Result<usize, String> {
        if let Some(i) = index {
            // WHY the check: the index is a number a program typed, and the list it counts into is this device's own.
            return if (i as usize) < places.len() { Ok(i as usize) } else { Err(format!("no conversation at index {i}")) };
        }
        let to = to.ok_or("no conversation named")?;
        // The space around a name is not part of what a person types: a published name that ends in a line break is found by its words (field 2026-12-31).
        let want = to.trim().to_lowercase();
        let hits: Vec<usize> = (0..places.len()).filter(|&i| places[i].name.trim().to_lowercase() == want).collect();
        match hits.as_slice() {
            [one] => Ok(*one),
            [] => Err(format!("no conversation named '{to}'")),
            _ => Err(format!("more than one conversation is named '{to}' — use its index")),
        }
    }

    /// A row that is words, a file a person sent, a wave's card or a kept wave recording: never a deleted row, a control row, or the parts of a wave the window never shows as rows of their own (its envelope, its kept beam video).
    fn listed(m: &crate::types::ChatMessage) -> bool {
        use crate::types::AttachRole;
        !m.deleted && (m.wave.is_some() || (m.control.is_none() && (!m.content.is_empty() || m.file.as_ref().is_some_and(|f| matches!(f.role, AttachRole::File | AttachRole::WaveAudio)))))
    }

    /// Who wrote an incoming row, by the name this device shows for them: the contact in a pair; in a group the contact if they are one, else the name they granted the group, else the pseudonym of their key.
    fn author_name(&self, place: &Place, m: &crate::types::ChatMessage) -> String {
        if place.ci.is_some() {
            return place.name.clone();
        }
        let Some(party) = m.author else {
            return String::new();
        };
        if let Some(c) = self.contacts.iter().find(|c| !c.is_sibling && c.handle_hash == party) {
            return c.display_name();
        }
        let granted = self.molecule_rosters.iter().find(|(g, _)| place.id == Some(crate::types::friendship::FriendshipId(g.0))).and_then(|(_, r)| r.members.get(&party)).map(|m| m.name.clone()).unwrap_or_default();
        if granted.is_empty() {
            crate::network::fgtw::fleet::keyed_pseudonym(&party)
        } else {
            granted
        }
    }

    fn cmd_read(&mut self, to: Option<&str>, index: Option<u64>) -> Vec<u8> {
        let places = self.places();
        let pi = match Self::place_at(&places, index, to) {
            Ok(pi) => pi,
            Err(e) => return refuse(&e),
        };
        let Some(id) = places[pi].id else {
            return refuse("not attested yet");
        };
        // The window's own clear, persisted as it persists it: what opening the conversation does to its unread.
        self.clear_unread_of(id);
        reply_doc(true, &format!("{} is marked read", places[pi].name), Vec::new())
    }

    fn cmd_conversations(&self) -> Vec<u8> {
        let items = self
            .places()
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let conv = p.id.and_then(|id| self.conv_by_id(id));
                let mut fields = vec![
                    f("index", uint(i as u64)),
                    f("name", VsfType::x(p.name.clone())),
                    f("group", uint(p.ci.is_none() as u64)),
                    f("sibling", uint(p.sibling as u64)),
                    f("people", uint(p.people as u64)),
                    f("unread", uint(conv.map_or(0, |v| v.unread_count) as u64)),
                ];
                if let Some(device) = p.device {
                    fields.push(f("device", VsfType::ke(device.to_vec())));
                }
                // The newest row a person would read; absent for a conversation with none loaded.
                if let Some(m) = conv.and_then(|v| v.messages.iter().rev().find(|m| Self::listed(m))) {
                    fields.push(f("last", stamp(m.timestamp)));
                }
                (PLACE_SECTION, fields)
            })
            .collect();
        reply_doc(true, "", items)
    }

    /// The rows of one conversation, or of every conversation when none is named, oldest first.
    /// With no time bound the newest 16 answer unless `count` says otherwise; with a bound every row inside it answers unless `count` says otherwise.
    /// Beside the answer: the head of every answered file row whose head has not been read, with the contact to fetch it from where the conversation is a pair.
    fn cmd_messages(&self, to: Option<&str>, index: Option<u64>, count: Option<u64>, since: Option<i64>, until: Option<i64>, files: bool) -> (Vec<u8>, Vec<([u8; 32], [u8; 32])>) {
        let places = self.places();
        let one = if to.is_none() && index.is_none() {
            None
        } else {
            match Self::place_at(&places, index, to) {
                Ok(i) => Some(i),
                Err(e) => return (refuse(&e), Vec::new()),
            }
        };
        let mut loading = 0u64;
        let mut rows: Vec<(usize, &crate::types::ChatMessage)> = Vec::new();
        for (pi, place) in places.iter().enumerate() {
            if one.is_some_and(|o| o != pi) {
                continue;
            }
            let Some(id) = place.id else {
                if one.is_some() {
                    return (refuse("not attested yet"), Vec::new());
                }
                continue;
            };
            let Some(conv) = self.conv_by_id(id) else {
                continue;
            };
            if conv.rows_pending {
                if one.is_some() {
                    return (refuse("this conversation's stored rows are still loading — try again in a moment"), Vec::new());
                }
                loading += 1;
                continue;
            }
            rows.extend(conv.messages.iter().filter(|m| Self::listed(m) && (!files || m.file.is_some()) && since.map_or(true, |s| m.timestamp >= s) && until.map_or(true, |u| m.timestamp < u)).map(|m| (pi, m)));
        }
        // Each conversation is already oldest first; several together are put in one order by their stamps.
        if one.is_none() {
            rows.sort_by_key(|(_, m)| m.timestamp);
        }
        let most = count.or((since.is_none() && until.is_none()).then_some(1 << 4));
        if let Some(most) = most {
            // WHY the comparison: `count` is the asker's number and may be more than there are rows; the newest `most` are kept.
            if rows.len() as u64 > most {
                rows.drain(..rows.len() - most as usize);
            }
        }
        let heads: Vec<([u8; 32], [u8; 32])> = rows.iter().filter_map(|(pi, m)| m.head_pending().map(|head| (places[*pi].ci.map_or([0u8; 32], |ci| self.contacts[ci].handle_hash), head))).collect();
        let items = rows
            .into_iter()
            .map(|(pi, m)| {
                let mut fields = vec![f("time", stamp(m.timestamp)), f("out", uint(m.is_outgoing as u64)), f("delivered", uint(m.delivered as u64)), f("conv", VsfType::x(places[pi].name.clone())), f("text", VsfType::x(m.content.clone()))];
                if !m.is_outgoing {
                    fields.push(f("author", VsfType::x(self.author_name(&places[pi], m))));
                }
                // A wave's card: how it ended, how long it ran, and whether it was a beam.
                if let Some(wave) = &m.wave {
                    fields.push(f("wave", uint(wave.secs as u64)));
                    fields.push(f("outcome", uint(wave.outcome as u64)));
                    fields.push(f("beam", uint(wave.beam as u64)));
                }
                if let Some(file) = &m.file {
                    // The name the row carries, else the one its head carried once read.
                    fields.push(f("file", VsfType::x(if file.name.is_empty() { m.head_name.clone() } else { file.name.clone() })));
                    fields.push(f("size", uint(file.size)));
                    fields.push(f("role", uint(file.role.code() as u64)));
                    // What the bytes are, as sniffed when the row was made: a picture travels with no name, so its kind and size are all a reader has.
                    if let Some(meta) = &m.attach {
                        fields.push(f("kind", uint(meta.kind as u64)));
                        if let Some((w, h)) = meta.dims {
                            fields.push(f("width", uint(w as u64)));
                            fields.push(f("height", uint(h as u64)));
                        }
                    }
                }
                (ROW_SECTION, fields)
            })
            .collect();
        let mut msg = if loading > 0 { format!("{loading} conversation(s) are still loading their stored rows and are left out") } else { String::new() };
        if !heads.is_empty() {
            if !msg.is_empty() {
                msg.push_str("; ");
            }
            msg.push_str(&format!("{} file(s) are listed by size alone: their name and kind are being read now, ask again", heads.len()));
        }
        (reply_doc(true, &msg, items), heads)
    }
}

impl PhotonApp {

    #[cfg(any(test, all(unix, not(any(target_os = "android", target_os = "ferros")))))]
    fn cmd_send(&mut self, to: Option<&str>, index: Option<u64>, text: Option<&str>, file: Option<&str>) -> Vec<u8> {
        let places = self.core.places();
        let pi = match super::app_core::Core::place_at(&places, index, to) {
            Ok(pi) => pi,
            Err(e) => return refuse(&e),
        };
        let text = text.filter(|t| !t.is_empty());
        if text.is_none() && file.is_none() {
            return refuse("nothing to send");
        }
        if matches!(self.state, AppState::Launch(_)) {
            return refuse("not attested yet");
        }
        // The file is read before anything is sent, with the drop path's own reader and limit, so a refusal is said here in words and nothing goes half.
        let attach = match file {
            None => None,
            Some(path) => match super::attachments::read_for_send(std::path::Path::new(path), super::attachments::MAX_ATTACH) {
                Ok(bytes) if bytes.is_empty() => return refuse("that file is empty"),
                Ok(bytes) => Some((std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".to_string()), bytes)),
                Err(super::attachments::ReadRefused::Oversize(n)) => return refuse(&format!("that file is {n} bytes, past what one attachment carries")),
                Err(super::attachments::ReadRefused::Other(e)) => return refuse(&format!("that file could not be read ({e})")),
            },
        };
        let name = places[pi].name.clone();
        let mut key_ready = true;
        if let Some(ci) = places[pi].ci {
            // A new friend has only the bond (docs/conversations.md D8, "adding a friend creates the bond only"): the pair conversation is founded when someone taps Message. A send IS that tap — without it the row stays held forever for lack of a conversation chain. Founding waits for the bond itself if the key exchange is still running (found_when_bonded).
            if self.core.contacts[ci].friendship_id.is_none() && !self.core.contacts[ci].is_sibling {
                self.core.found_pair_conversation(ci);
            }
            key_ready = self.core.contacts[ci].clutch_state == crate::types::ClutchState::Complete && self.core.contacts[ci].friendship_id.is_some();
        }
        let Some(id) = places[pi].id else {
            return refuse("not attested yet");
        };
        // The file goes first and as it is (the question a Markdown file raises in the window has nobody to answer it here); its row is sent when its previews are made, on the worker the drop path uses.
        let filed = attach.is_some();
        if let Some((file_name, bytes)) = attach {
            crate::logf!("HEADLESS: a file of {} bytes is sent from the command line", bytes.len());
            self.core.send_attachment_exact(id, file_name, bytes);
        }
        if let Some(text) = text {
            if !self.core.send_row(id, text, None, None, Vec::new()) {
                return refuse("the send was refused");
            }
        }
        // The row is kept and goes out when the key exchange completes; say so rather than imply delivery.
        let what = if filed { "the file is on its way to" } else { "sent to" };
        reply_doc(true, &if key_ready { format!("{what} {name}") } else { format!("queued for {name} — the key exchange is not finished yet") }, Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_round_trips_every_field() {
        let doc = build_request(verb::SEND, Some("bob"), Some("hello there"), Some(7)).unwrap();
        let r = decode_request(&doc).unwrap();
        assert_eq!(r.verb, Some(verb::SEND));
        assert_eq!(r.to.as_deref(), Some("bob"));
        assert_eq!(r.text.as_deref(), Some("hello there"));
        assert_eq!(r.count, Some(7));
    }

    #[test]
    fn a_row_is_named_by_its_stamp_and_direction() {
        let doc = build_ask(verb::SAVE, Ask { index: Some(1), row: Some(77), out: Some(true), format: Some(1), files: true, ..Ask::default() }).unwrap();
        let r = decode_request(&doc).unwrap();
        assert_eq!((r.row, r.out, r.format, r.files), (Some(77), Some(1), Some(1), true));
        let bare = decode_request(&build_request(verb::SAVE, None, None, None).unwrap()).unwrap();
        assert!(bare.row.is_none() && bare.out.is_none() && bare.format.is_none() && !bare.files);
    }

    #[test]
    fn an_index_and_a_time_range_are_typed_fields() {
        let doc = build_ask(verb::MESSAGES, Ask { index: Some(3), since: Some(-5), until: Some(1 << 40), ..Ask::default() }).unwrap();
        let r = decode_request(&doc).unwrap();
        assert_eq!((r.index, r.since, r.until), (Some(3), Some(-5), Some(1 << 40)));
        assert!(r.to.is_none(), "a number never rides in the name");
    }

    #[test]
    fn a_conversation_is_found_by_index_or_by_one_exact_name() {
        use crate::ui::photon_app::app_core::Core;
        let place = |name: &str| Place { id: None, name: name.to_string(), ci: None, sibling: false, people: 0, device: None };
        let places = [place("Bob"), place("climbing"), place("bob"), place("alias\n")];
        assert_eq!(Core::place_at(&places, None, Some("alias")), Ok(3), "the space around a name is not typed");
        assert_eq!(Core::place_at(&places, Some(1), None), Ok(1));
        assert!(Core::place_at(&places, Some(4), None).is_err());
        assert_eq!(Core::place_at(&places, None, Some("Climbing")), Ok(1));
        assert!(Core::place_at(&places, None, Some("bob")).is_err(), "two share the name");
        assert!(Core::place_at(&places, None, Some("1")).is_err(), "digits in a name are a name");
        assert!(Core::place_at(&places, None, None).is_err());
    }

    #[test]
    fn status_says_whether_the_answerer_has_a_window() {
        let with = parse_reply(&reply_head(true, "ready", vec![f("headless", uint(1))], Vec::new())).unwrap();
        let without = parse_reply(&reply_doc(true, "ready", Vec::new())).unwrap();
        assert!(with.headless && !without.headless);
    }

    #[test]
    fn absent_fields_stay_absent() {
        let r = decode_request(&build_request(verb::STATUS, None, None, None).unwrap()).unwrap();
        assert_eq!(r.verb, Some(verb::STATUS));
        assert!(r.to.is_none() && r.index.is_none() && r.text.is_none() && r.file.is_none() && r.count.is_none() && r.since.is_none() && r.until.is_none());
    }

    #[test]
    fn a_request_is_a_complete_vsf_file() {
        // The control socket tells a command from the legacy `show`/`yield` words by this magic.
        let doc = build_request(verb::CONTACTS, None, None, None).unwrap();
        assert!(doc.starts_with("R\u{c5}<".as_bytes()));
    }

    #[test]
    fn text_survives_unicode_and_length() {
        let body = format!("naïve ✓ {}", "x".repeat(5000));
        let r = decode_request(&build_request(verb::SEND, Some("0"), Some(&body), None).unwrap()).unwrap();
        assert_eq!(r.text.as_deref(), Some(body.as_str()));
    }

    #[test]
    fn garbage_and_foreign_documents_are_refused_with_words() {
        assert_eq!(decode_request(b"yield").err(), Some("request is not a verified VSF document"));
        assert_eq!(decode_request(b"").err(), Some("request is not a verified VSF document"));
        let mut truncated = build_request(verb::STATUS, None, None, None).unwrap();
        truncated.truncate(truncated.len() / 2);
        assert!(decode_request(&truncated).is_err());
        // A reply handed in as a request has no cmd section.
        assert_eq!(decode_request(&reply_doc(true, "hi", Vec::new())).err(), Some("request has no cmd section"));
    }

    #[test]
    fn a_corrupted_request_never_panics_the_decoder() {
        let doc = build_request(verb::SEND, Some("bob"), Some("hello"), None).unwrap();
        // Flip each byte in turn: the verified read may refuse or the field may change, but it must never panic.
        for i in 0..doc.len() {
            let mut bad = doc.clone();
            bad[i] ^= 0xff;
            let _ = decode_request(&bad);
        }
    }

    #[test]
    fn an_unknown_verb_decodes_but_matches_no_command() {
        let r = decode_request(&build_request(999, None, None, None).unwrap()).unwrap();
        assert_eq!(r.verb, Some(999));
        let known = [verb::STATUS, verb::CONTACTS, verb::MESSAGES, verb::SEND, verb::CONVERSATIONS, verb::SAVE, verb::READ];
        assert!(!known.contains(&999));
    }

    #[test]
    fn verb_numbers_are_unique_and_stable() {
        // The numbers are the wire contract (docs/headless-cli.md): changing one changes what a command means.
        let v = [verb::STATUS, verb::CONTACTS, verb::MESSAGES, verb::SEND, verb::CONVERSATIONS, verb::SAVE, verb::READ, verb::VIEW, verb::SHOW, verb::SCALE, verb::WINDOW, verb::SCROLL, verb::FRAME];
        assert_eq!(v, [1, 2, 3, 4, 8, 9, 10, 11, 12, 13, 14, 15, 16]);
    }

    #[test]
    fn with_remote_control_off_only_status_answers() {
        assert!(switch_allows(Some(verb::STATUS), false).is_ok());
        for v in [verb::CONTACTS, verb::MESSAGES, verb::SEND, verb::CONVERSATIONS, verb::SAVE, verb::READ, 5, 6, 7, 999] {
            assert!(switch_allows(Some(v), false).is_err());
            assert!(switch_allows(Some(v), true).is_ok());
        }
        assert!(switch_allows(None, false).is_err());
    }

    #[test]
    fn a_reply_round_trips_ok_message_and_items() {
        let items = vec![
            (CONTACT_SECTION, vec![f("index", uint(0)), f("name", VsfType::x("bob".to_string())), f("clutch", uint(2)), f("online", uint(1)), f("sibling", uint(0)), f("unread", uint(3))]),
            (ROW_SECTION, vec![f("out", uint(1)), f("delivered", uint(0)), f("text", VsfType::x("hi".to_string()))]),
        ];
        let reply = parse_reply(&reply_doc(true, "done", items)).unwrap();
        assert!(reply.ok);
        assert_eq!(reply.msg, "done");
        assert_eq!(reply.items.len(), 2);
        let c = Rec(&reply.items[0]);
        assert_eq!(reply.items[0].name, CONTACT_SECTION);
        assert_eq!(c.text("name").as_deref(), Some("bob"));
        assert_eq!((c.uint("clutch"), c.uint("online"), c.uint("unread")), (Some(2), Some(1), Some(3)));
        let r = Rec(&reply.items[1]);
        assert_eq!((r.uint("out"), r.uint("delivered"), r.text("text").as_deref()), (Some(1), Some(0), Some("hi")));
    }

    #[test]
    fn a_refusal_is_not_ok_and_carries_its_reason() {
        let reply = parse_reply(&refuse("That's you")).unwrap();
        assert!(!reply.ok);
        assert_eq!(reply.msg, "That's you");
        assert!(reply.items.is_empty());
    }

    #[test]
    fn an_empty_message_is_omitted_not_sent_blank() {
        let reply = parse_reply(&reply_doc(true, "", Vec::new())).unwrap();
        assert!(reply.ok);
        assert_eq!(reply.msg, "");
    }

    #[test]
    fn parse_reply_rejects_what_is_not_a_reply() {
        assert!(parse_reply(b"nonsense").is_err());
        assert!(parse_reply(&build_request(verb::STATUS, None, None, None).unwrap()).is_err());
    }
}
