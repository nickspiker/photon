//! A device whose vault was founded under an old root moves onto its new one, once its session is live:
//! Android from `ANDROID_ID` onto the Widevine root (tohu/docs/oracle-hardening.md, 2026-11-02; ANDROID ROOT CONVERSION PIN, MIGRATION-EXPIRES: 2027-02-01), and Linux and Windows from the machine identity onto the papers (docs/lifecycle.md, "The move to papers", 2026-11-08).
//! The old device key sponsors the new key into the fleet (the add is idempotent), the vault is re-homed entry by entry at the same addresses under the new secret, the new key countersigns the old key's departure, the old vault's files go, and the process starts again on the new root: Android exits and its service restarts it, a desktop re-execs its own image.
//! Nothing here reads a root itself: the selection at start (jni_android.rs `select_android_root`, fingerprint.rs `select_desktop_root`) read both and left what is owed in [`note_owed`].
//! The selection always prefers the new root's vault when it exists, so an interrupted move leaves the device running as the new device with whatever was carried; [`Owed::Cleanup`] then finishes the fleet half and removes the old vault, and the fleet refills the rest.
//! Logs carry BLAKE3 prefixes of device keys only, never a root.

use crate::network::fgtw::fleet::{self, DeviceSigner, FleetSigner, SigningBundle};
use std::sync::Mutex;

/// What the root selection at start found owed, for the session to settle. `legacy` and `new` are the two roots' raw bytes (the old one is `ANDROID_ID` or the machine identity, the new one Widevine or the papers).
pub enum Owed {
    /// Only a vault under the legacy root: this process runs as the legacy device; once the session is live, move everything to the new root.
    Convert { legacy: Vec<u8>, new: Vec<u8> },
    /// A vault under both roots: this process runs on the new root; the legacy device may still sit in the fleet and its vault still on disk.
    Cleanup { legacy: Vec<u8>, new: Vec<u8> },
}

static OWED: Mutex<Option<Owed>> = Mutex::new(None);

/// Desktop: the move is done and this process still runs on the legacy root; the UI thread re-execs the image on its next tick (the update path's re-exec, which flushes the open draft and the writers first). The session registers live in the runtime dir, not sealed to the root, so the new image resumes without the handle (Nick 2026-11-08).
#[cfg(any(target_os = "linux", target_os = "windows"))]
static REEXEC_OWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Parked by the worker once the new key is in the chain: the UI thread, which owns the sibling addresses, pushes the extended chain to every sibling and answers here, and only then does the worker carry on.
/// Without this the old device exited before any sibling heard the add, and the desktop took 82 minutes to find the new key at the seed, rejecting the phone's history requests until then (2026-11-02).
static CHAIN_PUSH: Mutex<Option<std::sync::mpsc::Sender<()>>> = Mutex::new(None);

/// The root selection hands over what it found; taken once by `Core::root_conversion_tick`.
pub fn note_owed(owed: Owed) {
    if let Ok(mut g) = OWED.lock() {
        *g = Some(owed);
    }
}

