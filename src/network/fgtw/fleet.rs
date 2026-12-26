//! FGTW client adapter — photon's binding of the shared `fgtw` crate to its own HTTP + storage stack.
//!
//! All the substrate now lives in the crate, re-exported here so photon's `crate::network::fgtw::fleet::*` call sites are unchanged:
//! `fgtw::fleet` (the membership chain), `fgtw::fanout` (fan-out crypto), `fgtw::fstate` (roster codec), `fgtw::pair` (pairing words), and `fgtw::client` (the fetch-then-sign oracle).
//! What's left here is the *binding*: [`PhotonTransport`] (FGTW's HTTP over photon's warm-TLS pool + short error UX) and [`PhotonSealer`] (roster AEAD over `kete`), plus thin same-signature wrappers that inject them — so the crate stays reqwest-free and photon keeps its own network stack.

// ── The v1 fleet-op genesis verify path is PERMANENT (decision 2026-10-06; docs/identity-succession.md "Sunset decision") ──
// New fleets found under v2 (no identity_sig); fgtw/src/fleet.rs still folds a v1 genesis (verify_identity_binding when the co-signature is present) because a chain is immutable and append-only: every fleet founded before the cutover is a v1 chain for as long as it exists, and the ONLY way it becomes v2 is a re-found thru the succession re-pin flow, whose emit side is unwired.
// A version tripwire sat here from 0.57 and was bumped four times (0.70, 0.82, 0.94, 0.106, 0.118) with the same unmet precondition each time — the precondition was never about app versions: with 20 of 20 clients current, every chain would still be v1. The honest criterion is "no contact anywhere pins a v1 genesis", a census over pinned genesis ops, and no re-found flow exists to make it true.
// So the v1 path is kept as a reader of a SIGNED BINARY genesis (one extra Ed25519 verify over typed VSF, fail-closed, strictly stricter than v2) — not a compat text hatch, and not dead weight: Nick's own fleet and every friend's fold thru it. Delete it only in the same change that deletes the last v1 chain, if that day ever comes.

pub use fgtw::fanout::{
    fanout_from_bytes, fanout_needs_rotation, fanout_open, fanout_seal, fanout_to_bytes,
    new_fleet_key, FanoutWrap,
};
pub use fgtw::fleet::{
    bindreq_signing_bytes, et_to_osc, scheme, BindRequest, Egg, FleetOp, FoldError, MembershipBlob,
    OpKind, SuccessorRecord, BINDREQ_FRESH_OSC, CONSENT_WINDOW_OSC,
};
pub use fgtw::fstate::{merge_rosters, roster_from_bytes, roster_to_bytes, RosterEntry};
pub use fgtw::pq::{eggs_from_bytes, eggs_to_bytes, verify_egg, verify_eggs, FleetSigner, KeyBundle, SigningBundle};
pub use fgtw::pair::{
    device_name_default, first_bad_pair_word, keyed_pseudonym, masked_device_words, pair_word_list,
    pair_word_tokens, pair_words, parse_pair_event, word_mask, PAIR_WORD_COUNT,
};

use crate::network::fgtw::Keypair;
use fgtw::client::{FgtwResponse, FgtwTransport, FleetSealer};

#[cfg(not(target_os = "ferros"))]
use crate::network::http::SEED_HTTPS as FGTW_URL;

// ── Transport injection: the crate owns the FGTW protocol; photon supplies the raw HTTP (pooled reqwest, warm TLS, short "No connection to FGTW" errors) and the roster AEAD (kete). ──

/// Photon's HTTP reach to FGTW: POST via the shared pooled client, hand the crate back `{status, body}` so it owns the `error`-frame reason / success interpretation.
pub(crate) struct PhotonTransport;
impl FgtwTransport for PhotonTransport {
    /// ferros has no TLS: the same POST over plain HTTP on port 80, which fgtw.org answers as it answers HTTPS (every body a signed VSF document, folded and verified here). The peers still come first (the held chains above); fgtw.org stays the mirror asked last.
    #[cfg(target_os = "ferros")]
    fn post(&self, body: Vec<u8>) -> Result<FgtwResponse, String> {
        fgtw_log_to_ours();
        let (status, body) = crate::platform::ferros_http::post(crate::network::http::SEED_HOST, 80, "/", "application/octet-stream", &body).map_err(|e| {
            crate::logf!("FGTW: plain HTTP to fgtw.org failed: {}", e);
            "No connection to FGTW".to_string()
        })?;
        Ok(FgtwResponse { status, body })
    }

    #[cfg(not(target_os = "ferros"))]
    fn post(&self, body: Vec<u8>) -> Result<FgtwResponse, String> {
        fgtw_log_to_ours();
        let resp = crate::network::http::blocking()
            .post(FGTW_URL)
            .timeout(std::time::Duration::from_secs(15))
            .header("Content-Type", "application/octet-stream")
            .body(body)
            .send()
            .map_err(|e| crate::network::http::short_send_error("reach FGTW", &e))?;
        let status = resp.status().as_u16();
        let body = resp
            .bytes()
            .map_err(|e| crate::network::http::short_send_error("reach FGTW", &e))?
            .to_vec();
        Ok(FgtwResponse { status, body })
    }
}

/// The fgtw crate's own account of what it did (a seed mirror that failed, a grow refused) into this app's log, registered before the first call that can say anything: every such call reaches the transport first.
fn fgtw_log_to_ours() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| fgtw::set_log(crate::log));
}

/// Photon's roster AEAD: the same `kete` per-key ChaCha20-Poly1305 the vault uses, so fleet-state ciphertext stays byte-identical.
struct PhotonSealer;
impl FleetSealer for PhotonSealer {
    fn seal(&self, plaintext: &[u8], key: &[u8; 32]) -> Result<Vec<u8>, String> {
        kete::encrypt_bytes(plaintext, key)
    }
    fn open(&self, sealed: &[u8], key: &[u8; 32]) -> Result<Vec<u8>, String> {
        kete::decrypt_bytes(sealed, key)
    }
}

// ── The chains this device HOLDS (peers-first, seed-last — docs/peers-are-fgtw.md, Nick 2026-10-26: "not sure why we have to rely on this fgtw.org unless everyone on our list does not respond"). ──
//
// The rule (which copy wins, what the seed calls do with a held copy) is fgtw's (`fgtw::held`, moved there 2026-11-08 so every client of a fleet holds chains alike); the held set itself is this process's. Our own chain is persisted to the vault by the app (devices.rs `fleet_chain_store`) and reloaded at attest, so a device that never reaches the seed still serves its fleet's chain to friends and joiners.

/// `e` run with the live transport while the seed answers, else the offline one (fleet.rs "Peers first for the fleet key"), for an fgtw operation that reads the seed as a mirror.
macro_rules! with_seed {
    (|$t:ident| $e:expr) => {
        if crate::network::fgtw::fleet::seed_up() {
            let $t = &crate::network::fgtw::fleet::PhotonTransport;
            $e
        } else {
            let $t = &crate::network::fgtw::fleet::OfflineTransport;
            $e
        }
    };
}
pub(crate) use with_seed;

static HELD_STORE: std::sync::Mutex<fgtw::held::HeldChains> = std::sync::Mutex::new(fgtw::held::HeldChains::new());

/// The held chains as every chain call sees them: the store, and one thing read off each chain offered to it, which lattice key the chain knows this device by ([`lattice_word`]).
/// Read at the offer and not by the caller, because a chain write fetches, holds and signs inside one fgtw call: the signer has to know the chain's word before the signature, and the hold is the one step between.
struct Held;
static HELD_CHAINS: Held = Held;

impl fgtw::held::ChainHold for Held {
    fn held(&self, handle_proof: &[u8; 32]) -> Option<MembershipBlob> {
        HELD_STORE.held(handle_proof)
    }
    fn hold(&self, blob: &MembershipBlob) -> bool {
        lattice_word(blob);
        let took = HELD_STORE.hold(blob);
        // Only a chain the store took: an older copy arriving late must not put a device's old bundle back.
        if took {
            note_bundles(blob);
        }
        took
    }
    fn held_claimed(&self, handle_proof: &[u8; 32], genesis: &[u8; 32]) -> Option<MembershipBlob> {
        HELD_STORE.held_claimed(handle_proof, genesis)
    }
    fn held_at_handle(&self, handle_proof: &[u8; 32]) -> Option<MembershipBlob> {
        HELD_STORE.held_at_handle(handle_proof)
    }
    fn hold_claimed(&self, blob: &MembershipBlob) -> bool {
        let took = HELD_STORE.hold_claimed(blob);
        if took {
            note_bundles(blob);
        }
        took
    }
}

/// The bundle each device declared, off every chain held this session and every contact record read from the vault: what a frame from that device is checked against ([`frame_eggs`]).
/// A plain list searched in order: a few devices per person, read once per frame.
static DEVICE_BUNDLES: std::sync::Mutex<Vec<([u8; 32], KeyBundle)>> = std::sync::Mutex::new(Vec::new());

fn note_bundles(blob: &MembershipBlob) {
    let Ok(declared) = blob.bundles() else { return };
    let Ok(mut known) = DEVICE_BUNDLES.lock() else { return };
    for (device, bundle) in declared {
        match known.iter_mut().find(|(d, _)| *d == device) {
            Some(entry) => entry.1 = bundle,
            None => known.push((device, bundle)),
        }
    }
}

/// The bundle a chain held this session, or the vault's contact record, declares for `device`.
pub fn device_bundle(device: &[u8; 32]) -> Option<KeyBundle> {
    DEVICE_BUNDLES.lock().ok().and_then(|known| known.iter().find(|(d, _)| d == device).map(|(_, b)| b.clone()))
}

/// A member's bundle read back from a contact record in the vault (storage/contacts.rs), where it was written from a fold this device made: kept unless a chain held this session already gave one for the device, which is the newer word.
pub fn note_stored_bundle(bundle: &KeyBundle) {
    let device = bundle.ed25519();
    let Ok(mut known) = DEVICE_BUNDLES.lock() else { return };
    if !known.iter().any(|(d, _)| *d == device) {
        known.push((device, bundle.clone()));
    }
}

/// What the eggs on a device-signed frame say, judged against the bundle its signer declared in a chain held here.
pub enum FrameEggs {
    /// Every egg the signer's bundle calls for is there and verifies; or no chain held here declares a bundle for the signer, and the frame stands on its Ed25519 anchor, which its reader checks.
    Good,
    /// The frame carries a lattice egg of the scheme the held bundle does NOT name: the signer moved its lattice key and our copy of its chain is the old one. Refused, and the signer is owed a fresh read of its chain ([`take_moved`]).
    Moved,
    /// The lattice egg is missing or does not verify under the declared key.
    Bad(String),
}

/// Check a frame's lattice egg (the half vsf leaves to policy: it verifies the Ed25519 anchor alone).
/// A device that declared a lattice key is held to it on every frame: a frame from it with the anchor alone is a stripped frame, the downgrade the second egg exists to close.
/// `anchor_enough`: the frame is of a kind sent with the Ed25519 egg alone (protocol.rs `ANCHOR_ONLY`, the presence and path chatter), so a missing lattice egg is no fault; one that IS there is still checked like any other, which is what lets these kinds take the second egg back later with no flag day.
pub fn frame_eggs(bytes: &[u8], anchor_enough: bool) -> FrameEggs {
    let Ok(signer) = vsf::verification::extract_signer_pubkey(bytes) else { return FrameEggs::Good };
    let Some(bundle) = device_bundle(&signer) else { return FrameEggs::Good };
    let lattice = bundle.mask() & scheme::MASK_LATTICE;
    if lattice == 0 {
        return FrameEggs::Good;
    }
    if anchor_enough && !vsf::verification::header_eggs(bytes).is_ok_and(|(_, eggs, _)| eggs.iter().any(|e| e.scheme == scheme::FALCON512 || e.scheme == scheme::FN_DSA_512_SPIRIX)) {
        return FrameEggs::Good;
    }
    let held = if lattice & (1 << scheme::FALCON512) != 0 { scheme::FALCON512 } else { scheme::FN_DSA_512_SPIRIX };
    let other = if held == scheme::FALCON512 { scheme::FN_DSA_512_SPIRIX } else { scheme::FALCON512 };
    if vsf::verification::header_eggs(bytes).is_ok_and(|(_, eggs, _)| eggs.iter().any(|e| e.scheme == other) && !eggs.iter().any(|e| e.scheme == held)) {
        moved_heard(signer);
        return FrameEggs::Moved;
    }
    match fgtw::pq::verify_envelope(bytes, &bundle, scheme::MASK_BASE | lattice) {
        Ok(_) => FrameEggs::Good,
        Err(e) => FrameEggs::Bad(e),
    }
}

/// Signers heard under a lattice key our copy of their chain does not hold: (every one noted this session, those not yet handed to the receive loop).
static MOVED_HEARD: std::sync::Mutex<(Vec<[u8; 32]>, Vec<[u8; 32]>)> = std::sync::Mutex::new((Vec::new(), Vec::new()));

fn moved_heard(signer: [u8; 32]) {
    let Ok(mut heard) = MOVED_HEARD.lock() else { return };
    if heard.0.contains(&signer) {
        return;
    }
    // WHY the cap: the list is fed by frames off the network, one entry per device a held chain names; 64 bounds it, oldest out, and a signer dropped from it is only noted once more.
    if heard.0.len() >= 1 << 6 {
        heard.0.remove(0);
    }
    heard.0.push(signer);
    heard.1.push(signer);
}

/// The signers newly heard under a moved lattice key, each handed out once: the receive loop raises the stale-fold notice for them, and the UI reads their fleet again.
pub fn take_moved() -> Vec<[u8; 32]> {
    MOVED_HEARD.lock().map(|mut heard| std::mem::take(&mut heard.1)).unwrap_or_default()
}

/// Should `new` replace `old` as the held copy of one fleet's chain? Both must have folded already.
pub(crate) fn prefer(new: &MembershipBlob, old: &MembershipBlob) -> bool {
    fgtw::held::prefer(new, old)
}

/// The chain we hold for `handle_proof`, if any.
pub fn held_chain(handle_proof: &[u8; 32]) -> Option<MembershipBlob> {
    fgtw::held::ChainHold::held(&HELD_CHAINS, handle_proof)
}

