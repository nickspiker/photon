//! The person's card and the document their contacts carry (fgtw::card; owner, 2026-12-22: "The small one gets held by my contacts as well, the big one is with my fleet").
//!
//! Everything here blocks on the vault and runs off the UI thread.
//! - **The card's facts** are the identity space's (fgtw::card): the fields of the You page, which contact is handed which, and the key each field seals under.
//!   The UI holds a [`CardView`] of them, left by every space read here ([`take_view`]), and changes them thru [`change`].
//! - **Our own carried document** is built from the space, our name and picture and the era key of each friendship ([`build`]), and kept in the vault.
//!   It is built again only when what this device would put in it is not what it last built, so two devices of ours that see different friendships do not build over each other without end.
//! - **A contact's carried document** is kept whole in the vault ([`take_contact`]) and handed back to that person's own devices; this device reads only the fields a grant sealed for it opens.
//! - **Ours from elsewhere** (a sibling's build, or a contact handing ours back) replaces the one held when it is newer and its fleet part opens under a fleet key held here ([`take_own`]).

use fgtw::card::{self, Field, Grant};
use fgtw::pq::FleetSigner;
use vsf::VsfType;

/// The card's facts as the identity space holds them, for the UI thread, which never reads the vault.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct CardView {
    /// Each field's label and text; a cleared field is left out.
    pub fields: Vec<(String, String)>,
    /// Each field the person chose a default for: handed to a contact newly met, or not.
    pub defaults: Vec<(String, bool)>,
    /// Each choice for one contact (their handle proof) and one field.
    pub shares: Vec<([u8; 32], String, bool)>,
}

impl CardView {
    /// The field's text; None while the space holds none.
    pub fn text(&self, label: &str) -> Option<&str> {
        self.fields.iter().find(|(l, _)| l == label).map(|(_, t)| t.as_str())
    }

    /// Whether a contact newly met is handed the field; None while the person never chose.
    pub fn default_on(&self, label: &str) -> Option<bool> {
        self.defaults.iter().find(|(l, _)| l == label).map(|(_, on)| *on)
    }

    /// Whether the person shares the field with this contact.
    pub fn shared(&self, contact: &[u8; 32], label: &str) -> bool {
        self.shares.iter().any(|(c, l, on)| c == contact && l == label && *on)
    }

    /// The same view with one change made, as the UI shows it before the space write lands.
    pub fn with(mut self, change: &Change) -> CardView {
        match change {
            Change::Field { label, text } => {
                self.fields.retain(|(l, _)| l != label);
                if !text.is_empty() {
                    self.fields.push((label.clone(), text.clone()));
                }
            }
            Change::Default { label, on } => {
                self.defaults.retain(|(l, _)| l != label);
                self.defaults.push((label.clone(), *on));
            }
            Change::Share { contact, label, on } => {
                self.shares.retain(|(c, l, _)| !(c == contact && l == label));
                self.shares.push((*contact, label.clone(), *on));
            }
            Change::Meet { contact } => {
                for (label, on) in self.defaults.clone() {
                    if on && !self.shares.iter().any(|(c, l, _)| c == contact && *l == label) {
                        self.shares.push((*contact, label, true));
                    }
                }
            }
        }
        self
    }
}

/// The view a space read left for the UI tick.
static VIEW: std::sync::Mutex<Option<CardView>> = std::sync::Mutex::new(None);

/// Hand the card facts of `space` to the UI tick (called wherever the space is read or written: alias.rs publish_prefs).
pub(super) fn publish(space: &fgtw::space::Space, kk: &fgtw::space::KindKey) {
    let view = CardView { fields: card::fields(space, kk).into_iter().map(|(l, t, _)| (l, t)).collect(), defaults: card::share_defaults(space, kk), shares: card::shares(space, kk) };
    if let Ok(mut g) = VIEW.lock() {
        *g = Some(view);
    }
}

/// The view a space read left, once.
pub fn take_view() -> Option<CardView> {
    VIEW.lock().ok().and_then(|mut g| g.take())
}

