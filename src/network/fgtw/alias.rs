//! Photon's alias, where Photon carries FGTW (the desktop and Android; ferros's kernel hands it in): ferros docs/PHOTON.md "Photon's own key: the migration", steps 1 and 2.
//! The person key is found in the fleet's space or, the first time anywhere, minted (fgtw::person::settle, the one decision ferros's identity service makes too); Photon's alias derives from it with the same constants the kernel uses (fgtw::alias::PHOTON_*), so every device of the person's holds the same alias.
//! This device then signs the binding ("this alias speaks for this person in Photon") as a fleet member with every egg, and makes sure its own key is in the alias's device list at fgtw.org, so the person's other Photons (a ferros one among them) take it as theirs.
//! Nothing moves on disk here: PhotonKeys carries the identity seed as `legacy_seed`, so every vault address stays where it was until this device speaks the alias.
//! Blocking: run off the UI thread.

use super::fleet::{held_chain, SigningBundle};
use crate::crypto::photon_keys::PhotonKeys;
use fgtw::alias_devices::{DeviceList, SignOut};
use fgtw::pq::FleetSigner;
use super::fleet::with_seed;

/// What one settle of the alias came to.
pub struct AliasReady {
    pub keys: PhotonKeys,
    /// The alias's device list as the join left it, with what the chain says is locked.
    pub joined: Joined,
    /// The person's own name and avatar pin as the identity space holds them after the settle (fgtw::profile::SELF): field, value, the stamp it was set at. Empty on ferros, where the identity service keeps SELF and Photon only joins the list.
    pub own: Vec<(fgtw::profile::Field, Vec<u8>, i64)>,
}

/// SELF: each of this Photon's own fields goes into `space` when it is newer than the space's, at the stamp it was set at, so every device signs the same revision for the same value; an older one is left for the app to replace with the space's. `me` is this device's key, the writer. True when the space changed.
fn self_into_space(space: &mut fgtw::space::Space, kk: &fgtw::space::KindKey, me: &[u8; 32], own_local: &[(fgtw::profile::Field, Vec<u8>, i64)]) -> bool {
    let mut changed = false;
    for (field, value, at) in own_local {
        if fgtw::profile::own(space, kk, *field).map_or(true, |(_, held_at)| *at > held_at) && fgtw::profile::set_own(space, kk, me, *field, value, *at) {
            crate::logf!("ALIAS: our {} into SELF at {}", field.label(), at);
            changed = true;
        }
    }
    changed
}

/// SELF's two fields as `space` holds them, in one order, to tell whether two copies agree.
fn self_of(space: &fgtw::space::Space, kk: &fgtw::space::KindKey) -> [Option<(Vec<u8>, i64)>; 2] {
    [fgtw::profile::own(space, kk, fgtw::profile::Field::Name), fgtw::profile::own(space, kk, fgtw::profile::Field::AvatarPin)]
}

/// A space document as this device wrote or received it, under the current fleet key's kind key: every kind id derives from the fleet key (fgtw::space::kinds), so a copy from before a rotation is re-hashed from the words each entry carries.
fn space_under(doc: &[u8], kk: &fgtw::space::KindKey) -> Result<fgtw::space::Space, String> {
    let mut space = fgtw::space::Space::from_doc(doc)?;
    space.rekey(kk);
    Ok(space)
}

/// A space document of either version under the current kind key, and whether it was converted: version 1 is re-keyed, version 0 is converted (fgtw::space::convert_v0, 2026-12-01: the person key alone, with its original stamp and writer, nothing else from the old document).
/// The converted copy is a change to write and to push, since the old document is read by no device on this build.
fn space_from_doc(doc: &[u8], kk: &fgtw::space::KindKey) -> Result<(fgtw::space::Space, bool), String> {
    match fgtw::space::version_of(doc) {
        Some(0) => fgtw::space::convert_v0(doc, kk).map(|s| (s, true)),
        _ => space_under(doc, kk).map(|s| (s, false)),
    }
}

/// The vault entry holding the fleet's space document as this device last merged it, so the person key (with its mint stamp) is at hand offline and `held` is never a guess.
fn space_addr(identity_seed: &[u8; 32]) -> [u8; 32] {
    crate::storage::vault_key("space", identity_seed)
}

/// THE KEYS A ROTATION LEFT BEHIND (2026-11-17: the desktop's shrink heal minted a new fleet key and overwrote the old one, and the person key, sealed under the old, could be opened by no device; ferros docs/IDENTITY-SPACE.md "A rotation that left the person key behind").
/// Every place that replaces this device's fleet key keeps the one it replaces here (concatenated keys, newest last), until the person key is sealed under the current key at fgtw.org; the settle reads the person key and the space under any of them.
fn prior_addr(vault_seed: &[u8; 32]) -> [u8; 32] {
    crate::storage::vault_key("fleet_key.prior", vault_seed)
}