/// Keep `blob` as the held copy of its fleet's chain if it is preferred over what we hold (or we hold nothing). Returns whether the held copy changed. The caller has folded it.
pub fn hold_chain(blob: &MembershipBlob) -> bool {
    fgtw::held::ChainHold::hold(&HELD_CHAINS, blob)
}

/// A chain handed to us by a PEER (a `fleet_resp` frame, or our own vault copy at attest): parse, fold, require it to claim the slot `handle_proof`, hold it if preferred. Returns the fold facts the contact drain adopts — (members, tip eagle time, genesis hash) — or why it was refused. Who sent it does not matter: the chain is self-verifying (every op signed by a member, consent eggs inside), and the drain's genesis pin + monotonic tip decide what is adopted.
pub fn adopt_chain_bytes(handle_proof: &[u8; 32], bytes: &[u8]) -> Result<(MembershipBlob, Vec<[u8; 32]>, i64, [u8; 32]), String> {
    fgtw::held::adopt_chain_bytes(&HELD_CHAINS, handle_proof, bytes)
}

// ── Oracle wrappers: identical signatures to the pre-migration free functions, transport/sealer injected. ──

/// The identity's fleet chain: the seed's copy when it answers, else the copy we hold; `None` only when neither exists. A seed copy that folds is held; where the two differ, `prefer` picks (a local extension the seed never received outranks the seed's prefix). Parsed but not trusted until `fold()` — a caller that trusts the result folds it.
pub fn fetch(handle_proof: &[u8; 32]) -> Result<Option<MembershipBlob>, String> {
    with_seed!(|t| fgtw::held::fetch(t, &HELD_CHAINS, handle_proof))
}

/// Publish a new (or extended) chain to the seed (`stale` reason → `"fleet: stale"` for the retry loop). The blob is held locally first, whatever the seed says: the chain is the fleet's, the seed mirrors it.
pub fn publish(blob: &MembershipBlob) -> Result<(), String> {
    with_seed!(|t| fgtw::held::publish(t, &HELD_CHAINS, blob))
}

/// Fetch a contact's published succession record, or `None` if none exists (docs/identity-succession.md). Structural only — the caller runs `SuccessorRecord::verify_for_pin` against its own pin.
pub fn fetch_successor(handle_proof: &[u8; 32]) -> Result<Option<SuccessorRecord>, String> {
    fgtw::client::fetch_successor(&PhotonTransport, handle_proof)
}

