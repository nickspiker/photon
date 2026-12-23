//! The UI thread's share of the card and the carried document (network/fgtw/card.rs; owner, 2026-12-22).
//!
//! - The You page's fields are read from the identity space's card ([`Core::card_text`]) and written into it ([`Core::set_card`]); what the fleet settings kept is shown until the space has been read, under a dated pin.
//! - Our own carried document is built off this thread on the edges that change it ([`owe`]): a settle landing, a friendship's era moving, our name or picture changing.
//! - A pong's claim ([`Core::card_claimed`]) says which document a device's person holds: a holder of an older one asks, a holder of a newer one hands it back.
//! - Every vault read and write runs off this thread; what it leaves comes back thru [`DONE`] for the tick ([`Core::card_tick`]).

use crate::network::fgtw::card::{CardView, Change, Claim, Inputs, Legacy, Taken, Took};

/// What a job off the UI thread left for the tick.
enum Done {
    /// Our own carried document as held after a build, and whether the build was new.
    Built(Claim, bool),
    /// Our own document from elsewhere replaced the one held.
    OwnTaken(Claim),
    /// A contact's document was kept, or read again under newer era keys.
    Contact { hp: [u8; 32], taken: Taken },
    /// A frame to send to one device.
    Frame { frame: Vec<u8>, to: [u8; 32] },
    /// A first document reached us while we hold one: ours (`whose` None) or the one we carry for a contact goes back to the device that sent it.
    HandBack { to: [u8; 32], whose: Option<[u8; 32]> },
    /// A build ended without a document.
    BuildFailed,
}

static DONE: std::sync::Mutex<Vec<Done>> = std::sync::Mutex::new(Vec::new());

/// Our carried document is owed a build: something it is made from changed.
static OWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Ask for a build of our carried document at the next tick. Called on the edges that change what it holds; a build that finds nothing changed keeps the held one.
pub(super) fn owe() {
    OWED.store(true, std::sync::atomic::Ordering::Release);
}

type Wake = Option<std::sync::Arc<dyn super::WakeSender<super::PhotonEvent>>>;

fn done(d: Done, wake: &Wake) {
    if let Ok(mut g) = DONE.lock() {
        g.push(d);
    }
    if let Some(w) = wake.as_ref() {
        super::wake_ui(w);
    }
}

/// The settings keys under `profile.` that are not card fields: the name and the avatar pin are the space's "self", and the avatar's stamp is Photon's own.
const NOT_CARD: [&str; 3] = ["name", "avatar_pin", "avatar_ts"];

impl super::app_core::Core {
    /// A card field's text as shown: the identity space's once it has been read, else what the fleet settings kept.
    /// MIGRATION-EXPIRES: 2027-02-01 for the fleet settings read (`profile.<label>`); after that date it is the space's alone.
    pub(super) fn card_text(&self, label: &str) -> String {
        match self.space_card.as_ref() {
            Some(view) => view.text(label).unwrap_or_default().to_string(),
            None => self.fleet_settings.as_ref().and_then(|fs| fs.effective(&format!("profile.{label}"))).and_then(crate::storage::fleet_settings::as_text).unwrap_or_default(),
        }
    }

    /// Whether a contact newly met is handed the field, as shown: the space's choice once read, else what the fleet settings kept (`share.<label>`, under the same pin).
    pub(super) fn card_default(&self, label: &str) -> bool {
        match self.space_card.as_ref() {
            Some(view) => view.default_on(label).unwrap_or(false),
            None => self.fleet_settings.as_ref().and_then(|fs| fs.effective(&format!("share.{label}"))).and_then(crate::storage::fleet_settings::as_bool).unwrap_or(false),
        }
    }

    /// Every card field's label and text as shown, for the pages that list them.
    pub(super) fn card_fields(&self) -> Vec<(String, String)> {
        match self.space_card.as_ref() {
            Some(view) => view.fields.clone(),
            None => self.legacy_card().fields.into_iter().map(|(l, t, _)| (l, t)).collect(),
        }
    }

