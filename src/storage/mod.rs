pub mod booted;
pub mod cloud;
pub mod contacts;
pub mod device_binding;
pub mod drafts;
pub mod fanout_pairs;
pub mod fleet_settings;
pub mod front;
pub mod friendship;
pub mod molecule;
pub mod record;
pub mod spool;
pub mod wrapped;

// The storage adapter (was `flat.rs`) now lives in the shared `kete` crate. Re-export its surface so existing call sites — `crate::storage::FlatStorage`, `StorageError`, `encrypt_bytes`/`decrypt_bytes` (used by cloud.rs) — keep resolving unchanged.
pub use kete::{decrypt_bytes, encrypt_bytes, App, FlatStorage, StorageError};

/// Photon's app namespace for kete. ONE directory, ONE casing (2026-08-20): everything lives under `photon/` — the vault ring joins the config dir the strays used to sprawl in, and the census goal is that ring being the only file there. `id` keeps the KDF contexts unchanged.
pub const APP: kete::App<'static> = kete::App {
    id: "photon",
    dir: "photon",
};

#[cfg(target_os = "android")]
pub use kete::{android_vault_dirs, device_vault_present, set_android_vault_dirs};

/// THE vault open — every runtime site (attest worker, launch, resume) comes thru here and nowhere else.
///
/// Opens the ONE device vault (named from the device secret alone, exists from first launch) and installs the session's vault seed as its identity (idempotent; a different identity is refused — one identity per device). No local import/migration layer: THE FLEET IS THE BACKUP — a fresh vault fills from chain replication + history sync, the same way any rejoining device does. The shared registry underneath means concurrent callers (resume path + attest worker) receive the SAME engine — a second independent engine racing the live one is the corruption class that bricked a field vault ("seal verification failed" on every subsequent open).
/// `key_root` is the identity's vault key root ([`vault_key_root`]): with the device's salt it makes Photon's domain key (kete `derive_domain_key`), which every identity-scope value seals under from 2026-12-01 (docs/global-vault.md "Per-domain separation"); the old values open thru kete's dated v0 fallback until [`spawn_domain_key_conversion`] has re-sealed them.
pub fn open_session_vault(
    identity_seed: [u8; 32],
    key_root: [u8; 32],
    device_secret: [u8; 32],
) -> Result<std::sync::Arc<FlatStorage>, StorageError> {
    install_device_secret(device_secret);
    let vault = device_vault().ok_or_else(|| StorageError::Vault("device vault unavailable".to_string()))?;
    // The salt (a chip round trip) before the identity is set: an identity write between the two would seal under the v0 key and never be re-sealed once the mark is there.
    let t_salt = std::time::Instant::now();
    let (salt, prior_salt) = vault_salt(&vault)?;
    crate::logf!("STORAGE: the vault's salt took {} ms", t_salt.elapsed().as_millis());
    vault.set_identity(identity_seed)?;
    vault.set_domain_key(kete::derive_domain_key(APP.id, &key_root, &salt))?;
    // The salt this vault sealed under before the chip's (the device-scope bytes of the first conversion): its values open under their key until the pass has re-sealed them.
    if let Some(prior) = prior_salt {
        vault.set_prior_domain_key(kete::derive_domain_key(APP.id, &key_root, &prior))?;
    }
    // The fast root of the 2026-12-01 build, with either salt: whatever a vault sealed under it re-seals under the true root (fast_root_v1 says until when).
    let fast = fast_root_v1(&identity_seed);
    vault.set_prior_domain_key(kete::derive_domain_key(APP.id, &fast, &salt))?;
    if let Some(prior) = prior_salt {
        vault.set_prior_domain_key(kete::derive_domain_key(APP.id, &fast, &prior))?;
    }
    // Blob addressing keys off the IDENTITY seed.
    blob_init_names(&identity_seed);
    Ok(vault)
}

/// Whether this process asks the security chip for the salt: tests turn it off ([`isolate_test_storage`]), so a test vault never defines an index or makes a key in the developer's chip.
static CHIP_SALT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Whether this process may ask the chip for the salt, or destroy it.
/// Never a development stand-in device (`PHOTON_FINGERPRINT`, network/fgtw/fingerprint.rs): the chip's salt is the machine's, shared with the real instance beside it, and a stand-in that was removed from its test identity would destroy the salt the real vault is sealed under.
fn chip_salt_asked() -> bool {
    #[cfg(feature = "development")]
    if std::env::var_os("PHOTON_FINGERPRINT").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    CHIP_SALT.load(std::sync::atomic::Ordering::Relaxed)
}

/// Where this device's vault salt is kept, as the last open in this process found it: the Vault page shows it (owner, 2026-12-24) and reads no vault to do so.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum SaltPlace {
    /// No vault has been opened by this process, or the platform keeps no salt (ferros, whose kernel keeps the vault).
    Unasked,
    /// The chip holds it, twice, and the vault is sealed under it.
    Chip,
    /// The chip made it this launch ([`CHIP_PROVES_FIRST`]); the vault stays on its device-scope salt until a later launch reads the same one.
    Trial,
    /// The vault's own device scope holds it: no chip answers this process.
    Vault,
    /// The vault was sealed under a salt nothing gives now.
    Unreadable,
}

static SALT_PLACE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(SaltPlace::Unasked as u8);

/// Where the salt is kept ([`SaltPlace`]); one atomic load, safe on the UI thread.
pub fn salt_place() -> SaltPlace {
    let seen = SALT_PLACE.load(std::sync::atomic::Ordering::Relaxed);
    [SaltPlace::Chip, SaltPlace::Trial, SaltPlace::Vault, SaltPlace::Unreadable].into_iter().find(|p| *p as u8 == seen).unwrap_or(SaltPlace::Unasked)
}

fn note_salt_place(place: SaltPlace) {
    SALT_PLACE.store(place as u8, std::sync::atomic::Ordering::Relaxed);
}

/// What holds the chip salt on this platform, a proper name shown as it is in every language.
pub fn salt_chip_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Secure Enclave, APFS"
    } else if cfg!(target_os = "android") {
        "Android Keystore"
    } else {
        "TPM"
    }
}

/// Set once the chip has answered (or refused) for this process: asking the chip costs a TPM round trip (about 100 ms on Windows), and every vault open would ask again.
static CHIP_SALT_SEEN: std::sync::Mutex<Option<Option<[u8; 32]>>> = std::sync::Mutex::new(None);

/// After the conversion re-seals the vault under the chip's salt, the device-scope salt it replaced is deleted; set by [`vault_salt`], read by [`spawn_domain_key_conversion`].
static DEVICE_SALT_RETIRES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Where the chip salt's record is kept in the vault's device scope: the salt's mark and one wrap per copy (tohu `device::SaltKept`), each its own 32-byte entry like the device-scope salt before them.
const SALT_MARK: &str = "vault/salt_mark";
const SALT_WRAPS: [&str; 2] = ["vault/salt_wrap_first", "vault/salt_wrap_second"];
/// The mark of a chip salt still on trial ([`CHIP_PROVES_FIRST`]): what the chip gave at one launch, to be matched by a later one before any value is sealed under it.
const SALT_TRIAL: &str = "vault/salt_trial";

/// Whether this platform's chip must give the same salt in two separate launches before the vault moves onto it.
/// True on Android (Keystore keys), whose form has never run against a real chip (2026-12-22): a chip whose answer differed from one launch to the next would, once the device-scope salt was deleted, leave a vault nothing opens.
/// So the first launch makes the keys and keeps the salt's mark as a trial while the vault stays on its device-scope salt; a later launch that reads a salt of that mark has the proof, and the move happens then.
/// True on macOS too (two APFS volumes, tohu `device::apfs`): the volumes were measured by a probe on one Mac (2026-12-22), and this path has not opened a vault on one.
/// Linux and Windows were measured on real chips (2026-12-02) and move at the first ask.
const CHIP_PROVES_FIRST: bool = cfg!(any(target_os = "android", target_os = "macos"));

/// The chip-held salt where a chip answers this process (tohu `device::chip_salt_kept`: two NV indexes on Linux, two Platform Crypto Provider keys on Windows, two Android Keystore keys, two APFS volumes on an Apple silicon Mac), None elsewhere, once per process.
/// The chip keeps it twice (owner, 2026-12-22): a copy found lost or damaged is made again from the other in the same ask, told apart by the mark kept here, and the line below says so.
fn chip_salt(vault: &FlatStorage) -> Option<[u8; 32]> {
    if !chip_salt_asked() {
        return None;
    }
    if let Some(seen) = CHIP_SALT_SEEN.lock().ok().and_then(|g| *g) {
        return seen;
    }
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "android", target_os = "macos"))]
    let answer = {
        // WHY try_from: the entry is read from disk, and one of another length is no mark and no wrap.
        let entry = |name: &str| vault.read_device(name).ok().flatten().and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok());
        // An absent wrap is zeros: Linux's copies hold the salt itself, and a device of before the second copy has no wrap for the first.
        let wraps = || SALT_WRAPS.map(|name| entry(name).unwrap_or([0u8; 32]));
        let proven = entry(SALT_MARK).map(|mark| tohu::device::SaltKept { mark, wraps: wraps() });
        // The trial's mark stands in for the proven one until a launch matches it.
        let trial = entry(SALT_TRIAL).filter(|_| CHIP_PROVES_FIRST && proven.is_none()).map(|mark| tohu::device::SaltKept { mark, wraps: wraps() });
        let on_trial = CHIP_PROVES_FIRST && proven.is_none();
        let kept = proven.or(trial);
        match tohu::device::chip_salt_kept(kept.as_ref()) {
            // First launch of the trial: the keys are made and the mark kept; the vault stays on its device-scope salt.
            Ok(got) if on_trial && trial.is_none() => {
                crate::log_err!(vault.write_device(SALT_TRIAL, &got.kept.mark), "STORAGE: the chip salt's trial mark");
                for copy in 0..SALT_WRAPS.len() {
                    crate::log_err!(vault.write_device(SALT_WRAPS[copy], &got.kept.wraps[copy]), "STORAGE: a chip salt wrap");
                }
                crate::logf!("STORAGE: the chip made a salt (copies made: first {}, second {}); the vault moves onto it once a later launch reads the same one", got.good[0] || got.mended[0], got.good[1] || got.mended[1]);
                note_salt_place(SaltPlace::Trial);
                None
            }
            Ok(got) => {
                if on_trial {
                    // A later launch read a salt of the trial's mark: the chip answers the same across launches, and the mark is the vault's from here.
                    crate::log_err!(vault.write_device(SALT_MARK, &got.kept.mark), "STORAGE: the chip salt's mark");
                    crate::log_err!(vault.delete_device(SALT_TRIAL), "STORAGE: the chip salt's trial mark");
                    crate::log("STORAGE: the chip gave the same salt in a second launch; the vault moves onto it");
                }
                if got.good != [true, true] {
                    crate::logf!("STORAGE: the chip's salt read from {} of its 2 copies (first {}, second {}); made again: first {}, second {}", got.good.iter().filter(|g| **g).count(), got.good[0], got.good[1], got.mended[0], got.mended[1]);
                }
                if let Some(e) = &got.fault {
                    crate::logf!("STORAGE: a copy of the chip's salt was not made again ({}); the next launch tries again", e);
                }
                if kept != Some(got.kept) {
                    // The mark first: wraps without a mark would be read as a device of before the second copy, whose first copy is the salt itself.
                    crate::log_err!(vault.write_device(SALT_MARK, &got.kept.mark), "STORAGE: the chip salt's mark");
                    for copy in 0..SALT_WRAPS.len() {
                        if kept.map(|k| k.wraps[copy]).unwrap_or([0u8; 32]) != got.kept.wraps[copy] {
                            crate::log_err!(vault.write_device(SALT_WRAPS[copy], &got.kept.wraps[copy]), "STORAGE: a chip salt wrap");
                        }
                    }
                }
                Some(got.salt)
            }
            // The trial failed: the chip did not give the salt it gave before, so nothing was ever sealed under it and the vault stays where it is. The trial's mark goes, and the next launch starts another.
            Err(e) if on_trial && trial.is_some() => {
                crate::log_err!(vault.delete_device(SALT_TRIAL), "STORAGE: the chip salt's trial mark");
                crate::logf!("STORAGE: the chip did not give in this launch the salt it gave in the last ({}); the vault's salt stays in the device scope", e);
                None
            }
            Err(e) => {
                crate::logf!("STORAGE: no chip-held salt for this process ({}); {}", e, if kept.is_some() { "this vault's salt was the chip's, so nothing opens until it answers" } else { "the vault's salt stays in the device scope" });
                None
            }
        }
    };
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "android", target_os = "macos")))]
    let answer: Option<[u8; 32]> = {
        let _ = vault;
        None
    };
    if let Ok(mut g) = CHIP_SALT_SEEN.lock() {
        *g = Some(answer);
    }
    answer
}

/// The device's vault salt and, when it has just moved, the salt it replaces (the 2026-11-24 decision): the chip's where a chip answers, else 32 random bytes minted once in the vault's device scope.
/// A device-scope salt beside a chip that now answers is the first conversion's (2026-12-01); its values re-seal under the chip's and the entry is then deleted, so from there the shred is one chip call ([`retire_and_discard_device_vault`]).
fn vault_salt(vault: &FlatStorage) -> Result<([u8; 32], Option<[u8; 32]>), StorageError> {
    let device = vault.read_device("vault/salt")?.and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok());
    if let Some(chip) = chip_salt(vault) {
        let prior = device.filter(|d| *d != chip);
        if prior.is_some() {
            DEVICE_SALT_RETIRES.store(true, std::sync::atomic::Ordering::Relaxed);
            crate::log("STORAGE: the vault's salt moves into the chip; its values re-seal behind the attest and the device-scope salt goes after");
        }
        note_salt_place(SaltPlace::Chip);
        return Ok((chip, prior));
    }
    // A salt on trial in the chip stays said as that: the device-scope salt under the vault is the state before the move.
    let device_place = if salt_place() == SaltPlace::Trial { SaltPlace::Trial } else { SaltPlace::Vault };
    if let Some(salt) = device {
        note_salt_place(device_place);
        return Ok((salt, None));
    }
    // A vault already sealed under a salt (the conversion's mark is there) that now has neither: the chip stopped answering after the device-scope salt moved into it (a TPM cleared, a Windows reset, the device node's permissions). A salt minted here would open nothing, and the loaders would write empty lists over the sealed ones (the review of 2026-12-02), so the open refuses and the red banner says so; the chip answering again opens the vault as before.
    // The chip salt's mark says the same of a vault that took the chip's salt from its first open and so never converted.
    if vault.read_device("vault/domain_keys")?.is_some() || vault.read_device(SALT_MARK)?.is_some() {
        crate::log("STORAGE: the vault's salt is unreadable — the security chip does not answer and the device scope holds none; nothing opens until it does");
        flag_vault_data_lost();
        note_salt_place(SaltPlace::Unreadable);
        return Err(StorageError::Vault("the vault's salt is unreadable: the security chip does not answer and the device scope holds none".to_string()));
    }
    let mut salt = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut salt);
    vault.write_device("vault/salt", &salt)?;
    crate::log("STORAGE: the vault's salt minted (device scope)");
    note_salt_place(device_place);
    Ok((salt, None))
}