/// Ensure this device is a current fleet member before an authorised write (genesis-claim only when no chain is held and the seed has none).
pub fn ensure_member(
    device_key: &Keypair,
    handle_proof: &[u8; 32],
    identity_seed: &[u8; 32],
) -> Result<(), String> {
    let (plate, kind) = our_plate();
    // The held chain first (fgtw::held::ensure_member_held): while this device holds its fleet's chain, an empty seed slot is refilled from it, never claimed with a new genesis.
    match fgtw::held::ensure_member_held(&PhotonTransport, &HELD_CHAINS, &signer_for(device_key), handle_proof, identity_seed, plate, kind) {
        Ok(()) => Ok(()),
        // THE SEED IS A MIRROR (Nick 2026-11-02: a phone in a mine with a vault full of working addresses must not be gated on the web): membership is decided by the chain this device holds, folded here like anywhere else. Only a device the held chain does not list is sent to a sibling; only a device holding no chain at all needs the seed, and that is the first attest of a fresh identity.
        Err(e) if seed_unreachable(&e) => {
            let me = device_key.public.to_bytes();
            match held_chain(handle_proof).map(|c| c.fold().map(|m| m.contains(&me))) {
                Some(Ok(true)) => {
                    crate::logf!("FLEET: seed unreachable ({}) — this device folds as a member of the held chain, attesting from it", e);
                    Ok(())
                }
                Some(Ok(false)) => Err("this device is not in the fleet — enroll it from an existing device first".into()),
                Some(Err(f)) => Err(format!("{e}; the held chain does not fold ({f:?})")),
                None => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

/// Whether `e`, from the seed client, says the seed could not be reached or did not answer, as opposed to a verdict it gave.
pub fn seed_unreachable(e: &str) -> bool {
    e.contains("No connection to FGTW") || e.contains("didn't answer in time") || e.starts_with("Couldn't ") || e.contains("FGTW transport")
}

/// Whether `me` folds as a current member of the chain this device holds for `handle_proof`.
pub fn held_member(handle_proof: &[u8; 32], me: &[u8; 32]) -> bool {
    fgtw::held::held_member(&HELD_CHAINS, handle_proof, me)
}

/// Bring the chain the vault keeps for this identity (`fleet_chain`, stored by every fold) into the held set, so a verdict asked before any network answer has the device's own copy to fold. Off the UI thread: it opens the session vault.
/// Nothing to do when a chain is already held, or the vault holds none (a first attest).
/// Only for the identity this device is bound to: opening the session vault sets its identity for the life of the process, and a probe runs for every handle typed. On a device bound to nobody the first handle probed took the vault (a typo, or a look at the mint offer), and the person's own handle after it failed with "vault already bound to a different identity" (the owner's reinstalled phone, 2026-12-11). An unbound device's vault holds no chain to read.
pub fn hold_vault_chain(identity_seed: &[u8; 32], handle_proof: &[u8; 32], device_secret: &[u8; 32]) {
    if held_chain(handle_proof).is_some() {
        return;
    }
    if !crate::storage::device_binding::bound_to(handle_proof, &crate::crypto::clutch::identity_party_id(identity_seed)) {
        return;
    }
    let Ok(vault) = crate::storage::open_session_vault(*identity_seed, crate::storage::vault_key_root(identity_seed), *device_secret) else {
        return;
    };
    let addr = crate::storage::vault_key("fleet_chain", identity_seed);
    if let Ok(Some(bytes)) = vault.read_addr(&addr) {
        match adopt_chain_bytes(handle_proof, &bytes) {
            Ok((blob, members, _, _)) => crate::logf!("FLEET: the vault's chain is held before the attest asks anyone — {} op(s), {} member(s)", blob.ops.len(), members.len()),
            Err(e) => crate::logf!("FLEET: the vault's chain copy was refused — {}", e),
        }
    }
}

/// This device is a member by the chain it holds itself (Nick 2026-11-09: "No reliance on fgtw.org whatsoever"): the held chain sits at this handle's slot, folds, lists `device` and has not locked it out.
/// No network: the attest of a device its own vault vouches for never waits on fgtw.org; the announce (and the worker's lockout refusal) follows once the session is open.
pub fn held_lists(handle_proof: &[u8; 32], device: &[u8; 32]) -> bool {
    let Some(chain) = held_chain(handle_proof) else {
        return false;
    };
    chain.genesis_handle_proof() == Some(*handle_proof)
        && chain.fold().is_ok_and(|m| m.contains(device))
        && chain.locked_out().is_ok_and(|l| !l.contains(device))
}

/// The current device-pubkey member set (empty if no fleet yet).
/// The scheme set the chain knows `device` can sign with — Ed25519 alone before its Declare, its declared bundle after. What a device passes as the mask when it signs anything a verifier will hold to its declared bundle (phonebook records); an egg for an undeclared scheme fails closed there. Ed25519 alone when the chain cannot be fetched.
pub fn declared_mask(handle_proof: &[u8; 32], device: &[u8; 32]) -> scheme::Mask {
    match fetch(handle_proof) {
        Ok(Some(chain)) => chain.declared_mask(device),
        _ => scheme::MASK_BASE,
    }
}

pub fn current_members(handle_proof: &[u8; 32]) -> Result<Vec<[u8; 32]>, String> {
    fgtw::client::current_members(&PhotonTransport, handle_proof)
}

/// The current member set for OUR OWN fleet, refusing a chain whose genesis `handle_proof` isn't the slot we queried — the every-fetch anti-swap check (docs/fleet-identity-remediation.md). A slot-consistency check, not an ownership proof (identity is handle-derived). Use this wherever the fetch feeds a trust decision about our own fleet; `current_members` stays for contact chains.
pub fn current_members_verified(handle_proof: &[u8; 32]) -> Result<Vec<[u8; 32]>, String> {
    fgtw::client::current_members_verified(&PhotonTransport, handle_proof)
}

/// The current member set + chain-tip eagle time (monotonic freshness guard for the fold-respecting trust rule).
/// Members + tip + generation id (genesis hash) + existed — the contact-refresh read (docs/lifecycle.md genesis pin).
pub fn current_members_full(
    handle_proof: &[u8; 32],
) -> Result<(Vec<[u8; 32]>, i64, [u8; 32], bool), String> {
    fgtw::client::current_members_full(&PhotonTransport, handle_proof)
}

pub fn current_members_with_ts(handle_proof: &[u8; 32]) -> Result<(Vec<[u8; 32]>, i64), String> {
    fgtw::client::current_members_with_ts(&PhotonTransport, handle_proof)
}

/// The contact-refresh read that ADOPTS BY CHAIN EXTENSION (security audit FGTW-03): the seed's chain folded and judged against the chain this device holds for `handle_proof`, so a member who stamps the tip far in the future can no longer make every later honest op read as stale.
/// `adopt` is the verdict the fold drain gates on: the read lands when it extends (or equals, or first-founds) the held chain, and on a fork when the held-chain rule `prefer` picks it; a lagging prefix or a different genesis never lands here (the drain's genesis pin has its own say).
/// A read that lands is held, so the next read is judged against it.
pub fn current_fleet_adopting(handle_proof: &[u8; 32]) -> Result<Option<(fgtw::client::FleetRead, bool)>, String> {
    let held = held_chain(handle_proof);
    // The seed down: the chain this device holds is the read, landed as it stands (the siblings' pushes keep it current over the mesh).
    if !seed_up() {
        // NOTHING HELD AND NOBODY ASKED IS NOT A DEATH (2026-12-24, Joshua: a launch read a friend's chain before the first probe of fgtw.org had answered, held no copy, returned "no chain", and the drain froze the friend as an identity its owner had ended, for good).
        // `Ok(None)` is the seed's own answer that the slot is empty, and nothing else.
        let Some(chain) = held else { return Err("no chain held for this fleet and fgtw.org is not reachable".into()) };
        if chain.genesis_handle_proof() != Some(*handle_proof) {
            return Err("the held chain is not this handle's".into());
        }
        let (members, tip) = chain.fold_with_ts().map_err(|e| format!("held fleet invalid: {e:?}"))?;
        let verdict = chain.adoption(Some(&chain));
        let genesis = chain.genesis_hash().unwrap_or([0u8; 32]);
        return Ok(Some((fgtw::client::FleetRead { verdict, chain, members, tip, genesis }, true)));
    }
    let Some(read) = fgtw::client::current_fleet_adopting(&PhotonTransport, handle_proof, held.as_ref())? else {
        return Ok(None);
    };
    let adopt = read.verdict.lands() || (matches!(read.verdict, fgtw::fleet::Adoption::Fork) && held.as_ref().is_some_and(|h| prefer(&read.chain, h)));
    if adopt {
        hold_chain(&read.chain);
    }
    Ok(Some((read, adopt)))
}

/// Publish this device's key bundle to the chain — the op that lifts the fleet's scheme floor once every member has done it. Idempotent when the chain already holds at least this bundle.
pub fn declare_device(signer: &DeviceSigner, handle_proof: &[u8; 32]) -> Result<(), String> {
    let (plate, kind) = our_plate();
    // THE LATTICE MOVE (fgtw::pq::LATTICE_MOVE): once the switch is thrown this device declares its Spirix bundle, signed by that bundle itself, and the hold of the chain that carries the Declare turns the live signer over ([`lattice_word`]).
    // Nothing to do when the chain knows the device by that key already; with the switch off the live signer declares whichever bundle the chain's word gives it, which is the one it holds.
    let moving = match signer {
        DeviceSigner::Live(_, spirix) if fgtw::pq::LATTICE_MOVE => Some(DeviceSigner::Pq((**spirix).clone())),
        _ => None,
    };
    let signer = moving.as_ref().unwrap_or(signer);
    with_seed!(|t| fgtw::held::declare_device_held(t, &HELD_CHAINS, signer, handle_proof, plate, kind))?;
    chain_moved_here();
    Ok(())
}

/// A chain op made on this device (a declare, a lock, a consented remove, a checkpoint): the new head is owed to the siblings and every contact's devices over the mesh, taken by the UI tick (root_conversion.rs), fgtw.org's mirror or not.
fn chain_moved_here() {
    CHAIN_PUSH_OWED.store(true, std::sync::atomic::Ordering::Release);
}

/// Whatever this device can sign with: the full three-scheme bundle when the fingerprint was in Rust's hands to derive it from, else the bare Ed25519 keypair. One type for every fleet-write site, so a site never has to know which it holds — the fold decides what a bare keypair can and cannot do.
#[derive(Clone)]
pub enum DeviceSigner {
    Pq(SigningBundle),
    Ed(Keypair),
    /// A device's signer across the lattice move: its Falcon bundle and the Spirix bundle that succeeds it, one Ed25519 key and one SLH-DSA key under both.
    /// Which lattice key signs is the chain's word and never this signer's choice: a chain op is asked for by the mask the chain declares for the device, and the egg comes from the key that mask names; an envelope and a declaration follow [`lattice_now`].
    Live(Box<SigningBundle>, Box<SigningBundle>),
}

impl DeviceSigner {
    /// The signer for a derived bundle: live across the lattice move when the bundle holds the seed of its Spirix successor, which every derived bundle does.
    pub fn of(bundle: SigningBundle) -> Self {
        match bundle.on_spirix() {
            Some(spirix) if bundle.lattice_scheme() == scheme::FALCON512 => DeviceSigner::Live(Box::new(bundle), Box::new(spirix)),
            _ => DeviceSigner::Pq(bundle),
        }
    }
}

/// No chain has said which lattice key it knows this device by: the state before the device's own chain is first held, and of a device that is in no chain.
const LATTICE_NO_WORD: u8 = u8::MAX;

/// The lattice scheme the device's own chain declares for it (`scheme::FALCON512` or `scheme::FN_DSA_512_SPIRIX`), read off every chain offered to the held set; [`LATTICE_NO_WORD`] until one says.
/// In memory only: the chain in the vault is the record, and it is held again at every attest before anything is signed for the seed.
static LATTICE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(LATTICE_NO_WORD);

/// The lattice scheme `me` is declared under in `blob`, if `me` is a current member that declared one. The caller has folded the chain.
fn lattice_word_of(blob: &MembershipBlob, me: &[u8; 32]) -> Option<u8> {
    // Most chains offered are a contact's and name this device nowhere: those are told apart by a walk of the ops, before any fold.
    if !blob.ops.iter().any(|op| op.device_pubkey == *me || op.signer_pubkey == *me) || !blob.is_member(me) {
        return None;
    }
    let mask = blob.declared_mask(me);
    [scheme::FN_DSA_512_SPIRIX, scheme::FALCON512].into_iter().find(|s| mask & (1 << s) != 0)
}

/// Take the chain's word for this device's lattice key from a chain offered to the held set.
/// One way only: a chain that declares the Spirix key never declares Falcon again (the fold refuses it), so an older copy arriving late does not turn the signer back.
fn lattice_word(blob: &MembershipBlob) {
    use std::sync::atomic::Ordering;
    if LATTICE.load(Ordering::Acquire) == scheme::FN_DSA_512_SPIRIX {
        return;
    }
    let Some(me) = DEVICE_SIGNER.get().map(|s| s.keypair().public.to_bytes()) else { return };
    let Some(word) = lattice_word_of(blob, &me) else { return };
    let before = LATTICE.swap(word, Ordering::AcqRel);
    if before != word && word == scheme::FN_DSA_512_SPIRIX {
        crate::log("FLEET: the chain knows this device by its Spirix lattice key; it signs with that key from here on");
        // Only a turn seen in this process: a launch that first reads the chain already moved has signed nothing under the Falcon key.
        if before == scheme::FALCON512 {
            LATTICE_TURNED.store(true, Ordering::Release);
        }
    }
}

/// This device's lattice key turned from Falcon to the Spirix scheme while the process ran: what it signed for readers that check against the chain's bundle for it (the alias binding and the device list's vouch, fgtw binding.rs and alias_devices.rs) no longer verifies, so the alias settles again.
/// Field 2026-12-23, the 3a: the settle signed the binding eleven seconds before the Declare landed, and the next launch found fgtw.org's device list refused.
/// Taken by the UI tick (root_conversion.rs) once no settle is running.
pub static LATTICE_TURNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether this device signs its envelopes and states its bundle under the Spirix lattice key: the chain's word when it has given one, else the move's switch (a device in no chain yet joins under the key the build declares).
fn lattice_now() -> bool {
    match LATTICE.load(std::sync::atomic::Ordering::Acquire) {
        scheme::FN_DSA_512_SPIRIX => true,
        scheme::FALCON512 => false,
        _ => fgtw::pq::LATTICE_MOVE,
    }
}

/// The process's device signer, installed once at init (driver.rs) beside `storage::install_device_secret`. Every device-signed envelope built anywhere in photon — request builders that were handed only a `(pubkey, secret)` pair, fgtw wrappers handed a bare `Keypair` — resolves through it, so an envelope carries everything this device holds at the envelope tier (Ed25519 + Falcon) without threading a bundle through 60 call sites. A key that is not this device's (a test key, a peer's) falls back to a single Ed25519 egg.
static DEVICE_SIGNER: std::sync::OnceLock<DeviceSigner> = std::sync::OnceLock::new();

pub fn install_device_signer(signer: DeviceSigner) {
    let signer = match signer {
        DeviceSigner::Pq(bundle) => DeviceSigner::of(bundle),
        other => other,
    };
    if DEVICE_SIGNER.set(signer).is_err() {
        crate::log("FLEET: device signer already installed — keeping the first");
    }
}

/// The signer to use for `device_pubkey`: the installed one when it IS that device, else `None`.
pub(crate) fn installed_signer_for(device_pubkey: &[u8; 32]) -> Option<&'static DeviceSigner> {
    DEVICE_SIGNER.get().filter(|s| s.keypair().public.to_bytes() == *device_pubkey)
}

/// Upgrade a bare keypair to the full device signer when it is this device's key.
pub fn signer_for(device_key: &Keypair) -> DeviceSigner {
    match installed_signer_for(&device_key.public.to_bytes()) {
        Some(s) => s.clone(),
        None => DeviceSigner::Ed(device_key.clone()),
    }
}

/// The header slots an envelope signed by `device_pubkey` must reserve — the argument to `VsfBuilder::signed_only_eggs`.
pub fn envelope_slots(device_pubkey: &[u8; 32]) -> Vec<(u8, usize)> {
    let mask = installed_signer_for(device_pubkey)
        .map(fgtw::pq::envelope_mask)
        .unwrap_or(scheme::MASK_BASE);
    fgtw::pq::reserve_eggs(mask)
}

/// Sign a device envelope whose header was reserved with `envelope_slots(device_pubkey)`: with the installed signer when this is that device, else with one Ed25519 egg from `device_secret`.
pub fn sign_device_envelope(unsigned: Vec<u8>, device_pubkey: &[u8; 32], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    match installed_signer_for(device_pubkey) {
        Some(s) => fgtw::pq::sign_envelope(unsigned, s),
        None => fgtw::pq::sign_envelope(unsigned, &Keypair::from_seed(device_secret)),
    }
}

impl FleetSigner for DeviceSigner {
    fn keypair(&self) -> &Keypair {
        match self {
            DeviceSigner::Pq(b) => b.keypair(),
            DeviceSigner::Ed(k) => k,
            DeviceSigner::Live(falcon, _) => falcon.keypair(),
        }
    }
    fn eggs(&self, msg: &[u8], schemes: scheme::Mask) -> Vec<Egg> {
        match self {
            DeviceSigner::Pq(b) => b.eggs(msg, schemes),
            DeviceSigner::Ed(k) => k.eggs(msg, schemes),
            // By the scheme asked for: the mask is the chain's word for this device on a chain op, and this signer's own bundle on an envelope or a declaration.
            DeviceSigner::Live(_, spirix) if schemes & (1 << scheme::FN_DSA_512_SPIRIX) != 0 => spirix.eggs(msg, schemes),
            DeviceSigner::Live(falcon, _) => falcon.eggs(msg, schemes),
        }
    }
    fn bundle(&self) -> Option<KeyBundle> {
        match self {
            DeviceSigner::Pq(b) => b.bundle(),
            DeviceSigner::Ed(_) => None,
            DeviceSigner::Live(_, spirix) if lattice_now() => spirix.bundle(),
            DeviceSigner::Live(falcon, _) => falcon.bundle(),
        }
    }
    /// What a remove, a lock, an unlock and a checkpoint signed here record of this hardware (fgtw `FleetSigner::hardware`, v5 chain ops from the one identity flag day on).
    /// Reads the chip on Linux like [`our_plate`], and every such op is signed on a worker.
    fn hardware(&self) -> (Option<[u8; 32]>, u8) {
        match self {
            // A bare key is not known to be this device's own (the other root of a conversion, a key a test made), so it states nothing.
            DeviceSigner::Ed(_) => (None, fgtw::fleet::plate::UNSTATED),
            DeviceSigner::Pq(_) | DeviceSigner::Live(..) => our_plate(),
        }
    }
}

// ── The join over the mesh (docs/pairing-v2.md; Nick 2026-10-26). The binding request is BUILT here, once, and goes two ways with the same stamp: to the seed's registry when it answers (`bindreq_post`), and straight to every sponsor device heard on the LAN as a `bind_req` frame (protocol.rs). The fan-out likewise: a grow is sealed here, handed to the newcomer and the siblings as a `fanout_resp` frame, and mirrored to the seed when it answers. ──

/// This device's binding request for fleet `handle_proof`: "I consent to join", signed by the device key with one egg per scheme it holds (its bundle rides along), co-signed by `Ed25519(identity_seed)` (the registry's handle-knowledge gate), stamped now. The same bytes the seed's `bindreq_put` would mint — built here so the LAN copy and the registry copy are ONE request with one `t` (the Add's `consent_t`, and the BLE beacon's stamp).
/// This hardware's plate and what it names, in the chain's vocabulary (tohu/docs/oracle-hardening.md): what every genesis, declare and binding request states about the device. Reads the chip on Linux, so not for the UI thread.
pub fn our_plate() -> (Option<[u8; 32]>, u8) {
    use fgtw::fleet::plate;
    use tohu::device::PlateSource;
    // The development override is a whole device of its own (fingerprint.rs), and the plate is this hardware's, which the real instance beside it states: two identities stating one plate is what the seed's one-plate gate refuses, so the stand-in states none and joins as a device without an anchor.
    #[cfg(all(feature = "development", not(target_os = "android")))]
    if std::env::var_os("PHOTON_FINGERPRINT").is_some_and(|v| !v.is_empty()) {
        return (None, plate::FILE);
    }
    let (plate, source) = tohu::device::plate_with_source();
    let kind = match source {
        PlateSource::File => plate::FILE,
        // A Mac states its hardware UUID's plate (tohu, 2026-12-15) and so anchors (docs/identity-anchor.md); a firmware fact with no plate read is the old kind, which anchors nothing.
        PlateSource::Firmware if plate.is_some() => plate::MAC,
        PlateSource::Firmware => plate::FIRMWARE,
        PlateSource::Widevine => plate::WIDEVINE,
        PlateSource::Tpm => plate::TPM_EK,
    };
    (plate, kind)
}

pub fn make_bind_request(device_key: &impl FleetSigner, identity_seed: &[u8; 32], handle_proof: &[u8; 32], nfc_secret: &[u8; 32]) -> BindRequest {
    // The plate of this hardware and its kind ride the request under both signatures, so the sponsor's Add names them as the joiner's own word (tohu/docs/oracle-hardening.md).
    let (plate, kind) = our_plate();
    fgtw::protocol::bind_request_plated(device_key, identity_seed, handle_proof, vsf::eagle_time_oscillations(), nfc_secret, plate, kind)
}

/// Post an already-built binding request to the seed's registry (the `bindreq_put` body, field for field). `Err("device_owned…")` is the seed's one-owner verdict and stays a verdict; any other error is the seed being unreachable — the LAN copy carries the request regardless.
/// A binding request's fields as the worker reads them (its `parse_bindreq_section`): the registry post, and a joiner's log submit, which the request admits.
pub fn bindreq_fields(req: &BindRequest) -> Vec<(String, vsf::VsfType)> {
    let mut f = vec![
        ("dk".to_string(), vsf::VsfType::ke(req.device_pubkey.to_vec())),
        ("t".to_string(), vsf::VsfType::e(vsf::types::EtType::e6(req.t))),
        ("ds".to_string(), vsf::VsfType::ge(eggs_to_bytes(&req.device_sig))),
        ("is".to_string(), vsf::VsfType::ge(req.identity_sig.clone())),
    ];
    if let Some(b) = &req.bundle {
        f.push(("kb".to_string(), vsf::VsfType::ge(b.to_bytes())));
    }
    if let Some(p) = &req.plate {
        f.push(("pl".to_string(), vsf::VsfType::hb(p.to_vec())));
    }
    if req.plate_kind != fgtw::fleet::plate::UNSTATED {
        f.push(("pk".to_string(), vsf::VsfType::u(req.plate_kind as usize, false)));
    }
    f.push(("nh".to_string(), vsf::VsfType::hb(req.nfc_hash.to_vec())));
    f
}

pub fn bindreq_post(req: &BindRequest, handle_proof: &[u8; 32]) -> Result<(), String> {
    let mut section = vsf::VsfSection::new("bindreq_put");
    section.add_field("hp", vsf::VsfType::hP(handle_proof.to_vec()));
    for (name, value) in bindreq_fields(req) {
        section.add_field(&name, value);
    }
    let body = vsf::VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("bindreq_put build: {e}"))?;
    let resp = PhotonTransport.post(body)?;
    if fgtw::client::is_error(&resp.body, "device_owned") {
        return Err("device_owned: this device is still enrolled in another identity's fleet — wipe it (Settings → Security), or remove it from that fleet, before joining a different one".to_string());
    }
    if let Some((reason, detail)) = fgtw::client::error_frame(&resp.body) {
        return Err(format!("fgtw bindreq_put {reason}: {detail}"));
    }
    if !(200..300).contains(&resp.status) {
        return Err(format!("FGTW transport {}", resp.status));
    }
    Ok(())
}

/// The fan-out blobs this device holds, by handle — the newest grow or mint it sealed or was handed. A revision floor for the next grow when the seed is unreachable, and the copy a sibling's `fanout_resp` is compared against. The set is this process's; the rule is fgtw's (`fgtw::held`).
static HELD_FANOUT: std::sync::Mutex<fgtw::held::HeldFanouts> = std::sync::Mutex::new(fgtw::held::HeldFanouts::new());

/// Keep a fan-out blob as the held copy for `handle_proof` if its revision is at least the held one's.
pub fn hold_fanout(handle_proof: &[u8; 32], revision: u64, blob: &[u8]) {
    fgtw::held::FanoutHold::hold_fanout(&HELD_FANOUT, handle_proof, revision, blob)
}

/// The members a grow may wrap, from the held chain: its fold minus the devices it locked out, which must never hold the fleet key.
/// Empty when no chain is held or it does not fold.
pub fn held_unlocked_members(handle_proof: &[u8; 32]) -> Vec<[u8; 32]> {
    let Some(chain) = held_chain(handle_proof) else { return Vec::new() };
    let (Ok(members), Ok(locked)) = (chain.fold(), chain.locked_out()) else { return Vec::new() };
    members.into_iter().filter(|m| !locked.contains(m)).collect()
}

/// The held fan-out's revision for `handle_proof` (0 = none held this process).
pub fn held_fanout_revision(handle_proof: &[u8; 32]) -> u64 {
    HELD_FANOUT.lock().map(|g| g.revision(handle_proof)).unwrap_or(0)
}

/// The held fan-out blob for `handle_proof` and its revision, the copy a sibling's `fanout_req` is answered with.
pub fn held_fanout(handle_proof: &[u8; 32]) -> Option<(u64, Vec<u8>)> {
    let g = HELD_FANOUT.lock().ok()?;
    g.blob(handle_proof).map(|b| (g.revision(handle_proof), b.to_vec()))
}

// ── Peers first for the fleet key (owner 2026-11-29, "half the shit won't work if the bootstrap goes down"): the fan-out and the chain this device HOLDS (a sibling's push over the mesh, its own publish, the vault) answer first; fgtw.org is read only while it answers at all (SEED_UP, the connectivity worker's word), and then the newer of the two wins, so a sibling's mint that reached only the seed is still adopted. ──

/// fgtw.org answered its last GET /status (the connectivity worker's edge): the fleet reads below consult it as the mirror; with it down they go to the held copies alone, with no 15 s wait per call.
static SEED_UP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_seed_up(up: bool) {
    SEED_UP.store(up, std::sync::atomic::Ordering::Relaxed);
}

pub fn seed_up() -> bool {
    SEED_UP.load(std::sync::atomic::Ordering::Relaxed)
}

/// How long after a seed op found fgtw.org down the offline transport fails at once instead of trying again.
const RECHECK_SPACING: std::time::Duration = std::time::Duration::from_secs(1 << 5);

/// When a seed op last found fgtw.org down while the flag said so (None: never, or the flag has since gone up).
static SEED_RECHECK_FAILED_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// The transport while the flag says the seed is down. The flag is the connectivity worker's one GET /status at launch, re-run only on a network edge, and a device whose first probe ran before its network was up read "peers only" for good (Jeff's fresh Windows install, 2026-12-02).
/// So the first post inside each RECHECK_SPACING tries fgtw.org for real: an answer raises the flag and wakes the worker, so the UI's online flag follows; a failure makes every later post inside the spacing fail at once, which is what the held-first operations (fanout_grow_held, fanout_mint_held) need from a seed that is truly down.
pub(crate) struct OfflineTransport;

impl FgtwTransport for OfflineTransport {
    fn post(&self, body: Vec<u8>) -> Result<FgtwResponse, String> {
        // The flag may have gone up since the caller chose this transport (the connectivity check's first answer lands during the first seed ops of a launch): then this is an ordinary post.
        if seed_up() {
            return PhotonTransport.post(body);
        }
        if let Some(t) = SEED_RECHECK_FAILED_AT.lock().ok().and_then(|g| *g) {
            if t.elapsed() < RECHECK_SPACING {
                return Err("fgtw.org is not reachable (peers only)".to_string());
            }
        }
        match PhotonTransport.post(body) {
            Ok(r) => {
                set_seed_up(true);
                if let Ok(mut g) = SEED_RECHECK_FAILED_AT.lock() {
                    *g = None;
                }
                crate::wave::express_unpark_all();
                crate::log("Connectivity: fgtw.org answered a seed op the flag said it would not — the seed is up, the connectivity check is woken");
                crate::network::wfd::wake_connectivity_check();
                Ok(r)
            }
            Err(e) => {
                if let Ok(mut g) = SEED_RECHECK_FAILED_AT.lock() {
                    *g = Some(std::time::Instant::now());
                }
                crate::logf!("Connectivity: fgtw.org did not answer a seed op ({}); peers only for the next {} s", e, RECHECK_SPACING.as_secs());
                Err(format!("fgtw.org is not reachable (peers only): {e}"))
            }
        }
    }
}

/// The current member set of OUR fleet, peers first: the held chain's fold (genesis-checked) when the seed is down or has nothing; the seed's slot-checked read when it answers (its copy is at least as new, or `prefer` keeps ours at the next fold).
pub fn current_members_verified_held(handle_proof: &[u8; 32]) -> Result<Vec<[u8; 32]>, String> {
    let held = || match held_chain(handle_proof) {
        Some(chain) if chain.genesis_handle_proof() == Some(*handle_proof) => chain.fold().map_err(|e| format!("held fleet invalid: {e:?}")),
        Some(_) => Err("the held chain is not this handle's".to_string()),
        None => Err("no chain held for this fleet and fgtw.org is not reachable".to_string()),
    };
    if !seed_up() {
        return held();
    }
    current_members_verified(handle_proof).or_else(|e| held().map_err(|h| format!("{e}; {h}")))
}

/// The fan-out, newest of the held one and the seed's (the seed only while it answers): (revision, kfp, rotator, wraps). None when neither has one.
pub fn fetch_fanout_held(handle_proof: &[u8; 32]) -> Result<Option<(u64, [u8; 32], [u8; 32], Vec<FanoutWrap>)>, String> {
    let held = held_fanout(handle_proof).and_then(|(r, b)| fgtw::fanout::fanout_from_bytes(&b).ok().map(|f| (r, f)));
    if !seed_up() {
        return Ok(held.map(|(_, f)| f));
    }
    match fetch_fanout(handle_proof) {
        Ok(Some(seed)) => Ok(Some(match held {
            Some((r, f)) if r >= seed.0 => f,
            _ => seed,
        })),
        Ok(None) => Ok(held.map(|(_, f)| f)),
        Err(e) => match held {
            Some((_, f)) => {
                crate::logf!("FANOUT: seed unreachable ({}) — reading the held fan-out", e);
                Ok(Some(f))
            }
            None => Err(e),
        },
    }
}

/// Recover the fleet key from the newest fan-out this device can see: the held one, or the seed's while it answers (a blob that opens is held). None when no wrap is ours.
pub fn recover_fleet_key_held(handle_proof: &[u8; 32], device_key: &Keypair, identity_seed: &[u8; 32]) -> Result<Option<[u8; 32]>, String> {
    let held = held_fanout(handle_proof);
    let open = |blob: &[u8]| match fanout_open_blob(handle_proof, blob, device_key, identity_seed) {
        Ok(Some((_, k))) => Ok(Some(k)),
        Ok(None) => Ok(None),
        // An unreadable (pre-v2) blob is "no key for us yet", as client::recover_fleet_key reads it.
        Err(e) if e.starts_with("fanout:") => Ok(None),
        Err(e) => Err(e),
    };
    if !seed_up() {
        return held.map_or(Ok(None), |(_, b)| open(&b));
    }
    match fgtw::client::fetch_fanout_blob(&PhotonTransport, handle_proof) {
        Ok(Some(seed_blob)) => {
            let seed_rev = fgtw::fanout::fanout_blob_epoch(&seed_blob).unwrap_or(0);
            match held {
                Some((r, b)) if r >= seed_rev => open(&b),
                _ => open(&seed_blob),
            }
        }
        Ok(None) => held.map_or(Ok(None), |(_, b)| open(&b)),
        Err(e) => match held {
            Some((_, b)) => {
                crate::logf!("FANOUT: seed unreachable ({}) — recovering from the held fan-out", e);
                open(&b)
            }
            None => Err(e),
        },
    }
}

/// MINT held-first (fgtw::held::fanout_mint_held): (revision, key, blob); a lost race is an Err naming "stale", and the caller recovers the winner.
pub fn mint_fleet_key_held(handle_proof: &[u8; 32], device_key: &Keypair, members: &[[u8; 32]], identity_seed: &[u8; 32]) -> Result<(u64, [u8; 32], Vec<u8>), String> {
    let signer = signer_for(device_key);
    let known = known_fleet_keys(identity_seed);
    if seed_up() {
        fgtw::held::fanout_mint_held_known(&PhotonTransport, &HELD_FANOUT, handle_proof, &signer, members, identity_seed, &known)
    } else {
        fgtw::held::fanout_mint_held_known(&OfflineTransport, &HELD_FANOUT, handle_proof, &signer, members, identity_seed, &known)
    }
}

/// GROW held-first (fgtw::held::fanout_grow_held): (revision, blob), the same key wrapped for `members`.
pub fn grow_fleet_wraps_held(handle_proof: &[u8; 32], device_key: &Keypair, held_key: &[u8; 32], members: &[[u8; 32]], identity_seed: &[u8; 32]) -> Result<(u64, Vec<u8>), String> {
    let signer = signer_for(device_key);
    let known = known_fleet_keys(identity_seed);
    if seed_up() {
        fgtw::held::fanout_grow_held_known(&PhotonTransport, &HELD_FANOUT, handle_proof, &signer, held_key, members, identity_seed, &known)
    } else {
        fgtw::held::fanout_grow_held_known(&OfflineTransport, &HELD_FANOUT, handle_proof, &signer, held_key, members, identity_seed, &known)
    }
}

/// GROW the fan-out HELD-FIRST: seal the current key to `members` at the next revision (the seed's revision + 1 when it answers, else the held one + 1), hold the blob, mirror it to the seed as a best effort, and return (revision, blob) for the caller to hand to the newcomer and the siblings as a `fanout_resp`. Never a mint. A seed that holds a DIFFERENT key fingerprint is a rotation this device missed: the grow is refused, since sealing a stale key to the newcomer would hand it a dead key.
pub fn fanout_grow_held(
    handle_proof: &[u8; 32],
    device_key: &Keypair,
    held_key: &[u8; 32],
    members: &[[u8; 32]],
    identity_seed: &[u8; 32],
) -> Result<(u64, Vec<u8>), String> {
    fgtw::held::fanout_grow_held_known(&PhotonTransport, &HELD_FANOUT, handle_proof, &signer_for(device_key), held_key, members, identity_seed, &known_fleet_keys(identity_seed))
}

/// Open a fan-out blob handed to us (a `fanout_resp`) with this device's ira keypair + the identity seed: `Ok(Some((revision, key)))` when it holds a wrap for us and its header's epoch bundle is the one the key derives (a header we cannot reproduce is refused), `Ok(None)` when no wrap is ours, `Err` when the blob does not parse. A blob that opens is held.
pub fn fanout_open_blob(handle_proof: &[u8; 32], blob: &[u8], device_key: &Keypair, identity_seed: &[u8; 32]) -> Result<Option<(u64, [u8; 32])>, String> {
    fgtw::held::fanout_open_blob(&HELD_FANOUT, handle_proof, blob, device_key, identity_seed)
}

/// The same bind, SEED-OPTIONAL (fgtw::sponsor::bind_device_held): the consent-carrying Add appended to the chain we hold (refreshed from the seed when it answers), held, and published to the seed as a mirror. Returns the extended chain for the caller to hand out.
pub fn bind_device_held(
    member_key: &impl FleetSigner,
    handle_proof: &[u8; 32],
    req: &BindRequest,
) -> Result<MembershipBlob, String> {
    fgtw::sponsor::bind_device_held(&PhotonTransport, &HELD_CHAINS, member_key, handle_proof, req)
}

/// Whether the joiner's plate is one this fleet locked out (fgtw::sponsor::plate_locked, over the chain we hold).
pub fn plate_locked(handle_proof: &[u8; 32], req: &BindRequest) -> bool {
    fgtw::sponsor::plate_locked(&HELD_CHAINS, handle_proof, req)
}

/// This device's own self-signed departure. RETIRED as a publish path (the worker refuses bare removes since the bilateral cutover) — kept only so old call sites fail with the worker's clear message instead of a missing symbol.
pub fn depart_device(device_key: &Keypair, handle_proof: &[u8; 32]) -> Result<(), String> {
    fgtw::client::depart_device(&PhotonTransport, &signer_for(device_key), handle_proof)
}

/// APPROVER: countersign a sibling's departure, publish the consented Remove, and for a new-owner departure release its brand (fgtw::sponsor::approve_departure).
pub fn approve_departure(signer: &impl FleetSigner, handle_proof: &[u8; 32], leaving: &[u8; 32], consent_t: i64, consent_sig: &[u8], intent: u8) -> Result<fgtw::sponsor::Approved, String> {
    depart_device_consented(signer, handle_proof, leaving, consent_t, consent_sig)?;
    // The brand release is the worker's own record (what refuses a re-enrol elsewhere), fgtw.org by nature; its failure is reported in the answer, never a failed approval.
    if intent == fgtw::protocol::DEPART_NEW_OWNER {
        Ok(fgtw::sponsor::Approved::Released(fgtw::client::device_release(&PhotonTransport, signer, handle_proof, leaving)))
    } else {
        Ok(fgtw::sponsor::Approved::BrandKept)
    }
}

/// APPROVER half of the bilateral removal: countersign a sibling's departure request and publish the consented Remove. The mirror of the add ceremony's sponsor step.
pub fn depart_device_consented(
    approver_key: &impl FleetSigner,
    handle_proof: &[u8; 32],
    leaving: &[u8; 32],
    consent_t: i64,
    consent_sig: &[u8],
) -> Result<(), String> {
    with_seed!(|t| fgtw::held::depart_device_consented_held(t, &HELD_CHAINS, approver_key, handle_proof, leaving, consent_t, consent_sig))?;
    chain_moved_here();
    Ok(())
}

/// Devices the chain shows were once ours but are no longer current members — signed out, hardware brand still held (brands survive departure; identity never dies). The chain is the only truth source the client has: a brand the owner already released still lists here, and re-releasing it is an idempotent ack — so these rows are "retired" whether or not the registry claim is technically gone.
pub fn retired_devices(handle_proof: &[u8; 32]) -> Result<Vec<[u8; 32]>, String> {
    let Some(blob) = fetch(handle_proof)? else {
        return Ok(Vec::new());
    };
    retired_of(&blob)
}

/// The same list from the chain this device HOLDS, no network: what the Fleet page reads on the UI thread (2026-11-29: it fetched from fgtw.org there, up to 15 s with the seed down, and the UI thread makes no network call). None held = nothing retired yet; the own-chain refresh recomputes it when a fold lands.
pub fn retired_devices_held(handle_proof: &[u8; 32]) -> Result<Vec<[u8; 32]>, String> {
    match held_chain(handle_proof) {
        Some(blob) => retired_of(&blob),
        None => Ok(Vec::new()),
    }
}

/// The key moves a chain records, `(old, new)`: the old key added the new one and the new one then removed the old (a root conversion, the shape of every key change before plates were declared: the Pixel's 2026-11-02 conversion, the desktop's move to its papers key).
/// A plain departure has another shape, the leaver removed by whichever member countersigned it, so a device that added a sibling and later left does not read as that sibling's old key unless that very sibling countersigned, which a plate settles where one is declared.
pub fn key_moves(blob: &MembershipBlob) -> Vec<([u8; 32], [u8; 32])> {
    let mut out: Vec<([u8; 32], [u8; 32])> = Vec::new();
    for (i, op) in blob.ops.iter().enumerate() {
        if !matches!(op.kind, OpKind::Remove) || op.signer_pubkey == op.device_pubkey {
            continue;
        }
        let (old, new) = (op.device_pubkey, op.signer_pubkey);
        if blob.ops[..i].iter().any(|a| matches!(a.kind, OpKind::Add) && a.device_pubkey == new && a.signer_pubkey == old) && !out.contains(&(old, new)) {
            out.push((old, new));
        }
    }
    out
}

/// [`key_moves`] over the chain this device holds.
pub fn key_moves_held(handle_proof: &[u8; 32]) -> Vec<([u8; 32], [u8; 32])> {
    held_chain(handle_proof).map(|b| key_moves(&b)).unwrap_or_default()
}

/// The devices a chain once added and no longer folds, less those whose hardware plate a current member carries and less the old keys of key moves (owner 2026-12-01: the ghosts of root conversions are purged, never shown).
fn retired_of(blob: &MembershipBlob) -> Result<Vec<[u8; 32]>, String> {
    let current = blob.fold().map_err(|e| format!("fleet fold: {e:?}"))?;
    let moves = key_moves(blob);
    // A key that left while its hardware stayed, under a new key (a root conversion), is not a retired device: its plate is a current member's (Jeff, 2026-11-24: his phone's own key from before its conversion listed as an old device he never added).
    let plates = blob.plates().map_err(|e| format!("fleet fold: {e:?}"))?;
    let plate_of = |d: &[u8; 32]| plates.iter().find(|(k, _)| k == d).map(|(_, p)| *p);
    let live_plates: Vec<[u8; 32]> = current.iter().filter_map(plate_of).collect();
    let mut out: Vec<[u8; 32]> = Vec::new();
    for op in &blob.ops {
        if matches!(op.kind, OpKind::Genesis | OpKind::Add)
            && !current.contains(&op.device_pubkey)
            && !out.contains(&op.device_pubkey)
            && !plate_of(&op.device_pubkey).is_some_and(|p| live_plates.contains(&p))
            && !moves.iter().any(|(old, new)| *old == op.device_pubkey && current.contains(new))
        {
            out.push(op.device_pubkey);
        }
    }
    Ok(out)
}

/// OWNER frees a retired device's hardware brand — the second signature of the two-signature retire (the first was the device's own departure). `member_key` must be a current fleet member; the worker refuses releasing a device still in the fold.
pub fn release_device(
    member_key: &Keypair,
    handle_proof: &[u8; 32],
    released: &[u8; 32],
) -> Result<(), String> {
    fgtw::client::device_release(&PhotonTransport, &signer_for(member_key), handle_proof, released)
}

/// Lock a device out of its fleet at the worker (treat-as-stolen) — the worker-authoritative brick that refuses the device at announce forever, surviving any wipe of its local lock cache. `member_key` must be a current fleet member.
pub fn lock_device(
    member_key: &Keypair,
    handle_proof: &[u8; 32],
    locked: &[u8; 32],
) -> Result<(), String> {
    fgtw::client::device_lock(&PhotonTransport, &signer_for(member_key), handle_proof, locked)
}

/// Lock a device out ON THE CHAIN — the companion of [`lock_device`] (the worker's refusal, which survives a wipe). This is the half that lifts the floor: a locked device stops holding the fleet at its capability and signs nothing that folds, so a lost phone can be written off without anyone needing its key. Idempotent.
pub fn lock_device_chain(signer: &impl FleetSigner, handle_proof: &[u8; 32], locked: &[u8; 32]) -> Result<(), String> {
    with_seed!(|t| fgtw::held::lock_device_chain_held(t, &HELD_CHAINS, signer, handle_proof, locked, true))?;
    chain_moved_here();
    Ok(())
}

/// Lock out a device OUTSIDE the membership on the chain (fgtw OpKind::LockListed): a Photon on the alias alone, which the alias's device list names and the chain never holds (the owner 2026-11-18).
/// The chain is the record the alias alone cannot write, so this is what keeps a stolen alias holder out of every list a reader checks. Held first, then sent to fgtw.org: a seed that does not take it (one built before the kind) leaves the held chain carrying it, and the mesh carries it to the siblings.
/// Returns the devices the chain has locked this way. Idempotent: already locked = Ok.
pub fn lock_listed_device_chain(signer: &impl FleetSigner, handle_proof: &[u8; 32], device: &[u8; 32]) -> Result<Vec<[u8; 32]>, String> {
    let me = signer.keypair().public.to_bytes();
    for _ in 0..4 {
        let mut blob = fetch(handle_proof)?.ok_or("no fleet chain to lock into")?;
        let members = blob.fold().map_err(|e| format!("our chain does not fold: {e:?}"))?;
        if !members.contains(&me) {
            return Err("this device is not a member of our chain, so it cannot lock a device out".into());
        }
        if members.contains(device) {
            return Err("that device is a member of our chain: it is locked out with Revoke".into());
        }
        let listed = blob.listed_locked().map_err(|e| format!("our chain does not fold: {e:?}"))?;
        if listed.contains(device) {
            return Ok(listed);
        }
        let head = blob.ops.last().map_or(0, |op| op.eagle_time);
        // WHY/PROOF: `max` is the rule (fgtw client::stamp_after), not a guard: a clock that trails the tip would stamp the op below it, and the tip tripwire would not read it as new.
        let at = vsf::eagle_time_oscillations().max(head);
        blob.lock_listed(signer, *device, at);
        let listed = blob.listed_locked().map_err(|e| format!("the lock does not fold: {e:?}"))?;
        match publish(&blob) {
            Ok(()) => return Ok(listed),
            Err(e) if e.contains("stale") => continue,
            Err(e) => {
                // Held already: the lock stands on this device and goes to the siblings over the mesh; fgtw.org takes it once it can.
                crate::logf!("FLEET: fgtw.org did not take the lock ({}); held here and carried by the mesh", e);
                return Ok(listed);
            }
        }
    }
    Err("fleet: the lock kept racing a concurrent chain extension".into())
}

/// Reverse [`lock_device_chain`]. Idempotent.
pub fn unlock_device_chain(signer: &impl FleetSigner, handle_proof: &[u8; 32], locked: &[u8; 32]) -> Result<(), String> {
    with_seed!(|t| fgtw::held::lock_device_chain_held(t, &HELD_CHAINS, signer, handle_proof, locked, false))?;
    chain_moved_here();
    Ok(())
}

/// Unlock a device the fleet previously locked (the owner's deliberate reversal) — the worker deletes the lock so the device announces normally again. Same member-gated auth.
pub fn unlock_device(
    member_key: &Keypair,
    handle_proof: &[u8; 32],
    locked: &[u8; 32],
) -> Result<(), String> {
    fgtw::client::device_unlock(&PhotonTransport, &signer_for(member_key), handle_proof, locked)
}

/// NEW device: post (or refresh) its binding request — device-signed + identity-co-signed consent to join. Returns the published `eagle_time` stamp (oscillations) so the caller can derive the proximity beacon from the exact offer the sponsor reads back.
pub fn bindreq_put(
    device_key: &impl FleetSigner,
    identity_seed: &[u8; 32],
    handle_proof: &[u8; 32],
    nfc_secret: &[u8; 32],
) -> Result<i64, String> {
    let (plate, kind) = our_plate();
    fgtw::client::bindreq_put_plated(
        &PhotonTransport,
        device_key,
        identity_seed,
        handle_proof,
        nfc_secret,
        plate,
        kind,
    )
}

/// NEW device: withdraw its own request (on green, or on ceremony cancel). Best-effort — the stamp lapses anyway.
pub fn bindreq_withdraw(device_key: &Keypair, handle_proof: &[u8; 32]) -> Result<(), String> {
    fgtw::client::bindreq_withdraw(&PhotonTransport, &signer_for(device_key), handle_proof)
}

/// EXISTING device: the fresh, signature-verified binding requests for OUR fleet — the matcher's candidate set.
pub fn bindreq_list(
    member_key: &Keypair,
    handle_proof: &[u8; 32],
    identity_seed: &[u8; 32],
) -> Result<Vec<BindRequest>, String> {
    fgtw::client::bindreq_list(&PhotonTransport, &signer_for(member_key), handle_proof, identity_seed)
}

/// Every fleet key this device holds, oldest first and ending in the current one: what a fan-out it publishes carries as its past (fgtw::fanout::past_carry leaves out the key being published).
/// From the vault, where a replaced key is kept before the new one is written (alias::replace_fleet_key); none with no vault open.
fn known_fleet_keys(identity_seed: &[u8; 32]) -> Vec<[u8; 32]> {
    let Some(vault) = crate::storage::device_vault() else { return Vec::new() };
    let mut keys = super::alias::prior_fleet_keys(&vault, identity_seed);
    if let Some(k) = vault.read_addr(&crate::storage::vault_key("fleet_key", identity_seed)).ok().flatten().and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok()) {
        keys.push(k);
    }
    keys
}

/// Publish a fan-out to the always-online slot (device-signed envelope).
pub fn post_fanout(
    handle_proof: &[u8; 32],
    device_key: &Keypair,
    revision: u64,
    fleet_key: &[u8; 32],
    wraps: &[FanoutWrap],
) -> Result<(), String> {
    // Takes the KEY, not its fingerprint: the v3 header also carries the epoch public bundle, and both derive from the key inside the crate.
    fgtw::client::post_fanout(&PhotonTransport, handle_proof, &signer_for(device_key), revision, fleet_key, wraps)
}

/// Fetch the current fan-out (revision + kfp + rotator + wraps), or None if none published yet.
pub fn fetch_fanout(
    handle_proof: &[u8; 32],
) -> Result<Option<(u64, [u8; 32], [u8; 32], Vec<FanoutWrap>)>, String> {
    fgtw::client::fetch_fanout(&PhotonTransport, handle_proof)
}

/// MINT the fleet key — genesis and SHRINK only (docs/fleet-key.md): fresh key sealed to every ira in `members`, published at revision+1. The caller owns the atomic shrink duty: preserve-pull the fstate slot under the old key BEFORE, re-seal under the returned key immediately AFTER. No compliance filter — the ira IS the wrap target, straight off the chain; a locked/departed device is excluded by the caller.
pub fn mint_fleet_key(
    handle_proof: &[u8; 32],
    device_key: &Keypair,
    members: &[[u8; 32]],
    identity_seed: &[u8; 32],
) -> Result<(u64, [u8; 32]), String> {
    // The installed PQ signer when this is our device key: a bare Ed25519 envelope is below the floor of any fleet whose members all declared Falcon.
    fgtw::client::mint_fleet_key_known(&PhotonTransport, handle_proof, &signer_for(device_key), members, identity_seed, &known_fleet_keys(identity_seed))
}

/// GROW the fan-out: republish wraps for `members` under the SAME held key at revision+1 — the add-device/egg/unlock edge. Never a mint; the fingerprint does not move.
pub fn grow_fleet_wraps(
    handle_proof: &[u8; 32],
    device_key: &Keypair,
    held_key: &[u8; 32],
    members: &[[u8; 32]],
    identity_seed: &[u8; 32],
) -> Result<u64, String> {
    // Same rule as the mint (Emma 2026-10-17: an Ed25519-only grow bounced below_floor, so the green confirm could never finish).
    fgtw::client::grow_fleet_wraps_known(&PhotonTransport, handle_proof, &signer_for(device_key), held_key, members, identity_seed, &known_fleet_keys(identity_seed))
}

/// [`grow_fleet_wraps`] under an explicit signer — for a device key that is NOT the installed one (the root conversion grows under the OLD device's bundle, which `signer_for` cannot upgrade because the installed signer is already the new root).
pub fn grow_fleet_wraps_as(
    handle_proof: &[u8; 32],
    signer: &DeviceSigner,
    held_key: &[u8; 32],
    members: &[[u8; 32]],
    identity_seed: &[u8; 32],
) -> Result<u64, String> {
    fgtw::client::grow_fleet_wraps_known(&PhotonTransport, handle_proof, signer, held_key, members, identity_seed, &known_fleet_keys(identity_seed))
}

// ── The epoch-spine custody slot: {k ‖ epoch_k ‖ prev_k ‖ prev_epoch} sealed under a fleet-key-derived custody key, addressed by the fleet key — the wiped-device jump-to-head, refreshed by each checkpoint winner and re-sealed across rotations. Live siblings never need it (ckpt_state frames serve device-to-device). ──

/// Custody domain — binary version numeral per convention.
const CKPT_CUSTODY_PURPOSE: &[u8] = b"PHOTON_FLEET_EPOCH_STATE_v\x01";

fn ckpt_custody_key(fleet_key: &[u8; 32]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(b"PHOTON_FLEET_EPOCH_CUSTODY_v\x01");
    h.update(fleet_key);
    *h.finalize().as_bytes()
}

fn ckpt_custody_addr(fleet_key: &[u8; 32]) -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    URL_SAFE_NO_PAD.encode(fgtw::scoped_blob::slot_address(
        fleet_key,
        CKPT_CUSTODY_PURPOSE,
    ))
}