impl super::app_core::Core {
    /// On the status tick, once per process: when the session is live and the device vault is open, start whatever the root selection left owed.
    /// The edge is the first tick with a session and an open vault; nothing is timed.
    pub(super) fn root_conversion_tick(&mut self) {
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        if REEXEC_OWED.swap(false, std::sync::atomic::Ordering::AcqRel) {
            match std::env::current_exe() {
                Ok(exe) => {
                    crate::log("ROOT: moved; starting again on the papers (the session registers carry over: the desktop keeps them in RAM, not sealed to the root)");
                    self.update_reexec = Some(exe);
                }
                Err(e) => crate::logf!("ROOT: moved, but this image cannot find itself to start again ({}); the next launch runs on the papers", e),
            }
        }
        // The worker's one request of this thread: push the chain that now holds the new key to the siblings, then let it carry on.
        let parked = CHAIN_PUSH.lock().ok().and_then(|mut g| g.take());
        if let Some(done) = parked {
            self.fleet_chain_push(&[]);
            // The contacts too: a key move on a one-device fleet leaves no device they know to pong the new tip at them (field 2026-11-04).
            self.fleet_chain_push_to_contacts();
            self.fleet_chain_store();
            crate::log_err!(done.send(()), "the chain-push answer to the root conversion worker");
        }
        // A chain op made on this device (the self-sponsor's key move, a declare, a lock, a consented remove, a checkpoint: fleet::CHAIN_PUSH_OWED), taken once the session and a device to reach are in.
        if self.session.is_some() && !self.contacts.is_empty() && fleet::CHAIN_PUSH_OWED.swap(false, std::sync::atomic::Ordering::AcqRel) {
            crate::log("FLEET: a chain op made here goes to the siblings and every contact's devices");
            self.fleet_chain_push(&[]);
            self.fleet_chain_push_to_contacts();
            self.fleet_chain_store();
        }
        // The lattice key turned under a binding already signed (fleet::LATTICE_TURNED): the alias settles again, once the settle that may be running has landed, so the flag is never spent on a call that returns at once.
        if self.session.is_some() && self.alias_rx.is_none() && fleet::LATTICE_TURNED.swap(false, std::sync::atomic::Ordering::AcqRel) {
            self.spawn_alias_settle("this device's lattice key moved");
        }
        if self.root_conversion_started {
            return;
        }
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let (Some(ours), Some(hp)) = (self.device_signer(), self.our_handle_proof()) else {
            return;
        };
        if crate::storage::device_vault_if_open().is_none() {
            return;
        }
        let owed = OWED.lock().ok().and_then(|mut g| g.take());
        self.root_conversion_started = true;
        let Some(owed) = owed else {
            return;
        };
        let identity_seed = session.identity_seed;
        let spawned = std::thread::Builder::new()
            .name("root-conversion".into())
            .spawn(move || match owed {
                Owed::Convert { legacy, new } => convert(&ours, &identity_seed, &hp, &legacy, &new),
                Owed::Cleanup { legacy, new } => cleanup(&ours, &identity_seed, &hp, &legacy, &new),
            });
        if let Err(e) = spawned {
            crate::logf!("ROOT: the conversion worker could not start ({}); it is retried at the next start", e);
        }
    }
}

/// The attest found this desktop running as its machine key while the fleet's member is its papers key: the move was made once, and the papers' vault went (Leviathan, 2026-11-24: it ran as its retired key 90e571bf, and every attest asked to add it as a new device).
/// The fleet half is done already, so only the vault half runs, at the attest, with the roots the proof paid for: the machine key's vault is carried into a fresh vault under the papers, the machine key's vault goes thru kete, and the image starts again on the papers.
/// True when the move ran; false when this desktop owes no move, the chain does not name the papers key as a live member, the machine key is still a member (the ordinary move at the session handles that), or the carry failed.
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub fn move_onto_member_papers(chain: &fleet::MembershipBlob, identity_seed: &[u8; 32]) -> bool {
    let (legacy, new_root) = match OWED.lock().ok().as_deref() {
        Some(Some(Owed::Convert { legacy, new })) => (legacy.clone(), new.clone()),
        _ => return false,
    };
    let (old_pub, new_pub) = (pubkey_of(&signer_of(&legacy)), pubkey_of(&signer_of(&new_root)));
    let (Ok(members), Ok(locked)) = (chain.fold(), chain.locked_out()) else { return false };
    if !members.contains(&new_pub) || locked.contains(&new_pub) || members.contains(&old_pub) {
        return false;
    }
    crate::logf!("ROOT: this desktop runs as its machine key {}, and the fleet's member is its papers key {}: carrying the vault onto the papers and starting again there", crate::fp(&old_pub), crate::fp(&new_pub));
    let new_secret = tohu::device::device_secret_from(&new_root);
    let Some(old_vault) = crate::storage::device_vault() else {
        crate::log("ROOT: the device vault is not open; the move waits for the next attest");
        return false;
    };
    let carried = kete::FlatStorage::open_device_shared(crate::storage::APP, new_secret)
        .map_err(|e| e.to_string())
        .and_then(|v| v.set_identity(*identity_seed).map(|_| v).map_err(|e| e.to_string()))
        .and_then(|v| old_vault.rehome_into(&v).map_err(|e| e.to_string()));
    match carried {
        Ok(n) => crate::logf!("ROOT: vault carried: {} device-scope + {} identity-scope entries, {} left unopened", n.device, n.identity, n.unopened),
        Err(e) => {
            // A half-written vault under the papers would be selected first at the next start, so it goes now.
            crate::logf!("ROOT: the vault re-home failed ({}); the papers' vault is discarded and the attest asks again", e);
            crate::log_err!(kete::discard_device_vault(crate::storage::APP, &new_secret), "discarding the half-carried vault");
            return false;
        }
    }
    crate::log_err!(kete::discard_device_vault(crate::storage::APP, &tohu::device::device_secret_from(&legacy)), "discarding the machine key's vault");
    if let Ok(mut g) = OWED.lock() {
        *g = None;
    }
    REEXEC_OWED.store(true, std::sync::atomic::Ordering::Release);
    true
}