/// One change the person made to their card.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// A field's text; empty clears it.
    Field { label: String, text: String },
    /// Whether a contact newly met is handed the field.
    Default { label: String, on: bool },
    /// Whether one contact (their handle proof) is handed the field.
    Share { contact: [u8; 32], label: String, on: bool },
    /// A contact was met for the first time: every field marked for new contacts is shared with them.
    Meet { contact: [u8; 32] },
}

/// Write the person's changes into the held space, stamped now; `me` is this device's key, the writer. True when the space changed.
/// Un-sharing a field gives it a new key, so the carried document seals it under one the dropped contact was never handed.
pub fn change(identity_seed: &[u8; 32], fleet_key: &[u8; 32], me: &[u8; 32], changes: &[Change]) -> Result<bool, String> {
    let now = crate::network::time_base::now_osc();
    super::alias::change_space(identity_seed, fleet_key, |space, kk| {
        let mut any = false;
        for c in changes {
            any |= match c {
                Change::Field { label, text } => card::set_field(space, kk, me, label, text, now),
                Change::Default { label, on } => card::set_share_default(space, kk, me, label, *on, now),
                Change::Share { contact, label, on } => {
                    let moved = card::set_shared(space, kk, me, contact, label, *on, now);
                    if moved && !*on {
                        card::rotate_field_key(space, kk, me, label, now);
                    }
                    moved
                }
                Change::Meet { contact } => card::meet(space, kk, me, contact, now),
            };
        }
        any
    })
}

/// What Photon's own fleet settings kept of the card before it moved to the identity space: each `profile.<label>` text and each `share.<label>` default, with the stamp it was set at.
/// MIGRATION-EXPIRES: 2027-02-01. After that date this and [`seed`] go.
#[derive(Clone, Default, Debug)]
pub struct Legacy {
    pub fields: Vec<(String, String, i64)>,
    pub defaults: Vec<(String, bool, i64)>,
}

/// Move what the fleet settings kept into the held space, each at its own stamp, where the space holds no fact for it; and leave the view for the UI tick.
/// MIGRATION-EXPIRES: 2027-02-01. Each goes in at the stamp it was set at, so every device of the person's moves the same value in at the same instant, and a choice the space took since is the newer and wins the merge.
pub fn seed(identity_seed: &[u8; 32], fleet_key: &[u8; 32], me: &[u8; 32], legacy: &Legacy) -> Result<bool, String> {
    super::alias::change_space(identity_seed, fleet_key, |space, kk| {
        let mut moved = false;
        for (label, text, at) in &legacy.fields {
            if !card::knows_field(space, kk, label) {
                moved |= card::set_field(space, kk, me, label, text, *at);
            }
        }
        for (label, on, at) in &legacy.defaults {
            if !card::knows_share_default(space, kk, label) {
                moved |= card::set_share_default(space, kk, me, label, *on, *at);
            }
        }
        if moved {
            crate::log("CARD: the contact card moved from Photon's fleet settings into the identity space");
        }
        moved
    })
}

/// The field a label belongs to: a custom field's shown name (`_custom.<id>`) and a field's tag (`<id>_label`) are handed with the field itself, never chosen apart from it.
fn field_of(label: &str) -> &str {
    label.strip_prefix("_custom.").or_else(|| label.strip_suffix("_label")).unwrap_or(label)
}

/// What a build of our own carried document takes from outside the space.
#[derive(Clone, Default)]
pub struct Inputs {
    /// Our name as we show it; None while unset.
    pub name: Option<String>,
    /// Our picture as the house image document (ui::avatar_scoped::avatar_plaintext); None while we have none.
    pub avatar: Option<Vec<u8>>,
    /// Each contact we hold a friendship with: their handle proof and that friendship's current era key.
    pub grants: Vec<([u8; 32], [u8; 32])>,
}

/// Our own carried document as held after a build: what a pong claims.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Claim {
    pub content: [u8; 32],
    pub stamp: i64,
}

fn own_addr(identity_seed: &[u8; 32]) -> [u8; 32] {
    crate::storage::vault_key("card_own", identity_seed)
}

fn built_addr(identity_seed: &[u8; 32]) -> [u8; 32] {
    crate::storage::vault_key("card_built", identity_seed)
}

fn contact_addr(contact: &[u8; 32]) -> [u8; 32] {
    crate::storage::vault_key("carried", contact)
}