/// Encode the epoch spine state for custody/serve: `k ‖ epoch ‖ prev_k ‖ prev` (prev zeroed when absent).
pub fn ckpt_state_bytes(k: u64, epoch: &[u8; 32], prev: Option<(u64, [u8; 32])>) -> Vec<u8> {
    let (pk, pe) = prev.unwrap_or((0, [0u8; 32]));
    let mut v = Vec::with_capacity(80);
    v.extend_from_slice(&k.to_le_bytes());
    v.extend_from_slice(epoch);
    v.extend_from_slice(&pk.to_le_bytes());
    v.extend_from_slice(&pe);
    v
}

/// Decode [`ckpt_state_bytes`]. `None` on wrong length or a void head.
pub fn ckpt_state_decode(bytes: &[u8]) -> Option<(u64, [u8; 32], Option<(u64, [u8; 32])>)> {
    if bytes.len() != 80 {
        return None;
    }
    let k = u64::from_le_bytes(bytes[..8].try_into().ok()?);
    let epoch: [u8; 32] = bytes[8..40].try_into().ok()?;
    if k == 0 || epoch == [0u8; 32] {
        return None;
    }
    let pk = u64::from_le_bytes(bytes[40..48].try_into().ok()?);
    let pe: [u8; 32] = bytes[48..80].try_into().ok()?;
    let prev = if pk == 0 || pe == [0u8; 32] {
        None
    } else {
        Some((pk, pe))
    };
    Some((k, epoch, prev))
}