/// The signer a root derives: the PQ bundle, whose Ed25519 half is the device key.
fn signer_of(root: &[u8]) -> DeviceSigner {
    DeviceSigner::of(SigningBundle::derive(root))
}

fn pubkey_of(signer: &DeviceSigner) -> [u8; 32] {
    signer.keypair().public.to_bytes()
}

/// This process runs as the legacy device: carry the identity to the new root and start again on it.
fn convert(old: &DeviceSigner, identity_seed: &[u8; 32], hp: &[u8; 32], legacy: &[u8], new_root: &[u8]) {
    let new = signer_of(new_root);
    let (old_pub, new_pub) = (pubkey_of(old), pubkey_of(&new));
    crate::logf!("ROOT: moving device {} onto its new root as device {}", crate::fp(&old_pub), crate::fp(&new_pub));
    // 1. The old key sponsors the new key into the fleet; a crash after this and before the vault is carried lands back here, where the add is idempotent.
    let req = fleet::make_bind_request(&new, identity_seed, hp, &[0u8; 32]);
    if let Err(e) = fleet::bind_device_held(old, hp, &req) {
        crate::logf!("ROOT: the fleet add of the new device failed ({}); nothing moved, retried at the next start", e);
        return;
    }
    // The siblings hear the add now, from this device while it is still a member and still running: the UI thread pushes the chain on its next tick and answers; the seed mirror alone took the desktop 82 minutes to notice.
    // The new key needs its own wrap of the fleet key, or a wipe of this phone later strands the key with the roster, the backup and the profile behind it (Jeff, 2026-11-04: reinstalled after converting, no wrap for the new key, nothing to recover with).
    // Grown now, while the old key still signs; the fan-out is the fleet's own hand-off, so no sponsor's edge ever covers a self-sponsored move.
    match crate::storage::device_vault().and_then(|v| v.read_addr(&crate::storage::vault_key("fleet_key", identity_seed)).ok().flatten()).and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok()) {
        Some(held) => {
            // The fold minus the locked: a locked member never gets a wrap of the fleet key.
            let members = fleet::held_unlocked_members(hp);
            if members.is_empty() {
                crate::log("ROOT: the held chain folds to nobody — the fan-out is not grown here; the key sync at the next start grows it");
            } else {
                // The OLD device's full bundle, not its bare key: the installed signer is already the new root, so signer_for could not upgrade it, and a bare Ed25519 grow is below any promoted fleet's floor.
                match fleet::grow_fleet_wraps_as(hp, old, &held, &members, identity_seed) {
                    Ok(revision) => crate::logf!("ROOT: fan-out grown to revision {} — the new key holds its own wrap of the fleet key", revision),
                    Err(e) => crate::logf!("ROOT: fan-out grow failed ({}); the key sync at the next start grows it", e),
                }
            }
        }
        None => crate::log("ROOT: no fleet key in the vault — nothing to wrap for the new key; the key sync at the next start establishes one"),
    }
    let (pushed_tx, pushed_rx) = std::sync::mpsc::channel();
    if let Ok(mut g) = CHAIN_PUSH.lock() {
        *g = Some(pushed_tx);
    }
    if pushed_rx.recv().is_err() {
        crate::log("ROOT: the chain push never answered; the move is retried at the next start");
        return;
    }
    crate::log("ROOT: the extended chain went to the siblings");
    // 2. The vault, entry by entry, at the same addresses.
    let new_secret = tohu::device::device_secret_from(new_root);
    let Some(old_vault) = crate::storage::device_vault() else {
        crate::log("ROOT: the device vault is not open; retried at the next start");
        return;
    };
    let carried = kete::FlatStorage::open_device_shared(crate::storage::APP, new_secret)
        .map_err(|e| e.to_string())
        .and_then(|v| v.set_identity(*identity_seed).map(|_| v).map_err(|e| e.to_string()))
        .and_then(|v| old_vault.rehome_into(&v).map_err(|e| e.to_string()));
    match carried {
        Ok(n) => crate::logf!("ROOT: vault carried: {} device-scope + {} identity-scope entries, {} left unopened", n.device, n.identity, n.unopened),
        Err(e) => {
            // A half-written vault under the new root would be selected first at the next start, so it goes now and the next start lands back here.
            crate::logf!("ROOT: the vault re-home failed ({}); the new vault is discarded and the move is retried at the next start", e);
            crate::log_err!(kete::discard_device_vault(crate::storage::APP, &new_secret), "discarding the half-carried vault");
            return;
        }
    }
    // 3. The old device leaves, the new device countersigns: the bilateral removal with both halves on one device.
    depart_old(old, &new, hp);
    // 4. The old vault's files go; this process still holds them open and starts again in a moment.
    crate::log_err!(kete::discard_device_vault(crate::storage::APP, &tohu::device::device_secret_from(legacy)), "discarding the legacy vault");
    #[cfg(target_os = "android")]
    {
        // The boot capsule is sealed under the device secret, so the live session goes into a new one under the new root: a key move costs nobody the handle (Nick 2026-11-08: "it SHOULD not ask to re-attest, roll keys, then regenerate the boot capsule").
        match tohu::session().map(|s| tohu::set_session_under(&s, &new_secret)) {
            Some(Ok(())) => crate::log("ROOT: the session capsule is sealed under the new root; the next start resumes without the handle"),
            Some(Err(e)) => crate::logf!("ROOT: the session capsule could not be sealed under the new root ({}); the next start asks for the handle once", e),
            None => crate::log("ROOT: no live session to carry; the next start asks for the handle once"),
        }
        crate::log("ROOT: moved; exiting so the next start runs on the Widevine root");
        // The log batches in RAM and process::exit runs no destructor, so the lines above reach the disk here or never.
        crate::flush_log_buffer();
        std::process::exit(0);
    }
    // A desktop has no service to start it again: the UI thread re-execs the image, and the selection then finds only the papers' vault.
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    REEXEC_OWED.store(true, std::sync::atomic::Ordering::Release);
}