/// A fleet-key replacement since the last settle: the UI thread takes it and settles again, so the person key moves to the new key while the old is still at hand.
pub static FLEET_KEY_MOVED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Keep `old` among the prior fleet keys when `new` replaces it (call it before the vault's fleet key is overwritten), and ask for a settle.
pub fn keep_prior_fleet_key(storage: &crate::storage::FlatStorage, vault_seed: &[u8; 32], old: &[u8; 32], new: &[u8; 32]) {
    if old == new {
        return;
    }
    let mut priors = prior_fleet_keys(storage, vault_seed);
    if !priors.contains(old) {
        priors.push(*old);
        let bytes: Vec<u8> = priors.iter().flatten().copied().collect();
        crate::log_err!(storage.write_addr(&prior_addr(vault_seed), &bytes), "keep the fleet key a rotation replaced");
        crate::logf!("ALIAS: the fleet key moved; the one it replaced is kept until the person key is sealed under the new one ({} kept)", priors.len());
    }
    FLEET_KEY_MOVED.store(true, std::sync::atomic::Ordering::Release);
}

/// Write `new` as this device's fleet key, keeping the one it replaces among the priors: every place a fleet key is minted, synced or recovered writes thru here.
pub fn replace_fleet_key(storage: &crate::storage::FlatStorage, vault_seed: &[u8; 32], new: &[u8; 32]) -> Result<(), crate::storage::StorageError> {
    let addr = crate::storage::vault_key("fleet_key", vault_seed);
    if let Some(old) = storage.read_addr(&addr).ok().flatten().and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok()) {
        keep_prior_fleet_key(storage, vault_seed, &old, new);
    }
    storage.write_addr(&addr, new)
}

/// The fleet keys a rotation left behind on this device, oldest first.
pub fn prior_fleet_keys(storage: &crate::storage::FlatStorage, vault_seed: &[u8; 32]) -> Vec<[u8; 32]> {
    storage
        .read_addr(&prior_addr(vault_seed))
        .ok()
        .flatten()
        .map(|b| b.chunks_exact(32).filter_map(|c| <[u8; 32]>::try_from(c).ok()).collect())
        .unwrap_or_default()
}


/// A sibling's space landed and changed ours (merge_space): the UI tick runs a settle, which takes what it holds (a person key it lacked, a newer SELF).
pub static SPACE_MOVED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The identity space as this device's vault holds it, for a push to a sibling; None with nothing held yet.
pub fn held_space_doc(identity_seed: &[u8; 32]) -> Option<Vec<u8>> {
    crate::storage::device_vault()?.read_addr(&space_addr(identity_seed)).ok().flatten()
}

/// A sibling's space, sealed under the fleet key, merged into the one held here (fgtw::space::Space::merge, the same law the settle merges fgtw.org's copy by): true when ours changed. Opens under the current fleet key or one a rotation left here.
pub fn merge_space(identity_seed: &[u8; 32], vault_seed: &[u8; 32], handle_proof: &[u8; 32], fleet_key: &[u8; 32], sealed: &fgtw::space::Sealed) -> Result<bool, String> {
    let vault = crate::storage::device_vault().ok_or("no vault")?;
    let priors = prior_fleet_keys(&vault, vault_seed);
    let doc = std::iter::once(fleet_key).chain(priors.iter().rev()).find_map(|k| fgtw::space::open(sealed, handle_proof, k).ok()).ok_or("a sibling's space opens under no fleet key this device holds")?;
    let kk = fgtw::space::kind_key(fleet_key);
    // A sibling still on version 0 pushes the old shape: read converted, so its push merges instead of erroring at every push until it updates.
    let (remote, _) = space_from_doc(&doc, &kk)?;
    // The held copy re-keyed under the current fleet key counts as a change: it is written back so the kinds on disk match the key.
    let (mut space, rekeyed) = match vault.read_addr(&space_addr(identity_seed)).map_err(|e| format!("space read: {e}"))? {
        Some(d) => match space_from_doc(&d, &kk) {
            Ok((s, converted)) => {
                if converted {
                    crate::log("ALIAS: the held space converted from version 0 — the person key carried, nothing else");
                }
                (s, converted)
            }
            // A held copy that reads under neither version is replaced by what the sibling sent.
            Err(_) => (fgtw::space::Space::new(), true),
        },
        None => (fgtw::space::Space::new(), false),
    };
    let changed = space.merge(remote) || rekeyed;
    if changed {
        vault.write_addr(&space_addr(identity_seed), &space.to_doc(crate::network::time_base::now_osc())?).map_err(|e| format!("space write: {e}"))?;
    }
    Ok(changed)
}
/// The independent sources a first person key is minted from (fgtw::person::mint takes at least two): the OS's generator, the timing of this thread's own work, and this device's secret with the clock.
fn eggs(device_secret: &[u8; 32]) -> Vec<Vec<u8>> {
    use rand::RngCore;
    let mut os = vec![0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut os);
    let mut jitter = blake3::Hasher::new_derive_key("photon 2026-11-14 person key egg: timing");
    let mut prev = std::time::Instant::now();
    for _ in 0..(1 << 10) {
        let now = std::time::Instant::now();
        jitter.update(&(now - prev).as_nanos().to_le_bytes());
        prev = now;
    }
    let mut device = blake3::Hasher::new_derive_key("photon 2026-11-14 person key egg: device");
    device.update(device_secret);
    device.update(&crate::network::time_base::now_osc().to_le_bytes());
    vec![os, jitter.finalize().as_bytes().to_vec(), device.finalize().as_bytes().to_vec()]
}

