//! The command surface of the headless daemon (docs/headless-cli.md): `photon --lifeline` serves command documents on its control socket and `photon-cli` is their client.
//! Both directions are COMPLETE VSF files (AGENT.md transport rule): a request is one `cmd` section whose KIND is the typed `verb` field, never a word to parse; a reply is one `reply` section (`ok`, optional `msg`) followed by one section per listed item.
//! Contacts are named by what they publish (their name, else the voca pseudonym) or by their list index — the handle string exists at rest nowhere (docs/identity-profile.md), so it can never be a way to address a contact.

use super::*;
use crate::storage::record::Rec;
use vsf::VsfType;

/// Request verbs. A typed field, so a rename can never turn into a different command.
pub mod verb {
    pub const STATUS: u64 = 1;
    pub const CONTACTS: u64 = 2;
    pub const MESSAGES: u64 = 3;
    pub const SEND: u64 = 4;
    /// Attest this handle (`text`): the probe, then either a resume, the permanence interstitial, or a refusal. Never answers with the handle.
    pub const LOGIN: u64 = 5;
    /// Claim a brand-new handle: the SECOND entry of it (`text`), the deliberate act the permanence interstitial asks for.
    pub const CONFIRM: u64 = 6;
    /// Add a contact by handle (`text`). Consent is MUTUAL: a stranger's knock is kept only as an unresolvable token, so the key exchange starts once BOTH sides have added each other.
    pub const CONTACT_ADD: u64 = 7;
}

const CMD_SECTION: &str = "cmd";
const REPLY_SECTION: &str = "reply";
pub const CONTACT_SECTION: &str = "contact";
pub const ROW_SECTION: &str = "row";

fn uint(v: u64) -> VsfType {
    VsfType::u(v as usize, false) // WHY/PROOF: every photon target is 64-bit, so usize holds a u64 whole
}

fn f(name: &str, v: VsfType) -> (String, VsfType) {
    (name.to_string(), v)
}

/// Build a request document. `to` names a contact (name or list index), `text` is the words of a message, `count` bounds a listing.
pub fn build_request(verb: u64, to: Option<&str>, text: Option<&str>, count: Option<u64>) -> Result<Vec<u8>, String> {
    let mut fields = vec![f("verb", uint(verb))];
    if let Some(t) = to {
        fields.push(f("to", VsfType::x(t.to_string())));
    }
    if let Some(t) = text {
        fields.push(f("text", VsfType::x(t.to_string())));
    }
    if let Some(c) = count {
        fields.push(f("count", uint(c)));
    }
    vsf::VsfBuilder::new().creation_time_oscillations(vsf::eagle_time_oscillations()).provenance_only().add_section(CMD_SECTION, fields).build()
}

/// A reply document, read: whether the daemon did it, what it said, and the item sections after.
pub struct Reply {
    pub ok: bool,
    pub msg: String,
    pub items: Vec<vsf::VsfSection>,
}

pub fn parse_reply(bytes: &[u8]) -> Result<Reply, String> {
    let sections = crate::storage::record::verified_sections(bytes, None).map_err(|e| format!("reply failed verified read: {e}"))?;
    let head = sections.iter().find(|s| s.name == REPLY_SECTION).map(Rec).ok_or("reply has no reply section")?;
    let ok = head.uint("ok").is_some_and(|v| v != 0);
    let msg = head.text("msg").unwrap_or_default();
    Ok(Reply { ok, msg, items: sections.into_iter().filter(|s| s.name != REPLY_SECTION).collect() })
}

fn reply_doc(ok: bool, msg: &str, items: Vec<(&str, Vec<(String, VsfType)>)>) -> Vec<u8> {
    let mut head = vec![f("ok", uint(ok as u64))];
    if !msg.is_empty() {
        head.push(f("msg", VsfType::x(msg.to_string())));
    }
    let mut doc = vsf::VsfBuilder::new().creation_time_oscillations(vsf::eagle_time_oscillations()).provenance_only().add_section(REPLY_SECTION, head);
    for (name, fields) in items {
        doc = doc.add_section(name, fields);
    }
    // A reply that cannot be built is a bug in this file, not a runtime condition: the client sees the closed connection.
    doc.build().expect("reply document builds")
}

fn refuse(msg: &str) -> Vec<u8> {
    reply_doc(false, msg, Vec::new())
}