/// Write the custody slot (blocking — call off-thread). The winner of each checkpoint refreshes it; a rotation's re-seal is a rewrite under the new fleet key by whoever rotates next checkpoint.
pub fn ckpt_custody_write(
    fleet_key: &[u8; 32],
    state: &[u8],
    device_keypair: &Keypair,
    handle_proof: &[u8; 32],
) -> Result<(), String> {
    let sealed = kete::encrypt_bytes(state, &ckpt_custody_key(fleet_key))?;
    crate::network::fgtw::blob::put_blob_blocking(
        &ckpt_custody_addr(fleet_key),
        &sealed,
        device_keypair,
        handle_proof,
    )
    .map_err(|e| format!("epoch custody put: {e:?}"))
}

/// Read + open the custody slot (blocking). `None` = absent or sealed under a different fleet-key epoch.
pub fn ckpt_custody_read(fleet_key: &[u8; 32]) -> Option<Vec<u8>> {
    let sealed = crate::network::fgtw::blob::get_blob_blocking(&ckpt_custody_addr(fleet_key))
        .ok()
        .flatten()?;
    kete::decrypt_bytes(&sealed, &ckpt_custody_key(fleet_key)).ok()
}

/// Append + publish a Checkpoint op (blocking). `Ok(None)` = we won k; `Ok(Some(winner))` = a competing checkpoint rides the chain; `Err` = transport/raced-membership, re-arm on the next edge.
pub fn push_checkpoint(
    handle_proof: &[u8; 32],
    device_key: &Keypair,
    k: u64,
    commit: [u8; 32],
    fanout_epoch: u64,
) -> Result<Option<(u64, [u8; 32], u64)>, String> {
    let r = with_seed!(|t| fgtw::held::push_checkpoint_held(t, &HELD_CHAINS, handle_proof, &signer_for(device_key), k, commit, fanout_epoch))?;
    if r.is_none() {
        chain_moved_here();
    }
    Ok(r)
}