/// The vault opened for PhotonKeys with no identity seed (the alias's messenger root): on ferros the device vault as the kernel's vault keeps it, with the root set as its identity for the addresses and the blob names and nothing else; no salt, no domain key and no key root, since kete seals nothing there ([`device_vault`]).
/// The key root's stretch was 7759 ms of every launch on the production Pro (2026-12-10), there being no session capsule on ferros to carry it.
/// Anywhere else it is [`open_session_vault`] under the root's own key root.
pub fn open_alias_vault(root: [u8; 32], device_secret: [u8; 32]) -> Result<std::sync::Arc<FlatStorage>, StorageError> {
    #[cfg(target_os = "ferros")]
    {
        install_device_secret(device_secret);
        let vault = device_vault().ok_or_else(|| StorageError::Vault("device vault unavailable".to_string()))?;
        vault.set_identity(root)?;
        blob_init_names(&root);
        Ok(vault)
    }
    #[cfg(not(target_os = "ferros"))]
    open_session_vault(root, vault_key_root(&root), device_secret)
}

/// ferros, once per domain: the entries a Photon before 2026-12-10 kept there under kete's own seals, which this build derives no key for, are discarded, and the mark that says the domain holds plain values is written.
/// Dropped, never read (AGENT.md: a retired encoding's reader dies the same day): read as plain values they would be noise in every reader. The owner unstowed Photon from every ferros device before this build (2026-12-10), and a Photon fills from its person's other devices.
#[cfg(target_os = "ferros")]
fn discard_sealed_entries(vault: &FlatStorage) {
    const MARK: &str = "vault/unsealed";
    match vault.read_device(MARK) {
        Ok(Some(_)) => return,
        Ok(None) => {}
        Err(e) => {
            crate::logf!("STORAGE: the unsealed mark did not read ({}); nothing discarded", e);
            return;
        }
    }
    let addrs = match vault.live_addrs() {
        Ok(a) => a,
        Err(e) => {
            crate::logf!("STORAGE: the domain's entries did not list ({}); nothing discarded, no mark written", e);
            return;
        }
    };
    if !addrs.is_empty() {
        if let Err(e) = vault.delete_addr_batch(&addrs) {
            crate::logf!("STORAGE: the entries sealed by an older Photon were not discarded ({}); no mark written", e);
            return;
        }
        crate::logf!("STORAGE: {} entries sealed by an older Photon discarded; the domain holds plain values from here", addrs.len());
    }
    // One byte, set: an empty value and an absent one are not told apart by every store.
    crate::log_err!(vault.write_device(MARK, &[1]), "STORAGE: the unsealed mark");
}

/// The one vault key root this process has stretched, beside the identity seed it came from.
static ROOT: std::sync::Mutex<Option<([u8; 32], [u8; 32])>> = std::sync::Mutex::new(None);

/// The cached root let go: a handle refused on this device leaves no key material behind it.
pub fn forget_vault_key_root() {
    if let Ok(mut g) = ROOT.lock() {
        *g = None;
    }
}

/// The identity's VAULT KEY ROOT (the audit's CSTV-02, built 2026-12-01): the memory-hard stretch (ihi::handle_proof, the handle proof's own primitive, about a second) of a derivation of the identity seed, so the vault's keys cannot be reached from a guessed handle at the speed of a hash.
/// Computed once per process (the cache below) and carried in the session capsule's `vault_seed` slot, so a resume skips the stretch; the public handle proof is the same primitive over a DIFFERENT input, so neither gives the other away.
pub fn vault_key_root(identity_seed: &[u8; 32]) -> [u8; 32] {
    if let Some((seed, root)) = ROOT.lock().ok().and_then(|g| *g) {
        if seed == *identity_seed {
            return root;
        }
    }
    let t = std::time::Instant::now();
    // ihi::handle_proof is the memory-hard stretch (a 24 MB scratch, about a second); ihi::spaghettify, which the first build here used by mistake, is the fast chaos amplifier under it and took 0 ms (2026-12-02).
    let root = *ihi::handle_proof(&blake3::Hash::from(blake3::derive_key("photon vault key root v2", identity_seed))).as_bytes();
    crate::logf!("STORAGE: the vault key root took {} ms", t.elapsed().as_millis());
    if let Ok(mut g) = ROOT.lock() {
        *g = Some((*identity_seed, root));
    }
    root
}

/// The root the build of 2026-12-01 derived, the fast hash by mistake: told apart in a capsule and used as a prior domain key so the one desktop that converted under it re-seals under the true root.
/// FAST ROOT, MIGRATION-EXPIRES: 2027-03-01: no build after 2026-12-02 writes this root anywhere; from the date the capsule check and the prior go.
fn fast_root_v1(identity_seed: &[u8; 32]) -> [u8; 32] {
    ihi::spaghettify(&blake3::derive_key("photon vault key root v1", identity_seed))
}

/// The key root a session carries, or computes when its capsule is from before the root was kept there.
/// OLD CAPSULE, MIGRATION-EXPIRES: 2027-03-01: a capsule written before 2026-12-01 holds the identity seed in its `vault_seed` slot; it is told apart by that equality, the root is computed and the caller rewrites the capsule. From the date every capsule carries the root and this reads the slot alone.
pub fn session_key_root(s: &tohu::SessionIdentity) -> [u8; 32] {
    key_root_for(&s.identity_seed, &s.vault_seed)
}

/// [`session_key_root`] over the two slots.
pub fn key_root_for(identity_seed: &[u8; 32], capsule_vault_seed: &[u8; 32]) -> [u8; 32] {
    if capsule_vault_seed != identity_seed && *capsule_vault_seed != fast_root_v1(identity_seed) {
        // The capsule's root is the stretch's own answer, so whoever asks for it later in this process (the fleet chain's open, the attest) is spared the stretch: it ran again after every launch, two to four seconds of a core beside the row load (2026-12-27).
        if let Ok(mut g) = ROOT.lock() {
            *g = Some((*identity_seed, *capsule_vault_seed));
        }
        return *capsule_vault_seed;
    }
    vault_key_root(identity_seed)
}

/// THE DOMAIN-KEY CONVERSION, off the UI thread, once per domain key: every value still under the v0 key is re-sealed under the domain key in place (kete `convert_to_domain_keys`), and the device scope remembers the key it was done for, so a later launch skips the walk. A vault of attachments takes a while, so it runs behind the attest, never in it.
/// Called from the UI thread at the edge the rows have loaded (resume and attest alike): every vault call here is inside the thread, so the caller never waits on the librarian, and the pass never competes with the first Ready screen (2026-12-02: started at the vault open it held the rows a minute behind its commits).
pub fn spawn_domain_key_conversion(vault: std::sync::Arc<FlatStorage>) {
    let Some(dk) = vault.domain_key() else {
        return;
    };
    // Once per domain key per process: the resume reaches the rows-loaded edge from two places (launch.rs and the resume thread's finish), and a second walk would decrypt the whole vault again to find everything already sealed.
    static STARTED: std::sync::Mutex<Option<[u8; 32]>> = std::sync::Mutex::new(None);
    let mark = blake3::hash(&dk);
    if let Ok(mut g) = STARTED.lock() {
        if *g == Some(*mark.as_bytes()) {
            return;
        }
        *g = Some(*mark.as_bytes());
    }
    let spawned = std::thread::Builder::new().name("vault-rekey".into()).spawn(move || {
        if vault.read_device("vault/domain_keys").ok().flatten().is_some_and(|m| m.as_slice() == mark.as_bytes()) {
            return;
        }
        let t = std::time::Instant::now();
        match vault.convert_to_domain_keys() {
            Ok(done) => {
                crate::logf!(
                    "STORAGE: the vault's values sealed under the domain key — {} re-sealed, {} already, {} device-scope, {} unopened, in {} ms",
                    done.resealed,
                    done.already,
                    done.device,
                    done.unopened,
                    t.elapsed().as_millis()
                );
                // The mark says every value is under this key: a value no key here opened (unopened) is not, so the mark waits and the next launch walks again; a pass that opened nothing at all is the red banner, the vault is unreadable here.
                if done.unopened > 0 {
                    crate::logf!("STORAGE: {} value(s) opened under no key this device holds — the conversion's mark waits for a walk that opens them all", done.unopened);
                    if done.resealed == 0 && done.already == 0 {
                        flag_vault_data_lost();
                    }
                    return;
                }
                crate::log_err!(vault.write_device("vault/domain_keys", mark.as_bytes()), "STORAGE: the domain-key conversion's mark");
                // The salt moved into the chip and every value is under its key now: the device-scope salt has nothing left to open and goes.
                if DEVICE_SALT_RETIRES.swap(false, std::sync::atomic::Ordering::Relaxed) {
                    match vault.delete_device("vault/salt") {
                        Ok(()) => crate::log("STORAGE: the device-scope salt deleted; the chip holds the only salt"),
                        Err(e) => crate::logf!("STORAGE: the device-scope salt could not be deleted ({}); it goes at the next launch", e),
                    }
                }
            }
            Err(e) => crate::logf!("STORAGE: the domain-key conversion stopped ({}); it runs again at the next launch", e),
        }
    });
    crate::log_err!(spawned.map(|_| ()), "STORAGE: the domain-key conversion thread");
}

/// The resolved device secret — installed by driver init / open_session_vault / the Android JNI wiring (all hand in the same fingerprint-deterministic bytes) and self-derived on desktop when a pre-init caller (main's CLI toggles, early widget state) needs the device vault first. A Mutex, not a OnceLock, so tests can rebind — at runtime every writer carries identical bytes.
static DEVICE_SECRET: std::sync::Mutex<Option<[u8; 32]>> = std::sync::Mutex::new(None);

/// Install the device secret (from the resolved device keypair).
pub fn install_device_secret(secret: [u8; 32]) {
    // The static never moves, so it is pinned out of swap the first time it holds the secret (CSTV-08).
    static PINNED: std::sync::Once = std::sync::Once::new();
    PINNED.call_once(|| crate::crypto::pin_in_ram("the device secret", &DEVICE_SECRET));
    let fresh = match DEVICE_SECRET.lock() {
        Ok(mut g) => {
            let fresh = *g != Some(secret);
            *g = Some(secret);
            fresh
        }
        Err(_) => false,
    };
    // The vault's first open belongs to a worker, started the moment the secret is known (2026-12-08, a tester's phone: the two copies had diverged, the first open copied 353 MB between them inside the launch screen's draw, and the screen froze 15 s and then 10 s).
    // Not under test: a test opens, retires and discards vaults in its own order, and a worker opening behind it would put a discarded ring back.
    #[cfg(not(test))]
    if fresh {
        let spawned = std::thread::Builder::new().name("vault-open".into()).spawn(read_launch_facts);
        crate::log_err!(spawned, "STORAGE: the vault-open worker's thread");
    }
    #[cfg(test)]
    let _ = fresh;
}

/// What the screen shows about this device before anyone is attested, read from the device vault by a worker and held here so a draw never opens or waits on the vault: 0 not read yet, 1 no, 2 yes.
static LAUNCH_BOUND: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static LAUNCH_UNATTENDED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static LAUNCH_BACKGROUND: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// The UI's wake for the moment the facts land; unset on Android, whose Choreographer ticks regardless.
static LAUNCH_FACTS_WAKE: std::sync::Mutex<Option<Box<dyn Fn() + Send>>> = std::sync::Mutex::new(None);

pub(crate) const UNATTENDED_FLAG: &str = "flags/unattended_reboot";

fn fact(v: bool) -> u8 {
    1 + v as u8
}