/// Settle the person key and the alias, sign the binding, and put this device in the alias's device list.
/// `fleet_key` opens the fleet's space; `vault_seed` addresses the fleet keys a rotation left behind on this device ([`keep_prior_fleet_key`]), under which the person key and the space are found too, and the person key is sealed again under `fleet_key`; `signer` is this device's full bundle (every egg the chain says it holds).
/// Err when the person key cannot be had: fgtw.org did not answer and no key is held (never minted on a pull that did not complete), the key is sealed under a fleet key this device does not hold, or the chain is not held.
/// `own_local` is the person's own name and avatar pin as this Photon holds them (its fleet settings), each with the stamp it was set at: the newer of each and the space's SELF goes into the space, and the answer carries SELF back for the app to take where it is the newer (the owner, 2026-11-26: the identity manager keeps the person's preferred name and avatar for every kist).
pub fn settle(identity_seed: &[u8; 32], vault_seed: &[u8; 32], handle_proof: &[u8; 32], fleet_key: &[u8; 32], signer: &SigningBundle, device_secret: &[u8; 32], kept: &Kept, own_local: &[(fgtw::profile::Field, Vec<u8>, i64)]) -> Result<AliasReady, String> {
    let vault = crate::storage::device_vault().ok_or("no vault")?;
    let me = signer.keypair().public.to_bytes();
    let now = crate::network::time_base::now_osc();
    let priors = prior_fleet_keys(&vault, vault_seed);
    // The current key first, then every key a rotation left here, newest first.
    let keys: Vec<&[u8; 32]> = std::iter::once(fleet_key).chain(priors.iter().rev()).collect();
    let kk = fgtw::space::kind_key(fleet_key);
    // A held copy from before version 1 (kinds as numbers) is converted once (space_from_doc): the person key carried with its stamp, nothing else; a copy that reads under neither version starts the space afresh (fgtw ef55ea0 + 485b90e, owner 2026-12-01).
    // Whether a copy was converted here or at fgtw.org: the version 1 document then goes to fgtw.org whatever else changed, since the old one is read by no device on this build.
    let mut converted_here = false;
    let mut space = match vault.read_addr(&space_addr(identity_seed)).map_err(|e| format!("space read: {e}"))? {
        Some(doc) => match space_from_doc(&doc, &kk) {
            Ok((s, converted)) => {
                if converted {
                    crate::log("ALIAS: the held space converted from version 0 — the person key carried, nothing else");
                    converted_here = true;
                }
                s
            }
            Err(e) => {
                crate::logf!("ALIAS: the held space (version {}) does not read under version 1 — starting it afresh ({})", fgtw::space::version_of(&doc).unwrap_or(0), e);
                fgtw::space::Space::new()
            }
        },
        None => fgtw::space::Space::new(),
    };
    // What this device held before the fleet spoke: its key and mint stamp, under the current fleet key or one a rotation left here, so a fleet-key change re-seals rather than waits, and a space without the fact gets it back.
    let held = keys.iter().find_map(|k| match fgtw::person::find(&space, handle_proof, k) {
        fgtw::person::Found::Key { key, minted, .. } => Some((key, minted)),
        _ => None,
    });
    let pulled = with_seed!(|t| fgtw::client::pull_space(t, handle_proof));
    // Whether fgtw.org's own copy already holds the person key under the current fleet key: then the keys left behind have done their work.
    let mut remote_current = false;
    // fgtw.org's SELF as it answered (None while it did not answer), so a SELF it lacks is pushed even when the person key needs nothing.
    let mut remote_self = None;
    let heard = match &pulled {
        // fgtw.org's copy is sealed under a key this device does not hold. It used to end the settle here, and since the push that would replace the copy comes after, a copy left under a key no live device holds was never replaced: every settle of every device stopped at it, and a device that reads the space from fgtw.org (ferros's identity service at its first pull) waited for ever (the owner's Pro, 2026-12-13; the copy under f1bbedcb, the fleet on 51796f2f).
        // The copy is passed over, as if fgtw.org held none, only when both hold: this device holds the person key itself, and the fleet key here is the one the published fan-out carries now (so this device is not the one behind a rotation). Its own space then goes up in the copy's place below.
        Ok(Some(sealed)) if keys.iter().all(|k| fgtw::space::open(sealed, handle_proof, k).is_err()) => {
            let ours = fgtw::fanout::fleet_key_fingerprint(fleet_key);
            let published = with_seed!(|t| fgtw::client::fetch_fanout_full(t, handle_proof));
            let current = matches!(&published, Ok(Some(f)) if f.kfp == ours);
            if held.is_none() || !current {
                // Which of the two keeps this device waiting, on the device only: the copy's key, ours, the fan-out's, and whether the person key is held under any of this device's keys.
                crate::logf!("ALIAS: fgtw.org's space is sealed under fleet key {}; this device holds {} ({} more a rotation left behind), the published fan-out carries {}, and the person key is {} here: waiting for a device that can replace the copy", hex::encode(&sealed.kfp[..4]), hex::encode(&ours[..4]), priors.len(), match &published { Ok(Some(f)) => hex::encode(&f.kfp[..4]), Ok(None) => "none".to_string(), Err(_) => "no answer".to_string() }, if held.is_some() { "held" } else { "not held" });
                // Each key held, by its fingerprint, and what opening the copy under it said: a key whose fingerprint is the copy's and still does not open it is a different fault from a key not held.
                for k in &keys {
                    crate::logf!("ALIAS: a fleet key held here, fingerprint {}: fgtw.org's copy under it: {}", hex::encode(&fgtw::fanout::fleet_key_fingerprint(k)[..4]), fgtw::space::open(sealed, handle_proof, k).err().unwrap_or_else(|| "opens".to_string()));
                }
                return Err("fgtw.org's space opens under no fleet key this device holds".into());
            }
            crate::logf!("ALIAS: fgtw.org's space is sealed under fleet key {}, which this device does not hold; the published fan-out's key is the one held here ({}) and the person key is held, so this device's space replaces that copy", hex::encode(&sealed.kfp[..4]), hex::encode(&ours[..4]));
            remote_self = Some([None, None]);
            true
        }
        Ok(Some(sealed)) => {
            let doc = keys.iter().find_map(|k| fgtw::space::open(sealed, handle_proof, k).ok()).ok_or("fgtw.org's space opens under no fleet key this device holds")?;
            match space_from_doc(&doc, &kk) {
                Ok((remote, converted)) => {
                    if converted {
                        crate::log("ALIAS: fgtw.org's space converted from version 0 — the person key carried; the version 1 document is pushed back");
                        converted_here = true;
                    }
                    // A converted copy counts as not current at fgtw.org whatever key seals it: fgtw.org still holds the old document until the push below.
                    remote_current = !converted && matches!(fgtw::person::find(&remote, handle_proof, fleet_key), fgtw::person::Found::Key { .. });
                    remote_self = Some(self_of(&remote, &kk));
                    space.merge(remote);
                }
                // fgtw.org holds a copy that reads under neither version: read as none, so the settle goes on and replaces it with a version 1 document.
                Err(e) => {
                    crate::logf!("ALIAS: fgtw.org's space (version {}) does not read under version 1 — as if it held none ({})", fgtw::space::version_of(&doc).unwrap_or(0), e);
                    remote_self = Some([None, None]);
                }
            }
            true
        }
        Ok(None) => {
            remote_self = Some([None, None]);
            true
        }
        Err(e) => {
            // The seed down: a fleet of this one device mints its person key here with no fork to fear; any other waits for a sibling's space (space_push) or the seed, since two devices minting apart would fork the key (owner 2026-11-29).
            let sole = held_chain(handle_proof).and_then(|c| c.fold().ok()).is_some_and(|m| m == [me]);
            if sole && held.is_none() {
                crate::logf!("ALIAS: fgtw.org's space did not answer ({}); this device is its fleet's only member, so the person key is settled here", e);
                remote_self = Some([None, None]);
                true
            } else {
                crate::logf!("ALIAS: fgtw.org's space did not answer ({}); the held person key only, nothing minted", e);
                false
            }
        }
    };
    self_into_space(&mut space, &kk, &me, own_local);
    let self_behind = remote_self.as_ref().is_some_and(|r| *r != self_of(&space, &kk));
    let person_key = if heard {
        let s = fgtw::person::settle(&mut space, handle_proof, fleet_key, held.as_ref().map(|(k, m)| (k, *m)), || eggs(device_secret), now, &me)?;
        let key = match s.what {
            fgtw::person::Settled::Opened { key, .. } | fgtw::person::Settled::Minted { key, .. } => key,
            fgtw::person::Settled::Resealed { .. } => {
                crate::log("ALIAS: the person key was sealed under a fleet key a rotation left behind; sealed again under the current one");
                held.map(|(k, _)| k).ok_or("resealed a key not held")?
            }
            fgtw::person::Settled::WaitingElsewhere { id, .. } => {
                // On the device only: which person fact, against how many keys, so a stranded fact shows in this device's log (ferros docs/IDENTITY-SPACE.md).
                crate::logf!("ALIAS: person fact {}… opens under none of this device's {} fleet key(s) (the current one and {} a rotation left behind)", hex::encode(&id[..4]), keys.len(), priors.len());
                return Err("the person key is sealed under a fleet key this device does not hold; waiting for a device that does".into());
            }
            fgtw::person::Settled::NoEgg => return Err("the person key could not be minted: too few eggs".into()),
        };
        if matches!(s.what, fgtw::person::Settled::Minted { .. }) {
            crate::log("ALIAS: no person key in the fleet's space; minted one here");
        }
        // Sent when the space changed, whenever fgtw.org's copy does not yet hold the person key under the current key (a push that failed after an earlier re-seal here is sent again), and whenever its SELF is not ours.
        // A rotation that landed while this settle ran (its pull and its eggs take seconds): the key this settle was started with is no longer the fleet's, and a space pushed under it would put fgtw.org's copy back under a key the fleet has left. The push waits for the settle the rotation itself asks for (FLEET_KEY_MOVED).
        let still_current = vault.read_addr(&crate::storage::vault_key("fleet_key", vault_seed)).ok().flatten().is_some_and(|b| b.as_slice() == fleet_key.as_slice());
        if !still_current {
            crate::log("ALIAS: the fleet key moved while this settle ran; nothing is pushed under the key it started with, and the next settle seals under the new one");
        }
        if still_current && (s.changed || !remote_current || self_behind || converted_here) {
            let sealed = fgtw::space::seal(&space.to_doc(now)?, handle_proof, fleet_key)?;
            match with_seed!(|t| fgtw::client::push_space(t, handle_proof, signer, &sealed)) {
                Ok(()) => remote_current = true,
                Err(e) => crate::logf!("ALIAS: the space's push to fgtw.org failed ({}); kept here, sent again at the next settle", e),
            }
        }
        key
    } else {
        held.map(|(k, _)| k).ok_or("no person key held, and fgtw.org did not answer")?
    };
    // Every change hits the vault: the merged space is this device's copy from now on.
    vault.write_addr(&space_addr(identity_seed), &space.to_doc(now)?).map_err(|e| format!("space write: {e}"))?;
    // fgtw.org holds the person key under the current key: the keys left behind are let go.
    // Only the keys this settle started with are let go, and only while the key it sealed under is still the fleet's: the list is read again, since a rotation during the settle adds the key it replaced, and writing the list empty from the copy read at the start threw that key away while fgtw.org's space was still sealed under it.
    if remote_current && !priors.is_empty() {
        let now_current = vault.read_addr(&crate::storage::vault_key("fleet_key", vault_seed)).ok().flatten().is_some_and(|b| b.as_slice() == fleet_key.as_slice());
        if now_current {
            let kept: Vec<u8> = prior_fleet_keys(&vault, vault_seed).into_iter().filter(|k| !priors.contains(k)).flatten().collect();
            crate::log_err!(vault.write_addr(&prior_addr(vault_seed), &kept), "let go of the fleet keys a rotation left behind");
            crate::logf!("ALIAS: the person key is sealed under the current fleet key at fgtw.org; {} key(s) a rotation left behind let go, {} kept that a rotation added meanwhile", priors.len(), kept.len() >> 5);
        }
    }

    let alias = fgtw::alias::seed(&person_key, &fgtw::alias::PHOTON_DEVELOPER, &fgtw::alias::PHOTON_OPTION);
    let alias_signer = fgtw::alias::bundle(&alias);
    let chain = held_chain(handle_proof).ok_or("our fleet chain is not held")?;
    let mask = chain.declared_mask(&me);
    let binding = fgtw::binding::Binding::sign(signer, mask, handle_proof, &fgtw::alias::PHOTON_DEVELOPER, &fgtw::alias::PHOTON_OPTION, alias_signer.public(), now);
    binding.verify(&chain).map_err(|e| format!("our own binding does not hold against our chain ({e:?})"))?;
    let binding = binding.to_vsf_bytes()?;
    let identity_pub = crate::crypto::clutch::identity_party_id(identity_seed);
    let keys = PhotonKeys::new(alias, *handle_proof, identity_pub, binding, Some(*identity_seed));
    let joined = join_list(&keys, &me, kept);
    let [name, pin] = self_of(&space, &kk);
    let own = [(fgtw::profile::Field::Name, name), (fgtw::profile::Field::AvatarPin, pin)].into_iter().filter_map(|(f, v)| v.map(|(v, at)| (f, v, at))).collect();
    Ok(AliasReady { keys, joined, own })
}