/// Recover the current fleet key WITH its fan-out epoch — derivation callers need the pair (the epoch spine folds the key and names the epoch).
pub fn recover_fleet_key_with_epoch(
    handle_proof: &[u8; 32],
    device_key: &Keypair,
    identity_seed: &[u8; 32],
) -> Result<Option<(u64, [u8; 32])>, String> {
    fgtw::client::recover_fleet_key_with_epoch(&PhotonTransport, handle_proof, device_key, identity_seed)
}

/// Recover the current fleet key from the fan-out with this device's ira keypair + the identity seed (None if this device has no wrap: locked, departed, or a fresh bind awaiting its sponsor's grow). A wiped device recovers by construction — the ira re-derives from the oracle.
pub fn recover_fleet_key(
    handle_proof: &[u8; 32],
    device_key: &Keypair,
    identity_seed: &[u8; 32],
) -> Result<Option<[u8; 32]>, String> {
    fgtw::client::recover_fleet_key(&PhotonTransport, handle_proof, device_key, identity_seed)
}

/// THE PHONE SPONSORS ITSELF (field 2026-11-05, Daniel): an Android phone whose fleet member is still its legacy ANDROID_ID key, whose vault is gone (a reinstall), comes up on its Widevine key, which the fleet has never seen, and attest says "someone already answers to this name" — its own old key.
/// That old key is still derivable here (ANDROID_ID survives a reinstall), so it does what the root conversion does, minus the vault: sponsors the new key into the chain, wraps the fleet key for it, and departs.
/// Only when the legacy key IS a member and the current key is not; anything else is a real JoinOurs and goes to the human. Returns whether the phone is now a member under its current key.
// MIGRATION-EXPIRES: 2027-02-01 — the ANDROID_ID key as proof of ownership for a vault-less phone, kept while phones that never converted are still in the field; delete with the ANDROID ROOT CONVERSION PIN.
/// The self-sponsor moved this phone's key on the attest worker, which cannot reach the UI: the UI's tick takes this once its session and contacts are in, and pushes the chain to the siblings and every contact's devices, so friends learn the new key from this phone rather than by luck (Daniel, 2026-11-05: Nick's desktop never re-read his fleet, and refused his ceremony offer as a stranger's for an hour).
pub static CHAIN_PUSH_OWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "android")]
pub fn self_sponsor_from_legacy_root(handle_proof: &[u8; 32], identity_seed: &[u8; 32], chain: &MembershipBlob, current: &Keypair) -> bool {
    let Ok(legacy_root) = tohu::device::android_id() else {
        return false;
    };
    let old = DeviceSigner::Pq(SigningBundle::derive(&legacy_root));
    let old_pub = old.keypair().public.to_bytes();
    let me = current.public.to_bytes();
    if old_pub == me {
        return false;
    }
    let Ok(members) = chain.fold() else {
        return false;
    };
    if !members.contains(&old_pub) || members.contains(&me) {
        return false;
    }
    crate::logf!("ROOT: the fleet's member here is this phone's legacy key {} and its vault is gone — the old key sponsors the current key {}", crate::fp(&old_pub), crate::fp(&me));
    hold_chain(chain);
    let new = signer_for(current);
    let req = make_bind_request(&new, identity_seed, handle_proof, &[0u8; 32]);
    if let Err(e) = bind_device_held(&old, handle_proof, &req) {
        crate::logf!("ROOT: the old key's add of the current key failed ({}); the human is asked as before", e);
        return false;
    }
    // The fleet key: the old key opens its own wrap and grows the fan-out for the current key, so the roster and the backup open here too. A fleet with no fan-out yet has nothing to wrap; the key sync establishes one.
    match recover_fleet_key(handle_proof, old.keypair(), identity_seed) {
        Ok(Some(k)) => {
            // The fold minus the locked: a grow that wrapped a locked member handed it the live key, and the next device to see the fan-out minted over it (the owner's fleet, 2026-11-22).
            let now = held_unlocked_members(handle_proof);
            match fgtw::client::grow_fleet_wraps_known(&PhotonTransport, handle_proof, &old, &k, &now, identity_seed, &known_fleet_keys(identity_seed)) {
                Ok(revision) => crate::logf!("ROOT: fan-out grown to revision {} for the current key", revision),
                Err(e) => crate::logf!("ROOT: fan-out grow failed ({}); the key sync at the next start retries", e),
            }
        }
        Ok(None) => crate::log("ROOT: the old key holds no wrap of the fleet key either — nothing to hand on"),
        Err(e) => crate::logf!("ROOT: fleet key recovery for the old key failed ({})", e),
    }
    let t = vsf::eagle_time_oscillations();
    let consent = fgtw::protocol::depart_consent(&old, handle_proof, t);
    match depart_device_consented(&new, handle_proof, &old_pub, t, &consent) {
        Ok(()) => crate::logf!("ROOT: legacy key {} left the fleet", crate::fp(&old_pub)),
        Err(e) => crate::logf!("ROOT: the legacy key's departure did not publish ({}); the cleanup at a later start retries", e),
    }
    CHAIN_PUSH_OWED.store(true, std::sync::atomic::Ordering::Release);
    true
}

/// Recover the current fleet key, or ESTABLISH — always CARRYING the fleet's state across a key boundary (docs/fleet-key.md cutover). The cases:
/// - Readable fan-out with our wrap → the key (plain recovery).
/// - Readable fan-out, no wrap for us → None (fresh bind: the sponsor's grow releases the key — the two-phase gate).
/// - Absent/unreadable fan-out, and the CACHED key still opens the fstate slot (an in-place upgrade crossing the version boundary) → the atomic carry: preserve → mint → re-seal, one act.
/// - Absent/unreadable fan-out, nothing preservable, and the slot HOLDS sealed state under a key we lack → WAIT, no mint: minting would orphan the fleet's state (and a near-empty push would clobber it — the wiped-device class). The keyholder that crosses later carries it.
/// - Absent fan-out and no sealed state → plain establish (genesis; also a meaningful-state holder re-seeds the slot it carries).
/// - Recovered key + a slot STILL sealed under a dead key + a SOLE-member fleet → re-seed the slot with OUR state under the recovered key (the solo mint orphans the old seal on purpose; without this the device is boxed in — pulls fail forever, the clobber guard blocks every push, and the friendless breaker never fires. Field: the first spoke crossing, 2026-08-21).
pub fn recover_or_establish_carrying(
    handle_proof: &[u8; 32],
    device_key: &Keypair,
    identity_seed: &[u8; 32],
    storage: &crate::storage::FlatStorage,
    cache_addr: &[u8; 32],
    ours: fgtw::fstate::FleetState,
    ours_meaningful: bool,
) -> Result<Option<[u8; 32]>, String> {
    match fetch_fanout_held(handle_proof) {
        Ok(Some((revision, kfp, _rotator, wraps))) => {
            let key = fgtw::fanout::fanout_open(handle_proof, &kfp, &wraps, device_key, identity_seed);
            if let Some(k) = key {
                // SOLO RE-SEED: only when the slot is undecryptable under the key we legitimately hold AND the genesis-verified fold says this device is the fleet's only member — a solo fleet has no sibling roster to clobber, so overwriting the orphaned seal with our state (even near-empty) is exactly right: readable-empty beats a sealed tomb. Multi-device fleets never take this path (their keyholder/breaker machinery carries the state instead).
                if matches!(pull_fstate(handle_proof, &k), Err(ref e) if e.contains("aead") || e.contains("decrypt")) {
                    let me = device_key.public.to_bytes();
                    if matches!(current_members_verified_held(handle_proof), Ok(ref m) if m.len() == 1 && m[0] == me) {
                        match push_fstate(handle_proof, device_key, &k, &ours) {
                            Ok(()) => crate::log("FLEET: solo re-seed — orphaned slot re-sealed under the recovered key"),
                            Err(e) => crate::logf!("FLEET: solo re-seed push failed ({}); the next sync retries", e),
                        }
                    }
                }
                return Ok(Some(k));
            }
            // No wrap here opens: a member holding the key grows the fan-out to this device (the sibling heal), so wait for one. A fleet of ONE has no such member: its fan-out wraps only devices that left it (Jeff, 2026-11-24: revision 1, its one wrap to 7e43f101, his phone's key before its root conversion), nobody living can open it, and waiting was forever, with no add possible without the key. Its sole member mints the next key, as a fleet of one with no fan-out does.
            let me = device_key.public.to_bytes();
            let members = current_members_verified_held(handle_proof)?;
            if !(members.len() == 1 && members[0] == me) {
                crate::logf!("FLEET: the fan-out (revision {}, {} wrap(s)) holds none for this device; waiting for a member that holds the key to grow it", revision, wraps.len());
                return Ok(None);
            }
            crate::logf!("FLEET: the fan-out (revision {}, {} wrap(s)) wraps only devices no longer in this fleet of one; this device mints the next key", revision, wraps.len());
        }
        // Ok(None) = no fan-out; Err = an unreadable (pre-v2) blob — both mean this device may have to establish, and both demand the carry rules below.
        Ok(None) | Err(_) => {}
    }
    // Genesis-verified fold, peers first: a mint must never wrap toward a member set a relay could have swapped.
    let members = current_members_verified_held(handle_proof)?;
    if members.is_empty() {
        return Ok(None);
    }
    let cached = storage
        .read_addr(cache_addr)
        .ok()
        .flatten()
        .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok());
    let preserved = cached.and_then(|k| pull_fstate(handle_proof, &k).ok().flatten());
    // A SOLE-member fleet has no other keyholder to wait for — the wait below would be forever, orphaning is inevitable, and it is harmless (the slot re-seeds from this device's ceremonies). This is every single-device friend crossing the flag day.
    let solo = members.len() == 1 && members[0] == device_key.public.to_bytes();
    if preserved.is_none() && !ours_meaningful && !solo {
        // Nothing to carry and nothing of our own worth pushing — if sealed state EXISTS under a key we lack, a mint here orphans it. Probe: not_found = truly empty (safe to establish); a decrypt failure = state is there, wait for its keyholder.
        let probe_key = cached.unwrap_or([0u8; 32]);
        if pull_fstate(handle_proof, &probe_key).is_err() {
            crate::log("FLEET: fan-out unreadable and the fleet's state is sealed under a key this device does not hold — waiting for a keyholder to cross (no orphaning mint)");
            return Ok(None);
        }
    }
    let (revision, key, _) = mint_fleet_key_held(handle_proof, device_key, &members, identity_seed)?;
    crate::log_err!(storage.write_addr(cache_addr, &key), "FLEET: minted fleet key cache write");
    // A SOLO mint re-seeds even with nothing to carry: the mint just orphaned the old seal on purpose, no sibling roster exists to clobber, and a readable slot is what lets this device's own pulls/pushes work from here on (field 2026-08-21: the first spoke crossing minted "nothing to carry" and then sat wedged — pulls dead on the orphaned seal, pushes blocked by the clobber guard, breaker friendless).
    if preserved.is_some() || ours_meaningful || solo {
        let carried = preserved.is_some() || ours_meaningful;
        let merged = fgtw::fstate::merge_fstate(preserved.unwrap_or_default(), ours);
        match push_fstate(handle_proof, device_key, &key, &merged) {
            Ok(()) => crate::logf!(
                "FLEET: establish mint at revision {} — {}",
                revision,
                if carried { "fleet state carried across the key boundary" } else { "solo slot re-seeded" }
            ),
            Err(e) => crate::logf!(
                "FLEET: establish mint at revision {} but the re-seal push failed ({}); the next roster/settings write re-seals",
                revision,
                e
            ),
        }
    } else {
        crate::logf!("FLEET: establish mint at revision {} (nothing to carry)", revision);
    }
    Ok(Some(key))
}