impl PhotonApp {
    /// Drain and answer every queued command. Called by the headless pump each beat, on the thread that owns the app.
    pub fn serve_headless_commands(&mut self) {
        #[cfg(unix)]
        for mut cmd in crate::platform::control::take_commands() {
            let answer = self.run_headless_command(&cmd.request);
            crate::log_err!(std::io::Write::write_all(&mut cmd.stream, &answer), "HEADLESS: command reply");
        }
    }

    fn run_headless_command(&mut self, request: &[u8]) -> Vec<u8> {
        let Ok(sections) = crate::storage::record::verified_sections(request, None) else {
            return refuse("request is not a verified VSF document");
        };
        let Some(cmd) = sections.iter().find(|s| s.name == CMD_SECTION).map(Rec) else {
            return refuse("request has no cmd section");
        };
        let to = cmd.text("to");
        match cmd.uint("verb") {
            Some(verb::STATUS) => self.cmd_status(),
            Some(verb::CONTACTS) => self.cmd_contacts(),
            Some(verb::MESSAGES) => self.cmd_messages(to.as_deref(), cmd.uint("count").unwrap_or(20)),
            Some(verb::SEND) => self.cmd_send(to.as_deref(), cmd.text("text").as_deref()),
            Some(verb::LOGIN) => self.cmd_login(cmd.text("text"), false),
            Some(verb::CONFIRM) => self.cmd_login(cmd.text("text"), true),
            Some(verb::CONTACT_ADD) => self.cmd_contact_add(cmd.text("text")),
            _ => refuse("unknown verb"),
        }
    }

    /// Where the launch flow stands, in words for a person at a terminal.
    fn launch_words(&self) -> String {
        match &self.state {
            AppState::Launch(LaunchState::Fresh) => "waiting for a handle (photon-cli login)".into(),
            AppState::Launch(LaunchState::Confirm) => "this handle is NEW and claiming it is permanent — repeat it with photon-cli confirm to claim it".into(),
            AppState::Launch(LaunchState::KnownHandle) => "this handle has a fleet and this device is not in it — joining a device is not available from the CLI yet".into(),
            AppState::Launch(LaunchState::Attesting) => "attesting…".into(),
            AppState::Launch(LaunchState::Error(e)) => format!("refused: {e}"),
            AppState::Launch(LaunchState::Locked) => "this device is fleet-locked".into(),
            AppState::Launch(LaunchState::Opening) => "opening the vault…".into(),
            AppState::Launch(LaunchState::WaitingForIdentity) => "waiting for an identity service".into(),
            _ => "ready".into(),
        }
    }

    fn cmd_status(&self) -> Vec<u8> {
        let mut msg = format!("{}; attested: {}, contacts: {}", self.launch_words(), if tohu::session().is_some() { "yes" } else { "no" }, self.contacts.len());
        msg.push_str(&format!("; unsent: {}", self.pending_sends.len()));
        // The last add's verdict (found / not found / error) is the search status line the GUI would draw.
        if let Some((words, _)) = self.search_status.as_ref() {
            msg.push_str(&format!("; last add: {words}"));
        }
        reply_doc(true, &msg, Vec::new())
    }

    fn cmd_contact_add(&mut self, handle: Option<String>) -> Vec<u8> {
        let Some(handle) = handle.filter(|h| !h.is_empty()) else {
            return refuse("no handle given");
        };
        if matches!(self.state, AppState::Launch(_)) {
            return refuse("not logged in yet");
        }
        self.ready_toast = None;
        self.search_status = None;
        self.submit_add_friend_text(handle);
        // A refusal (already a contact, your own handle) is a toast set at once; otherwise the search is in flight and its answer shows in `status`.
        match self.ready_toast.take() {
            Some(t) => refuse(&t),
            None => reply_doc(true, "searching — see photon-cli status for the answer, then photon-cli contacts", Vec::new()),
        }
    }