/// The person's fleet chain, as held, else as fgtw.org has it (ferros's Photon holds none: it is never a member), folded before it is trusted.
fn our_chain(handle_proof: &[u8; 32]) -> Option<fgtw::fleet::MembershipBlob> {
    if let Some(c) = held_chain(handle_proof) {
        return Some(c);
    }
    match with_seed!(|t| fgtw::client::fetch(t, handle_proof)) {
        Ok(Some(c)) if c.fold().is_ok() && c.handle_proof() == Some(*handle_proof) => Some(c),
        Ok(Some(_)) => {
            crate::log("ALIAS: fgtw.org's chain for us does not fold, or names another identity");
            None
        }
        Ok(None) => {
            crate::log("ALIAS: fgtw.org holds no chain for us");
            None
        }
        Err(e) => {
            crate::logf!("ALIAS: our fleet chain did not come ({})", e);
            None
        }
    }
}

/// The list this device last kept, with the sign-outs it carried: what a join measures fgtw.org's list against, so a device is never dropped from the list it acts on without a backing.
#[derive(Clone, Default)]
pub struct Kept {
    pub list: Option<DeviceList>,
    pub signouts: Vec<SignOut>,
}

/// What a join of the alias's device list came to.
#[derive(Default)]
pub struct Joined {
    /// The list as it stands with this device in it, beside its binding; None when fgtw.org could not be reached, the list could not be made, or this device is locked out.
    /// Never one that leaves out a device the kept list named without that device's own sign-out or the chain backing it (fgtw alias_devices::unbacked_drops).
    pub list: Option<(Vec<u8>, DeviceList)>,
    /// The sign-outs that ride with the list: the records backing each device it leaves out.
    pub signouts: Vec<SignOut>,
    /// The devices outside the membership our chain has locked out (OpKind::LockListed), as the chain the join checked against reads them.
    pub listed_locked: Vec<[u8; 32]>,
    /// The chain has locked THIS device out: it joins nothing, and Photon on it signs out (the lock is the person's word that it is lost).
    pub self_locked: bool,
}

