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

/// A request document, read: the typed fields of its `cmd` section.
struct Request {
    verb: Option<u64>,
    to: Option<String>,
    text: Option<String>,
    count: Option<u64>,
}

/// Verify and read a request. The refusal is the words the client is shown.
fn decode_request(request: &[u8]) -> Result<Request, &'static str> {
    let sections = crate::storage::record::verified_sections(request, None).map_err(|_| "request is not a verified VSF document")?;
    let cmd = sections.iter().find(|s| s.name == CMD_SECTION).map(Rec).ok_or("request has no cmd section")?;
    Ok(Request { verb: cmd.uint("verb"), to: cmd.text("to"), text: cmd.text("text"), count: cmd.uint("count") })
}

impl PhotonApp {
    /// Drain and answer every queued command. Called by the headless pump each beat, on the thread that owns the app.
    pub fn serve_headless_commands(&mut self) {
        // The command socket is the desktop control socket's (platform::control): unix, and neither Android nor ferros has one.
        #[cfg(all(unix, not(any(target_os = "android", target_os = "ferros"))))]
        for mut cmd in crate::platform::control::take_commands() {
            let answer = self.run_headless_command(&cmd.request);
            crate::log_err!(std::io::Write::write_all(&mut cmd.stream, &answer), "HEADLESS: command reply");
        }
    }

    fn run_headless_command(&mut self, request: &[u8]) -> Vec<u8> {
        let req = match decode_request(request) {
            Ok(r) => r,
            Err(why) => return refuse(why),
        };
        let to = req.to;
        match req.verb {
            Some(verb::STATUS) => self.cmd_status(),
            Some(verb::CONTACTS) => self.core.cmd_contacts(),
            Some(verb::MESSAGES) => self.core.cmd_messages(to.as_deref(), req.count.unwrap_or(20)),
            Some(verb::SEND) => self.cmd_send(to.as_deref(), req.text.as_deref()),
            Some(verb::LOGIN) => self.cmd_login(req.text, false),
            Some(verb::CONFIRM) => self.cmd_login(req.text, true),
            Some(verb::CONTACT_ADD) => self.cmd_contact_add(req.text),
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
        let mut msg = format!("{}; attested: {}, contacts: {}", self.launch_words(), if tohu::session().is_some() { "yes" } else { "no" }, self.core.contacts.len());
        msg.push_str(&format!("; unsent: {}", self.core.pending_sends.len()));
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
        self.clear_toast();
        self.search_status = None;
        self.submit_add_friend_text(handle);
        // A refusal (already a contact, your own handle) is a toast set at once; otherwise the search is in flight and its answer shows in `status`.
        self.drain_core_events();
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

}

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
}

impl PhotonApp {

    fn cmd_send(&mut self, to: Option<&str>, text: Option<&str>) -> Vec<u8> {
        let ci = match self.core.contact_named(to) {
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
        if self.core.contacts[ci].friendship_id.is_none() && !self.core.contacts[ci].is_sibling {
            self.core.found_pair_conversation(ci);
        }
        let Some(id) = self.core.our_party_id(&self.core.contacts[ci]).map(|us| self.core.contacts[ci].conversation(&us).id()) else {
            return refuse("not attested yet");
        };
        let name = self.core.contacts[ci].display_name();
        let key_ready = self.core.contacts[ci].clutch_state == crate::types::ClutchState::Complete && self.core.contacts[ci].friendship_id.is_some();
        if !self.core.send_row(id, text, None, None, Vec::new()) {
            return refuse("the send was refused");
        }
        // The row is kept and goes out when the key exchange completes; say so rather than imply delivery.
        reply_doc(true, &if key_ready { format!("sent to {name}") } else { format!("queued for {name} — the key exchange is not finished yet") }, Vec::new())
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
    fn absent_fields_stay_absent() {
        let r = decode_request(&build_request(verb::STATUS, None, None, None).unwrap()).unwrap();
        assert_eq!(r.verb, Some(verb::STATUS));
        assert!(r.to.is_none() && r.text.is_none() && r.count.is_none());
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
        let known = [verb::STATUS, verb::CONTACTS, verb::MESSAGES, verb::SEND, verb::LOGIN, verb::CONFIRM, verb::CONTACT_ADD];
        assert!(!known.contains(&999));
    }

    #[test]
    fn verb_numbers_are_unique_and_stable() {
        // The numbers are the wire contract (docs/headless-cli.md): changing one changes what a command means.
        let v = [verb::STATUS, verb::CONTACTS, verb::MESSAGES, verb::SEND, verb::LOGIN, verb::CONFIRM, verb::CONTACT_ADD];
        assert_eq!(v, [1, 2, 3, 4, 5, 6, 7]);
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