    /// What the fleet settings kept of the card, each with the stamp it was set at.
    /// MIGRATION-EXPIRES: 2027-02-01. Read to move each into the space once (network/fgtw/card.rs seed) and to show it until the space has been read; nothing writes these keys any more.
    pub(super) fn legacy_card(&self) -> Legacy {
        use crate::storage::fleet_settings::{as_bool, as_text};
        let Some(fs) = self.fleet_settings.as_ref() else {
            return Legacy::default();
        };
        let mut legacy = Legacy::default();
        for e in fs.global.iter().filter(|e| !e.tombstone) {
            if let Some(label) = e.key.strip_prefix("profile.").filter(|l| !NOT_CARD.contains(l)) {
                if let Some(text) = as_text(&e.value).filter(|t| !t.is_empty()) {
                    legacy.fields.push((label.to_string(), text, e.updated));
                }
            } else if let Some(label) = e.key.strip_prefix("share.") {
                if let Some(on) = as_bool(&e.value) {
                    legacy.defaults.push((label.to_string(), on, e.updated));
                }
            }
        }
        legacy
    }

    /// The person changed their card here: shown at once, and written into the identity space off the UI thread, whose settle carries it to fgtw.org and every sibling.
    /// With no session or fleet key (not signed in, or ferros's Photon, whose host keeps the space) nothing is written.
    pub(super) fn set_card(&mut self, changes: Vec<Change>) {
        if changes.is_empty() {
            return;
        }
        // What is shown moves first: the view as the space will hold it, started from the fleet settings' copy when no space read has landed yet.
        let mut view = self.space_card.take().unwrap_or_else(|| {
            let legacy = self.legacy_card();
            CardView { fields: legacy.fields.into_iter().map(|(l, t, _)| (l, t)).collect(), defaults: legacy.defaults.into_iter().map(|(l, on, _)| (l, on)).collect(), shares: Vec::new() }
        });
        for c in &changes {
            view = view.with(c);
        }
        self.space_card = Some(view);
        let (Some(kp), Some(session), Some(fleet_key)) = (self.device_keypair.clone(), self.session.clone(), self.fleet_key_cached()) else {
            return crate::log("CARD: no session or fleet key held; the change is shown for this run and not written");
        };
        let me = kp.public.to_bytes();
        let wake = self.event_proxy.clone();
        std::thread::spawn(move || match crate::network::fgtw::card::change(&session.identity_seed, &fleet_key, &me, &changes) {
            Ok(changed) => {
                crate::logf!("CARD: {} change(s) into the identity space ({})", changes.len(), if changed { "written" } else { "already held" });
                owe();
                if let Some(w) = wake.as_ref() {
                    super::wake_ui(w);
                }
            }
            Err(e) => crate::logf!("CARD: the change did not reach the identity space ({})", e),
        });
    }

    /// The era keys of our friendship with `c`, the current one first, then the pending and the retired: a grant sealed just before or just after a re-key still opens.
    fn card_secrets(&self, c: &crate::types::Contact) -> Vec<[u8; 32]> {
        let Some(chains) = c.friendship_id.and_then(|fid| self.friendship_chains.iter().find(|(id, _)| *id == fid)).map(|(_, ch)| ch) else {
            return Vec::new();
        };
        chains.history_key().copied().into_iter().chain(chains.pending_era().and_then(|p| p.history_key)).chain(chains.retired_era().and_then(|r| r.history_key)).collect()
    }