    /// LOGIN and CONFIRM share the launch flow's one submit path; they differ only in which state they are allowed from, so a claim of a new handle can never happen by a single login press.
    fn cmd_login(&mut self, handle: Option<String>, confirm: bool) -> Vec<u8> {
        let Some(handle) = handle.filter(|h| !h.is_empty()) else {
            return refuse("no handle given");
        };
        let confirming = matches!(self.state, AppState::Launch(LaunchState::Confirm));
        match (&self.state, confirm, confirming) {
            (AppState::Launch(_), true, false) => return refuse("nothing to confirm — log in first"),
            (AppState::Launch(_), false, true) => return refuse("a new handle is waiting for its confirmation — use photon-cli confirm, or restart the daemon to cancel"),
            (AppState::Launch(LaunchState::Attesting | LaunchState::Locked | LaunchState::Opening | LaunchState::WaitingForIdentity), ..) => return refuse(&self.launch_words()),
            (AppState::Launch(_), ..) => {}
            _ => return refuse("already logged in"),
        }
        self.submit_handle_text(handle);
        reply_doc(true, &self.launch_words(), Vec::new())
    }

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
                        f("name", VsfType::x(c.display_name())),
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

    /// A contact by list index or exact (case-blind) display name; a name two contacts share is refused rather than guessed.
    fn contact_named(&self, to: Option<&str>) -> Result<usize, String> {
        let to = to.ok_or("no contact named")?;
        if let Ok(i) = to.parse::<usize>() {
            return if i < self.contacts.len() { Ok(i) } else { Err(format!("no contact at index {i}")) };
        }
        let want = to.to_lowercase();
        let hits: Vec<usize> = (0..self.contacts.len()).filter(|&i| self.contacts[i].display_name().to_lowercase() == want).collect();
        match hits.as_slice() {
            [one] => Ok(*one),
            [] => Err(format!("no contact named '{to}'")),
            _ => Err(format!("more than one contact is named '{to}' — use its index")),
        }
    }

    fn cmd_messages(&mut self, to: Option<&str>, count: u64) -> Vec<u8> {
        let ci = match self.contact_named(to) {
            Ok(ci) => ci,
            Err(e) => return refuse(&e),
        };
        let Some(id) = self.our_party_id(&self.contacts[ci]).map(|us| self.contacts[ci].conversation(&us).id()) else {
            return refuse("not attested yet");
        };
        let Some(conv) = self.conv_by_id(id) else {
            return reply_doc(true, "", Vec::new());
        };
        if conv.rows_pending {
            return refuse("this conversation's stored rows are still loading — try again in a moment");
        }
        // The newest `count` rows that are words (a wave card or a deleted row has none), oldest first.
        let mut rows: Vec<&crate::types::ChatMessage> = conv.messages.iter().filter(|m| !m.deleted && !m.content.is_empty()).collect();
        let skip = rows.len().saturating_sub(count as usize);
        rows.drain(..skip);
        let items = rows
            .into_iter()
            .map(|m| (ROW_SECTION, vec![f("time", VsfType::e(vsf::types::EtType::e6(m.timestamp))), f("out", uint(m.is_outgoing as u64)), f("delivered", uint(m.delivered as u64)), f("text", VsfType::x(m.content.clone()))]))
            .collect();
        reply_doc(true, "", items)
    }

    fn cmd_send(&mut self, to: Option<&str>, text: Option<&str>) -> Vec<u8> {
        let ci = match self.contact_named(to) {
            Ok(ci) => ci,
            Err(e) => return refuse(&e),
        };
        let Some(text) = text.filter(|t| !t.is_empty()) else {
            return refuse("nothing to send");
        };
        if matches!(self.state, AppState::Launch(_)) {
            return refuse("not attested yet");
        }
        // A new friend has only the bond (docs/conversations.md D8, "adding a friend creates the bond only"): the pair conversation is founded when someone taps Message. A send IS that tap — without it the row stays held forever for lack of a conversation chain. Founding waits for the bond itself if the key exchange is still running (found_when_bonded).
        if self.contacts[ci].friendship_id.is_none() && !self.contacts[ci].is_sibling {
            self.found_pair_conversation(ci);
        }
        let Some(id) = self.our_party_id(&self.contacts[ci]).map(|us| self.contacts[ci].conversation(&us).id()) else {
            return refuse("not attested yet");
        };
        let name = self.contacts[ci].display_name();
        let key_ready = self.contacts[ci].clutch_state == crate::types::ClutchState::Complete && self.contacts[ci].friendship_id.is_some();
        if !self.send_row(id, text, None, None) {
            return refuse("the send was refused");
        }
        // The row is kept and goes out when the key exchange completes; say so rather than imply delivery.
        reply_doc(true, &if key_ready { format!("sent to {name}") } else { format!("queued for {name} — the key exchange is not finished yet") }, Vec::new())
    }
}