fn read_fact(a: &std::sync::atomic::AtomicU8) -> Option<bool> {
    match a.load(std::sync::atomic::Ordering::Acquire) {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

/// Does this device already carry an identity? `None` until the vault's first open has read it.
pub fn launch_bound() -> Option<bool> {
    read_fact(&LAUNCH_BOUND)
}

/// Is auto-attest on reboot armed? `None` until the vault's first open has read it.
pub fn launch_unattended() -> Option<bool> {
    read_fact(&LAUNCH_UNATTENDED)
}

/// Does this person want Photon resident in the background (on unless they turned it off)? `None` until the vault's first open has read it.
/// Until 2026-12-27 the app's constructor read it from the vault itself, so the window waited for the vault's open and its mirrors' resync: a tenth to seven tenths of a second before anything was on the screen.
pub fn launch_background() -> Option<bool> {
    read_fact(&LAUNCH_BACKGROUND)
}

pub(crate) fn note_launch_bound(bound: bool) {
    LAUNCH_BOUND.store(fact(bound), std::sync::atomic::Ordering::Release);
}

/// The UI names how it is woken when the facts land; called at once if they already have.
pub fn on_launch_facts(wake: Box<dyn Fn() + Send>) {
    if launch_bound().is_some() {
        wake();
    }
    if let Ok(mut g) = LAUNCH_FACTS_WAKE.lock() {
        *g = Some(wake);
    }
}

/// The app's launch holds the vault's walk until the resume's reads are in hand (kete::hold_walks has the measurements); a tool that opens the vault never calls this and walks at once, as before.
pub fn hold_vault_walk() {
    #[cfg(not(target_os = "ferros"))]
    kete::hold_walks();
}

/// The vault-open worker: opens the device vault (and heals its mirrors, however long that takes), reads the two facts, and wakes the screen.
fn read_launch_facts() {
    let t0 = std::time::Instant::now();
    let bound = device_binding::binding().is_some();
    let unattended = device_flag(UNATTENDED_FLAG);
    LAUNCH_UNATTENDED.store(fact(unattended), std::sync::atomic::Ordering::Release);
    #[cfg(not(target_os = "android"))]
    {
        LAUNCH_BACKGROUND.store(fact(crate::platform::autostart::background_desired()), std::sync::atomic::Ordering::Release);
        // The login item, written here where the vault is already open (it reads the same flag).
        crate::platform::autostart::ensure_enrolled();
    }
    note_launch_bound(bound);
    // No session: nothing reads this vault until someone attests, so its walk (held by the app's launch) goes now.
    #[cfg(not(target_os = "ferros"))]
    if tohu::session().is_none() {
        if let Some(v) = device_vault_if_open() {
            v.walk();
        }
    }
    crate::logf!("STORAGE: the device vault's first open and the launch facts took {} ms off the UI thread", t0.elapsed().as_millis() as u64);
    if let Ok(g) = LAUNCH_FACTS_WAKE.lock() {
        if let Some(wake) = g.as_ref() {
            wake();
        }
    }
}

fn resolved_device_secret() -> Option<[u8; 32]> {
    if let Ok(g) = DEVICE_SECRET.lock() {
        if let Some(s) = *g {
            return Some(s);
        }
    }
    // Desktop self-derivation; Android has no in-Rust fingerprint oracle (Build.FINGERPRINT lives Java-side), so a pre-install caller there gets None and the feature reads its default.
    #[cfg(not(target_os = "android"))]
    {
        let fp = crate::network::fgtw::get_machine_fingerprint().ok()?;
        let kp = crate::network::fgtw::derive_device_keypair(&fp);
        let s = *kp.secret.as_bytes();
        install_device_secret(s);
        return Some(s);
    }
    #[cfg(target_os = "android")]
    None
}

/// THE process-wide device vault, pre-identity: open from the device secret alone, from first launch, before any handle is typed. This is where the pre-attest state lives (D2 binding, opt-in flags, reboot capsule) — Nick's key model: entries are hash(thing|device) here and hash(thing|device|person) once attested (the identity scope on the same vault, unlocked by open_session_vault). First open runs the census sweep.
/// The cache is SECRET-KEYED, not first-open-wins: a rebound secret (tests; never runtime) re-resolves instead of silently serving the old vault. kete's shared-engine registry does the real dedup underneath.
static DEVICE_VAULT: std::sync::Mutex<Option<([u8; 32], std::sync::Arc<FlatStorage>)>> =
    std::sync::Mutex::new(None);

/// The device vault if it is ALREADY open — never opens one, never waits on an open in progress. The UI thread's per-tick callers (the orphan-wave sweep, the reboot capsule) must use this: `device_vault()` holds the registry mutex across the whole open, and a tick that asked while the vault-open worker was inside it blocked for the full open (field 2026-09-12: "Input dispatching timed out — waited 5003 ms", main in lock_contended under status::check_status_updates, the ANR nag back one build after the open moved off the UI thread).
/// The Settings Vault page's snapshot: the manifestus engine's physique plus kete's health verdicts. Read OFF the UI thread (the librarian answers from RAM, but its mailbox queues behind any commit in flight — a 5 s fsync would become a 5 s hang).
pub struct VaultStatsView {
    pub engine: manifestus::VaultStats,
    pub repaired: usize,
    pub degraded: bool,
}

/// The volume the vault lives on: (bytes free to us, bytes total). Worker-thread only (a filesystem call). None when the directory or the call is unavailable.
pub fn vault_volume_space() -> Option<(u64, u64)> {
    #[cfg(target_os = "android")]
    let dir = std::path::PathBuf::from(android_vault_dirs()?.0);
    #[cfg(target_os = "ferros")]
    let dir: std::path::PathBuf = return None;
    #[cfg(not(any(target_os = "android", target_os = "ferros")))]
    let dir = dirs::config_dir()?;
    volume_space(&dir)
}

#[cfg(unix)]
fn volume_space(dir: &std::path::Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a NUL-terminated path and a zeroed out-struct the call fills.
    if unsafe { libc::statvfs(path.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let unit = if s.f_frsize > 0 { s.f_frsize as u64 } else { s.f_bsize as u64 };
    Some((s.f_bavail as u64 * unit, s.f_blocks as u64 * unit))
}

#[cfg(windows)]
fn volume_space(dir: &std::path::Path) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let (mut avail, mut total) = (0u64, 0u64);
    // SAFETY: a NUL-terminated wide path and two out-params the call fills.
    unsafe { windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(windows::core::PCWSTR(wide.as_ptr()), Some(&mut avail as *mut u64), Some(&mut total as *mut u64), None) }.ok()?;
    Some((avail, total))
}

#[cfg(not(any(unix, windows)))]
fn volume_space(_dir: &std::path::Path) -> Option<(u64, u64)> {
    None
}

/// Snapshot the device vault's stats, or None while the vault isn't open. Worker-thread only (see VaultStatsView).
pub fn vault_stats_view() -> Option<VaultStatsView> {
    let v = device_vault_if_open()?;
    let engine = v.vault_stats().ok()?;
    Some(VaultStatsView { engine, repaired: v.repaired_lost_values(), degraded: v.degraded() })
}

pub fn device_vault_if_open() -> Option<std::sync::Arc<FlatStorage>> {
    let secret = resolved_device_secret()?;
    let g = DEVICE_VAULT.try_lock().ok()?;
    match g.as_ref() {
        Some((s, v)) if *s == secret => Some(v.clone()),
        _ => None,
    }
}

pub fn device_vault() -> Option<std::sync::Arc<FlatStorage>> {
    let secret = resolved_device_secret()?;
    let mut g = DEVICE_VAULT.lock().ok()?;
    if let Some((s, v)) = g.as_ref() {
        if *s == secret {
            return Some(v.clone());
        }
    }
    // ferros: the vault process already seals Photon's domain apart from every other kist's, under a key the kernel derives for Photon on this device (ferros VAULT-OUT.md), so kete adds no seal of its own there (owner, 2026-12-10: "Drop it and use the vault proper!").
    #[cfg(target_os = "ferros")]
    let opened = FlatStorage::open_device_shared_unsealed(APP, secret);
    #[cfg(not(target_os = "ferros"))]
    let opened = FlatStorage::open_device_shared(APP, secret);
    match opened {
        Ok(v) => {
            #[cfg(target_os = "ferros")]
            discard_sealed_entries(&v);
            // A repair-open that pruned values booted the vault but LOST data — a severity above degraded (mirror healing loses nothing; a pruned pointer is a value gone). The red banner, not the amber one.
            if v.repaired_lost_values() > 0 {
                crate::logf!("STORAGE: device vault opened via repair — {} value(s) lost to pruned dangling pointers (identities in the kete log lines above)", v.repaired_lost_values());
                flag_vault_data_lost();
            }
            census_sweep(&secret);
            *g = Some((secret, v.clone()));
            Some(v)
        }
        Err(e) => {
            crate::logf!("STORAGE: device vault open failed: {}", e);
            // No vault at all: nothing loads and nothing persists — the WORST storage state, same red banner as data loss.
            flag_vault_data_lost();
            None
        }
    }
}

/// Retire the device vault before its files go (a wipe, a release): DEVICE_VAULT is emptied and the engine retired, so every Arc still held anywhere errs instead of writing into deleted files, and the next `device_vault()` opens a fresh vault that takes whichever identity attests next.
/// Then the ring files are discarded thru kete. Returns whether a vault was discarded; an error names the file that survived.
/// Off the UI thread (the Security-page wipe runs it on its device-wipe worker): the retire waits for the commit in flight.
pub fn retire_and_discard_device_vault() -> Result<bool, String> {
    let held = DEVICE_VAULT.lock().map_err(|_| "the device vault lock is poisoned".to_string())?.take();
    // A wiped device carries no identity and arms nothing.
    note_launch_bound(false);
    LAUNCH_UNATTENDED.store(fact(false), std::sync::atomic::Ordering::Release);
    let secret = match held {
        Some((secret, v)) => {
            v.retire();
            Some(secret)
        }
        None => resolved_device_secret(),
    };
    let Some(secret) = secret else {
        return Ok(false);
    };
    #[cfg(not(target_os = "ferros"))]
    {
        // THE SHRED IS THE SALT (owner 2026-11-24): the chip's salt destroyed first, so every value sealed under it is dead whatever the flash keeps of the files discarded next.
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "android", target_os = "macos"))]
        if chip_salt_asked() {
            match tohu::device::chip_salt_destroy() {
                Ok(()) => crate::log("STORAGE: the chip's salt destroyed"),
                Err(e) => crate::logf!("STORAGE: the chip's salt was not destroyed ({}); a chip that held none answers so too", e),
            }
            if let Ok(mut g) = CHIP_SALT_SEEN.lock() {
                *g = None;
            }
        }
        let present = kete::device_vault_present(APP, &secret);
        kete::discard_device_vault(APP, &secret).map_err(|e| format!("discarding the device vault: {e}"))?;
        Ok(present)
    }
    // On ferros the vault is the kernel's scope; retiring the engine is all this process can do.
    #[cfg(target_os = "ferros")]
    {
        let _ = secret;
        Ok(false)
    }
}

/// Cross-thread storage-failure latch: writer threads and open paths set it, the UI tick mirrors it into `vault_degraded` (the amber banner). Born of the 2026-08-24 zombie boots — a vault-open death and 1,276 fence errors ran for hours as log lines while the screen claimed all was well. Sticky for the session by design: a vault that failed once is a vault to distrust until relaunch.
static VAULT_SICK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The severity above sick (split 2026-09-03 — Emma's benign one-shot mirror hiccup and Leviathan's 43 lost values wore the SAME banner): values are gone, or no vault opened at all. Amber says "distrust and relaunch"; red says "something you had is not coming back from this device".
static VAULT_LOST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn flag_vault_sick() {
    VAULT_SICK.store(true, std::sync::atomic::Ordering::Relaxed);
}
/// The recovery edge (2026-09-08): a persist that SUCCEEDS after an earlier failure clears the latch. Returns whether it was set — the caller logs "recovered" exactly once per episode. Before this the amber banner outlived every self-healed hiccup until a restart (Nick's phone: three refused stores in six seconds, then a clean session, banner for the day).
pub fn clear_vault_sick() -> bool {
    VAULT_SICK.swap(false, std::sync::atomic::Ordering::Relaxed)
}

pub fn vault_sick() -> bool {
    VAULT_SICK.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn flag_vault_data_lost() {
    VAULT_LOST.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub fn vault_data_lost() -> bool {
    VAULT_LOST.load(std::sync::atomic::Ordering::Relaxed)
}

/// A device-scope boolean flag (opt-ins/vetoes that used to be marker FILES). Present = true, absent = false; the caller owns the default polarity.
pub fn device_flag(key: &str) -> bool {
    device_vault().map_or(false, |v| matches!(v.read_device(key), Ok(Some(_))))
}

/// Write (`true`) or delete (`false`) a device-scope flag entry.
pub fn set_device_flag(key: &str, on: bool) {
    let Some(v) = device_vault() else { return };
    let r = if on { v.write_device(key, &[1u8]) } else { v.delete_device(key) };
    if let Err(e) = r {
        crate::logf!("STORAGE: device flag {} write failed: {}", key, e);
    } else if key == UNATTENDED_FLAG {
        LAUNCH_UNATTENDED.store(fact(on), std::sync::atomic::Ordering::Release);
    }
}

/// A second ring the desktop census keeps beside the running root's: the other root of a device mid-move between its machine identity and its papers (fgtw/fingerprint.rs `select_desktop_root`), so only the move discards a ring, never the census.
/// DESKTOP ROOT CONVERSION PIN, MIGRATION-EXPIRES: 2027-02-01.
#[cfg(not(target_os = "android"))]
static CENSUS_ALSO_KEEP: std::sync::Mutex<Option<[u8; 32]>> = std::sync::Mutex::new(None);

/// Name the other root's device secret whose ring the census keeps; set once by the root selection, before the vault opens.
#[cfg(not(target_os = "android"))]
pub fn census_also_keep(device_secret: [u8; 32]) {
    if let Ok(mut g) = CENSUS_ALSO_KEEP.lock() {
        *g = Some(device_secret);
    }
}

/// THE CENSUS (Nick's rule, sharpened 2026-08-20): a file in the primary or secondary photon dir either matches `<device token>.vsf` or the log, or it is DELETED — no backups, no folding, no conversion, no exceptions. File-era artifacts (device_binding.vsf, opt-in markers, reboot capsule, blobs/, settings.vsf) die here with everything else: flags and bindings re-arm thru their live vault paths; sealed file content nothing can re-key is dead. Name-independent sweep, so the next stray CLASS never needs its own line. Runs once per process at first device-vault open.
/// Desktop only: on Android `photon_config_dir` is the app-private files ROOT, which the OS and the JNI layer also write into — sweeping unknown names there would eat platform files; the sandbox already isolates it.
fn census_sweep(device_secret: &[u8; 32]) {
    // Android: the files root belongs to the OS too, but the `photon/` subdirectory under each ring dir holds nothing but vault rings, so the census runs there (Nick 2026-11-02: wipe old fragments by default).
    // Kept: this root's ring, and the legacy ANDROID_ID root's ring while the ANDROID ROOT CONVERSION PIN stands (MIGRATION-EXPIRES: 2027-02-01), because a move interrupted before the old ring went is finished from it at the next start.
    #[cfg(target_os = "android")]
    {
        let mut keep: Vec<String> = Vec::new();
        let ring = tohu::device_vault_path_name(APP.id, device_secret);
        keep.push(format!("{}.vsf", ring));
        // The mirror's name when the phone has no external files dir and both copies share the one directory (kete `vault_paths`): without it the census deleted the second copy after every open, and every open then rebuilt it whole.
        keep.push(format!("{}.shadow.vsf", ring));
        if let Ok(legacy) = tohu::device::android_id() {
            let legacy_ring = tohu::device_vault_path_name(APP.id, &tohu::device::device_secret_from(&legacy));
            keep.push(format!("{}.vsf", legacy_ring));
            keep.push(format!("{}.shadow.vsf", legacy_ring));
        }
        let Some((primary, shadow)) = android_vault_dirs() else {
            return;
        };
        let mut targets = vec![std::path::PathBuf::from(primary).join(APP.dir)];
        if !shadow.is_empty() {
            let s = std::path::PathBuf::from(shadow).join(APP.dir);
            if !targets.contains(&s) {
                targets.push(s);
            }
        }
        for dir in targets {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if keep.iter().any(|k| *k == name) {
                    continue;
                }
                match std::fs::remove_file(entry.path()) {
                    Ok(()) => crate::logf!("STORAGE: census — {} deleted (the ring dir holds this root's ring and, until v168, the legacy root's; nothing else)", name),
                    Err(e) => crate::logf!("STORAGE: census — could not remove {}: {}", name, e),
                }
            }
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        let ring = tohu::device_vault_path_name(APP.id, device_secret);
        let mut keep = vec![
            format!("{}.vsf", ring),
            format!("{}.shadow.vsf", ring), // the mirror when primary and secondary collide into one dir (macOS)
            "photon.log.vsf".to_string(),
        ];
        // The other root's ring of a device mid-move (`census_also_keep`): only the move discards it (DESKTOP ROOT CONVERSION PIN, MIGRATION-EXPIRES: 2027-02-01).
        if let Some(other) = CENSUS_ALSO_KEEP.lock().ok().and_then(|g| *g) {
            let other_ring = tohu::device_vault_path_name(APP.id, &other);
            keep.push(format!("{}.vsf", other_ring));
            keep.push(format!("{}.shadow.vsf", other_ring));
        }
        let mut targets: Vec<std::path::PathBuf> = Vec::new();
        if let Ok(d) = photon_config_dir() {
            targets.push(d);
        }
        if let Some(d) = photon_data_dir() {
            if !targets.contains(&d) {
                targets.push(d);
            }
        }
        for dir in targets {
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if keep.iter().any(|k| *k == name) {
                        continue;
                    }
                    let p = entry.path();
                    let removed = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
                    match removed {
                        Ok(()) => crate::logf!("STORAGE: census — {} deleted (the census is the vault ring + the log, nothing else)", name),
                        Err(e) => crate::logf!("STORAGE: census — could not remove {}: {}", name, e),
                    }
                }
            }
            // The pre-unification `Photon/` sibling dir is a stray WHOLESALE — the fleet is the backup, so per-identity ring archaeology has no home here. Guard: on a case-insensitive filesystem (macOS) "Photon" resolves to the LIVE dir — canonical-compare and skip.
            let Some(parent) = dir.parent() else { continue };
            let legacy = parent.join("Photon");
            let is_alias = matches!((legacy.canonicalize(), dir.canonicalize()), (Ok(a), Ok(b)) if a == b);
            if legacy.exists() && !is_alias {
                match std::fs::remove_dir_all(&legacy) {
                    Ok(()) => crate::logf!("STORAGE: census — legacy dir {} deleted (the fleet is the backup)", legacy.display()),
                    Err(e) => crate::logf!("STORAGE: census — could not remove {}: {}", legacy.display(), e),
                }
            }
        }
    }
}