    /// Build our carried document off the UI thread from what is held now, and read every contact's held document again under the era keys held now.
    fn spawn_card_build(&mut self) {
        let (Some(session), Some(fleet_key), Some(signer), Some(storage), Some(root)) = (self.session.clone(), self.fleet_key_cached(), self.device_signer(), self.storage.clone(), self.messenger_root()) else {
            return;
        };
        let name = self.fleet_settings.as_ref().and_then(|fs| fs.effective("profile.name")).and_then(crate::storage::fleet_settings::as_text).filter(|n| !n.is_empty());
        // Each friend: handle proof, party id, the era keys held, whether we carry their document, and whether nothing of it has opened for us yet.
        let friends: Vec<([u8; 32], [u8; 32], Vec<[u8; 32]>, bool, bool)> = self.contacts.iter().filter(|c| !c.is_sibling && !c.locked_out).map(|c| (c.handle_proof, c.handle_hash, self.card_secrets(c), c.card_claim.is_some(), c.card_fields.is_empty())).collect();
        let wake = self.event_proxy.clone();
        let tx = self.avatar_dl_tx.clone();
        self.card_building = true;
        let spawned = std::thread::Builder::new().name("card".into()).spawn(move || {
            crate::platform::lower_this_thread();
            let avatar = crate::ui::avatar::own_avatar_av1_from_seed(&root, &storage).and_then(|av1| crate::ui::avatar_scoped::avatar_plaintext(av1, vsf::visual::Encoding::Gamma2).ok());
            let grants = friends.iter().filter_map(|(hp, _, secrets, ..)| secrets.first().map(|s| (*hp, *s))).collect();
            match crate::network::fgtw::card::build(&session.identity_seed, &session.handle_proof, &fleet_key, &signer, &Inputs { name, avatar, grants }) {
                Ok((claim, fresh)) => done(Done::Built(claim, fresh), &wake),
                Err(e) => {
                    crate::logf!("CARD: our carried document did not build ({})", e);
                    done(Done::BuildFailed, &wake);
                }
            }
            // An era moved on our side: a slot a contact sealed under the new era opens now.
            for (hp, party, secrets, carried, unopened) in friends {
                if let Some(taken) = carried.then(|| crate::network::fgtw::card::reread_contact(&hp, &secrets)).flatten() {
                    // The picture only where nothing had opened before: one already shown is not decoded again at every build.
                    if unopened {
                        show_avatar(&hp, &party, &taken, &storage, &tx);
                    }
                    done(Done::Contact { hp, taken }, &wake);
                }
            }
        });
        if let Err(e) = spawned {
            crate::logf!("CARD: the build thread did not start ({})", e);
            self.card_building = false;
        }
    }

    /// One frame to one device: a sibling by its row's paths, a friend's device at its own best addresses. False with no path, so the ask is made again at its next pong.
    fn card_send(&self, frame: Vec<u8>, device: [u8; 32]) -> bool {
        if self.contacts.iter().any(|c| c.is_sibling && !c.locked_out && c.device_key() == Some(device)) {
            self.dispatch_frame_to_sibling(frame, Some(device));
            return true;
        }
        match self.contacts.iter().filter(|c| !c.is_sibling && c.knows_device(&device)).find_map(|c| c.race_addrs_for(&device)) {
            Some((addr, alt)) => {
                self.send_frame_direct(frame, device, addr, alt);
                true
            }
            None => false,
        }
    }

    /// Whether this exchange with `device` over the document `content` was already started this run: one ask or one hand-over per device and document.
    fn card_once(&mut self, device: &[u8; 32], content: &[u8; 32], what: u8) -> bool {
        self.card_asked.insert(card_key(device, content, what))
    }

    fn card_ask(&mut self, device: [u8; 32], who: [u8; 32], content: [u8; 32]) {
        let (Some(hp), Some(secret)) = (self.our_handle_proof(), self.device_keypair.as_ref().map(|kp| *kp.secret.as_bytes())) else { return };
        if !self.card_once(&device, &content, 0) {
            return;
        }
        match crate::network::fgtw::protocol::build_card_want_vsf(&hp, &who, &secret) {
            Ok(frame) => {
                if self.card_send(frame, device) {
                    crate::logf!("CARD: asked {} for the carried document of {}", crate::fp(&device), crate::fp(&who));
                } else {
                    // No path yet: the ask is forgotten, so the device's next pong makes it again.
                    self.card_asked.remove(&card_key(&device, &content, 0));
                }
            }
            Err(e) => crate::logf!("CARD: the ask did not build ({})", e),
        }
    }

    /// Hand `device` a carried document held in the vault: ours (`whose` None) or the one we carry for the contact `whose`. Read off the UI thread; the frame comes back for the tick to send.
    fn card_hand(&mut self, device: [u8; 32], whose: Option<[u8; 32]>) {
        let (Some(hp), Some(secret)) = (self.our_handle_proof(), self.device_keypair.as_ref().map(|kp| *kp.secret.as_bytes())) else { return };
        let own_seed = self.session.as_ref().map(|s| s.identity_seed);
        let wake = self.event_proxy.clone();
        std::thread::spawn(move || {
            let doc = match whose {
                Some(contact) => crate::network::fgtw::card::held_contact(&contact),
                None => own_seed.and_then(|seed| crate::network::fgtw::card::held_own(&seed)),
            };
            let Some(doc) = doc else { return };
            match crate::network::fgtw::protocol::build_card_give_vsf(&hp, &doc, &secret) {
                Ok(frame) => done(Done::Frame { frame, to: device }, &wake),
                Err(e) => crate::logf!("CARD: the hand-over did not build ({})", e),
            }
        });
    }