/// This process runs on the new root beside a leftover legacy vault: finish the fleet half and remove the vault.
fn cleanup(ours: &DeviceSigner, identity_seed: &[u8; 32], hp: &[u8; 32], legacy: &[u8], new_root: &[u8]) {
    let old = signer_of(legacy);
    let (old_pub, our_pub) = (pubkey_of(&old), pubkey_of(ours));
    if our_pub != pubkey_of(&signer_of(new_root)) {
        crate::log("ROOT: this process does not run as the new device; cleanup left for the next start");
        return;
    }
    crate::logf!("ROOT: finishing the move from device {} to device {}", crate::fp(&old_pub), crate::fp(&our_pub));
    // The add is idempotent, so a conversion interrupted before the new device was in the fleet is completed here by the legacy key, still readable until the pin goes.
    let req = fleet::make_bind_request(ours, identity_seed, hp, &[0u8; 32]);
    if let Err(e) = fleet::bind_device_held(&old, hp, &req) {
        crate::logf!("ROOT: the fleet add of this device failed ({}); retried at the next start", e);
        return;
    }
    depart_old(&old, ours, hp);
    crate::log_err!(kete::discard_device_vault(crate::storage::APP, &tohu::device::device_secret_from(legacy)), "discarding the legacy vault");
}

/// The old device's consent to leave, countersigned and published by the new device.
fn depart_old(old: &DeviceSigner, new: &DeviceSigner, hp: &[u8; 32]) {
    let t = vsf::eagle_time_oscillations();
    let consent = fgtw::protocol::depart_consent(old, hp, t);
    match fleet::depart_device_consented(new, hp, &pubkey_of(old), t, &consent) {
        Ok(()) => crate::logf!("ROOT: device {} left the fleet", crate::fp(&pubkey_of(old))),
        Err(e) => crate::logf!("ROOT: the old device's departure did not publish ({}); retried at the next start", e),
    }
}