/// A vault ring on disk that is not `secret`'s (docs/lifecycle.md, "The move to papers"). The census leaves only the running root's ring and the log, so another ring is a moved device's papers vault; running on `secret` would census it away.
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub fn other_ring_present(secret: &[u8; 32]) -> bool {
    let ring = tohu::device_vault_path_name(APP.id, secret);
    let ours = [format!("{}.vsf", ring), format!("{}.shadow.vsf", ring), "photon.log.vsf".to_string()];
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(d) = photon_config_dir() {
        dirs.push(d);
    }
    if let Some(d) = photon_data_dir() {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    dirs.iter().filter_map(|d| std::fs::read_dir(d).ok()).flat_map(|rd| rd.flatten()).any(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        name.ends_with(".vsf") && !ours.contains(&name)
    })
}

/// The secondary (data-dir) photon dir — the vault mirror's home where the XDG split gives two roots. Honors the same dev/test override as [`photon_config_dir`] (the override points the whole instance at ONE dir; the census dedupes).
#[cfg(target_os = "ferros")]
fn photon_data_dir() -> Option<std::path::PathBuf> {
    None
}
#[cfg(not(any(target_os = "android", target_os = "ferros")))]
fn photon_data_dir() -> Option<std::path::PathBuf> {
    #[cfg(any(feature = "development", test))]
    if let Ok(custom) = std::env::var("PHOTON_DATA_DIR") {
        if !custom.is_empty() {
            return Some(std::path::PathBuf::from(custom));
        }
    }
    dirs::data_dir().map(|p| p.join(APP.dir))
}

/// The canonical vault address for a logical entry: `blake3_kdf("photon.storage.entry.v0", domain || scope)`.
///
/// `domain` is a plain English word naming *what kind* of entry this is ("avatar", "settings", "state", "chains", ...). `scope` is the 32-byte identity that the entry is *about*: our own vault seed for self/global entries, a peer's identity seed for per-peer entries, or a `friendship_id` for per-conversation entries. The vault file is already one-per-handle, so the address never needs to encode *whose vault* it is — only what the entry is and whom it concerns.
///
/// This replaces the old file-tree key strings (`contacts/{hex8}/state`, base64 avatar filenames). Nothing here is ever text-encoded: the 32-byte scope goes straight into the hash, and the result goes straight to `FlatStorage::{read,write,delete}_addr`. The matching KDF context is kete's own entry context, so these addresses share the app's one namespace.
pub fn vault_key(domain: &str, scope: &[u8; 32]) -> [u8; 32] {
    let mut input = Vec::with_capacity(domain.len() + 32);
    input.extend_from_slice(domain.as_bytes());
    input.extend_from_slice(scope);
    let key = blake3::derive_key(&format!("{}.storage.entry.v0", APP.id), &input);
    // NAMETAG AT THE MINT (dev builds, field 2026-08-28): an 8MB value at addr 920ee297 grew all day while BOTH per-blob confessions (settings, chains) stayed silent — the monster belongs to a third domain, and kete's SLOW-put line can only name the address. Log each (address, domain) pair ONCE so any addr in any log maps straight to its domain. Addresses aren't secrets (they appear in every SLOW line already); the DOMAIN string is the only new information.
    #[cfg(feature = "development")]
    {
        static SEEN: std::sync::Mutex<Option<crate::linear_map::SortedSet<[u8; 4]>>> =
            std::sync::Mutex::new(None);
        let prefix: [u8; 4] = key[..4].try_into().unwrap();
        if let Ok(mut g) = SEEN.lock() {
            let set = g.get_or_insert_with(Default::default);
            if set.insert(prefix) {
                crate::logf!("VAULTKEY: {} = domain '{}'", hex::encode(prefix), domain);
            }
        }
    }
    key
}

/// Returns ~/.config/photon/ (or Android equivalent). All Photon files live here.
pub fn photon_config_dir() -> Result<std::path::PathBuf, std::io::Error> {
    #[cfg(target_os = "android")]
    {
        use crate::ui::avatar::get_android_data_dir;
        get_android_data_dir().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "Android data dir not set")
        })
    }
    #[cfg(target_os = "ferros")]
    {
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "no config directory on ferros: Photon's state is the vault"))
    }
    #[cfg(not(any(target_os = "android", target_os = "ferros")))]
    {
        // Dev-only override: PHOTON_DATA_DIR points a whole instance (vault + log + lock) at a separate dir, so a second instance can run isolated for two-party testing (pair with PHOTON_FINGERPRINT for a distinct device identity). Compiled out of release so production has no escape hatch from the single-instance lock. Also alive under cfg(test): the test-isolation helper routes EVERY disk write thru it so `cargo test` can never touch a real config dir again (the "eight vaults" mystery, 2026-08-20).
        #[cfg(any(feature = "development", test))]
        if let Ok(custom) = std::env::var("PHOTON_DATA_DIR") {
            if !custom.is_empty() {
                return Ok(std::path::PathBuf::from(custom));
            }
        }
        dirs::config_dir().map(|p| p.join("photon")).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "config dir not found")
        })
    }
}

/// TEST ISOLATION — every disk-touching test calls this FIRST. Routes photon's config dir (blobs, settings, binding, markers) AND kete's vault rings into the system tempdir; a test that forgets this writes REAL 17MB vault rings + strays into the developer's live home (the "eight vaults, recent timestamps" field mystery). Process-global within a run; the root is per-PID with a once-per-process sweep so a PREVIOUS run's vault files never leak into this run's fresh-state assumptions.
#[cfg(test)]
pub fn isolate_test_storage() {
    // A test vault never reaches the developer's security chip: its salt stays in the device scope.
    CHIP_SALT.store(false, std::sync::atomic::Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("photon-tests-{}", std::process::id()));
    static CLEAN: std::sync::Once = std::sync::Once::new();
    CLEAN.call_once(|| {
        // Pid-reuse insurance — before any test writes; same-run siblings only ever see the fresh root.
        if let Err(e) = std::fs::remove_dir_all(&root) {
            assert_eq!(e.kind(), std::io::ErrorKind::NotFound, "clear test root {}: {}", root.display(), e);
        }
        // A finished run leaves its root behind (nothing runs at a test binary's exit), about 647 MB each; 34 of them filled the /tmp quota on 2026-11-10 and every vault test then failed with EDQUOT.
        // So each run removes the roots of runs whose process is gone; a root whose process still lives (a concurrent cargo test) is left alone.
        #[cfg(unix)]
        if let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(pid) = name.to_str().and_then(|n| n.strip_prefix("photon-tests-")).and_then(|p| p.parse::<i32>().ok()) else { continue };
                // kill with signal 0 only asks whether the process exists; ESRCH means it is gone.
                let gone = unsafe { libc::kill(pid, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
                if gone {
                    crate::log_err!(std::fs::remove_dir_all(entry.path()), "remove a finished test run's root");
                }
            }
        }
    });
    std::env::set_var("PHOTON_DATA_DIR", root.join("cfg"));
    kete::set_vault_dirs_override(
        root.join("vault-cfg").to_string_lossy().into_owned(),
        root.join("vault-data").to_string_lossy().into_owned(),
    );
}

/// Tests that open the session vault hold this for their whole run.
/// The blob name key and the vault identity are process-wide, so a second test opening with other seeds mid-run moved the key between a store and its read (the pigeon landing test failed 3 of 4 full runs on 2026-11-10).
#[cfg(test)]
pub fn session_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    // A test that panicked while holding it poisons it; the next test still runs, since every open re-sets the state it guards.
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

// BLOBS LIVE IN THE VAULT (2026-08-20, "ONE VAULT WITH A MIRROR FOR FUCKUPS AND HEALING"): an attachment/recording is one vault value at an identity-keyed address — arbitrary size in principle (EWE), sealed by the vault's own per-address keys, mirrored by the dual rings like everything else. A file-era blobs/ dir is a census stray — deleted, never imported.
// ADDRESSES ARE A FORENSIC SURFACE (the v0 filename lesson): trie keys sit in plaintext in the vault leaves, so an unkeyed content-hash address would let anyone holding the rings + a CANDIDATE file prove possession with zero keys. The address is blake3 KEYED by a seed-derived name key — meaningless without the identity seed. The name key lives in a process global because presence checks run on the render path where no seed is in scope; it is set the moment a session's seed exists (blob_init_names) and cleared with the session.
static BLOB_NAME_KEY: std::sync::Mutex<Option<[u8; 32]>> = std::sync::Mutex::new(None);

fn blob_name_key_of(identity_seed: &[u8; 32]) -> [u8; 32] {
    blake3::derive_key(&format!("{}.blob.name.v1", APP.id), identity_seed)
}

/// The vault address for a content hash: keyed blake3 under the session's name key. None = no session yet (presence reads false, deletes no-op — the same "vault not open" posture as everything else).
fn blob_addr(content_hash: &[u8; 32]) -> Option<[u8; 32]> {
    let k = (*BLOB_NAME_KEY.lock().unwrap())?;
    Some(*blake3::keyed_hash(&k, content_hash).as_bytes())
}

/// Install the blob name key for this session. Call whenever a session's identity seed becomes available. (The file-era blobs/ dir is NOT imported — the census deletes it like every other stray.)
pub fn blob_init_names(identity_seed: &[u8; 32]) {
    static PINNED: std::sync::Once = std::sync::Once::new();
    PINNED.call_once(|| crate::crypto::pin_in_ram("the blob name key", &BLOB_NAME_KEY));
    *BLOB_NAME_KEY.lock().unwrap() = Some(blob_name_key_of(identity_seed));
}

/// Store an attachment blob as a vault value at its identity-keyed address. Idempotent — content-addressed, same hash = same bytes, and the vault write is an overwrite-with-itself.
pub fn blob_store(
    identity_seed: &[u8; 32],
    content_hash: &[u8; 32],
    plaintext: &[u8],
) -> Result<(), String> {
    if BLOB_NAME_KEY.lock().unwrap().is_none() {
        blob_init_names(identity_seed);
    }
    let addr = blob_addr(content_hash).ok_or("blob: no session name key")?;
    let vault = device_vault().ok_or("blob: vault unavailable")?;
    blob_presence_forget(content_hash);
    vault.write_addr(&addr, plaintext).map_err(|e| e.to_string())
}

/// [`blob_store`] for many blobs under ONE vault batch — one librarian commit for the lot instead of one durable round trip each.
/// The attachment intake hands over every chunk that gathered while the previous batch was on the platter (photon_app's ChunkIntake), so a burst of 256 KiB chunks pays one commit's fsync rounds instead of one set per chunk.
pub fn blob_store_many(identity_seed: &[u8; 32], items: Vec<([u8; 32], Vec<u8>)>) -> Result<(), String> {
    if items.is_empty() {
        return Ok(());
    }
    if BLOB_NAME_KEY.lock().unwrap().is_none() {
        blob_init_names(identity_seed);
    }
    let vault = device_vault().ok_or("blob: vault unavailable")?;
    let mut ops = Vec::with_capacity(items.len());
    for (content_hash, plaintext) in items {
        let addr = blob_addr(&content_hash).ok_or("blob: no session name key")?;
        blob_presence_forget(&content_hash);
        ops.push((addr, Some(plaintext)));
    }
    vault.apply_addr_batch(ops).map_err(|e| e.to_string())
}


// CHUNKED BLOBS (typed attachments Phase 1, 2026-09-10): anything past BLOB_CHUNK_SIZE is stored as content-addressed CHUNKS (each a vault value at its own chunk-hash address — the same keyed address scheme) plus a MANIFEST at a separate keyed address under the whole-file hash. The wire carries the manifest then chunks, a fetch resumes from whatever chunks are held, and Save streams the chunks to the file with a running hash — the whole file is never rebuilt in RAM on the receiving side.
pub const BLOB_CHUNK_SIZE: usize = 256 * 1024;

/// The largest original an attachment or a pigeon may be, in bytes: 256 MiB, the one limit every entry (picker, drop, pigeon announce) checks against before bytes are read or reserved.
pub const MAX_ATTACH: usize = 1 << 28;

/// A chunked blob's table of contents: total size, chunk size, and the blake3 of every chunk in order (the last one shorter).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlobManifest {
    pub size: u64,
    pub chunk_size: u32,
    pub chunks: Vec<[u8; 32]>,
}

impl BlobManifest {
    /// Binary at rest and on the wire: `[size u64 LE][chunk_size u32 LE][n u32 LE]` then `n × 32` hash bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + self.chunks.len() * 32);
        out.extend_from_slice(&self.size.to_le_bytes());
        out.extend_from_slice(&self.chunk_size.to_le_bytes());
        out.extend_from_slice(&(self.chunks.len() as u32).to_le_bytes());
        for c in &self.chunks {
            out.extend_from_slice(c);
        }
        out
    }

    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        if b.len() < 16 {
            return None;
        }
        let size = u64::from_le_bytes(b[..8].try_into().ok()?);
        let chunk_size = u32::from_le_bytes(b[8..12].try_into().ok()?);
        let n = u32::from_le_bytes(b[12..16].try_into().ok()?) as usize;
        if chunk_size == 0 || b.len() != 16 + n * 32 {
            return None;
        }
        // The count must agree with the size (a manifest claiming more chunks than its bytes need is malformed).
        let expect = (size as usize).div_ceil(chunk_size as usize);
        if n != expect {
            return None;
        }
        let chunks = b[16..].chunks_exact(32).map(|c| <[u8; 32]>::try_from(c).unwrap()).collect();
        Some(Self { size, chunk_size, chunks })
    }

    /// Split bytes into a manifest (chunk hashes) — the sender's half of blob_store_any.
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            size: bytes.len() as u64,
            chunk_size: BLOB_CHUNK_SIZE as u32,
            chunks: bytes.chunks(BLOB_CHUNK_SIZE).map(|c| *blake3::hash(c).as_bytes()).collect(),
        }
    }

    /// The want bitmap a resuming fetch sends: bit i set = chunk i still wanted.
    pub fn want_bitmap(held: &[bool]) -> Vec<u8> {
        let mut out = vec![0u8; held.len().div_ceil(8)];
        for (i, h) in held.iter().enumerate() {
            if !h {
                out[i / 8] |= 1 << (i % 8);
            }
        }
        out
    }

    pub fn wanted(bitmap: &[u8], idx: usize) -> bool {
        bitmap.get(idx / 8).is_some_and(|b| b & (1 << (idx % 8)) != 0)
    }
}

fn manifest_addr(content_hash: &[u8; 32]) -> Option<[u8; 32]> {
    let k = (*BLOB_NAME_KEY.lock().unwrap())?;
    let mut input = Vec::with_capacity(8 + 32);
    input.extend_from_slice(b"manifest");
    input.extend_from_slice(content_hash);
    Some(*blake3::keyed_hash(&k, &input).as_bytes())
}

/// Chunked blobs proven complete this session (every chunk present) — keeps blob_present a hash lookup on the render path instead of a manifest walk per frame.
static BLOB_COMPLETE: std::sync::Mutex<Option<crate::linear_map::SortedSet<[u8; 32]>>> = std::sync::Mutex::new(None);

fn complete_cache_has(h: &[u8; 32]) -> bool {
    BLOB_COMPLETE.lock().unwrap().as_ref().is_some_and(|s| s.contains(h))
}

fn complete_cache_set(h: [u8; 32], present: bool) {
    let mut g = BLOB_COMPLETE.lock().unwrap();
    let set = g.get_or_insert_with(Default::default);
    if present {
        set.insert(h);
    } else {
        set.remove(&h);
    }
}