    /// A device's pong said which carried document its person holds.
    /// A sibling's is our own: one newer than ours is asked for. A friend's device: its person's document is asked for when theirs is the newer, and handed back when the one we carry is.
    pub(super) fn card_claimed(&mut self, device: [u8; 32], content: [u8; 32], stamp: i64) {
        let Some(our_hp) = self.our_handle_proof() else { return };
        if self.contacts.iter().any(|c| c.is_sibling && !c.locked_out && c.knows_device(&device)) {
            match self.own_card {
                // What we hold is not read yet (the first build of this run reads it): a build is owed, and the sibling's next pong is compared with what it leaves.
                None if !self.card_building && !self.card_failed => owe(),
                None => {}
                Some((c, s)) if c != content && (s, c) < (stamp, content) => self.card_ask(device, our_hp, content),
                Some(_) => {}
            }
            return;
        }
        let Some((hp, held)) = self.contacts.iter().find(|c| !c.is_sibling && !c.locked_out && c.knows_device(&device)).map(|c| (c.handle_proof, c.card_claim)) else {
            return;
        };
        match held {
            Some((c, _)) if c == content => {}
            Some((c, s)) if (s, c) > (stamp, content) => {
                // The one we carry is newer than what their device holds: handed back, so the person's document follows them to a device that lost it.
                if self.card_once(&device, &c, 1) {
                    self.card_hand(device, Some(hp));
                }
            }
            _ => self.card_ask(device, hp, content),
        }
    }

    /// A device asks for a carried document: ours, to a device of a friend or a sibling; the one we carry for a friend, only to a device of that friend's own.
    pub(super) fn card_wanted(&mut self, who: [u8; 32], sender: [u8; 32]) {
        let Some(c) = self.contacts.iter().find(|c| !c.locked_out && c.knows_device(&sender)) else {
            return;
        };
        if self.our_handle_proof() == Some(who) {
            self.card_hand(sender, None);
        } else if !c.is_sibling && c.handle_proof == who {
            self.card_hand(sender, Some(who));
        }
    }

    /// A carried document handed to us by `sender`: a friend's own, kept and read; or ours, from a sibling or handed back by a friend, kept when it is newer and its fleet part opens.
    pub(super) fn card_given(&mut self, doc: Vec<u8>, sender: [u8; 32]) {
        let Some(c) = self.contacts.iter().find(|c| !c.locked_out && c.knows_device(&sender)) else {
            return;
        };
        let friend = (!c.is_sibling).then(|| (c.handle_proof, c.answerable_pubkeys(), c.card_claim.map(|(content, stamp)| Claim { content, stamp }), self.card_secrets(c), c.handle_hash));
        let storage = self.storage.clone();
        let own = self.session.clone().zip(self.fleet_key_cached()).map(|(session, fleet_key)| {
            let mut members = self.fleet_members_held();
            members.extend(self.device_keypair.as_ref().map(|kp| kp.public.to_bytes()));
            (session, fleet_key, members)
        });
        let wake = self.event_proxy.clone();
        let tx = self.avatar_dl_tx.clone();
        std::thread::spawn(move || {
            let Ok(got) = fgtw::card::read(&doc) else {
                return crate::logf!("CARD: a carried document from {} does not read; dropped", crate::fp(&sender));
            };
            if let Some((hp, devices, held, secrets, party)) = friend.as_ref().filter(|f| f.0 == got.hp) {
                match crate::network::fgtw::card::take_contact(hp, devices, *held, secrets, &doc) {
                    Ok(Took::Kept(taken)) => {
                        crate::logf!("CARD: the carried document of {} kept ({} bytes; {})", crate::fp(hp), doc.len(), match &taken.fields { Some(f) => format!("{} field(s) shared with us", f.len()), None => "no slot of it opens for us yet".to_string() });
                        if let Some(storage) = storage.as_ref() {
                            show_avatar(hp, party, &taken, storage, &tx);
                        }
                        done(Done::Contact { hp: *hp, taken }, &wake);
                    }
                    Ok(Took::HandBack) => {
                        crate::logf!("CARD: a first document of {} from {}; the one we carry is kept and handed back", crate::fp(hp), crate::fp(&sender));
                        done(Done::HandBack { to: sender, whose: Some(*hp) }, &wake);
                    }
                    Ok(Took::Nothing) => {}
                    Err(e) => crate::logf!("CARD: the carried document of {} from {} was not kept ({})", crate::fp(hp), crate::fp(&sender), e),
                }
                return;
            }
            let Some((session, fleet_key, members)) = own.filter(|o| o.0.handle_proof == got.hp) else {
                return crate::logf!("CARD: a carried document from {} is neither theirs nor ours; dropped", crate::fp(&sender));
            };
            match crate::network::fgtw::card::take_own(&session.identity_seed, &session.identity_seed, &session.handle_proof, &fleet_key, &members, &doc) {
                Ok(Took::Kept(claim)) => {
                    crate::logf!("CARD: our carried document from {} replaced the one held", crate::fp(&sender));
                    done(Done::OwnTaken(claim), &wake);
                }
                Ok(Took::HandBack) => {
                    crate::logf!("CARD: a first document of ours from {}; the one held is kept and handed back", crate::fp(&sender));
                    owe();
                    done(Done::HandBack { to: sender, whose: None }, &wake);
                }
                // Its fleet part was merged all the same, and hearing it ends our own first documents: a build is owed.
                Ok(Took::Nothing) => {
                    owe();
                    if let Some(w) = wake.as_ref() {
                        super::wake_ui(w);
                    }
                }
                Err(e) => crate::logf!("CARD: our carried document from {} was not taken ({})", crate::fp(&sender), e),
            }
        });
    }