/// fgtw.org's slot, its list checked against `chain` for its signature (not its locks: this is the holder that prunes them), with the sign-outs it carries: Ok(None) when fgtw.org holds none or one that is not the person's, Err when fgtw.org did not answer.
fn fetch_signed_slot(keys: &PhotonKeys, chain: &fgtw::fleet::MembershipBlob) -> Result<Option<(DeviceList, Vec<SignOut>)>, String> {
    match with_seed!(|t| fgtw::client::fetch_alias_slot(t, &keys.handle_proof)) {
        Ok(Some((b, l, s))) => match fgtw::alias_devices::check_signed(&b, &l, chain) {
            Ok(_) => Ok(Some((l, s))),
            Err(e) => {
                crate::logf!("ALIAS: fgtw.org's device list does not check ({}); starting from the one kept here", e);
                Ok(None)
            }
        },
        Ok(None) => Ok(None),
        Err(e) => Err(format!("the device list did not come ({e})")),
    }
}

/// The sign-outs known here and at fgtw.org, together.
fn all_signouts(a: &[SignOut], b: &[SignOut]) -> Vec<SignOut> {
    let mut out = a.to_vec();
    for s in b {
        if !out.contains(s) {
            out.push(s.clone());
        }
    }
    out
}

/// This device in the alias's device list, on every platform (ferros's Photon with the alias and binding it was handed, the desktop and Android with their own): fetch the slot, check it against the person's chain, add this device when missing, leave out every device the chain has locked out or seen leave (fgtw alias_devices::chain_drops), and put back every device the kept list named that fgtw.org's list leaves out with no backing, then publish. A stale answer means another device published first, so once more on top of theirs.
/// THE OWNER'S RULE (2026-11-18, "the other needs the device present to sign itself out"): a list that merely omits a device is not a removal, since every Photon of the person holds the alias; the device stays in the list this device acts on and is published back, until its own signed sign-out or the chain backs its leaving.
/// A device the chain has locked out joins nothing: a stolen one that signs a list naming itself is refused by every reader (alias_devices::check), and an honest one finds out here.
pub fn join_list(keys: &PhotonKeys, device: &[u8; 32], kept: &Kept) -> Joined {
    let Some(chain) = our_chain(&keys.handle_proof) else {
        crate::log("ALIAS: no chain of ours held or fetched; the device list is not joined");
        return Joined::default();
    };
    let listed_locked = chain.listed_locked().unwrap_or_default();
    let drops = fgtw::alias_devices::chain_drops(&chain);
    if chain.all_locked().unwrap_or_default().contains(device) {
        crate::log("ALIAS: our chain has locked this device out; it joins no list");
        return Joined { listed_locked, self_locked: true, ..Joined::default() };
    }
    let failed = |listed_locked: Vec<[u8; 32]>| Joined { listed_locked, ..Joined::default() };
    // Derived only when a list must be signed: the bundle is a Falcon and a SPHINCS+ keygen (about 380 ms on ferros), and a device already listed signs nothing.
    let mut alias_signer: Option<fgtw::pq::SigningBundle> = None;
    let now = crate::network::time_base::now_osc();
    for _ in 0..2 {
        // fgtw.org's slot is the mirror (owner 2026-11-29): with it down the kept list is the base, and the list this device signs is kept here and carried to the siblings by the mesh (alias_list).
        let (fetched, fetched_signouts) = match fetch_signed_slot(keys, &chain) {
            Ok(Some((l, s))) => (Some(l), s),
            Ok(None) => (None, Vec::new()),
            Err(e) => {
                crate::logf!("ALIAS: {}; joining the list kept here", e);
                (None, Vec::new())
            }
        };
        let signouts = all_signouts(&fetched_signouts, &kept.signouts);
        // Put back what fgtw.org's list leaves out with nothing backing it.
        let restore = match (kept.list.as_ref(), fetched.as_ref()) {
            (Some(k), Some(f)) => fgtw::alias_devices::unbacked_drops(k, f, &signouts, &chain),
            _ => Vec::new(),
        };
        let base = fetched.clone().or_else(|| kept.list.clone());
        let names_drop = base.as_ref().is_some_and(|l| l.devices.iter().any(|d| drops.contains(d)));
        if let Some(l) = fetched.as_ref().filter(|l| l.contains(device) && !names_drop && restore.is_empty()) {
            return Joined { list: Some((keys.binding.clone(), l.clone())), signouts: fgtw::alias_devices::carried(&signouts, l), listed_locked, self_locked: false };
        }
        let signer = alias_signer.get_or_insert_with(|| fgtw::alias::bundle(&keys.alias));
        let mut adds = vec![*device];
        adds.extend(restore.iter().copied());
        // With nothing at fgtw.org to build on, the kept list is signed again at a new revision, so the slot is never left empty by a device that holds one.
        let next = match DeviceList::revised(base.as_ref(), signer, &keys.handle_proof, &adds, &drops, now) {
            Some(next) => next,
            None if fetched.is_none() => match base.as_ref() {
                Some(b) => DeviceList::sign(signer, &keys.handle_proof, now.max(b.revision + 1), b.devices.clone(), b.complete),
                None => return failed(listed_locked),
            },
            None => return Joined { list: fetched.map(|l| (keys.binding.clone(), l)), signouts, listed_locked, self_locked: false },
        };
        let carried = fgtw::alias_devices::carried(&signouts, &next);
        let left = base.as_ref().map_or(0, |l| l.devices.iter().filter(|d| drops.contains(d)).count());
        match with_seed!(|t| fgtw::client::publish_alias_slot(t, &keys.binding, &next, &carried, now)) {
            Ok(()) => crate::logf!("ALIAS: the device list published with this device in it ({} device(s), {} left out as locked or gone, {} put back with no sign out behind their leaving)", next.devices.len(), left, restore.len()),
            Err(e) if e == "alias_devices: stale" => continue,
            Err(e) => crate::logf!("ALIAS: fgtw.org did not take the device list ({}); kept here with this device in it ({} device(s)) and carried to the siblings by the mesh", e, next.devices.len()),
        }
        return Joined { list: Some((keys.binding.clone(), next)), signouts: carried, listed_locked, self_locked: false };
    }
    crate::log("ALIAS: the device list stayed stale after two publishes; joined at the next settle");
    failed(listed_locked)
}