/// Store a blob whichever way its size wants: one vault value up to BLOB_CHUNK_SIZE (None), else chunks + manifest (Some(manifest) — the sender ships that on the wire).
pub fn blob_store_any(
    identity_seed: &[u8; 32],
    content_hash: &[u8; 32],
    plaintext: &[u8],
) -> Result<Option<BlobManifest>, String> {
    if plaintext.len() <= BLOB_CHUNK_SIZE {
        blob_store(identity_seed, content_hash, plaintext)?;
        return Ok(None);
    }
    let m = BlobManifest::of(plaintext);
    for (c, h) in plaintext.chunks(BLOB_CHUNK_SIZE).zip(&m.chunks) {
        blob_store(identity_seed, h, c)?;
    }
    blob_manifest_store(identity_seed, content_hash, &m)?;
    complete_cache_set(*content_hash, true);
    blob_presence_forget(content_hash);
    Ok(Some(m))
}

pub fn blob_manifest_store(identity_seed: &[u8; 32], content_hash: &[u8; 32], m: &BlobManifest) -> Result<(), String> {
    if BLOB_NAME_KEY.lock().unwrap().is_none() {
        blob_init_names(identity_seed);
    }
    let addr = manifest_addr(content_hash).ok_or("blob: no session name key")?;
    let vault = device_vault().ok_or("blob: vault unavailable")?;
    blob_presence_forget(content_hash);
    vault.write_addr(&addr, &m.to_bytes()).map_err(|e| e.to_string())
}

/// The manifest for a chunked blob, if this device holds one (held chunks may still be partial).
pub fn blob_manifest(content_hash: &[u8; 32]) -> Option<BlobManifest> {
    let addr = manifest_addr(content_hash)?;
    let bytes = device_vault()?.read_addr(&addr).ok()??;
    BlobManifest::from_bytes(&bytes)
}

/// Which chunks of a chunked blob are held: one bool per manifest entry. None = no manifest here.
pub fn blob_chunks_held(content_hash: &[u8; 32]) -> Option<Vec<bool>> {
    let m = blob_manifest(content_hash)?;
    let v = device_vault()?;
    Some(m.chunks.iter().map(|h| blob_addr(h).is_some_and(|a| matches!(v.read_stored(&a), Ok(Some(_))))).collect())
}

/// A chunk's bytes (verified against its own hash — the chunk hash IS its content hash).
pub fn blob_chunk_load(chunk_hash: &[u8; 32]) -> Option<Vec<u8>> {
    let addr = blob_addr(chunk_hash)?;
    let plain = device_vault()?.read_addr(&addr).ok()??;
    (blake3::hash(&plain).as_bytes() == chunk_hash).then_some(plain)
}

/// Whether the blob for `content_hash` is KNOWN to be held locally — a cache lookup and nothing else. NEVER a vault call (field 2026-09-18, the ANR: the UI thread parked inside a vault round trip while 1.4 s chunk commits of an incoming 142 MB wave flushed, and a chunked recording's presence walk was 545 such round trips per frame — "render took 10103ms on Conversation"). A hash nobody has probed yet reads `false` here and joins [`take_presence_wanted`]'s list; the UI tick hands that list to a worker ([`blob_present_probe_now`]), which fills the cache and repaints. Callers that must not act on a provisional `false` (a fetch, a decode) read [`blob_present_known`] and wait on `None`.
pub fn blob_present(content_hash: &[u8; 32]) -> bool {
    blob_present_known(content_hash) == Some(true)
}

/// The cache's answer as it stands: `Some(held)` after a probe, `None` while one is pending (queued here). Layout and pill labels take [`blob_present_or_pending`]; anything with a side effect waits for `Some`.
pub fn blob_present_known(content_hash: &[u8; 32]) -> Option<bool> {
    if let Some(known) = BLOB_PRESENCE.lock().unwrap().as_ref().and_then(|m| m.get(content_hash).copied()) {
        return Some(known);
    }
    // No session yet: nothing to probe and nothing to remember — the answer changes the moment the session opens.
    if blob_addr(content_hash).is_none() || device_vault_if_open().is_none() {
        return None;
    }
    let mut w = PRESENCE_WANTED.lock().unwrap();
    if !w.contains(content_hash) {
        w.push(*content_hash);
    }
    None
}

/// Held, or not yet known — the optimistic reading for what the screen DRAWS (a Play pill, a picture band): a held blob must not flash "fetch" for the frame its probe takes on a cold cache, and a missing one turns to fetch the moment the probe lands.
pub fn blob_present_or_pending(content_hash: &[u8; 32]) -> bool {
    blob_present_known(content_hash).unwrap_or(true)
}

/// Hashes whose presence a caller asked about with no cached answer — the UI tick takes them to a worker that runs [`blob_present_probe_now`] on each.
pub fn take_presence_wanted() -> Vec<[u8; 32]> {
    std::mem::take(&mut *PRESENCE_WANTED.lock().unwrap())
}

/// The probe itself — vault reads, so OFF the UI thread (the presence worker, the chunk receive job, the row-landing fetch gate): one stored-bytes probe for a whole-value blob, the manifest walk for a chunked one; the answer is cached either way.
pub fn blob_present_probe_now(content_hash: &[u8; 32]) -> bool {
    let (Some(v), Some(addr)) = (device_vault(), blob_addr(content_hash)) else {
        return false;
    };
    let present = blob_present_probe(&v, &addr, content_hash);
    BLOB_PRESENCE.lock().unwrap().get_or_insert_with(Default::default).insert(*content_hash, present);
    present
}

/// The session-wide answer cache behind [`blob_present`]: the conversation render asks several times per attachment row per frame (progress bar, meta line, strip pill, image band, viewer pills), and each uncached ask is a vault round trip — so only the worker ever fills it.
static BLOB_PRESENCE: std::sync::Mutex<Option<crate::linear_map::SortedMap<[u8; 32], bool>>> = std::sync::Mutex::new(None);

/// Hashes waiting for a probe (see [`blob_present_known`]).
static PRESENCE_WANTED: std::sync::Mutex<Vec<[u8; 32]>> = std::sync::Mutex::new(Vec::new());

/// Drop the remembered presence answer for `content_hash` (the next ask queues a probe). Called by every blob write/delete here, and by the chunk receive path for the blob the chunk belongs to.
pub fn blob_presence_forget(content_hash: &[u8; 32]) {
    if let Some(m) = BLOB_PRESENCE.lock().unwrap().as_mut() {
        m.remove(content_hash);
    }
}

fn blob_present_probe(v: &std::sync::Arc<FlatStorage>, addr: &[u8; 32], content_hash: &[u8; 32]) -> bool {
    if matches!(v.read_stored(addr), Ok(Some(_))) {
        return true;
    }
    if complete_cache_has(content_hash) {
        return true;
    }
    match blob_chunks_held(content_hash) {
        Some(held) if !held.is_empty() && held.iter().all(|h| *h) => {
            complete_cache_set(*content_hash, true);
            true
        }
        _ => false,
    }
}

/// The decode poison mark (security audit UPW-010, Nick 2026-11-03: abort stays, so a decoder bug on a contact-sent row ends the process): a worker writes this mark into the vault before it hands a row's bytes to an in-process decoder and clears it after, so a row whose decode killed photon last launch is found marked at the next one and skipped instead of killing it again.
/// Vault-only (Rule -1: no new on-disk location), one byte under a per-row address, written and cleared on the decoding worker, never the UI thread.
pub fn decode_poison_key(content_hash: &[u8; 32]) -> [u8; 32] {
    vault_key("decode-poison", content_hash)
}

/// Mark `content_hash` as being decoded right now; `false` when the vault is not open, in which case the caller decodes unguarded rather than not at all.
pub fn decode_mark(content_hash: &[u8; 32]) -> bool {
    let Some(vault) = device_vault_if_open() else {
        return false;
    };
    match vault.write_addr(&decode_poison_key(content_hash), &[1u8]) {
        Ok(_) => true,
        Err(e) => {
            crate::logf!("decode: could not write the poison mark: {}", e);
            false
        }
    }
}

/// The decode of `content_hash` finished, however it ended: the mark goes.
pub fn decode_clear(content_hash: &[u8; 32]) {
    if let Some(vault) = device_vault_if_open() {
        if let Err(e) = vault.delete_addr(&decode_poison_key(content_hash)) {
            crate::logf!("decode: could not clear the poison mark: {}", e);
        }
    }
}

/// Did a decode of `content_hash` start and never finish, that is, kill the process? Such a row is skipped, and the skip is logged by the caller so the row can be found and removed.
pub fn decode_poisoned(content_hash: &[u8; 32]) -> bool {
    device_vault_if_open().is_some_and(|v| matches!(v.read_addr(&decode_poison_key(content_hash)), Ok(Some(_))))
}

/// Load an attachment's ORIGINAL from the vault, verified after the vault's own AEAD. A chunked blob is rebuilt from its chunks (RAM-sized callers only — recordings and small files; Save streams thru blob_write_file instead). None = not held locally.
/// Asked by a raw hash it returns the bytes that hash to it; asked by a wrapper hb (storage/wrapped.rs) it verifies the wrapper and its payload and returns the unwrapped original — every consumer that decodes, plays, sniffs or saves reads the original by the row's address.
/// The wire never takes this: a holder serves what it stores, thru [`blob_load_wire`].
pub fn blob_load(identity_seed: &[u8; 32], content_hash: &[u8; 32]) -> Option<Vec<u8>> {
    if BLOB_NAME_KEY.lock().unwrap().is_none() {
        blob_init_names(identity_seed);
    }
    blob_load_named(content_hash)
}

/// [`blob_load`] for a session whose blob names are already set up — no seed in hand (a file dragged out of the window reads its bytes at drop time, from a closure that must not carry the identity seed). None before the names exist.
pub fn blob_load_named(content_hash: &[u8; 32]) -> Option<Vec<u8>> {
    BLOB_NAME_KEY.lock().unwrap().as_ref()?;
    let bytes = blob_load_stored(content_hash)?;
    if blake3::hash(&bytes).as_bytes() == content_hash {
        return Some(bytes);
    }
    match wrapped::unwrap(&bytes, content_hash) {
        Ok((raw, _)) => Some(raw),
        Err(e) => {
            crate::logf!("blob: stored value is neither the content nor a wrapper named by its hash ({}) — dropped", e);
            None
        }
    }
}

/// The bytes STORED under `content_hash`, for the wire alone (a push, a serve): a wrapper stays the wrapper, because the receiver checks what arrives against the very name it was sent under, and an unwrapped original never binds to a wrapper's hb.
/// None when nothing is held or the stored bytes do not bind to the name.
pub fn blob_load_wire(identity_seed: &[u8; 32], content_hash: &[u8; 32]) -> Option<Vec<u8>> {
    if BLOB_NAME_KEY.lock().unwrap().is_none() {
        blob_init_names(identity_seed);
    }
    let bytes = blob_load_stored(content_hash)?;
    if !blob_binds(&bytes, content_hash) {
        crate::log("blob: content hash mismatch on load — corrupt blob value dropped");
        return None;
    }
    Some(bytes)
}

/// The bytes stored under `content_hash` — one value, or its chunks reassembled — with no binding check (callers check).
fn blob_load_stored(content_hash: &[u8; 32]) -> Option<Vec<u8>> {
    let addr = blob_addr(content_hash)?;
    let vault = device_vault()?;
    if let Ok(Some(plain)) = vault.read_addr(&addr) {
        return Some(plain);
    }
    let m = blob_manifest(content_hash)?;
    let mut out = Vec::with_capacity(m.size as usize);
    for h in &m.chunks {
        out.extend_from_slice(&blob_chunk_load(h)?);
    }
    Some(out)
}

/// Do these bytes BELONG to this hash: either they hash to it (a raw blob, a chunk, a head), or they are a wrapped original whose header hb it is and whose bytes verify to it. Both are cryptographic bindings; accepting either never weakens the check.
pub fn blob_binds(bytes: &[u8], content_hash: &[u8; 32]) -> bool {
    blake3::hash(bytes).as_bytes() == content_hash || wrapped::verify(bytes, content_hash).is_ok()
}

/// Wrap an original (storage/wrapped.rs) and store the wrapper under its hb — one value or chunks + manifest, as its size wants. Returns the wrapper hb and its manifest (None = one value).
pub fn blob_store_wrapped(identity_seed: &[u8; 32], raw: &[u8], content_time: Option<i64>) -> Result<([u8; 32], Option<BlobManifest>), String> {
    let w = wrapped::wrap(raw, content_time)?;
    let m = blob_store_any(identity_seed, &w.hb, &w.bytes)?;
    Ok((w.hb, m))
}

/// A blob just landed whole (every chunk, or the one value): do its bytes bind to the name it landed under — a raw blob hashing to it, or a wrapper that verifies to it as its hb?
/// One that does not (a manifest whose chunks build some other document, a wrapper that fails its own check) is deleted here and logged, so it never reads as held and the fetch asks again.
pub fn wrapper_landed_ok(content_hash: &[u8; 32]) -> bool {
    let Some(bytes) = blob_load_stored(content_hash) else {
        crate::logf!("blob: {}… landed but will not read back whole — left for the next ask", hex::encode(&content_hash[..4]));
        return false;
    };
    if blob_binds(&bytes, content_hash) {
        return true;
    }
    crate::logf!("blob: {}… landed but binds to neither its raw hash nor a verified wrapper — deleted", hex::encode(&content_hash[..4]));
    blob_delete(content_hash);
    false
}

/// THE RE-WRAP PASS (v146, docs/attachments.md "The wrapped original"): a v122–145 row (`fw` ≠ `fh`) whose wrapper is not held here but whose RAW original is — a copy an older build delivered by `fh`, or one this device kept raw — gets its wrapper rebuilt from the raw bytes.
/// The wrapper is deterministic, and those rows were wrapped with no content time, so `wrap(raw, None)` reproduces the exact document; one whose hb is not the row's `fw` is logged and left alone.
/// The raw copy is never deleted (a tombstone shreds both names). Vault reads and writes: a worker's job, never the UI thread. Returns (rebuilt, mismatched).
pub fn rewrap_raw_copies(identity_seed: &[u8; 32], pairs: &[([u8; 32], [u8; 32])]) -> (usize, usize) {
    let (mut rebuilt, mut mismatched) = (0usize, 0usize);
    for (raw_hash, hb) in pairs {
        if blob_present_probe_now(hb) || !blob_present_probe_now(raw_hash) {
            continue;
        }
        let Some(raw) = blob_load(identity_seed, raw_hash) else {
            continue;
        };
        match wrapped::wrap(&raw, None) {
            Ok(w) if w.hb == *hb => match blob_store_any(identity_seed, &w.hb, &w.bytes) {
                Ok(_) => rebuilt += 1,
                Err(e) => crate::logf!("blob: re-wrap of {}… could not be stored: {}", hex::encode(&hb[..4]), e),
            },
            Ok(_) => {
                crate::logf!("blob: re-wrap of {}… makes another wrapper — the raw copy stays as it is", hex::encode(&hb[..4]));
                mismatched += 1;
            }
            Err(e) => crate::logf!("blob: re-wrap of {}… failed: {}", hex::encode(&hb[..4]), e),
        }
    }
    (rebuilt, mismatched)
}