/// Our own carried document as the vault holds it.
pub fn held_own(identity_seed: &[u8; 32]) -> Option<Vec<u8>> {
    crate::storage::device_vault()?.read_addr(&own_addr(identity_seed)).ok().flatten()
}

/// A contact's carried document as the vault holds it.
pub fn held_contact(contact: &[u8; 32]) -> Option<Vec<u8>> {
    crate::storage::device_vault()?.read_addr(&contact_addr(contact)).ok().flatten()
}

/// What our held document claims; None with none held or one that no longer reads.
pub fn own_claim(identity_seed: &[u8; 32]) -> Option<Claim> {
    card::read(&held_own(identity_seed)?).ok().map(|c| Claim { content: c.content, stamp: c.stamp })
}

fn heard_addr(identity_seed: &[u8; 32]) -> [u8; 32] {
    crate::storage::vault_key("card_heard", identity_seed)
}

/// Whether our space holds a fact the fleet part of `held` lacks: theirs opened under our fleet key and ours merged into it changes it.
/// A fleet part that does not open under the key held here is one this device did not take, so only its own builds reach here with one; it counts as lacking nothing.
fn space_adds(space: &fgtw::space::Space, held: &card::Carried, handle_proof: &[u8; 32], fleet_key: &[u8; 32]) -> bool {
    let Some(mut theirs) = held.fleet.as_ref().and_then(|s| fgtw::space::open(s, handle_proof, fleet_key).ok()).and_then(|doc| fgtw::space::Space::from_doc(&doc).ok()) else {
        return false;
    };
    theirs.rekey(&fgtw::space::kind_key(fleet_key));
    theirs.merge(space.clone())
}

/// Build our own carried document from the held space and `inputs`, signed by this device, and keep it when it should replace the one held. Returns what is held afterwards and whether it is new.
/// A field key the space lacked is minted and written into the space first (the settle carries it to the siblings).
///
/// The one built replaces the one held when its content differs and one of these holds:
/// - what this device would put in is not what it last built (a card field, a share, an era key, our name or picture changed here);
/// - our space holds a fact the held one's fleet part lacks;
/// - it seals more contacts' slots than the held one, or as many and more fields.
/// Otherwise the held one stands, ours or a sibling's.
/// Two devices of ours that see different friendships or different eras each build once for a change of their own and never over each other without end: the space merge only grows, and the counts are one order.
pub fn build(identity_seed: &[u8; 32], handle_proof: &[u8; 32], fleet_key: &[u8; 32], signer: &super::fleet::DeviceSigner, inputs: &Inputs) -> Result<(Claim, bool), String> {
    let me = signer.keypair().public.to_bytes();
    let now = crate::network::time_base::now_osc();
    let mut parts: Option<Result<(Vec<Field>, Vec<Grant>, fgtw::space::Sealed, fgtw::space::Space), String>> = None;
    super::alias::change_space(identity_seed, fleet_key, |space, kk| {
        let mut wanted: Vec<(String, Vec<VsfType>)> = Vec::new();
        if let Some(name) = inputs.name.as_ref().filter(|n| !n.is_empty()) {
            wanted.push((card::NAME.to_string(), vec![VsfType::x(name.clone())]));
        }
        if let Some(avatar) = inputs.avatar.as_ref() {
            wanted.push((card::AVATAR.to_string(), vec![VsfType::v(b'r', avatar.clone())]));
        }
        wanted.extend(card::fields(space, kk).into_iter().map(|(label, text, _)| (label, vec![VsfType::x(text)])));
        let mut minted = false;
        let mut fields = Vec::with_capacity(wanted.len());
        for (label, value) in wanted {
            minted |= card::field_key(space, kk, &label).is_none();
            if let Some(key) = card::ensure_field_key(space, kk, &me, &label, now) {
                fields.push(Field { label, value, key });
            }
        }
        let grants = inputs.grants.iter().map(|(contact, secret)| Grant { key: card::grant_key(secret), labels: fields.iter().filter(|f| card::hands(space, kk, contact, field_of(&f.label))).map(|f| f.label.clone()).collect() }).collect();
        // The space's document at its own newest stamp and a derived nonce: the same space seals to the same bytes at every build.
        parts = Some(space.to_doc(space.newest()).and_then(|doc| fgtw::space::seal_fixed(&doc, handle_proof, fleet_key)).map(|sealed| (fields, grants, sealed, space.clone())));
        minted
    })?;
    let (fields, grants, sealed, space) = parts.ok_or("the space was not read")??;
    let vault = crate::storage::device_vault().ok_or("no vault")?;
    let held = vault.read_addr(&own_addr(identity_seed)).ok().flatten().and_then(|d| card::read(&d).ok());
    let last_built = vault.read_addr(&built_addr(identity_seed)).ok().flatten();
    // A first document: this device built none before and took none from a sibling or a contact, so one richer than this may be carried for us.
    let first = last_built.is_none() && vault.read_addr(&heard_addr(identity_seed)).ok().flatten().is_none();
    // WHY the max: a held document stamped by a sibling whose clock runs ahead would outrank this one, and our change would never show.
    let stamp = held.as_ref().map_or(now, |h| now.max(h.stamp + 1));
    let doc = card::build(signer, handle_proof, stamp, first, Some(&sealed), &fields, &grants)?;
    let content = card::read(&doc)?.content;
    if let Some(h) = held.as_ref() {
        let ours_moved = last_built.as_deref() != Some(content.as_slice());
        let replace = h.content != content && (ours_moved || space_adds(&space, h, handle_proof, fleet_key) || (grants.len(), fields.len()) > (h.counts().1, h.counts().0));
        if !replace {
            return Ok((Claim { content: h.content, stamp: h.stamp }, false));
        }
    }
    vault.write_addr(&own_addr(identity_seed), &doc).map_err(|e| format!("carried write: {e}"))?;
    vault.write_addr(&built_addr(identity_seed), &content).map_err(|e| format!("carried mark write: {e}"))?;
    crate::logf!("CARD: our carried document built ({} field(s), {} contact(s), {} bytes{})", fields.len(), grants.len(), doc.len(), if first { ", a first document" } else { "" });
    Ok((Claim { content, stamp }, true))
}