    /// The tick's share: what the jobs left is adopted, the card view a space read left is taken, and an owed build starts when none runs. True when the view arrived for the first time, so the You page loads its boxes from it.
    pub(super) fn card_tick(&mut self) -> bool {
        let left: Vec<Done> = DONE.lock().map(|mut g| std::mem::take(&mut *g)).unwrap_or_default();
        for d in left {
            match d {
                Done::Built(claim, fresh) => {
                    self.card_building = false;
                    self.card_failed = false;
                    self.own_card = Some((claim.content, claim.stamp));
                    crate::network::status::set_own_card(self.own_card);
                    if fresh {
                        self.mark_dirty();
                    }
                }
                Done::BuildFailed => {
                    self.card_building = false;
                    self.card_failed = true;
                }
                Done::OwnTaken(claim) => {
                    self.own_card = Some((claim.content, claim.stamp));
                    crate::network::status::set_own_card(self.own_card);
                    // What this device would build may be richer than what it just took (network/fgtw/card.rs build).
                    owe();
                }
                Done::HandBack { to, whose } => {
                    let content = match whose {
                        Some(hp) => self.contacts.iter().find(|c| !c.is_sibling && c.handle_proof == hp).and_then(|c| c.card_claim).map(|(c, _)| c),
                        None => self.own_card.map(|(c, _)| c),
                    };
                    if content.is_some_and(|c| self.card_once(&to, &c, 1)) {
                        self.card_hand(to, whose);
                    }
                }
                Done::Contact { hp, taken } => {
                    let mut moved = false;
                    if let Some(c) = self.contacts.iter_mut().find(|c| !c.is_sibling && c.handle_proof == hp) {
                        if let Some(claim) = taken.claim {
                            c.card_claim = Some((claim.content, claim.stamp));
                            moved = true;
                        }
                        if let Some(fields) = taken.fields.filter(|f| *f != c.card_fields) {
                            c.card_fields = fields;
                            moved = true;
                        }
                        // The state save the name-change sweep runs writes the contact document, which holds both.
                        c.published_name_dirty |= moved;
                    }
                    if moved {
                        self.mark_dirty();
                    }
                }
                Done::Frame { frame, to } => {
                    self.card_send(frame, to);
                }
            }
        }
        let first = match crate::network::fgtw::card::take_view() {
            Some(view) => {
                let first = self.space_card.is_none();
                self.space_card = Some(view);
                first
            }
            None => false,
        };
        if !self.card_building && self.session.is_some() && OWED.swap(false, std::sync::atomic::Ordering::AcqRel) {
            self.spawn_card_build();
        }
        first
    }
}

/// One exchange's key in the started set: the device, the document, and whether it is an ask (0) or a hand-over (1).
fn card_key(device: &[u8; 32], content: &[u8; 32], what: u8) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(device);
    h.update(content);
    h.update(&[what]);
    *h.finalize().as_bytes()
}