/// Store a file from DISK without ever holding it in RAM — the mirror of [`blob_write_file`], which streams the other way.
///
/// `blob_store_any` takes the whole plaintext as a slice because the picker path has no choice: Android's image picker hands over bytes, not a path, so RAM at pick time bounds it and that is where the 256 MB attachment cap comes from. It is a PICKER constraint and was never a property of the wire — chunks are 256 KB and the receiving side already streams to disk.
/// A dropped file always has a path, so it inherits none of that: chunks are hashed and stored as they are read, the whole-file hash accumulates incrementally, and the manifest lands last because it is the only part that needs the final hash. The bound is the disk, not the memory.
///
/// Returns the content hash and the manifest (None for a file that fits in one chunk, matching `blob_store_any`).
pub fn blob_store_file(identity_seed: &[u8; 32], path: &std::path::Path) -> Result<([u8; 32], Option<BlobManifest>), String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| format!("blob: open {}: {e}", path.display()))?;
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    // Small enough for one chunk: read it whole and reuse the existing path, so a little file takes no manifest and no extra vault entries.
    if (len as usize) <= BLOB_CHUNK_SIZE {
        let mut buf = Vec::with_capacity(len as usize);
        f.read_to_end(&mut buf).map_err(|e| format!("blob: read: {e}"))?;
        let hash = *blake3::hash(&buf).as_bytes();
        blob_store(identity_seed, &hash, &buf)?;
        return Ok((hash, None));
    }
    let mut whole = blake3::Hasher::new();
    let mut chunk_hashes: Vec<[u8; 32]> = Vec::new();
    let mut buf = vec![0u8; BLOB_CHUNK_SIZE];
    let mut total = 0u64;
    loop {
        // read_exact would fail on the short final chunk; fill by hand so a partial read mid-file is not mistaken for the end.
        let mut filled = 0usize;
        while filled < BLOB_CHUNK_SIZE {
            match f.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) => return Err(format!("blob: read: {e}")),
            }
        }
        if filled == 0 {
            break;
        }
        let part = &buf[..filled];
        whole.update(part);
        total += filled as u64;
        let ch = *blake3::hash(part).as_bytes();
        // A chunk already held is a chunk already correct — content addressing makes the re-store a no-op worth skipping on a big file.
        if !blob_present(&ch) {
            blob_store(identity_seed, &ch, part)?;
        }
        chunk_hashes.push(ch);
        if filled < BLOB_CHUNK_SIZE {
            break;
        }
    }
    let hash = *whole.finalize().as_bytes();
    let m = BlobManifest { size: total, chunk_size: BLOB_CHUNK_SIZE as u32, chunks: chunk_hashes };
    blob_manifest_store(identity_seed, &hash, &m)?;
    Ok((hash, Some(m)))
}

/// Land a held blob into `dir` under EXACTLY `name`, replacing whatever had that name, streamed chunk-by-chunk with a running hash so a chunked blob is never rebuilt in RAM. Shared by attachment Save (into Downloads) and the bridge pigeon (into the host's shell cwd) — the only difference is the directory. Returns the path written.
///
/// Overwrite is the rule, not an option (Nick, 2026-09-20). This used to collision-suffix — `name (2)` — as a "safety property", and it cost a real afternoon: a script dropped over the bridge landed under a name nobody asked for, the hook kept running the stale one, and the push it was meant to fix stayed refused with nothing to point at. A transfer that changes the name it was given has not delivered the file. Rollback belongs to snapshots on the receiving host, never to the writer inventing a name.
/// `name` must already be ONE plain file name (security audit UPW-002/CSTV-05/NET-02): the name arrives from a sender, and `Path::join` honours `..` and lets an absolute name replace `dir` outright — `../../.config/autostart/x.desktop` was a write anywhere the user can write. A name [`clean_file_name`] would change is refused, never rewritten here (callers that want a usable name clean it first).
pub fn land_blob(seed: &[u8; 32], content_hash: &[u8; 32], dir: &std::path::Path, name: &str) -> Option<String> {
    if clean_file_name(name).as_deref() != Some(name) {
        crate::logf!("blob: save refused — {:?} is not one plain file name", name);
        return None;
    }
    if let Err(e) = std::fs::create_dir_all(dir) {
        save_refused(dir, e);
        return None;
    }
    let dest = dir.join(name);
    blob_write_file(seed, content_hash, &dest)?;
    Some(dest.to_string_lossy().into_owned())
}

/// A sender's file name reduced to ONE name a folder can hold on every platform, or `None` when nothing usable is left.
/// The last component after either separator; control and bidi-override characters dropped (they disguise what the name says); the characters Windows refuses (`<>:"|?*`, `:` also being its alternate-stream separator) become `_`; trailing dots and spaces trimmed (Windows strips them and then names a different file); `.` and `..` refused; a Windows device name (CON, NUL, COM1…) prefixed with `_`.
pub fn clean_file_name(name: &str) -> Option<String> {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let bidi = |c: char| matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let mut out: String = last.chars().filter(|c| !c.is_control() && !bidi(*c)).map(|c| if "<>:\"|?*".contains(c) { '_' } else { c }).collect();
    out.truncate(out.trim_end_matches(['.', ' ']).len());
    // WHY/PROOF: a file name longer than 255 bytes is refused by ext4, APFS and NTFS alike, so the Save would fail outright; the name is cut at the last whole character within 255 bytes instead.
    if out.len() > 255 {
        let mut end = 255;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    if out.is_empty() || out == "." || out == ".." {
        return None;
    }
    let stem = out.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() == 4 && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        out.insert(0, '_');
    }
    Some(out)
}

/// A remove whose target is already gone has reached its goal: NotFound becomes Ok, every other failure stays an error for the caller to log.
pub fn absent_ok(r: std::io::Result<()>) -> std::io::Result<()> {
    match r {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

/// A Save that the filesystem refused, named in the log with the OS's reason (field 2026-10-26, Nick's MacBook: "unable to save pigeons on mac" left only "did not land" — macOS guards the Downloads folder behind a privacy permission, and the refusal was swallowed).
fn save_refused(path: &std::path::Path, e: std::io::Error) {
    crate::logf!("blob: save to {} refused by the filesystem: {} ({:?})", path.display(), e, e.kind());
}

/// Write a held blob to `path`, chunk by chunk with a running hash — the Save path for any size. Returns the byte count; a hash mismatch removes the partial file and returns None.
pub fn blob_write_file(identity_seed: &[u8; 32], content_hash: &[u8; 32], path: &std::path::Path) -> Option<u64> {
    use std::io::Write;
    if BLOB_NAME_KEY.lock().unwrap().is_none() {
        blob_init_names(identity_seed);
    }
    let addr = blob_addr(content_hash)?;
    let vault = device_vault()?;
    // One value: the original itself, or a WRAPPER named by this hash, unwrapped (verified, payload against its rh) and written as the original byte-exact.
    if let Ok(Some(plain)) = vault.read_addr(&addr) {
        let raw = if blake3::hash(&plain).as_bytes() == content_hash { plain } else { wrapped::unwrap(&plain, content_hash).ok()?.0 };
        std::fs::write(path, &raw).map_err(|e| save_refused(path, e)).ok()?;
        return Some(raw.len() as u64);
    }
    let m = blob_manifest(content_hash)?;
    // A chunked WRAPPER (its first chunk's header claims this hb): unwrap thru the verified load (originals are capped at the 256 MB attachment limit, so this fits in RAM) and write the original byte-exact.
    if m.chunks.first().and_then(blob_chunk_load).is_some_and(|first| wrapped::claims(&first, content_hash)) {
        let raw = blob_load(identity_seed, content_hash)?;
        std::fs::write(path, &raw).map_err(|e| save_refused(path, e)).ok()?;
        return Some(raw.len() as u64);
    }
    let mut f = std::fs::File::create(path).map_err(|e| save_refused(path, e)).ok()?;
    let mut hasher = blake3::Hasher::new();
    let mut n = 0u64;
    for h in &m.chunks {
        let Some(c) = blob_chunk_load(h) else {
            drop(f);
            crate::log_err!(absent_ok(std::fs::remove_file(path)), "blob: partial save remove (missing chunk)");
            return None;
        };
        hasher.update(&c);
        if let Err(e) = f.write_all(&c) {
            save_refused(path, e);
            drop(f);
            crate::log_err!(absent_ok(std::fs::remove_file(path)), "blob: partial save remove (write refused)");
            return None;
        }
        n += c.len() as u64;
    }
    if hasher.finalize().as_bytes() != content_hash {
        drop(f);
        crate::log_err!(absent_ok(std::fs::remove_file(path)), "blob: partial save remove (hash mismatch)");
        crate::log("blob: chunked content hash mismatch on save — file removed");
        return None;
    }
    Some(n)
}

/// Delete a blob value (attachment tombstone follow-thru — blobs CAN truly shred; only row content is braid-bound). A chunked blob sheds its chunks and manifest too.
pub fn blob_delete(content_hash: &[u8; 32]) {
    if let (Some(v), Some(addr)) = (device_vault(), blob_addr(content_hash)) {
        crate::log_err!(v.delete_addr(&addr), "blob: value delete");
        if let Some(m) = blob_manifest(content_hash) {
            for h in &m.chunks {
                if let Some(a) = blob_addr(h) {
                    crate::log_err!(v.delete_addr(&a), "blob: chunk delete");
                }
            }
        }
        if let Some(a) = manifest_addr(content_hash) {
            crate::log_err!(v.delete_addr(&a), "blob: manifest delete");
        }
        complete_cache_set(*content_hash, false);
        blob_presence_forget(content_hash);
    }
}

#[cfg(test)]
mod blob_manifest_tests {
    use super::BlobManifest;

    #[test]
    fn manifest_round_trips_and_refuses_a_count_that_disagrees_with_its_size() {
        let bytes: Vec<u8> = (0..(super::BLOB_CHUNK_SIZE * 2 + 5)).map(|i| (i % 253) as u8).collect();
        let m = BlobManifest::of(&bytes);
        assert_eq!(m.chunks.len(), 3);
        assert_eq!(m.size, bytes.len() as u64);
        let back = BlobManifest::from_bytes(&m.to_bytes()).unwrap();
        assert_eq!(back, m);
        // Two chunks claimed for three chunks' worth of bytes: malformed.
        let mut bad = m.clone();
        bad.chunks.pop();
        assert!(BlobManifest::from_bytes(&bad.to_bytes()).is_none());
        assert!(BlobManifest::from_bytes(&[0u8; 10]).is_none());
    }

    #[test]
    fn want_bitmap_names_exactly_the_missing_chunks() {
        let held = [true, false, true, true, false, false, true, true, true, false];
        let w = BlobManifest::want_bitmap(&held);
        assert_eq!(w.len(), 2);
        for (i, h) in held.iter().enumerate() {
            assert_eq!(BlobManifest::wanted(&w, i), !h, "chunk {i}");
        }
        assert!(!BlobManifest::wanted(&w, 40));
    }
}

/// The name a development stand-in device keeps its process-lifetime state under: its data dir's hash, so each stand-in has its own.
/// A stand-in (`PHOTON_FINGERPRINT` beside its own `PHOTON_DATA_DIR`) is another device of another identity on the same machine: sharing the runtime dir and tohu's session file with the real instance had it read that session and write its own over it (found 2026-12-23).
/// None in a build without the development feature, and for the real instance.
pub fn standin_tag() -> Option<String> {
    #[cfg(all(feature = "development", not(target_os = "android"), not(target_os = "ferros")))]
    {
        // Read once: the log sink asks at every line.
        static TAG: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        return TAG
            .get_or_init(|| {
                if !std::env::var_os("PHOTON_FINGERPRINT").is_some_and(|v| !v.is_empty()) {
                    return None;
                }
                let dir = std::env::var("PHOTON_DATA_DIR").ok().filter(|d| !d.is_empty())?;
                // The path is text a person typed, so it reaches the hash by the one road text takes (the VSF x encoder).
                Some(hex::encode(&blake3::hash(&vsf::VsfType::x(dir).flatten()).as_bytes()[..8]))
            })
            .clone();
    }
    #[allow(unreachable_code)]
    None
}

/// Put everything a development stand-in device keeps under its own names, before anything opens: tohu's session file, and the vault ring in its data dir.
/// The ring was the gap (found 2026-12-23): kete names the ring dir itself, so a stand-in's vault sat in the real instance's config dir, where that instance's census deletes it at its next start, and a stand-in that is a member of a chain can leave it only with that vault.
/// kete joins the app's directory name under the dir it is handed, and the stand-in's census sweeps its data dir of everything but the ring and the log, so the data dir must itself bear that name; one that does not stops the start.
pub fn standin_setup() {
    let Some(tag) = standin_tag() else { return };
    tohu::set_session_tag(&tag);
    let data = photon_config_dir().expect("a stand-in has its PHOTON_DATA_DIR");
    let named = data.file_name().is_some_and(|n| n == APP.dir);
    let parent = data.parent().filter(|_| named).unwrap_or_else(|| panic!("a stand-in's PHOTON_DATA_DIR must be a directory named `{}`: its vault ring lives there, and {} is not", APP.dir, data.display()));
    kete::set_vault_dirs_override(parent.to_string_lossy().into_owned(), String::new());
}

/// Process-lifetime artifacts (single-instance lock, control socket) live in the RUNTIME dir, not config — they are not state, and the config-dir census is exactly two files (log + vault). tmpfs where available, so a crash leaves nothing behind past reboot.
pub fn runtime_dir() -> std::path::PathBuf {
    // ferros has no directories: a name the file operations refuse, so every process-lifetime artifact fails loudly until it lives in the vault.
    if cfg!(target_os = "ferros") {
        return std::path::PathBuf::from("photon");
    }
    // Android: the APP-PRIVATE data dir, never the process temp dir — `temp_dir()` there is /data/local/tmp, which an app generally cannot write (field 2026-09-09: Emma's phone logged "no spool" on every wave while Nick's happened to allow it; the wave spool lives here now, so recording-by-default holds on every device).
    #[cfg(target_os = "android")]
    if let Ok(d) = photon_config_dir() {
        return d.join("runtime");
    }
    #[cfg(unix)]
    if let Ok(d) = std::env::var("XDG_RUNTIME_DIR") {
        if !d.is_empty() {
            return std::path::PathBuf::from(d).join(match standin_tag() {
                Some(t) => format!("photon-{t}"),
                None => String::from("photon"),
            });
        }
    }
    #[cfg(unix)]
    {
        private_temp_runtime_dir()
    }
    // Windows: the OS temp root is already the user's own (its ACL admits nobody else).
    #[cfg(not(unix))]
    {
        std::env::temp_dir().join("photon")
    }
}

/// The runtime dir when no XDG_RUNTIME_DIR names one (macOS, a bare SSH session, some containers): a PER-USER directory under the OS temp root, made 0700 and checked to be ours and no symlink (security audit UPW-013).
/// `/tmp/photon` was one directory for every user of the machine, so another user could pre-create it and read the plaintext attachment temps, or redirect the writes thru a symlink.
/// The name is fixed per uid so a second launch finds the resident's control socket; a path that fails the check is never used, and the run falls back to a fresh directory only this process knows — which costs the second-launch handoff and nothing else.
/// Chosen once per process: the fallback name is random, and every artifact of the run must land in the same place.
#[cfg(unix)]
fn private_temp_runtime_dir() -> std::path::PathBuf {
    static CHOSEN: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    CHOSEN
        .get_or_init(|| {
            let uid = unsafe { libc::getuid() };
            let base = std::env::temp_dir();
            let mine = base.join(format!("photon-{}", uid));
            if private_dir_ok(&mine, uid) {
                return mine;
            }
            let fresh = base.join(format!("photon-{}-{}", uid, hex::encode(rand::random::<[u8; 8]>())));
            crate::logf!("RUNTIME: {} is not a private directory of ours — this run uses {} instead (second-launch handoff disabled)", mine.display(), fresh.display());
            if !private_dir_ok(&fresh, uid) {
                crate::logf!("RUNTIME: {} could not be made private either — every runtime artifact of this run will fail", fresh.display());
            }
            fresh
        })
        .clone()
}

/// Make `path` a 0700 directory when absent, and accept it only as a real directory (no symlink) owned by `uid` with no group or other bits; one of ours that is open is tightened.
#[cfg(unix)]
fn private_dir_ok(path: &std::path::Path, uid: u32) -> bool {
    match private_dir(path, uid) {
        Ok(ok) => ok,
        Err(e) => {
            crate::logf!("RUNTIME: {} create failed: {}", path.display(), e);
            false
        }
    }
}

/// [`private_dir_ok`] without a word to the log: the log sink's own directory is checked from inside the sink, where logging would re-enter it (CSTV-07). A create error other than "already there" is returned, never logged.
#[cfg(unix)]
pub(crate) fn private_dir(path: &std::path::Path, uid: u32) -> std::io::Result<bool> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    // symlink_metadata, never metadata: a symlink planted at the name must read as the symlink it is, not as whatever it points at.
    let Ok(m) = std::fs::symlink_metadata(path) else {
        return Ok(false);
    };
    if !m.is_dir() || m.uid() != uid {
        return Ok(false);
    }
    if m.mode() & 0o077 != 0 && std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).is_err() {
        return Ok(false);
    }
    Ok(true)
}