/// What became of a carried document handed to this device.
#[derive(Clone, Debug)]
pub enum Took<T> {
    /// It replaced the one held (or was the first held).
    Kept(T),
    /// It added nothing to the one held.
    Nothing,
    /// It is a first document and one is already held: nothing was replaced, and the held one goes back to the device that sent it.
    HandBack,
}

/// Our own carried document from a sibling or handed back by a contact.
/// Its fleet part is merged into the held space whenever it opens under a fleet key held here: a merge only adds, so an older document may still bring facts this device lacks.
/// The document itself replaces the one held when it is ours, signed by a device of our fleet (`members`), newer, and not a first document while one is held.
/// Having heard one at all ends this device's own first documents (the next build is an ordinary one).
pub fn take_own(identity_seed: &[u8; 32], vault_seed: &[u8; 32], handle_proof: &[u8; 32], fleet_key: &[u8; 32], members: &[[u8; 32]], doc: &[u8]) -> Result<Took<Claim>, String> {
    let got = card::read(doc)?;
    if got.hp != *handle_proof {
        return Err("a carried document that is not ours".to_string());
    }
    if !members.contains(&got.signer) {
        return Err("signed by no device of our fleet".to_string());
    }
    let sealed = got.fleet.as_ref().ok_or("our carried document with no fleet part")?;
    if super::alias::merge_space(identity_seed, vault_seed, handle_proof, fleet_key, sealed)? {
        super::alias::SPACE_MOVED.store(true, std::sync::atomic::Ordering::Release);
    }
    let vault = crate::storage::device_vault().ok_or("no vault")?;
    vault.write_addr(&heard_addr(identity_seed), &got.content).map_err(|e| format!("carried heard write: {e}"))?;
    if let Some(held) = vault.read_addr(&own_addr(identity_seed)).ok().flatten().and_then(|d| card::read(&d).ok()) {
        if got.first && got.content != held.content {
            return Ok(Took::HandBack);
        }
        if !got.newer_than(&held) {
            return Ok(Took::Nothing);
        }
    }
    vault.write_addr(&own_addr(identity_seed), doc).map_err(|e| format!("carried write: {e}"))?;
    Ok(Took::Kept(Claim { content: got.content, stamp: got.stamp }))
}