/// The fleet state sealed under the fleet key, exactly as the slot holds it: what an `fstate_push` carries device to device.
pub fn seal_fstate(state: &fgtw::fstate::FleetState, fleet_key: &[u8; 32]) -> Result<Vec<u8>, String> {
    PhotonSealer.seal(&fgtw::fstate::fstate_to_bytes(state), fleet_key)
}

/// Open an `fstate_push`'s sealed state under the fleet key.
pub fn open_fstate(sealed: &[u8], fleet_key: &[u8; 32]) -> Result<fgtw::fstate::FleetState, String> {
    fgtw::fstate::fstate_from_bytes(&PhotonSealer.open(sealed, fleet_key)?)
}

/// The fleet-state slot as this device last saw it, by its own write or a read: (identity, BLAKE3 of the slot body, the state).
/// The merge base for a compare-and-set write, so a change goes to fgtw.org without reading it first (docs/phonebook-web.md "Changes travel to the people who care"); process memory only, and a wrong guess costs one `stale` answer and a read.
static FSTATE_SEEN: std::sync::Mutex<Option<([u8; 32], [u8; 32], fgtw::fstate::FleetState)>> = std::sync::Mutex::new(None);

fn seen_slot(handle_proof: &[u8; 32]) -> Option<([u8; 32], fgtw::fstate::FleetState)> {
    FSTATE_SEEN.lock().ok()?.as_ref().filter(|(hp, _, _)| hp == handle_proof).map(|(_, h, s)| (*h, s.clone()))
}

fn note_slot(handle_proof: &[u8; 32], body_hash: [u8; 32], state: fgtw::fstate::FleetState) {
    if let Ok(mut seen) = FSTATE_SEEN.lock() {
        *seen = Some((*handle_proof, body_hash, state));
    }
}

/// Seal and write the full fleet-shared state (roster + settings layers) to the membership-gated slot, replacing exactly the slot body `prev` names when given (compare-and-set). Returns the stored body's BLAKE3.
fn push_fstate_cas(
    handle_proof: &[u8; 32],
    device_key: &Keypair,
    fleet_key: &[u8; 32],
    state: &fgtw::fstate::FleetState,
    prev: Option<[u8; 32]>,
) -> Result<[u8; 32], String> {
    // Fingerprint every write: the vanishing-avatar-pin hunt (2026-08-02) burned three sessions inferring what a push carried. Key NAMES are internal labels, not secrets; values never log.
    // The key is named by fgtw's derived fingerprint, the one the fan-out publishes and ferros logs; until 2026-11-22 this printed the key's own first four bytes.
    crate::logf!(
        "FSTATE→ push: {} roster, globals [{}], {} device map(s), key {}{}",
        state.roster.len(),
        state
            .global_settings
            .iter()
            .map(|e| e.key.as_str())
            .collect::<Vec<_>>()
            .join(" "),
        state.device_settings.len(),
        crate::fp(&fgtw::fanout::fleet_key_fingerprint(fleet_key)).as_str(),
        if prev.is_some() { ", replacing the slot as last seen" } else { "" }
    );
    fgtw::client::push_fstate_cas(&PhotonTransport, &PhotonSealer, handle_proof, &signer_for(device_key), fleet_key, state, prev)
}

/// Fetch + open the fleet-shared state (None if none published yet; a pre-settings roster-only blob reads as settings-empty), noting it as the slot last seen.
pub fn pull_fstate(
    handle_proof: &[u8; 32],
    fleet_key: &[u8; 32],
) -> Result<Option<fgtw::fstate::FleetState>, String> {
    Ok(pull_fstate_seen(handle_proof, fleet_key)?.map(|(state, _)| state))
}