/// A runtime artifact path keyed to the DATA dir it guards: two instances on different data dirs (the PHOTON_DATA_DIR two-party dev setup) must never share a lock or a control socket.
pub fn runtime_artifact(data_dir: &std::path::Path, ext: &str) -> std::path::PathBuf {
    let h = blake3::hash(data_dir.to_string_lossy().as_bytes());
    runtime_dir().join(format!("{}.{}", hex::encode(&h.as_bytes()[..8]), ext))
}

/// Holds the single-instance lock for the whole process; dropping it (or process exit/crash) releases it.
/// Unix-only: this is the `flock`-backed variant. Non-unix desktops (Windows) use the socket-backed `InstanceLock` defined below, and Android is single-instance by construction so neither is compiled there.
#[cfg(all(unix, not(target_os = "android")))]
pub struct InstanceLock {
    _file: std::fs::File,
}

/// Single-instance guard, keyed to the data dir: two instances on the SAME dir would race the vault and corrupt the log (the trim is read-truncate-rewrite), so the second must not start.
/// An advisory exclusive `flock` on the dir-keyed runtime lock (see `runtime_artifact`) — the kernel releases it when the holding process dies, so a crash leaves no stale lock, and tmpfs means no artifact survives a reboot either.
/// Returns the guard to keep alive for the whole process, or `None` if another instance already holds this dir. (Non-unix desktops fall back to a localhost socket; Android is single-instance by construction so this isn't compiled there.)
#[cfg(all(unix, not(target_os = "android")))]
pub fn acquire_single_instance(data_dir: &std::path::Path) -> Option<InstanceLock> {
    use std::os::unix::io::AsRawFd;
    let lock_path = runtime_artifact(data_dir, "lock");
    if let Some(parent) = lock_path.parent() {
        crate::log_err!(std::fs::create_dir_all(parent), "single-instance lock dir create");
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .open(&lock_path)
        .ok()?;
    // LOCK_EX | LOCK_NB: take it now or fail immediately if another live process holds it.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    (rc == 0).then_some(InstanceLock { _file: file })
}

/// Non-unix fallback: a localhost-only socket on a dir-derived port (advisory file locking varies on Windows).
#[cfg(all(not(unix), not(target_os = "android")))]
pub struct InstanceLock {
    _socket: std::net::TcpListener,
}

#[cfg(all(not(unix), not(target_os = "android")))]
impl InstanceLock {
    /// A clone of the lock socket for the second-launch control channel — the listener already exists and is dir-keyed, so it doubles as the handoff endpoint (see `platform::control`).
    pub fn control_listener(&self) -> Option<std::net::TcpListener> {
        self._socket.try_clone().ok()
    }
}
#[cfg(all(not(unix), not(target_os = "android")))]
pub fn acquire_single_instance(data_dir: &std::path::Path) -> Option<InstanceLock> {
    let h = blake3::hash(data_dir.to_string_lossy().as_bytes());
    let port = 20000 + (u16::from_le_bytes([h.as_bytes()[0], h.as_bytes()[1]]) % 20000);
    std::net::TcpListener::bind(("127.0.0.1", port))
        .ok()
        .map(|s| InstanceLock { _socket: s })
}

// ============================================================================ Unified Storage I/O ============================================================================

use std::fs;
use std::path::Path;

// The shared ChaCha20-Poly1305 (`encrypt_bytes`/`decrypt_bytes`) moved to the `kete` crate and is re-exported above; cloud.rs and FlatStorage use it there.

/// Unified disk write: all storage writes go thru this function. Every write is read-back-verified before returning success — if the bytes on disk don't match the bytes we asked to write, the call returns an error and the caller treats that as a hard failure. No "best effort" path; silent corruption is forbidden, and the cost of a `fs::read` per write is cheap against the cost of discovering on next launch that a contact's messages didn't actually persist.
///
/// - Ensures parent directory exists
/// - Writes to a fresh-random-named sibling first, then atomically renames into place
/// - Calls fsync to ensure data reaches disk (critical for crash safety)
/// - Reads back the file and compares byte-for-byte against the data we asked to write
///
/// The pre-rename file uses a random base64url name (not a `.tmp` extension) so in-flight writes are indistinguishable in shape from finished files — `~/.config/photon/` stays FAF (flat as fuck), no metadata leak about which file was being written when a crash happened.
pub fn write_file(path: &Path, data: &[u8], label: &str) -> Result<(), std::io::Error> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use rand::RngCore;

    // Ensure parent directory exists
    if let Some(parent) = path.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            crate::logf!("STORAGE: Failed to create dir for {}: {}", label, e);
            return Err(e);
        }
    }

    // Fresh random sibling — looks like any other opaque file on disk. 24 random bytes → 32-char base64url, matching the filename-shape FlatStorage already uses for everything else.
    let tmp_path = {
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let mut rand_bytes = [0u8; 24];
        rand::thread_rng().fill_bytes(&mut rand_bytes);
        let rand_name = URL_SAFE_NO_PAD.encode(rand_bytes);
        parent.join(rand_name)
    };

    if let Err(e) = fs::write(&tmp_path, data) {
        crate::log_err!(absent_ok(fs::remove_file(&tmp_path)), "STORAGE: temp remove after failed write");
        crate::logf!("STORAGE: Failed to write {}: {}", label, e);
        return Err(e);
    }

    // fsync the temp file before rename so the renamed inode points at durable bytes.
    // Opened for WRITE: Windows refuses FlushFileBuffers on a read-only handle, and an fsync that cannot run is a failed write, not a skipped step.
    if let Err(e) = fs::OpenOptions::new().write(true).open(&tmp_path).and_then(|f| f.sync_all()) {
        crate::log_err!(absent_ok(fs::remove_file(&tmp_path)), "STORAGE: temp remove after failed fsync");
        crate::logf!("STORAGE: Failed to fsync {}: {}", label, e);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp_path, path) {
        crate::log_err!(absent_ok(fs::remove_file(&tmp_path)), "STORAGE: temp remove after failed rename");
        crate::logf!("STORAGE: Failed to rename {}: {}", label, e);
        return Err(e);
    }

    // Read-back verify: every write, no exceptions. If the bytes on disk don't match what we sent, fail loudly — silent persistence corruption is the worst failure mode for a personal-data store.
    match fs::read(path) {
        Ok(readback) if readback.len() == data.len() && readback == data => Ok(()),
        Ok(readback) => {
            crate::logf!(
                "STORAGE: Write verification failed for {} (wrote {} bytes, read back {} bytes)",
                label,
                data.len(),
                readback.len()
            );
            Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "write verification failed: data mismatch",
            ))
        }
        Err(e) => {
            crate::logf!(
                "STORAGE: Write verification read-back failed for {}: {}",
                label,
                e
            );
            Err(e)
        }
    }
}