/// A contact's picture out of their carried document: decoded, kept in the vault where every avatar of a friend's is, and shown.
fn show_avatar(hp: &[u8; 32], party: &[u8; 32], taken: &Taken, storage: &crate::storage::FlatStorage, tx: &std::sync::mpsc::Sender<crate::ui::avatar::AvatarDownloadResult>) {
    let Some(bytes) = taken.avatar.as_ref() else { return };
    let Some((size, px)) = crate::ui::avatar_scoped::decode_avatar_plaintext(bytes) else {
        return crate::logf!("CARD: the picture in the carried document of {} does not decode here; left out", crate::fp(hp));
    };
    // WHY: the picture came from another person's device; only the one 256 square every avatar is kept as is shown (owner: avatars are one 256 square).
    if size != crate::ui::avatar::AVATAR_SIZE {
        return crate::logf!("CARD: the picture in the carried document of {} is not the avatar square; left out", crate::fp(hp));
    }
    crate::log_err!(storage.write_addr(&crate::storage::vault_key("avatar", party), bytes), "keep a friend's carried avatar");
    crate::log_err!(tx.send(crate::ui::avatar::AvatarDownloadResult { owner: Some(*hp), pixels: Some(px), name: None }), "a carried avatar to the UI");
}

/// Whether a card label is a companion of another field and no line of its own: a custom field's shown name (`_custom.<id>`) or a field's tag (`<id>_label`).
fn companion(label: &str) -> bool {
    label.starts_with("_custom.") || label.ends_with("_label")
}

/// A card field as a page's line: the name it is shown by, its tag when it has one, and its text.
/// The name is the custom field's own, else the standard field's (an instance past the first with its number), else the label as it is.
fn card_line(label: &str, text: &str, fields: &[(String, String)]) -> String {
    let of = |l: &str| fields.iter().find(|(f, _)| f == l).map(|(_, t)| t.as_str()).filter(|t| !t.is_empty());
    let named = |id: &str| super::STD_PROFILE_FIELDS.iter().find(|(f, ..)| *f == id).map(|(_, shown, _)| *shown);
    // An instance past the first of a field that repeats (the You page's `<base><n>` ids, n from 2): found by making each id the page makes, never by reading a number out of the label.
    let instance = || super::EXPANDABLE_FIELDS.iter().find_map(|(base, _)| (2u32..=24).find(|n| label == format!("{base}{n}")).and_then(|n| named(base).map(|shown| format!("{shown} {}", crate::fmt_num(n)))));
    let name = match (of(&format!("_custom.{label}")), named(label)) {
        (Some(custom), _) => custom.to_string(),
        (None, Some(shown)) => shown.to_string(),
        (None, None) => instance().unwrap_or_else(|| label.to_string()),
    };
    match of(&format!("{label}_label")) {
        Some(tag) => format!("{name} ({tag}): {text}"),
        None => format!("{name}: {text}"),
    }
}

impl super::app_core::Core {
    /// What a person's page lists of the two cards: the fields they share with us, a line each; and ours, each with its label and whether it is handed to them. Both empty for anyone who is not a friend of ours.
    pub(super) fn person_card(&self, party: &[u8; 32]) -> (Vec<String>, Vec<(String, String, bool)>, Option<[u8; 32]>) {
        let Some(c) = self.contacts.iter().find(|c| !c.is_sibling && c.handle_hash == *party) else {
            return (Vec::new(), Vec::new(), None);
        };
        let theirs = c.card_fields.iter().filter(|(l, _)| l != fgtw::card::NAME && !companion(l)).map(|(l, t)| card_line(l, t, &c.card_fields)).collect();
        let own = self.card_fields();
        let hp = c.handle_proof;
        let ours = own.iter().filter(|(l, t)| !companion(l) && !t.is_empty()).take(super::conv_panel::SHARE_ROWS).map(|(l, t)| (l.clone(), card_line(l, t, &own), self.space_card.as_ref().is_some_and(|v| v.shared(&hp, l)))).collect();
        (theirs, ours, Some(hp))
    }

    /// The rows a person's page grows by for the two cards ([`person_card`](Self::person_card)).
    pub(super) fn person_card_rows(&self, page: crate::ui::state::ConversationPage) -> usize {
        match page {
            crate::ui::state::ConversationPage::Person(p) => {
                let (theirs, ours, _) = self.person_card(&p);
                theirs.len() + ours.len()
            }
            _ => 0,
        }
    }
}