/// [`pull_fstate`] with the slot body's BLAKE3.
fn pull_fstate_seen(
    handle_proof: &[u8; 32],
    fleet_key: &[u8; 32],
) -> Result<Option<(fgtw::fstate::FleetState, [u8; 32])>, String> {
    let r = fgtw::client::pull_fstate_seen(&PhotonTransport, &PhotonSealer, handle_proof, fleet_key)?;
    // The pull side of the write fingerprint above — reading both lines in one log answers "did the slot keep what we sent" without inference.
    if let Some((s, h)) = &r {
        crate::logf!(
            "FSTATE← pull: {} roster, globals [{}], {} device map(s), key {}",
            s.roster.len(),
            s.global_settings
                .iter()
                .map(|e| e.key.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            s.device_settings.len(),
            crate::fp(&fgtw::fanout::fleet_key_fingerprint(fleet_key)).as_str()
        );
        note_slot(handle_proof, *h, s.clone());
    }
    Ok(r)
}

/// Merge `ours` into the fleet-state slot and write it (2026-11-10, fgtw.org read only when needed): against the slot as last seen, by compare-and-set, and only when fgtw.org answers that the slot moved, or nothing has been seen, is it read first.
/// The change itself has already gone to the siblings directly (fleet_state_push); this is the backup copy.
/// A read that fails is never followed by a write: an unknown merge base would overwrite the fleet's roster and settings with this device's view alone.
/// A slot no device can open (sealed under a superseded key) is re-sealed from local state, since its bytes are already lost.
pub fn merge_into_slot(
    handle_proof: &[u8; 32],
    device_key: &Keypair,
    fleet_key: &[u8; 32],
    ours: fgtw::fstate::FleetState,
) -> Result<(), String> {
    if let Some((prev, base)) = seen_slot(handle_proof) {
        let merged = fgtw::fstate::merge_fstate(base, ours.clone());
        match push_fstate_cas(handle_proof, device_key, fleet_key, &merged, Some(prev)) {
            Ok(stored) => {
                note_slot(handle_proof, stored, merged);
                return Ok(());
            }
            Err(e) if e.contains("stale") => crate::log("FSTATE: the slot moved since we last saw it — reading it before writing"),
            Err(e) => return Err(e),
        }
    }
    let (base, prev) = match pull_fstate_seen(handle_proof, fleet_key) {
        Ok(Some((s, h))) => (s, Some(h)),
        Ok(None) => (fgtw::fstate::FleetState::default(), None),
        Err(e) if e.contains("aead") || e.contains("decrypt") => {
            // A slot we cannot open is superseded only when OUR key is the live one; the fan-out names it, and a newer key there means the slot is newer than we are (Leviathan re-sealed over the 3a's key, 2026-11-22).
            let ours_live = matches!(fetch_fanout(handle_proof), Ok(Some((_, kfp, _, _))) if kfp == fgtw::fanout::fleet_key_fingerprint(fleet_key));
            if !ours_live {
                return Err(format!("refusing to re-seal the fleet state: it does not open under our key ({e}) and the fan-out publishes another key, so ours is the stale one; the key sync adopts the live key"));
            }
            crate::logf!("FLEET: slot is sealed under a superseded key ({}); ours is the one the fan-out publishes, so it is re-sealed from local state", e);
            (fgtw::fstate::FleetState::default(), None)
        }
        Err(e) => {
            return Err(format!(
                "refusing to push fleet state: the pull failed ({e}), so the merge base is unknown — pushing now would overwrite the fleet's roster and settings with this device's view alone"
            ))
        }
    };
    let merged = fgtw::fstate::merge_fstate(base, ours);
    let stored = push_fstate_cas(handle_proof, device_key, fleet_key, &merged, prev)?;
    note_slot(handle_proof, stored, merged);
    Ok(())
}

/// Publish the full fleet-shared state as given, replacing whatever the slot holds (the key-rotation re-seal and other whole-state writes).
pub fn push_fstate(
    handle_proof: &[u8; 32],
    device_key: &Keypair,
    fleet_key: &[u8; 32],
    state: &fgtw::fstate::FleetState,
) -> Result<(), String> {
    let stored = push_fstate_cas(handle_proof, device_key, fleet_key, state, None)?;
    note_slot(handle_proof, stored, state.clone());
    Ok(())
}

/// Publish the fleet roster: merged into the slot (CRDT union by entry) with the settings layers riding along untouched ([`merge_into_slot`]).
pub fn push_roster(
    handle_proof: &[u8; 32],
    device_key: &Keypair,
    fleet_key: &[u8; 32],
    entries: &[RosterEntry],
) -> Result<(), String> {
    push_roster_with_settings(handle_proof, device_key, fleet_key, entries, None)
}

/// [`push_roster`] carrying this device's LIVE settings layers alongside, so a write that loses a race can revert nothing it knows (the boot pin-mint vs reconcile race).
pub fn push_roster_with_settings(
    handle_proof: &[u8; 32],
    device_key: &Keypair,
    fleet_key: &[u8; 32],
    entries: &[RosterEntry],
    live_settings: Option<(
        Vec<fgtw::fstate::SettingEntry>,
        Vec<fgtw::fstate::DeviceSettings>,
    )>,
) -> Result<(), String> {
    let (global_settings, device_settings) = live_settings.unwrap_or_default();
    merge_into_slot(handle_proof, device_key, fleet_key, fgtw::fstate::FleetState { roster: entries.to_vec(), global_settings, device_settings })
}

/// Fetch + open the fleet roster (None if none published yet).
pub fn pull_roster(
    handle_proof: &[u8; 32],
    fleet_key: &[u8; 32],
) -> Result<Option<Vec<RosterEntry>>, String> {
    Ok(pull_fstate(handle_proof, fleet_key)?.map(|s| s.roster))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pk(k: &Keypair) -> [u8; 32] {
        k.public.to_bytes()
    }

    /// The live signer across the lattice move: each chain op carries the lattice egg of the key the chain knows the device by, so its ops fold before its Spirix Declare and after it, and the chain's word for the device is read off the chain alone.
    #[test]
    fn the_live_signer_signs_with_the_key_the_chain_knows() {
        let falcon = SigningBundle::derive(b"live-signer-test-machine");
        let live = DeviceSigner::of(falcon.clone());
        let DeviceSigner::Live(_, spirix) = &live else { panic!("a derived bundle makes a live signer") };
        let me = pk(live.keypair());
        let schemes = |mask| live.eggs(b"m", mask).iter().map(|e| e.scheme).collect::<Vec<u8>>();
        assert_eq!(schemes(scheme::MASK_ALL), vec![scheme::ED25519, scheme::FALCON512, scheme::SPHINCS_PLUS]);
        assert_eq!(schemes(scheme::MASK_SPIRIX), vec![scheme::ED25519, scheme::SPHINCS_PLUS, scheme::FN_DSA_512_SPIRIX]);

        let hp = [0x31; 32];
        let mut chain = MembershipBlob::genesis(&falcon, hp, &[0x32; 32], 100);
        assert_eq!(lattice_word_of(&chain, &me), None, "no bundle declared, no word");
        chain.declare(&falcon, 150);
        assert_eq!(lattice_word_of(&chain, &me), Some(scheme::FALCON512));
        chain.checkpoint(&live, 200, 1, [0x41; 32], 1);
        assert_eq!(chain.fold().map(|m| m.len()), Ok(1));

        // The move is declared by the Spirix bundle itself (`declare_device`); from that op the same live signer signs under the new key.
        chain.declare(&**spirix, 300);
        assert_eq!(lattice_word_of(&chain, &me), Some(scheme::FN_DSA_512_SPIRIX));
        chain.checkpoint(&live, 400, 2, [0x42; 32], 1);
        assert_eq!(chain.fold().map(|m| m.len()), Ok(1));

        // A chain that names this device nowhere has no word for it.
        let other = MembershipBlob::genesis(&Keypair::from_seed(&[7; 32]), [0x33; 32], &[0x34; 32], 100);
        assert_eq!(lattice_word_of(&other, &me), None);
    }

    /// End-to-end against LIVE fgtw.org: genesis a fresh fleet, run the full words-first device-ADD ceremony (binding request → member-gated list → matcher words → consent-carrying bind → rotate → recover → withdraw), and confirm the new device folds in with the fleet key.
    /// Ignored by default (hits the network + leaves ephemeral random-key objects); run with `--ignored`.
    #[test]
    #[ignore = "hits live fgtw.org"]
    fn live_device_add_round_trip() {
        let handle_proof: [u8; 32] = rand::random();
        let identity_seed: [u8; 32] = rand::random();
        let member = Keypair::from_seed(&rand::random::<[u8; 32]>());
        let newdev = Keypair::from_seed(&rand::random::<[u8; 32]>());

        // Existing device claims the fleet (identity-signed genesis) and establishes the fan-out.
        ensure_member(&member, &handle_proof, &identity_seed).expect("genesis");
        assert_eq!(
            current_members(&handle_proof).unwrap(),
            vec![member.public.to_bytes()]
        );
        let (_, k1) = mint_fleet_key(
            &handle_proof,
            &member,
            &[member.public.to_bytes()],
            &identity_seed,
        )
        .expect("establish");

        // New device: post its binding request (device-signed + identity-co-signed) and display its masked words.
        bindreq_put(&newdev, &identity_seed, &handle_proof, &[0u8; 32]).expect("post request");
        let shown = masked_device_words(&newdev.public.to_bytes(), &identity_seed);

        // Existing device: pull the member-gated candidate set — the request is there, verified, and its expected words match what the new device is showing (the matcher's full-match condition).
        let reqs = bindreq_list(&member, &handle_proof, &identity_seed).expect("list");
        let req = reqs
            .iter()
            .find(|r| r.device_pubkey == newdev.public.to_bytes())
            .expect("our request in the set");
        assert_eq!(
            masked_device_words(&req.device_pubkey, &identity_seed),
            shown
        );

        // Bind (carrying the request's consent) + GROW: the new device is a member and recovers the SAME key with its own ira keypair + the identity seed — growth never mints (docs/fleet-key.md).
        fgtw::client::bind_device(&PhotonTransport, &member, &handle_proof, req).expect("bind");
        let members2 = current_members(&handle_proof).unwrap();
        assert!(members2.contains(&newdev.public.to_bytes()));
        grow_fleet_wraps(&handle_proof, &member, &k1, &members2, &identity_seed).expect("grow");
        assert_eq!(
            recover_fleet_key(&handle_proof, &newdev, &identity_seed)
                .unwrap()
                .unwrap(),
            k1
        );

        // The author withdraws its request (the exit act) — the set reads empty afterwards.
        bindreq_withdraw(&newdev, &handle_proof).expect("withdraw");
        assert!(bindreq_list(&member, &handle_proof, &identity_seed)
            .unwrap()
            .is_empty());

        // A non-member can't read the registry (the member gate).
        let stranger = Keypair::from_seed(&rand::random::<[u8; 32]>());
        assert!(bindreq_list(&stranger, &handle_proof, &identity_seed).is_err());
    }

    fn roster_entry(hp: u8, updated: i64, tombstone: bool) -> RosterEntry {
        RosterEntry {
            handle_proof: [hp; 32],
            handle_hash: [hp ^ 0xff; 32],
            public_identity: [hp.wrapping_add(1); 32],
            published_name: format!("Chosen{hp}"),
            avatar_pin: [hp ^ 0x55; 64],
            added: 100,
            updated,
            tombstone,
            ceremony_owner: [hp.wrapping_add(2); 32],
            woven: false,
            trust_level: hp % 4,
            consent: true,
        }
    }

    #[test]
    #[ignore = "hits live fgtw.org"]
    fn live_fanout_rotation_round_trip() {
        let handle_proof: [u8; 32] = rand::random();
        let identity_seed: [u8; 32] = rand::random();
        let a = Keypair::from_seed(&rand::random::<[u8; 32]>());
        let b = Keypair::from_seed(&rand::random::<[u8; 32]>());

        // A claims the fleet and establishes the first fan-out (epoch 1, sealed to [A]).
        ensure_member(&a, &handle_proof, &identity_seed).expect("genesis");
        let (r1, k1) =
            mint_fleet_key(&handle_proof, &a, &[pk(&a)], &identity_seed).expect("establish");
        assert_eq!(r1, 1);
        assert_eq!(
            recover_fleet_key(&handle_proof, &a, &identity_seed)
                .unwrap()
                .unwrap(),
            k1
        );
        // B has no wrap yet → cannot recover, even holding the identity seed (the two-phase gate: the wrap arrives with the sponsor's grow).
        assert!(recover_fleet_key(&handle_proof, &b, &identity_seed)
            .unwrap()
            .is_none());

        // A sponsors B (B's request carries its consent), then GROWS to [A, B]: the SAME key, one new wrap.
        bindreq_put(&b, &identity_seed, &handle_proof, &[0u8; 32]).expect("B posts request");
        let reqs = bindreq_list(&a, &handle_proof, &identity_seed).expect("list");
        let req_b = reqs
            .iter()
            .find(|r| r.device_pubkey == pk(&b))
            .expect("B's request");
        fgtw::client::bind_device(&PhotonTransport, &a, &handle_proof, req_b).expect("bind B");
        let members2 = current_members(&handle_proof).unwrap();
        let r2 = grow_fleet_wraps(&handle_proof, &a, &k1, &members2, &identity_seed).expect("grow to A,B");
        assert_eq!(r2, 2);
        assert_eq!(
            recover_fleet_key(&handle_proof, &a, &identity_seed)
                .unwrap()
                .unwrap(),
            k1
        );
        assert_eq!(
            recover_fleet_key(&handle_proof, &b, &identity_seed)
                .unwrap()
                .unwrap(),
            k1
        );

        // B departs (self-signed — the only remove there is); A MINTS to [A]: the shrink, the only key change — A holds the new key, B cannot.
        depart_device(&b, &handle_proof).expect("B departs");
        let members3 = current_members(&handle_proof).unwrap();
        assert_eq!(members3, vec![pk(&a)]);
        let (r3, k3) =
            mint_fleet_key(&handle_proof, &a, &members3, &identity_seed).expect("mint to A");
        assert_eq!(r3, 3);
        assert_ne!(k3, k1);
        assert_eq!(
            recover_fleet_key(&handle_proof, &a, &identity_seed)
                .unwrap()
                .unwrap(),
            k3
        );
        assert!(recover_fleet_key(&handle_proof, &b, &identity_seed)
            .unwrap()
            .is_none());

        // A stale publish (revision ≤ stored) is rejected by the worker's monotonic guard.
        let stale_key = new_fleet_key();
        let stale = fanout_seal(&handle_proof, &stale_key, &members3, &identity_seed).unwrap();
        let stale_kfp = fgtw::fanout::fleet_key_fingerprint(&stale_key);
        assert!(post_fanout(&handle_proof, &a, 3, &stale_kfp, &stale).is_err());
    }

    /// End-to-end removal HEAL against LIVE fgtw.org — the §14.12-1 recipe `spawn_fleet_key_sync` runs when a departure lands: the shrink sentinel fires (fan-out wraps > folded members), the survivor preserves the fstate slot under the OLD key, rotates, re-pushes the merge under the NEW epoch — settings intact, the leaver locked out of both the fan-out and the re-sealed slot.
    #[test]
    #[ignore = "hits live fgtw.org"]
    fn live_removal_heal_round_trip() {
        use fgtw::fstate::{merge_fstate, FleetState, SettingEntry};
        let handle_proof: [u8; 32] = rand::random();
        let identity_seed: [u8; 32] = rand::random();
        let a = Keypair::from_seed(&rand::random::<[u8; 32]>());
        let b = Keypair::from_seed(&rand::random::<[u8; 32]>());

        // Two-member fleet at epoch 2, with a settings marker sealed into the slot under k2.
        ensure_member(&a, &handle_proof, &identity_seed).expect("genesis");
        let (r1, k2) =
            mint_fleet_key(&handle_proof, &a, &[pk(&a)], &identity_seed).expect("establish");
        assert_eq!(r1, 1);
        bindreq_put(&b, &identity_seed, &handle_proof, &[0u8; 32]).expect("B posts request");
        let reqs = bindreq_list(&a, &handle_proof, &identity_seed).expect("list");
        let req_b = reqs
            .iter()
            .find(|r| r.device_pubkey == pk(&b))
            .expect("B's request");
        fgtw::client::bind_device(&PhotonTransport, &a, &handle_proof, req_b).expect("bind B");
        let r2 = grow_fleet_wraps(
            &handle_proof,
            &a,
            &k2,
            &current_members(&handle_proof).unwrap(),
            &identity_seed,
        )
        .expect("grow to A,B");
        assert_eq!(r2, 2);
        let marker = SettingEntry {
            key: "test.heal_marker".into(),
            value: vsf::VsfType::hR(b"survives".to_vec()),
            updated: 700,
            tombstone: false,
        };
        let state = FleetState {
            roster: vec![roster_entry(7, 500, false)],
            global_settings: vec![marker],
            device_settings: Vec::new(),
        };
        push_fstate(&handle_proof, &a, &k2, &state).expect("seed the slot under k2");

        // B departs. The sentinel condition A's next key sync sees: the fan-out still wraps 2 devices, the fold holds 1.
        depart_device(&b, &handle_proof).expect("B departs");
        let members = current_members(&handle_proof).unwrap();
        assert_eq!(members, vec![pk(&a)]);
        let (_, _, _, wraps) = fetch_fanout(&handle_proof)
            .expect("fetch")
            .expect("a fan-out");
        assert!(
            fanout_needs_rotation(wraps.len(), members.len()),
            "shrink must trip the sentinel"
        );

        // The heal, in spawn_fleet_key_sync's exact order: preserve under the old key, rotate to the survivors, re-push the merge under the new epoch.
        let preserved = pull_fstate(&handle_proof, &k2)
            .expect("pull")
            .expect("slot readable under the old key");
        let (r3, k3) =
            mint_fleet_key(&handle_proof, &a, &members, &identity_seed).expect("heal mint");
        assert_eq!(r3, 3);
        push_fstate(
            &handle_proof,
            &a,
            &k3,
            &merge_fstate(preserved, FleetState::default()),
        )
        .expect("re-seal under k3");

        // The survivor recovers the new epoch and the marker survived the re-seal; the leaver recovers nothing and its old key no longer opens the slot.
        assert_eq!(
            recover_fleet_key(&handle_proof, &a, &identity_seed)
                .unwrap()
                .unwrap(),
            k3
        );
        let healed = pull_fstate(&handle_proof, &k3)
            .expect("pull under k3")
            .expect("re-sealed slot");
        assert!(
            healed
                .global_settings
                .iter()
                .any(|s| s.key == "test.heal_marker" && s.value == vsf::VsfType::hR(b"survives".to_vec())),
            "settings must survive the re-seal"
        );
        assert_eq!(healed.roster.len(), 1, "roster must survive the re-seal");
        assert!(
            recover_fleet_key(&handle_proof, &b, &identity_seed)
                .unwrap()
                .is_none(),
            "the leaver must not recover the healed key"
        );
        assert!(
            pull_fstate(&handle_proof, &k2).is_err(),
            "the leaver's cached key must not open the re-sealed slot"
        );
        // Post-heal steady state: the sentinel is quiet again.
        let (_, _, _, wraps) = fetch_fanout(&handle_proof)
            .expect("fetch")
            .expect("a fan-out");
        assert!(!fanout_needs_rotation(wraps.len(), members.len()));
    }

    #[test]
    #[ignore = "hits live fgtw.org"]
    fn live_roster_sync_round_trip() {
        let handle_proof: [u8; 32] = rand::random();
        let identity_seed: [u8; 32] = rand::random();
        let member = Keypair::from_seed(&rand::random::<[u8; 32]>());
        // The writer must be a fleet member (the fstate_put gate folds the chain).
        ensure_member(&member, &handle_proof, &identity_seed).expect("genesis");

        let fleet_key = new_fleet_key();
        let entries = vec![roster_entry(7, 500, false), roster_entry(9, 600, true)];
        push_roster(&handle_proof, &member, &fleet_key, &entries).expect("push roster");
        let pulled = pull_roster(&handle_proof, &fleet_key)
            .expect("pull")
            .expect("a roster");
        assert_eq!(pulled, entries);

        // A non-member can't publish (fold gate rejects the write).
        let stranger = Keypair::from_seed(&rand::random::<[u8; 32]>());
        assert!(push_roster(&handle_proof, &stranger, &fleet_key, &entries).is_err());
    }

    /// End-to-end fleet-inbox bind-attempt alert against LIVE fgtw.org: device D belongs to identity A; identity B tries to enrol the SAME device D → worker rejects device_owned and drops a bind_attempt alert into A's inbox; A drains it (member-gated), sees B as the attempted-by, and a second drain is empty (consume semantics). See docs/fleet-inbox.md.
    #[test]
    #[ignore = "hits live fgtw.org"]
    fn live_bind_attempt_alert() {
        let a_hp: [u8; 32] = rand::random();
        let a_seed: [u8; 32] = rand::random();
        let b_hp: [u8; 32] = rand::random();
        let b_seed: [u8; 32] = rand::random();
        let device = Keypair::from_seed(&rand::random::<[u8; 32]>());

        // A claims the fleet with device D.
        ensure_member(&device, &a_hp, &a_seed).expect("A genesis");
        assert_eq!(
            current_members(&a_hp).unwrap(),
            vec![device.public.to_bytes()]
        );

        // B tries to enrol the SAME device D — rejected (device_owned, wrapped by ensure_member's establish-membership message); B's fleet stays empty.
        ensure_member(&device, &b_hp, &b_seed).expect_err("B enrol must be rejected");
        assert!(
            current_members(&b_hp).unwrap().is_empty(),
            "B must not have claimed the device"
        );

        // A drains its inbox: a bind_attempt naming B's handle_proof.
        let events = crate::network::fgtw::inbox_drain_blocking(&device, &a_hp).expect("drain");
        assert!(
            events
                .iter()
                .any(|e| e.kind == "bind_attempt" && e.attempted_by == b_hp),
            "expected a bind_attempt alert naming B; got {events:?}"
        );

        // Consume semantics: a second drain is empty.
        let again = crate::network::fgtw::inbox_drain_blocking(&device, &a_hp).expect("drain2");
        assert!(
            again.is_empty(),
            "inbox should be empty after drain; got {again:?}"
        );

        // A non-member device can't drain A's inbox (member gate).
        let stranger = Keypair::from_seed(&rand::random::<[u8; 32]>());
        assert!(
            crate::network::fgtw::inbox_drain_blocking(&stranger, &a_hp)
                .map(|v| v.is_empty())
                .unwrap_or(true),
            "a non-member must not read A's inbox"
        );
    }
}

#[cfg(test)]
mod pin_live_tests {
    use super::*;

    /// End-to-end against LIVE fgtw.org: a 4-global state whose fourth entry is a 64-byte avatar pin must survive push → worker → pull byte-for-byte. Every local link (codec, merge, race carriage) is unit-proven; this is the only test that can catch the slot itself lying (the field pin regression, 2026-08-02).
    #[test]
    #[ignore = "hits live fgtw.org"]
    fn live_pin_survives_the_slot() {
        use fgtw::fstate::{FleetState, SettingEntry};
        let handle_proof: [u8; 32] = rand::random();
        let identity_seed: [u8; 32] = rand::random();
        let a = Keypair::from_seed(&rand::random::<[u8; 32]>());
        ensure_member(&a, &handle_proof, &identity_seed).expect("genesis");
        let fleet_key: [u8; 32] = rand::random();
        let mk = |key: &str, val: Vec<u8>, at: i64| SettingEntry {
            key: key.into(),
            value: vsf::VsfType::hR(val),
            updated: at,
            tombstone: false,
        };
        let state = FleetState {
            roster: Vec::new(),
            global_settings: vec![
                mk("logs.hard", vec![1], 5),
                mk("profile.avatar_pin", vec![0xEE; 64], 8),
                mk("profile.avatar_ts", 42i64.to_le_bytes().to_vec(), 6),
                mk("profile.name", b"PinProbe".to_vec(), 7),
            ],
            device_settings: Vec::new(),
        };
        push_fstate(&handle_proof, &a, &fleet_key, &state).expect("push");
        let back = pull_fstate(&handle_proof, &fleet_key)
            .expect("pull")
            .expect("stored");
        assert_eq!(
            back.global_settings.len(),
            4,
            "slot dropped entries: {:?}",
            back.global_settings
                .iter()
                .map(|e| &e.key)
                .collect::<Vec<_>>()
        );
        let pin = back
            .global_settings
            .iter()
            .find(|e| e.key == "profile.avatar_pin")
            .expect("pin entry");
        assert_eq!(pin.value, vsf::VsfType::hR(vec![0xEE; 64]));
    }
}