/// Unified disk read: all storage reads go thru this function.
///
/// Logs a contextual error message on failure and returns the io::Error.
pub fn read_file(path: &Path, label: &str) -> Result<Vec<u8>, std::io::Error> {
    fs::read(path).map_err(|e| {
        crate::logf!("STORAGE: Failed to read {}: {}", label, e);
        e
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tests that touch the process-wide device secret / name-key globals run SERIALLY — a parallel rebind mid-test reads the wrong vault and flakes.
    fn serial() -> std::sync::MutexGuard<'static, ()> {
        static GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        GATE.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Bytes long enough to chunk (two full chunks and a short tail) or to fit one value, never all one byte.
    fn sample(len: usize, salt: u8) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8 ^ salt).collect()
    }

    /// A scratch directory for files a test writes out, fresh per test name.
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("photon-{}-{}", name, std::process::id()));
        if let Err(e) = std::fs::remove_dir_all(&dir) {
            assert_eq!(e.kind(), std::io::ErrorKind::NotFound, "stale scratch dir removal: {e}");
        }
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    /// THE v146 STORE: a wrapper rests under its hb and nothing points at it from the raw hash — one value and a chunked one alike.
    /// A load by the hb is the original; the wire load is the document itself, bound to the hb; Save writes the original; a delete clears it.
    #[test]
    fn a_wrapper_rests_under_its_hb_alone() {
        let _g = serial();
        isolate_test_storage();
        let seed = [0x61; 32];
        let _session = session_test_lock();
        let _vault = open_session_vault(seed, [0x62; 32], [0x63; 32]).expect("session vault");
        let dir = scratch("wrapped-rest");
        for (raw, chunked) in [(sample(70_000, 0x0A), false), (sample(BLOB_CHUNK_SIZE * 2 + 1234, 0x0B), true)] {
            let raw_hash = *blake3::hash(&raw).as_bytes();
            let (hb, m) = blob_store_wrapped(&seed, &raw, None).expect("store wrapped");
            assert_eq!(m.is_some(), chunked, "one value under a chunk, chunks + manifest past one");
            assert_eq!(hb, wrapped::wrap(&raw, None).unwrap().hb, "the stored name is the deterministic wrapper's hb");
            assert!(blob_present_probe_now(&hb), "held under its hb");
            assert!(!blob_present_probe_now(&raw_hash), "and not under the raw hash: no alias");
            assert!(blob_load(&seed, &raw_hash).is_none());
            assert_eq!(blob_load(&seed, &hb).as_deref(), Some(raw.as_slice()), "a load by the hb is the original");
            let wire = blob_load_wire(&seed, &hb).expect("wire load");
            assert_eq!(wire, wrapped::wrap(&raw, None).unwrap().bytes, "the wire load is the document as stored");
            assert!(blob_binds(&wire, &hb));
            assert!(wrapper_landed_ok(&hb));
            let out = dir.join(if chunked { "big.bin" } else { "small.bin" });
            assert_eq!(blob_write_file(&seed, &hb, &out), Some(raw.len() as u64));
            assert_eq!(std::fs::read(&out).expect("read back"), raw, "Save writes the original byte-exact");
            blob_delete(&hb);
            assert!(!blob_present_probe_now(&hb), "a delete clears it");
            assert!(blob_load(&seed, &hb).is_none());
        }
        std::fs::remove_dir_all(&dir).expect("remove scratch dir");
    }

    /// WHAT GOES OUT BINDS TO THE NAME IT GOES OUT UNDER (a push or a serve, one value or chunks): the bytes a holder sends for a wrapper's hb pass the receiver's check and land as the original — and the unwrapped original, sent under that hb, never would.
    #[test]
    fn what_goes_out_binds_to_the_name_it_goes_out_under() {
        let _g = serial();
        isolate_test_storage();
        let seed = [0x64; 32];
        let _session = session_test_lock();
        let _vault = open_session_vault(seed, [0x65; 32], [0x66; 32]).expect("session vault");
        // One value: the whole-blob frame carries blob_load_wire's bytes.
        let raw = sample(90_000, 0x1C);
        let (hb, _) = blob_store_wrapped(&seed, &raw, None).expect("store wrapped");
        let sent = blob_load_wire(&seed, &hb).expect("wire load");
        assert!(blob_binds(&sent, &hb), "the receiver's check passes");
        assert!(!blob_binds(&blob_load(&seed, &hb).unwrap(), &hb), "the original under the hb would be refused");
        blob_delete(&hb);
        blob_store(&seed, &hb, &sent).expect("the receiver stores what landed");
        assert!(wrapper_landed_ok(&hb));
        assert_eq!(blob_load(&seed, &hb).as_deref(), Some(raw.as_slice()));
        blob_delete(&hb);
        // Chunked: the serve sends the manifest and each chunk as stored; the chunks stream-verify to the hb, and the receiver's landing is the original.
        let raw = sample(BLOB_CHUNK_SIZE * 2 + 77, 0x2D);
        let (hb, m) = blob_store_wrapped(&seed, &raw, None).expect("store wrapped");
        let m = m.expect("chunked");
        let chunks: Vec<Vec<u8>> = m.chunks.iter().map(|h| blob_chunk_load(h).expect("chunk")).collect();
        let mut v = wrapped::StreamVerifier::new(hb);
        for c in &chunks {
            v.update(c).expect("chunk streams");
        }
        v.finish().expect("the served chunks hash to the hb");
        blob_delete(&hb);
        assert!(!blob_present_probe_now(&hb));
        blob_manifest_store(&seed, &hb, &m).expect("manifest lands");
        blob_store_many(&seed, m.chunks.iter().copied().zip(chunks).collect()).expect("chunks land");
        assert!(blob_present_probe_now(&hb));
        assert!(wrapper_landed_ok(&hb));
        assert_eq!(blob_load(&seed, &hb).as_deref(), Some(raw.as_slice()));
        blob_delete(&hb);
    }

    /// A landing whose bytes bind to nothing — neither its own hash nor a wrapper of that hb — is deleted, never kept as held.
    #[test]
    fn a_landing_that_binds_to_nothing_is_deleted() {
        let _g = serial();
        isolate_test_storage();
        let seed = [0x67; 32];
        let _session = session_test_lock();
        let _vault = open_session_vault(seed, [0x68; 32], [0x69; 32]).expect("session vault");
        let name = [0x7E; 32];
        blob_store(&seed, &name, b"not the bytes that name").expect("store");
        assert!(blob_present_probe_now(&name));
        assert!(!wrapper_landed_ok(&name));
        assert!(!blob_present_probe_now(&name), "gone again, to be asked for anew");
        // A raw blob always passes.
        let raw = sample(5_000, 0x3E);
        let raw_hash = *blake3::hash(&raw).as_bytes();
        blob_store(&seed, &raw_hash, &raw).expect("store raw");
        assert!(wrapper_landed_ok(&raw_hash));
        blob_delete(&raw_hash);
    }

    /// THE RE-WRAP PASS: a v122–145 row whose raw copy is held but whose wrapper is not gets the EXACT wrapper rebuilt under its `fw`; the raw copy stays; a raw copy that wraps to another hb is left alone and nothing is stored under the row's `fw`.
    #[test]
    fn the_rewrap_pass_rebuilds_the_exact_wrapper_from_a_raw_copy() {
        let _g = serial();
        isolate_test_storage();
        let seed = [0x6A; 32];
        let _session = session_test_lock();
        let _vault = open_session_vault(seed, [0x6B; 32], [0x6C; 32]).expect("session vault");
        for raw in [sample(40_000, 0x4F), sample(BLOB_CHUNK_SIZE + 9, 0x50)] {
            let raw_hash = *blake3::hash(&raw).as_bytes();
            blob_store_any(&seed, &raw_hash, &raw).expect("raw copy");
            let fw = wrapped::wrap(&raw, None).unwrap();
            assert!(!blob_present_probe_now(&fw.hb));
            assert_eq!(rewrap_raw_copies(&seed, &[(raw_hash, fw.hb)]), (1, 0));
            assert!(blob_present_probe_now(&fw.hb), "the wrapper is held under the row's fw");
            assert_eq!(blob_load_wire(&seed, &fw.hb), Some(fw.bytes.clone()), "byte for byte the document the sender made");
            assert!(blob_present_probe_now(&raw_hash), "the raw copy is never deleted by the pass");
            assert_eq!(rewrap_raw_copies(&seed, &[(raw_hash, fw.hb)]), (0, 0), "a held wrapper is not rebuilt again");
            blob_delete(&fw.hb);
            blob_delete(&raw_hash);
        }
        let raw = sample(3_000, 0x61);
        let raw_hash = *blake3::hash(&raw).as_bytes();
        blob_store(&seed, &raw_hash, &raw).expect("raw copy");
        let other = [0x7F; 32];
        assert_eq!(rewrap_raw_copies(&seed, &[(raw_hash, other)]), (0, 1));
        assert!(!blob_present_probe_now(&other), "nothing stored under an fw the raw copy does not wrap to");
        blob_delete(&raw_hash);
    }

    /// A file streamed IN from disk must be byte-identical to the same file stored whole — same content hash, same chunk hashes, same manifest — or a drop and a pick would address the same bytes differently and neither could fetch the other's.
    /// This is the property that lets a bridge drop skip the 256 MB picker cap: the cap is RAM at pick time, and a path has no such bound.
    #[test]
    fn a_streamed_file_hashes_like_a_whole_one() {
        let _g = serial();
        isolate_test_storage();
        // The blob store writes identity-scoped entries thru the DEVICE vault, so the session open is the setup — a bare FlatStorage::new leaves the device vault identityless and every put refuses ("identity not set").
        let seed = [0x5E; 32];
        let _session = session_test_lock();
        let _vault = open_session_vault(seed, [0x5F; 32], [0x60; 32]).expect("session vault");
        // Deliberately several chunks plus a SHORT final one — the boundary the read loop is most likely to get wrong.
        let mut bytes = Vec::new();
        for i in 0..(BLOB_CHUNK_SIZE * 2 + 1234) {
            bytes.push((i % 251) as u8);
        }
        let dir = std::env::temp_dir().join(format!("photon-blobstream-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        let path = dir.join("pigeon.bin");
        std::fs::write(&path, &bytes).expect("write");

        let whole_hash = *blake3::hash(&bytes).as_bytes();
        let (streamed_hash, m) = blob_store_file(&seed, &path).expect("stream in");
        assert_eq!(streamed_hash, whole_hash, "the streamed hash IS the file's hash");
        let m = m.expect("past one chunk, so a manifest");
        assert_eq!(m.size, bytes.len() as u64);
        assert_eq!(m.chunks.len(), 3, "two full chunks and a short tail");
        // The same split the whole-buffer path produces.
        let expect = BlobManifest::of(&bytes);
        assert_eq!(m.chunks, expect.chunks, "chunk boundaries and hashes must match the picker path exactly");

        // And it round-trips back out to disk.
        let back = dir.join("out.bin");
        assert!(blob_write_file(&seed, &streamed_hash, &back).is_some(), "streams back out");
        assert_eq!(std::fs::read(&back).expect("read back"), bytes, "byte-identical after the round trip");
        std::fs::remove_dir_all(&dir).expect("remove scratch dir");
    }

    /// The launch screen draws from these, so every write that moves the truth moves them with it.
    #[test]
    fn the_launch_facts_follow_the_binding_and_the_unattended_flag() {
        let _g = serial();
        isolate_test_storage();
        install_device_secret([0x5Cu8; 32]);
        set_device_flag(UNATTENDED_FLAG, true);
        assert_eq!(launch_unattended(), Some(true));
        set_device_flag(UNATTENDED_FLAG, false);
        assert_eq!(launch_unattended(), Some(false));
        device_binding::bind(&[7u8; 32]);
        assert_eq!(launch_bound(), Some(true));
        device_binding::clear();
        assert_eq!(launch_bound(), Some(false));
        device_binding::bind(&[7u8; 32]);
        assert!(retire_and_discard_device_vault().unwrap());
        assert_eq!((launch_bound(), launch_unattended()), (Some(false), Some(false)), "a wiped device carries no identity and arms nothing");
    }

    /// THE census rule (Nick, verbatim, 2026-08-20): a file in the primary or secondary dir that doesn't match `<device token>.vsf` or the log "goes bye bye. no backey uppey, no convertey, no touchey." Strays don't need to be known by name to die, file-era artifacts included — nothing is imported into the vault.
    #[test]
    fn census_sweep_auto_nukes_strays() {
        let _g = serial();
        isolate_test_storage();
        // Spend log_dir's ONE-SHOT old-log migration (OLD_LOG_SWEPT) before planting the log. That Once deletes photon.log.vsf from the CONFIG dir — a legitimate one-time move to the temp dir — and if it fires after this test plants its bait the assertion below blames the census for a file the census never touches (its keep list names the log explicitly).
        // Called DIRECTLY rather than thru a log macro: a log line only buffers into LOG_PENDING and the sink opens lazily, so macro-first merely made the race rarer instead of ending it — which is exactly how it came back.
        #[cfg(feature = "logging")]
        crate::log_dir();
        let secret = [0x9Du8; 32];
        let dir = photon_config_dir().unwrap();
        std::fs::create_dir_all(dir.join("junkdir")).unwrap();
        std::fs::write(dir.join("junkdir/orphan.bin"), b"x").unwrap();
        std::fs::write(dir.join("mystery.dat"), b"x").unwrap();
        std::fs::write(dir.join("photon.log.vsf"), b"log").unwrap();
        std::fs::create_dir_all(dir.join("blobs")).unwrap();
        std::fs::write(dir.join("blobs/orphan.bin"), vec![0xEEu8; 64]).unwrap();
        let key = blake3::derive_key("photon.device_binding.v0", &secret);
        std::fs::write(dir.join("device_binding.vsf"), kete::encrypt_bytes(&[0x77u8; 32], &key).unwrap()).unwrap();
        std::fs::write(dir.join("unattended_reboot"), b"operator opt-in").unwrap();
        std::fs::write(dir.join("settings.vsf"), b"dead-knobs").unwrap();
        install_device_secret(secret);
        let v = device_vault().unwrap();
        assert!(!dir.join("junkdir").exists(), "stray dir survived the census");
        assert!(!dir.join("mystery.dat").exists(), "stray file survived the census");
        assert!(!dir.join("blobs").exists(), "blobs dir survived the census");
        assert!(!dir.join("device_binding.vsf").exists(), "binding file survived the census");
        assert!(!dir.join("unattended_reboot").exists(), "marker file survived the census");
        assert!(!dir.join("settings.vsf").exists(), "settings file survived the census");
        assert!(dir.join("photon.log.vsf").exists(), "the log must survive the census");
        // No conversion: deleted files leave NOTHING behind in the vault.
        assert_eq!(v.read_device("binding/party").unwrap(), None);
        assert_eq!(v.read_device("flags/unattended_reboot").unwrap(), None);
    }

    /// Blobs are vault values at identity-keyed addresses — store/presence/load/delete all vault-side; a planted file-era blobs/ dir is deleted, not imported.
    #[test]
    fn blobs_live_in_the_vault() {
        let _g = serial();
        isolate_test_storage();
        let identity = [0x6Au8; 32];
        let vault_seed = [0x6Bu8; 32];
        let secret = [0x6Cu8; 32];
        let dir = photon_config_dir().unwrap().join("blobs");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("deadbeef00.bin"), vec![0xCDu8; 128]).unwrap();
        let _session = session_test_lock();
        let _vault = open_session_vault(identity, vault_seed, secret).unwrap();
        assert!(!dir.exists(), "blobs dir survived the census");
        // Fresh store / presence / load / delete round trip, all vault-side.
        let p2 = vec![0xAB; 300_000];
        let h2 = *blake3::hash(&p2).as_bytes();
        blob_store(&identity, &h2, &p2).unwrap();
        // The render-side ask is a cache lookup and queues the probe; the probe itself is what answers from the vault.
        assert_eq!(blob_present_known(&h2), None);
        assert!(take_presence_wanted().contains(&h2));
        assert!(blob_present_probe_now(&h2));
        assert!(blob_present(&h2), "the probe's answer is cached");
        assert_eq!(blob_load(&identity, &h2), Some(p2));
        blob_delete(&h2);
        assert!(!blob_present_probe_now(&h2));
        assert!(!blob_present(&h2));
    }

    /// THE census contract: after a session opens over a full file-era sprawl (strays + blobs + a legacy `Photon/` sibling dir), the config tree holds EXACTLY the ring + log — every stray deleted, the legacy dir gone wholesale.
    #[test]
    fn end_state_census_is_the_vault_alone() {
        let _g = serial();
        isolate_test_storage();
        let identity = [0x7Au8; 32];
        let vault_seed = [0x7Bu8; 32];
        let secret = [0x7Cu8; 32];
        let cfg = photon_config_dir().unwrap();
        std::fs::create_dir_all(cfg.join("blobs")).unwrap();
        std::fs::write(cfg.join("blobs/aa.bin"), vec![0xAAu8; 96]).unwrap();
        std::fs::write(cfg.join("unattended_reboot"), b"on").unwrap();
        std::fs::write(cfg.join("settings.vsf"), b"dead").unwrap();
        // The pre-unification parking lot: a capital-P sibling dir with an old per-identity ring in it.
        let legacy_dir = cfg.parent().unwrap().join("Photon");
        std::fs::create_dir_all(&legacy_dir).unwrap();
        std::fs::write(legacy_dir.join("oldring.vsf"), vec![0x11u8; 256]).unwrap();

        let _session = session_test_lock();
        let _vault = open_session_vault(identity, vault_seed, secret).unwrap();

        // Census: the strays and the blobs dir are gone from the config dir, and the legacy dir is gone wholesale.
        let leftovers: Vec<String> = std::fs::read_dir(&cfg)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n != "photon.log.vsf")
            .collect();
        assert!(leftovers.is_empty(), "config-dir strays survived: {:?}", leftovers);
        assert!(!legacy_dir.exists(), "legacy Photon/ dir survived the census");
        // The device-vault rings exist at both mirror paths. (Per-dir "exactly one file" isn't assertable here — the test root is shared by the whole parallel suite, so sibling tests' vaults coexist; the field census is the two rings.)
        let device_name = tohu::device_vault_path_name(APP.id, &secret);
        let ring_paths = kete::vault_ring_paths(APP, &vault_seed, &secret).unwrap();
        for p in &ring_paths {
            let ring = p.parent().unwrap().join(format!("{}.vsf", device_name));
            assert!(ring.exists(), "device ring missing: {}", ring.display());
        }
    }

    /// THE born-empty contract: a fresh vault holds ZERO entries — no imports, no parked ciphertext, nothing. History reaches a new device from the FLEET (chain replication + history sync), never from local file archaeology. A re-open writes nothing either.
    #[test]
    fn fresh_vault_is_born_empty() {
        let _g = serial();
        isolate_test_storage();
        let vault_seed = [0x4Au8; 32];
        let device_secret = [0x4Bu8; 32];
        let _session = session_test_lock();
        let vault = open_session_vault([0x49u8; 32], vault_seed, device_secret).unwrap();
        // The one entry an open mints is the device's vault salt (2026-12-01, the domain key's device half); nothing of anyone's history.
        assert_eq!(vault.live_addrs().unwrap().len(), 1, "fresh vault holds more than its salt");
        assert!(vault.read_device("vault/salt").unwrap().is_some_and(|s| s.len() == 32), "the salt is the one entry");
        drop(vault);
        let again = open_session_vault([0x49u8; 32], vault_seed, device_secret).unwrap();
        assert_eq!(again.live_addrs().unwrap().len(), 1, "a bare re-open wrote entries");
        // And the identity scope round-trips.
        again.write("state/probe", b"x").unwrap();
        assert_eq!(again.read("state/probe").unwrap(), Some(b"x".to_vec()));
    }

    /// The Android unbind bug, desktop analogue (owner 2026-11-22): a wipe retires the device vault and discards it thru kete in this process, so the next session's open takes a NEW identity, and the old handle errs instead of writing into deleted files.
    #[test]
    fn wipe_then_new_identity_opens_in_one_process() {
        let _g = serial();
        isolate_test_storage();
        let device_secret = [0x5Du8; 32];
        let _session = session_test_lock();
        let old = open_session_vault([0x5Au8; 32], [0x5Bu8; 32], device_secret).unwrap();
        old.write("state/probe", b"old").unwrap();
        // The field error: without a retire the cached engine still carries the old identity and refuses the next.
        assert!(open_session_vault([0x5Eu8; 32], [0x5Fu8; 32], device_secret).is_err());
        assert!(retire_and_discard_device_vault().unwrap(), "the device vault was on disk to discard");
        assert!(old.read("state/probe").is_err(), "a stale handle read a discarded vault");
        assert!(old.write("state/probe", b"x").is_err(), "a stale handle wrote into a discarded vault");
        let fresh = open_session_vault([0x5Eu8; 32], [0x5Fu8; 32], device_secret).unwrap();
        assert!(!std::sync::Arc::ptr_eq(&old, &fresh));
        assert_eq!(fresh.read("state/probe").unwrap(), None, "the new identity inherited the old vault");
        fresh.write("state/probe", b"new").unwrap();
        assert_eq!(fresh.read("state/probe").unwrap(), Some(b"new".to_vec()));
    }
}

#[cfg(all(test, unix))]
mod private_dir_tests {
    use super::private_dir_ok;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    /// UPW-013: the fallback runtime dir is made 0700, an open one of ours is tightened, and a symlink, a file or another user's directory is refused.
    #[test]
    fn private_dir_is_ours_0700_and_never_a_symlink() {
        let uid = unsafe { libc::getuid() };
        let base = std::env::temp_dir().join(format!("photon-privdir-{}", std::process::id()));
        if let Err(e) = std::fs::remove_dir_all(&base) {
            assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
        }
        std::fs::create_dir_all(&base).unwrap();
        let fresh = base.join("fresh");
        assert!(private_dir_ok(&fresh, uid));
        assert_eq!(std::fs::metadata(&fresh).unwrap().mode() & 0o777, 0o700);
        let open = base.join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(private_dir_ok(&open, uid));
        assert_eq!(std::fs::metadata(&open).unwrap().mode() & 0o777, 0o700);
        let link = base.join("link");
        std::os::unix::fs::symlink(&open, &link).unwrap();
        assert!(!private_dir_ok(&link, uid));
        assert!(!private_dir_ok(&fresh, uid + 1));
        let file = base.join("file");
        std::fs::write(&file, b"x").unwrap();
        assert!(!private_dir_ok(&file, uid));
        std::fs::remove_dir_all(&base).unwrap();
    }
}