/// What this device reads of a contact's carried document.
#[derive(Clone, Debug, Default)]
pub struct Taken {
    pub claim: Option<Claim>,
    /// The text fields a grant sealed for us opens, label and text; None when no slot opens under any era key held (what was shown before stands).
    pub fields: Option<Vec<(String, String)>>,
    /// The contact's picture as the house image document, when they hand us one.
    pub avatar: Option<Vec<u8>>,
}

fn read_for(got: &card::Carried, secrets: &[[u8; 32]]) -> (Option<Vec<(String, String)>>, Option<Vec<u8>>) {
    // The current era's key first, then the pending and retired ones: the contact may have sealed just before or just after a re-key.
    let Some(opened) = secrets.iter().map(|s| got.fields_for(&card::grant_key(s))).find(|f| !f.is_empty()) else {
        return (None, None);
    };
    let mut fields = Vec::new();
    let mut avatar = None;
    for (label, value) in opened {
        match value.into_iter().next() {
            Some(VsfType::v(b'r', bytes)) if label == card::AVATAR => avatar = Some(bytes),
            Some(VsfType::x(text)) if label != card::AVATAR => fields.push((label, text)),
            _ => {}
        }
    }
    fields.sort();
    (Some(fields), avatar)
}

/// A contact's carried document from one of their devices: kept whole when it is theirs, signed by a device we know their fleet by (`devices`), newer than the one held (`held`), and not a first document while we carry one.
/// `secrets` are the era keys of our friendship with them.
pub fn take_contact(contact: &[u8; 32], devices: &[[u8; 32]], held: Option<Claim>, secrets: &[[u8; 32]], doc: &[u8]) -> Result<Took<Taken>, String> {
    let got = card::read(doc)?;
    if got.hp != *contact {
        return Err("a carried document of another person".to_string());
    }
    if !devices.contains(&got.signer) {
        return Err("signed by no device we know them by".to_string());
    }
    if let Some(h) = held {
        if h.content == got.content {
            return Ok(Took::Nothing);
        }
        // The one we carry may be all that is left of their space: a first document never replaces it.
        if got.first {
            return Ok(Took::HandBack);
        }
        // WHY: the same order fgtw::card::Carried::newer_than keeps, against the claim the contact record holds instead of a second vault read.
        if (h.stamp, h.content) >= (got.stamp, got.content) {
            return Ok(Took::Nothing);
        }
    }
    let vault = crate::storage::device_vault().ok_or("no vault")?;
    vault.write_addr(&contact_addr(contact), doc).map_err(|e| format!("carried write: {e}"))?;
    let (fields, avatar) = read_for(&got, secrets);
    Ok(Took::Kept(Taken { claim: Some(Claim { content: got.content, stamp: got.stamp }), fields, avatar }))
}

/// Read the held document of a contact again under the era keys held now: after a re-key on our side, a slot sealed under the new era opens that did not before.
pub fn reread_contact(contact: &[u8; 32], secrets: &[[u8; 32]]) -> Option<Taken> {
    let got = card::read(&held_contact(contact)?).ok()?;
    let (fields, avatar) = read_for(&got, secrets);
    fields.as_ref()?;
    Some(Taken { claim: None, fields, avatar })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_shows_a_change_before_the_space_holds_it() {
        let friend = [7u8; 32];
        let view = CardView::default()
            .with(&Change::Field { label: "email".into(), text: "z@example.org".into() })
            .with(&Change::Default { label: "email".into(), on: true })
            .with(&Change::Meet { contact: friend });
        assert_eq!(view.text("email"), Some("z@example.org"));
        assert!(view.shared(&friend, "email"), "a contact newly met is handed what is marked for new contacts");
        let view = view.with(&Change::Share { contact: friend, label: "email".into(), on: false }).with(&Change::Meet { contact: friend });
        assert!(!view.shared(&friend, "email"), "a choice made for the pair is not overwritten by meeting them again");
        assert_eq!(view.with(&Change::Field { label: "email".into(), text: String::new() }).text("email"), None, "a cleared field is left out");
    }

    #[test]
    fn a_fields_companions_are_handed_with_it() {
        assert_eq!((field_of("_custom.ab12"), field_of("phone2_label"), field_of("email")), ("ab12", "phone2", "email"));
    }
}