/// SIGN OUT (the owner 2026-11-18: "the other needs the device present to sign itself out, thus asserting it wiped its keys"): this device signs its own sign-out with its own key (fgtw alias_devices::SignOut, over the person, its key and the revision it leaves at) and publishes the alias's list without itself, the record riding beside it, before it discards Photon's state here.
/// No re-key follows: the device asserts it wiped. Its siblings drop its row when they next read the list, and only because the record backs its leaving.
/// Ok when the list no longer names this device (already gone included); Err when fgtw.org could not be reached or the list could not be checked, so the person can try again and nothing is discarded yet.
pub fn leave_list(keys: &PhotonKeys, device_key: &impl fgtw::pq::FleetSigner, kept: &Kept) -> Result<(), String> {
    let device = device_key.keypair().public.to_bytes();
    let chain = our_chain(&keys.handle_proof).ok_or("no chain of ours held or fetched, so the list cannot be checked")?;
    let drops = fgtw::alias_devices::chain_drops(&chain);
    let now = crate::network::time_base::now_osc();
    let signer = fgtw::alias::bundle(&keys.alias);
    for _ in 0..2 {
        let Some((held, fetched_signouts)) = fetch_signed_slot(keys, &chain)? else {
            return Ok(());
        };
        let mut out = drops.clone();
        out.push(device);
        let Some(next) = DeviceList::revised(Some(&held), &signer, &keys.handle_proof, &[], &out, now) else {
            return Ok(());
        };
        let mut signouts = all_signouts(&fetched_signouts, &kept.signouts);
        signouts.push(SignOut::sign(device_key, &keys.handle_proof, next.revision));
        let carried = fgtw::alias_devices::carried(&signouts, &next);
        match with_seed!(|t| fgtw::client::publish_alias_slot(t, &keys.binding, &next, &carried, now)) {
            Ok(()) => {
                crate::logf!("ALIAS: signed out: the device list published without this device, its own sign out beside it ({} device(s) left)", next.devices.len());
                return Ok(());
            }
            Err(e) if e == "alias_devices: stale" => continue,
            Err(e) => return Err(format!("the device list publish failed ({e})")),
        }
    }
    Err("the device list stayed stale after two publishes".into())
}

#[cfg(test)]
mod tests {
    use super::{self_into_space, self_of};
    use fgtw::profile::Field;
    use fgtw::space::Space;

    const DESK: [u8; 32] = [1; 32];
    /// The kind key of a test fleet: every kind id in a space derives from it.
    static KK: std::sync::LazyLock<fgtw::space::KindKey> = std::sync::LazyLock::new(|| fgtw::space::kind_key(&[9; 32]));

    /// The first settle after this build lands carries Photon's own name and pin into SELF at the stamps they were set at, so the records every device signs keep their revisions.
    #[test]
    fn our_profile_moves_into_self_at_its_own_stamps() {
        let mut space = Space::new();
        assert!(self_into_space(&mut space, &KK, &DESK, &[(Field::Name, b"Bloom".to_vec(), 100), (Field::AvatarPin, vec![7; 64], 90)]));
        assert_eq!(self_of(&space, &KK), [Some((b"Bloom".to_vec(), 100)), Some((vec![7; 64], 90))]);
        assert!(!self_into_space(&mut space, &KK, &DESK, &[(Field::Name, b"Bloom".to_vec(), 100)]), "the same again changes nothing");
    }

    /// The newer of the two wins: an edit here goes in, while one older than SELF (another keeper of the identity changed it since) is left for the app to replace.
    #[test]
    fn the_newer_of_ours_and_self_wins() {
        let mut space = Space::new();
        self_into_space(&mut space, &KK, &DESK, &[(Field::Name, b"Bloom".to_vec(), 100)]);
        assert!(!self_into_space(&mut space, &KK, &DESK, &[(Field::Name, b"Bud".to_vec(), 50)]));
        assert_eq!(self_of(&space, &KK)[0], Some((b"Bloom".to_vec(), 100)));
        assert!(self_into_space(&mut space, &KK, &DESK, &[(Field::Name, b"Blossom".to_vec(), 200)]));
        assert_eq!(self_of(&space, &KK)[0], Some((b"Blossom".to_vec(), 200)));
        // A cleared name is carried too, so friends learn it.
        assert!(self_into_space(&mut space, &KK, &DESK, &[(Field::Name, Vec::new(), 300)]));
        assert_eq!(self_of(&space, &KK)[0], Some((Vec::new(), 300)));
        // An empty name SELF never held writes nothing.
        let mut fresh = Space::new();
        assert!(!self_into_space(&mut fresh, &KK, &DESK, &[(Field::Name, Vec::new(), 10)]));
        assert!(fresh.entries().is_empty());
    }
}
