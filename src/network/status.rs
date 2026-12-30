//! Contact status checker
//!
//! Sends UDP pings to contacts and receives pongs to determine online status. Also handles CLUTCH key ceremony messages. Uses the shared UDP socket from HandleQuery (the same port announced to FGTW).
//!
//! Protocol uses VSF-spec provenance hash for replay protection:
//! - provenance_hash = BLAKE3(sender_pubkey || timestamp_nanos)
//! - Signature covers the provenance_hash
//! - Timestamp uses nanosecond precision (ef6) for uniqueness

use super::udp;
use crate::network::fgtw::protocol::SyncRecord;
use crate::network::fgtw::FgtwMessage;
use crate::network::fgtw::Keypair;
use crate::network::pt::{
    is_pt_data, PTAck, PTComplete, PTControl, PTData, PTManager, PTNak, PTSpec,
};
use crate::types::DevicePubkey;
use crate::platform::net::StdUdpSocket as UdpSocket;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(not(target_os = "android"))]
use crate::ui::PhotonEvent;
#[cfg(not(target_os = "android"))]
use fluor::host::WakeSender;

/// Shared contact list - UI updates this, background thread reads it
pub type ContactPubkeys = Arc<Mutex<Vec<DevicePubkey>>>;

/// Shared sync records - UI updates this, background thread reads it for pong responses Maps conversation_token to last_received_ef6 (when we last received a message)
pub type SyncRecordsProvider = Arc<Mutex<Vec<SyncRecord>>>;

/// Shared pairwise pong-seal keys — peer DEVICE pubkey → the 32-byte key that seals/opens that device's pong sensitive tail (sync rows + name + avatar pin). The UI derives and reseeds these on ITS thread (friend: static identity DH; sibling: shared identity seed + sorted device pair) in lockstep with `ContactPubkeys`, so the RX worker holds finished per-peer keys only and the identity seed never enters this module (secret-memory hygiene). No entry for a device = its pongs go out with no sensitive tail and inbound sealed tails from it stay unopened.
pub type PongSealKeys = Arc<Mutex<crate::linear_map::SortedMap<[u8; 32], [u8; 32]>>>;

/// Pairwise pong-seal key for a FRIEND's devices: one derive over the static identity DH secret ([`crate::crypto::clutch::identity_friendship_secret`]), computable by exactly the two identity holders — the pong tail becomes end-to-end between the identities, opaque to the relay worker and every on-path observer. One key per friendship, inserted under each of the friend's device pubkeys.
pub fn friend_pong_seal_key(friendship_secret: &[u8; 32]) -> [u8; 32] {
    blake3::derive_key("photon.pong.seal.v0", friendship_secret)
}

/// Epoch-riding sibling pong-seal key (the B-arc re-seal): binds the CURRENT epoch-spine key to the sorted device pair — same shape as [`sibling_pong_seal_key`], but the material rotates with every checkpoint, so a compromised epoch never opens past (or future) pong tails. A device whose spine lags a checkpoint reads tail-less pongs until its `ckpt_root`/`ckpt_state` catch-up lands (seconds when live; presence itself is unaffected). Pre-spine devices keep the v0 static derivation until their bootstrap mints.
pub fn sibling_pong_seal_key_epoch(
    epoch_key: &[u8; 32],
    our_device: &[u8; 32],
    their_device: &[u8; 32],
) -> [u8; 32] {
    use zeroize::Zeroize;
    let (lo, hi) = if our_device <= their_device {
        (our_device, their_device)
    } else {
        (their_device, our_device)
    };
    let mut material = [0u8; 96];
    material[..32].copy_from_slice(epoch_key);
    material[32..64].copy_from_slice(lo);
    material[64..].copy_from_slice(hi);
    let key = blake3::derive_key("photon.pong.seal.sib.v1", &material);
    material.zeroize();
    key
}

/// Pairwise pong-seal key for a fleet SIBLING device pair (self-contact devices included — they are our own fleet). Siblings share the identity seed itself (their party ids aren't curve points, so no DH exists), so the key binds the seed to the SORTED device-pubkey pair — symmetric by construction, distinct per pair. The material buffer holds the live identity seed, so it is scrubbed after the derive.
pub fn sibling_pong_seal_key(
    identity_seed: &[u8; 32],
    our_device: &[u8; 32],
    their_device: &[u8; 32],
) -> [u8; 32] {
    use zeroize::Zeroize;
    let (lo, hi) = if our_device <= their_device {
        (our_device, their_device)
    } else {
        (their_device, our_device)
    };
    let mut material = [0u8; 96];
    material[..32].copy_from_slice(identity_seed);
    material[32..64].copy_from_slice(lo);
    material[64..].copy_from_slice(hi);
    let key = blake3::derive_key("photon.pong.seal.sib.v0", &material);
    material.zeroize();
    key
}

/// Get current Eagle Time as i64 oscillations
fn eagle_time_now() -> i64 {
    // Photon's own clock (time_base), not the wall clock, which is the human's to set as they like: every frame is stamped from it and every stamp is judged against it, so two devices agree to nunc's accuracy whatever their wall clocks say.
    crate::network::time_base::now_osc()
}

/// How old or how far ahead a signed stamp may be and still stand for a live sender (security audit NET-04): a shift away from doubling or halving.
const FRAME_FRESH_OSC: u64 = (1 << 9) * vsf::OSCILLATIONS_PER_SECOND as u64;

/// Whether a frame's signed stamp is near our own time. Only what a frame CLAIMS on its own word hangs on this: a ping's presence credit, and the two requests whose answer is worth replaying for.
/// Every answer is tied to our own question by its `ask` instead, so two devices with clocks far apart, off the grid with nothing to set them by, still see each other thru their own pings' pongs.
fn frame_stamp_fresh(stamp: i64) -> bool {
    // WHY/PROOF: `stamp` is the peer's — `(now - stamp).abs()` of a crafted stamp wraps to i64::MIN and passes the bound; abs_diff is exact.
    eagle_time_now().abs_diff(stamp) <= FRAME_FRESH_OSC
}

/// Compute provenance hash = BLAKE3(sender_pubkey || timestamp_bytes)
fn compute_provenance_hash(sender_pubkey: &DevicePubkey, timestamp: i64) -> [u8; 32] {
    use blake3::Hasher;
    let mut hasher = Hasher::new();
    hasher.update(sender_pubkey.as_bytes());
    hasher.update(&timestamp.to_le_bytes());
    *hasher.finalize().as_bytes()
}

/// Our display name as sent in pongs (the always-granted `name` slot). Written by the UI thread (init + every profile Update), read by the status thread when building each pong. One process-wide slot — the checker threads have no path back to `PhotonApp`, and the alternative (threading an `Arc<Mutex<String>>` thru both platform-specific `new()`s) buys nothing over this.
static PROFILE_NAME: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// Publish our display name for outgoing pongs. Empty = unset (the pong omits the field).
pub fn set_profile_name(name: &str) {
    if let Ok(mut n) = PROFILE_NAME.lock() {
        if *n != name {
            *n = name.to_string();
        }
    }
}

fn profile_name() -> Option<String> {
    PROFILE_NAME
        .lock()
        .ok()
        .map(|n| n.clone())
        .filter(|n| !n.is_empty())
}

/// Our avatar pin (random key ‖ lookup) as sent in pongs — the friend-gated avatar capability. Written by the UI thread on avatar set / settings load; read by the status thread per pong. Zero = unset (no avatar).
static AVATAR_PIN: std::sync::Mutex<[u8; 64]> = std::sync::Mutex::new([0u8; 64]);

/// Publish our avatar pin for outgoing pongs. Zero = unset (the pong omits it).
pub fn set_avatar_pin(pin: &[u8; 64]) {
    if let Ok(mut p) = AVATAR_PIN.lock() {
        *p = *pin;
    }
}

/// Our own profile records (the name and avatar pin as this identity's owner signed them), carried in every sealed pong tail beside the bare fields. Written by the UI thread whenever the fleet settings hold a new one; read by the status thread per pong.
static PROFILE_RECORDS: std::sync::Mutex<Vec<fgtw::profile::ProfileRecord>> = std::sync::Mutex::new(Vec::new());

/// Publish our own profile records for outgoing pongs.
pub fn set_profile_records(records: Vec<fgtw::profile::ProfileRecord>) {
    if let Ok(mut r) = PROFILE_RECORDS.lock() {
        *r = records;
    }
}

fn profile_records() -> Vec<fgtw::profile::ProfileRecord> {
    PROFILE_RECORDS.lock().map(|r| r.clone()).unwrap_or_default()
}

/// Our fleet's locked-out devices (treat-as-stolen), carried in every sealed pong tail as the reported-stolen signal. Written by the UI thread on lock edges and locked-set adopts; read by the status thread per pong.
static LOCKED_REPORT: std::sync::Mutex<Vec<[u8; 32]>> = std::sync::Mutex::new(Vec::new());

pub fn set_locked_report(locked: Vec<[u8; 32]>) {
    if let Ok(mut l) = LOCKED_REPORT.lock() {
        *l = locked;
    }
}

fn locked_report() -> Vec<[u8; 32]> {
    LOCKED_REPORT.lock().map(|l| l.clone()).unwrap_or_default()
}

/// Our OWN membership-chain tip eagle time — the fold-freshness tip every sealed pong tail carries (the Jon-incident tripwire). Written by the UI thread's fold drain (the our-hp arm, the one funnel every chain-changing path drains thru); read by the status thread at pong-seal time. 0 = not yet folded ⇒ the field is omitted (a receiver gets no verdict), the correct boot posture. fetch_max: monotonic, so a stale R2 self-read can never regress the claim.
static OWN_FLEET_TIP: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

pub fn set_own_fleet_tip(ts: i64) {
    OWN_FLEET_TIP.fetch_max(ts, std::sync::atomic::Ordering::Relaxed);
}

fn own_fleet_tip() -> Option<i64> {
    let t = OWN_FLEET_TIP.load(std::sync::atomic::Ordering::Relaxed);
    (t > 0).then_some(t)
}

/// The signed stamp of the newest release manifest this device holds (network/peer_release.rs), which every sealed pong tail claims. Written by the UI thread when it holds a newer one; read by the status thread at pong-seal time. 0 = none held yet (every signed stamp is after the epoch), claimed as "holds none"; fetch_max, so the claim never goes back.
static OWN_RELEASE_STAMP: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

pub fn set_own_release_stamp(stamp: i64) {
    OWN_RELEASE_STAMP.fetch_max(stamp, std::sync::atomic::Ordering::Relaxed);
}

/// Our own carried document as held (network/fgtw/card.rs): its content digest and stamp, claimed in every sealed pong tail. Written by the UI thread when a build or a newer copy lands; read by the status thread per pong.
static OWN_CARD: std::sync::Mutex<Option<([u8; 32], i64)>> = std::sync::Mutex::new(None);

/// Publish our carried document's claim for outgoing pongs.
pub fn set_own_card(claim: Option<([u8; 32], i64)>) {
    if let Ok(mut c) = OWN_CARD.lock() {
        *c = claim;
    }
}

fn own_card() -> Option<([u8; 32], i64)> {
    OWN_CARD.lock().ok().and_then(|c| *c)
}

fn own_release_claim() -> crate::network::peer_release::ReleaseClaim {
    match OWN_RELEASE_STAMP.load(std::sync::atomic::Ordering::Relaxed) {
        0 => crate::network::peer_release::ReleaseClaim::HoldsNone,
        stamp => crate::network::peer_release::ReleaseClaim::Holds(stamp),
    }
}

/// Our fleet's SIBLING device pubkeys — the audience the per-device About is disclosed to (Nick's ruling 2026-08-31: a build fingerprint is fleet-internal; an authenticated friend is outside it). Written by the UI thread's reseed walk (the one place that reads chain-built is_sibling), read by the status thread when it decides whether a pong tail says `abt`. Empty until the first reseed = About withheld, the safe direction.
static SIBLING_DEVICES: std::sync::Mutex<Vec<[u8; 32]>> = std::sync::Mutex::new(Vec::new());

pub fn set_sibling_devices(devices: Vec<[u8; 32]>) {
    if let Ok(mut s) = SIBLING_DEVICES.lock() {
        *s = devices;
    }
}

/// GROUP admission (docs/molecules.md §2 "transport trust, scoped"): per group token, the standing members' devices. A frame carrying a group token is admitted iff its signer sits under THAT token — a member we never friended is admitted for its group's chat frames and nothing else (pings and every other frame family still consult the contact list alone). Written by the app on every roster / fold edge (`reseed_molecule_pubkeys`).
static MOLECULE_DEVICES: std::sync::Mutex<Vec<([u8; 32], Vec<[u8; 32]>)>> = std::sync::Mutex::new(Vec::new());

pub fn set_molecule_devices(list: Vec<([u8; 32], Vec<[u8; 32]>)>) {
    if let Ok(mut g) = MOLECULE_DEVICES.lock() {
        *g = list;
    }
}

/// Is `dev` a standing member's device of ANY group we hold — the one door past the group's own chat frames: a member we never friended may push us its OWN signed address record (docs/group-waves.md: a wave with a stranger needs to know where they are).
pub fn molecule_member_device(dev: &[u8; 32]) -> bool {
    MOLECULE_DEVICES.lock().map(|g| g.iter().any(|(_, devs)| devs.iter().any(|d| d == dev))).unwrap_or(false)
}

/// Is `dev` a standing member's device of the group whose token is `token`?
pub fn molecule_admits(token: &[u8; 32], dev: &[u8; 32]) -> bool {
    MOLECULE_DEVICES
        .lock()
        .map(|g| g.iter().any(|(t, devs)| t == token && devs.iter().any(|d| d == dev)))
        .unwrap_or(false)
}

/// Devices the UI vouched for on this network, each with the largest transfer it may open: a device beaconing under our own handle that is no device of ours (a joiner), and a device of the fleet this device is joining (a sponsor).
/// A binding request carries every egg (about 10 KB with SPHINCS+) and a chain or fan-out handed to a joiner is bigger still, so both ride PT, and PT opens a transfer only for a contact (NET-01): until this list, no request reached a sponsor over the LAN and every way of adding a device waited on it (Brittany's 8a, 2026-11-22).
static LAN_ADMITTED: std::sync::Mutex<Vec<([u8; 32], u32)>> = std::sync::Mutex::new(Vec::new());

/// How many vouched devices are kept, newest last.
/// WHY: our handle proof is public, so anyone on the network can beacon under it with a fresh key each time; without a bound each beacon would grow this list for the life of the process.
const LAN_ADMITTED_KEPT: usize = 1 << 3;

/// Vouch for `device` on this network: it may open one PT transfer of at most `max` bytes, which then meets the same parse ladder and stranger gate as any frame.
pub fn admit_lan_device(device: [u8; 32], max: u32) {
    if let Ok(mut g) = LAN_ADMITTED.lock() {
        g.retain(|(d, _)| *d != device);
        g.push((device, max));
        if g.len() > LAN_ADMITTED_KEPT {
            g.remove(0);
        }
    }
}

/// The largest transfer a joining device may open on a sponsor: its binding request, every egg included (about 10 KB with SPHINCS+), with room to spare.
pub const BIND_REQ_MAX: u32 = 1 << 15;

/// The Fleet page is open on this device: a device that is not known yet may open one transfer of at most [`BIND_REQ_MAX`] (a join handed over the internet). Set by the UI on the page's edges.
static ADD_PAGE_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The UI's Fleet page shown or gone.
pub fn set_add_page_open(open: bool) {
    ADD_PAGE_OPEN.store(open, std::sync::atomic::Ordering::Relaxed);
}

/// The largest transfer `device` may open, when the UI vouched for it.
fn lan_admitted_max(device: &[u8; 32]) -> Option<u32> {
    LAN_ADMITTED.lock().ok().and_then(|g| g.iter().find(|(d, _)| d == device).map(|(_, m)| *m))
}

fn is_sibling_device(pk: &[u8; 32]) -> bool {
    SIBLING_DEVICES
        .lock()
        .map(|s| s.iter().any(|d| d == pk))
        .unwrap_or(false)
}

/// The frames a signer we do not know may send (security audit NET-09): each is the opening move of a relationship the UI thread decides on, so the key cannot be known yet — the CLUTCH proof (the reconciled-sibling race documented at the ladder), a friend knock, the fleet chain ask and answer, the join's binding request and fan-out, and a contact's rotation (a Photon on the alias alone is no member of its person's chain, so its key is not one we know; the rotation proves itself against the chain we pinned).
const STRANGER_SECTIONS: [&str; 9] = ["clutch_complete", "friend_knock", "fleet_req", "fleet_resp", "bind_req", "fanout_resp", "bind_select", "rotation_push", "alias_list"];

/// NET-09: `Some(section)` when `bytes` is a VSF frame signed by a key that is no contact, sibling, group member or ourselves AND whose primary section is not one a stranger may send; `None` admits it to the parse ladder.
/// A frame with no readable signer is admitted as before: every parser refuses it itself, and nothing a stranger gains from an unsigned frame is worth a second grammar here.
/// The section name is read off a VERIFIED header (`read_verified`: provenance hash and signature, once) — a stranger's frame that does not verify is refused outright, and one that does costs one rung's work instead of every rung's.
/// The refusal carries the signer it names, so the UI can tell a stranger from a contact whose fleet moved under a fold we never refreshed (StatusUpdate::StrangerFrame).
fn stranger_refusal(bytes: &[u8], contacts: &ContactPubkeys, our: &[u8; 32]) -> Option<(String, [u8; 32])> {
    let Ok(signer) = vsf::verification::extract_signer_pubkey(bytes) else {
        return None;
    };
    if signer == *our || is_sibling_device(&signer) || molecule_member_device(&signer) {
        return None;
    }
    if contacts.lock().unwrap().iter().any(|p| p.as_bytes() == &signer) {
        return None;
    }
    let Ok((header, _)) = vsf::verification::read_verified(bytes, None) else {
        return Some(("unverified".to_string(), signer));
    };
    let section = header.fields.first().map(|f| f.name.clone()).unwrap_or_default();
    if STRANGER_SECTIONS.contains(&section.as_str()) {
        return None;
    }
    Some((section, signer))
}

/// NET-09: how many frames the stranger gate has refused, logged at every power of two so a flood costs a few lines.
static STRANGER_DROPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn stranger_drop_log(section: &str, len: usize, src: SocketAddr, signer: &[u8; 32]) {
    let n = STRANGER_DROPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        crate::logf!("Status: stranger frame #{} refused before parse — '{}' ({}B) from {}, signed by {}", n, section, len, src, crate::fp(signer));
    }
}

/// NET-10: how many datagrams no parser claimed, logged at every power of two.
static UNPARSED_DATAGRAMS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// One bounded line for a datagram no parser claimed: its length and first 32 bytes, at every power of two of the count.
fn unparsed_datagram_log(err: &dyn std::fmt::Display, bytes: &[u8], src: SocketAddr) {
    let n = UNPARSED_DATAGRAMS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        // WHY/PROOF: a datagram shorter than 32 bytes shows whole — the head is the smaller of its length and 32.
        let head = &bytes[..bytes.len().min(32)];
        crate::logf!("Status: unparsed datagram #{} from {}: {} ({}B, head {})", n, src, err, bytes.len(), hex::encode(head));
    }
}

fn avatar_pin() -> Option<[u8; 64]> {
    AVATAR_PIN
        .lock()
        .ok()
        .and_then(|p| if *p == [0u8; 64] { None } else { Some(*p) })
}

/// Request to ping a contact
#[derive(Clone)]
pub struct PingRequest {
    pub peer_addr: SocketAddr,
    pub peer_pubkey: DevicePubkey,
    /// Hole-punch candidate addresses to fire a probe at, alongside the ping. Empty = no punch this cycle (e.g. we already have a fresh validated path). Piggybacking on the ping cycle gives the punch a natural cadence and doubles as keepalive on a validated path.
    pub punch_candidates: Vec<SocketAddr>,
    /// Peer device keys to also send this ping to over the relay pipe (empty = direct only). Set to the peer's device list when no direct path is proven, so PRESENCE rides the relay: the peer receives the ping over its pipe, pongs back over ITS pipe, and each side flips the other online (reached_via_relay → lime-yellow). This is the presence keepalive for a relay-only contact.
    pub relay_to: Vec<[u8; 32]>,
    /// ANNOUNCE (2026-08-31, the stale-About lag): also send one UNSOLICITED pong (zero provenance, full sealed tail) beside this ping. The pong tail is the only carrier of per-device About — so a freshly booted/updated device that only PINGS teaches its peers nothing about itself, and they sit on ping backoff (up to ~an hour) showing the old version. The receive side already ingests unmatched pongs (the "pinged 00000000" arm: tail processed, responder counted alive), so one announce per sibling per boot closes the lag with zero cadence change.
    pub announce: bool,
}

// NOTE: ClutchRequest and ClutchRequestType REMOVED Full 8-primitive CLUTCH uses ClutchOfferRequest and ClutchKemResponseRequest which are handled via build_clutch_offer_vsf() and build_clutch_kem_response_vsf() See docs/clutch.md Section 4.2 for the slot-based ceremony protocol.

/// Request to send an encrypted message (CHAIN format)
#[derive(Clone)]
pub struct MessageRequest {
    pub peer_addr: SocketAddr,
    /// Second candidate address to race, from `race_addrs()` — the public/WAN path when `peer_addr` is the peer's LAN IPv4 (or vice versa). The wire bytes go to BOTH so the reachable one wins: a cellular peer can't reach the other's `192.168.x` LAN, and two peers on different LANs can only meet on the public path. Chat used to drop this (send LAN-only), which silently blackholed every message to an off-LAN peer even tho CLUTCH — which already races both — completed fine.
    pub alt_addr: Option<SocketAddr>,
    /// Recipient's device pubkey (for relay fallback)
    pub recipient_pubkey: [u8; 32],
    /// Privacy-preserving conversation token (smear_hash of sorted participant seeds). Replaces cleartext handle_hash and friendship_id - only participants can compute.
    pub conversation_token: [u8; 32],
    /// The sending lane's label (docs/lanes.md) — rides every frame; the receiver derives the decrypting lane from it.
    pub lane: [u8; 32],
    /// Hash chain link to previous message (or first_message_anchor)
    pub prev_msg_hp: [u8; 32],
    /// Encrypted message content
    pub ciphertext: Vec<u8>,
    /// Eagle time oscillations used for encryption - MUST match for decryption The nonce is derived from this, so sender and receiver must use identical value
    pub eagle_time: i64,
    /// Peer device keys to also send this message to over the relay pipe (empty = direct only). Set to the peer's device list when no direct path is proven, so CHAT rides the relay identically to how CLUTCH already does.
    pub relay_to: Vec<[u8; 32]>,
    /// Public tag of the era this ciphertext was encrypted under — rides the frame so the receiver routes by era before decrypting.
    pub era: Option<u32>,
}

/// Request to send a message acknowledgment (CHAIN format)
#[derive(Clone)]
pub struct AckRequest {
    pub peer_addr: SocketAddr,
    /// Recipient's device pubkey (for relay fallback)
    pub recipient_pubkey: [u8; 32],
    /// Privacy-preserving conversation token (smear_hash of sorted participant seeds). Replaces cleartext handle_hash - only participants can compute.
    pub conversation_token: [u8; 32],
    /// Eagle time oscillations of the message being ACKed (i64 from their VSF header)
    pub acked_eagle_time: i64,
    /// Hash of the decrypted plaintext - proves we decrypted their message
    pub plaintext_hash: [u8; 32],
    /// Peer device keys to also send this ACK to over the relay pipe (empty = direct only). Set to the peer's device list when no direct path is proven, so the chat ACK returns over the relay and clears the sender's message-layer retransmit.
    pub relay_to: Vec<[u8; 32]>,
}

/// Request to send an AvatarRequest to this peer asking for their avatar.
#[derive(Clone)]
pub struct AvatarRequestSend {
    pub peer_addr: SocketAddr,
    pub recipient_pubkey: [u8; 32],
}

/// Request to send my avatar back to this peer.
#[derive(Clone)]
pub struct AvatarResponseSend {
    pub peer_addr: SocketAddr,
    pub recipient_pubkey: [u8; 32],
    pub avatar_vsf: Vec<u8>,
}

/// Request to send a pre-built, signed history frame (hist_req or hist_page). Bytes are built on the UI thread (which owns device_secret + the vault); this thread just races them down both paths.
#[derive(Clone)]
pub struct HistorySendRequest {
    pub peer_addr: SocketAddr,
    /// Second candidate raced alongside (same LAN/WAN reasoning as MessageRequest::alt_addr).
    pub alt_addr: Option<SocketAddr>,
    /// Recipient's device pubkey (for relay fallback).
    pub recipient_pubkey: [u8; 32],
    /// Pre-built + signed hist_req / hist_page VSF bytes.
    pub vsf_bytes: Vec<u8>,
    /// Devices to ALSO send the whole frame to over the relay pipe (same rule as MessageRequest::relay_to: filled when no validated direct path, or when answering a request that itself arrived over the relay). PT's own relay fallback needs ~31s of failed retries to engage — longer than the requester's expiry — so a relay-only pair starved forever waiting on a ladder that never completed (live-pair history recovery, 2026-07-24).
    pub relay_to: Vec<[u8; 32]>,
    /// What the payload carries, for the progress bar: an attachment's content hash on a blob or chunk send, None otherwise. Opaque to the transport.
    pub tag: Option<[u8; 32]>,
}

/// Request to start a PT large transfer (e.g., full CLUTCH offer with all 8 pubkeys)
#[derive(Clone)]
pub struct PTSendRequest {
    pub peer_addr: SocketAddr,
    pub data: Vec<u8>,
}

/// Request to send full CLUTCH offer (~548KB) via TCP fallback
///
/// Uses pre-built VSF bytes from build_clutch_offer_vsf(). The caller builds the VSF to capture the offer_provenance (hp field).
#[derive(Clone)]
pub struct ClutchOfferRequest {
    pub peer_addr: SocketAddr, // Primary path (LAN-preferred); port comes from FGTW (peer's photon_port)
    pub alt_addr: Option<SocketAddr>, // Alternate path raced alongside (WAN) — see PtManager::send_with_pubkey_and_alt
    pub vsf_bytes: Vec<u8>,           // Pre-built and signed VSF message
    pub recipient_pubkey: [u8; 32], // Peer's primary device — PT's own retry-threshold relay fallback stores under relay/{recipient}/
    pub relay_to: Vec<[u8; 32]>, // Store on the FGTW relay for EACH of these peer devices in parallel (empty = don't relay). Set to the peer's full device list when no direct path is proven (asymmetric reachability): the direct transfer keeps getting cancelled on address churn before it could reach PT's own fallback, and we can't tell which of a multi-device peer's phones is polling, so we address them all.
}

/// Request to send CLUTCH KEM response (~31KB) via TCP fallback
///
/// Uses VSF format with proper signing and verification. See protocol.rs build_clutch_kem_response_vsf() for format details.
#[derive(Clone)]
pub struct ClutchKemResponseRequest {
    pub peer_addr: SocketAddr, // Primary path (LAN-preferred); port comes from FGTW (peer's photon_port)
    pub alt_addr: Option<SocketAddr>, // Alternate path raced alongside (WAN)
    pub conversation_token: [u8; 32], // Privacy-preserving smear_hash of sorted participant seeds
    pub ceremony_id: [u8; 32], // Deterministic from sorted handle_hashes
    pub payload: crate::crypto::clutch::ClutchKemResponsePayload,
    pub device_pubkey: [u8; 32],
    pub device_secret: [u8; 32],    // For signing (zeroize after use)
    pub recipient_pubkey: [u8; 32], // Peer primary device (PT fallback)
    pub relay_to: Vec<[u8; 32]>,    // Relay for each of these peer devices (empty = no relay)
}

/// Request to send CLUTCH complete proof (~200 bytes) via TCP fallback
///
/// Uses VSF format with proper signing and verification. See protocol.rs build_clutch_complete_vsf() for format details.
#[derive(Clone)]
pub struct ClutchCompleteRequest {
    pub peer_addr: SocketAddr, // Primary path (LAN-preferred); port comes from FGTW (peer's photon_port)
    pub alt_addr: Option<SocketAddr>, // Alternate path raced alongside (WAN)
    pub conversation_token: [u8; 32], // Privacy-preserving smear_hash of sorted participant seeds
    pub ceremony_id: [u8; 32], // Deterministic from sorted handle_hashes
    pub payload: crate::crypto::clutch::ClutchCompletePayload,
    pub device_pubkey: [u8; 32],
    pub device_secret: [u8; 32],    // For signing (zeroize after use)
    pub recipient_pubkey: [u8; 32], // Peer primary device (PT fallback)
    pub relay_to: Vec<[u8; 32]>,    // Relay for each of these peer devices (empty = no relay)
}

/// Request to broadcast presence on LAN for local peer discovery Solves NAT hairpinning - when peers are on same LAN, use local IPs
#[derive(Clone)]
pub struct LanBroadcastRequest {
    pub our_handle_proof: [u8; 32],
    pub our_port: u16, // Port we're listening on
    /// When set, the pt_disc frame is sent UNICAST to this address only (no multicast/broadcast legs). The Wi-Fi Direct group-up exchange uses this: multicast on the p2p interface is OEM-flaky and unnecessary — after group formation both sides know the subnet, so the joiner beacons the GO directly and the GO beacons back at the observed source.
    pub unicast: Option<SocketAddr>,
}

/// Request to clear pending PT sends for a peer (e.g., when CLUTCH completes) Prevents wasteful retransmission of offers/KEM responses after ceremony is done.
#[derive(Clone)]
pub struct ClearPtSendsRequest {
    pub peer_addr: SocketAddr,
}

// PHOTON_PORT is referenced qualified (crate::PHOTON_PORT) — its only use here sits in the desktop-only TCP block, and a bare import warned as unused on the Android target.

/// Status update from the checker
#[derive(Clone, Debug)]
pub enum StatusUpdate {
    /// A device we did not ping answered a ping we sent to `pinged` (a fan-out sibling of that friend, signature verified). When no contact's fold knows the responder, the fold of whoever owns `pinged` is provably stale — Emma's new device dropped Nick's MacBook as unknown for 3.5 h while it answered for his desktop (2026-10-21).
    ForeignResponder { responder: DevicePubkey, pinged: DevicePubkey },
    /// A signed transfer announcement from a device no contact's fold contains, dropped before any parse. It is the one edge a stale fold shows from the deaf side: a contact whose only device changed keys speaks from a key we have never folded, and the mesh ask we sent went to the key that no longer exists (Brittany's phone, 2026-11-04). The UI re-asks the seed for every contact whose mesh ask stands unanswered, once per unknown key.
    StrangerFrame { sender_pubkey: DevicePubkey },
    /// Online/offline status change
    Online {
        peer_pubkey: DevicePubkey,
        is_online: bool,
        peer_addr: Option<std::net::SocketAddr>,
        /// Sync records from pong: (conversation_token, last_received_ef6) Tells us which messages the peer has received, for retransmit logic
        sync_records: Vec<SyncRecord>,
        /// The peer's chosen display name from the pong (always-granted name slot). None on pings/timeouts/legacy pongs — receiver keeps its stored value.
        display_name: Option<String>,
        /// The peer's avatar pin from the pong (friend-gated key ‖ lookup). None on pings/timeouts/legacy pongs.
        avatar_pin: Option<[u8; 64]>,
        /// The peer fleet's REPORTED-STOLEN devices, from an OPENED sealed pong tail. The UI thread applies the reporter rules before refusing anything.
        /// None = this update is not lock testimony (a ping, a timeout, an inbound frame, a salvaged or tail-less pong) and must neither refuse nor restore anything.
        locked_reports: Option<Vec<[u8; 32]>>,
        /// The responding DEVICE's build self-description ("v0.69.1 · abc · linux x86_64") from the sealed tail — the fleet page's per-device About. None on legacy/tail-less pongs.
        about: Option<String>,
        /// The sender fleet's membership-chain tip eagle time from the sealed tail — the fold-freshness tripwire's claim. None = legacy/tail-less/no-tail arms (no verdict).
        fleet_tip: Option<i64>,
        /// The responding device's newest braid from the sealed tail. None = legacy/tail-less/no-tail arms (no verdict, the stored capability stands).
        braid: Option<u8>,
        /// The responder identity's owner-signed profile records from the sealed tail, unverified (the UI thread checks each against the contact's fold). They verify themselves, so they ride every opened tail, a pong answered for another device included. Empty on pings, timeouts, older builds and tail-less pongs.
        profile_records: Vec<fgtw::profile::ProfileRecord>,
    },
    // NOTE: ClutchOffer, ClutchInit, ClutchResponse, ClutchComplete REMOVED Full 8-primitive CLUTCH uses ClutchOfferReceived and ClutchKemResponseReceived See docs/clutch.md Section 4.2 for the slot-based ceremony protocol.
    /// Encrypted chat message received (CHAIN format)
    ChatMessage {
        /// Privacy-preserving conversation token (smear_hash of sorted participant seeds)
        conversation_token: [u8; 32],
        /// The sender's lane label — names the decrypting lane (docs/lanes.md).
        lane: [u8; 32],
        /// Hash chain link to previous message
        prev_msg_hp: [u8; 32],
        /// Encrypted message content
        ciphertext: Vec<u8>,
        /// Eagle time oscillations from VSF header (for ACK matching)
        timestamp: i64,
        sender_addr: SocketAddr,
        /// Sender's era tag; None from a pre-era peer or a gap-buffer replay (a replayed frame already has its lane, so the label routes it).
        era: Option<u32>,
        /// The signing device — carried so the UI thread can apply the full known∧not-refused gate (refused_devices/locked_out live there, not in the RX worker).
        sender_pubkey: DevicePubkey,
        /// The frame's ORIGINAL signed bytes, kept so a group member can hand it on to a member who missed it (`grp_relay`); empty where the bytes are gone (a gap-buffer replay).
        raw: Vec<u8>,
        /// The device that relayed this frame to us (`grp_relay`), `None` when it came from its author.
        relayed_by: Option<[u8; 32]>,
    },
    /// Sibling chain-reset frame received (fork repair): the fleet-sealed nonce blob rides opaque to the UI thread, which holds the fleet key + chains.
    ChainResetReceived {
        conversation_token: [u8; 32],
        sealed: Vec<u8>,
        sender_pubkey: DevicePubkey,
        sender_addr: SocketAddr,
    },
    /// A sealed pong tail failed to open (no pairwise key for that device yet) — the UI thread reseeds the pong-seal map (rate-limited): on a freshly-restored device the map fills in fold/roster order, and a pong racing ahead of the reseed walk stayed tail-less forever (names + avatar pins ride the tail — the blank-restore of 2026-07-26).
    PongSealMissing { device: DevicePubkey },
    /// Fleet chain-state replication (chain_sync): a sibling's epoch-sealed chains snapshot, opaque to this layer — the UI thread opens with the chain_sync key of `epoch_k` (accepting k and k−1), decodes, and adopts iff its mutated_osc is newer than the local copy's.
    ChainSyncReceived {
        conversation_token: [u8; 32],
        epoch_k: u64,
        sealed: Vec<u8>,
        sender_pubkey: DevicePubkey,
    },
    /// A checkpoint minter's settled-root hand-off for epoch `k`, sealed under the PRIOR epoch's ckpt_root key — the UI thread opens it (open success under a member-only key IS the authentication), derives epoch_k, and reconciles the chain's commitment on the next refold.
    CkptRootReceived {
        k: u64,
        fanout_epoch: u64,
        sealed: Vec<u8>,
        sender_pubkey: DevicePubkey,
    },
    /// A sibling's "my spine ends at have_k, serve me forward" — the UI thread answers with a fleet-key-sealed ckpt_state if it is ahead.
    /// A sibling's active-clearer claim (or its retraction) for a conversation — the fleet-wide notification suppressor. Newest osc wins in the drain.
    FocusClaimReceived {
        conversation_token: [u8; 32],
        osc: i64,
        active: bool,
        sender_pubkey: DevicePubkey,
    },
    /// A FRIEND KNOCK (consent gate, 2026-08-25): someone's add-intent, resolvable only by token-match against our own roster. From a row we added = the mutuality edge; from a stranger = unresolvable, dropped un-remembered.
    FriendKnockReceived {
        conversation_token: [u8; 32],
        sender_pubkey: DevicePubkey,
        sender_addr: std::net::SocketAddr,
    },
    /// A sibling announcing it holds fleet ATTENTION — the human's newest input is there. Newest osc wins in the drain; both ding gates require holding attention.
    AttentionReceived {
        osc: i64,
        sender_pubkey: DevicePubkey,
    },
    CkptReqReceived {
        have_k: u64,
        sender_pubkey: DevicePubkey,
        sender_addr: SocketAddr,
    },
    /// A sibling asking for a friendship's chain state (Complete contact, no chains — the fresh-device join). Answer = clear push watermarks (chain_sync re-push) or a ChainPullMiss.
    ChainPullReceived {
        conversation_token: [u8; 32],
        sender_pubkey: DevicePubkey,
        /// Some(index) = an era_pull (the requester holds chains and asks for a newer era); None = the legacy chainless ask.
        held_era: Option<u64>,
        /// The asker's era tag beside the index (2026-09-10): same index + same tag = the same era = a miss, never a serve.
        held_tag: Option<u32>,
        /// What the asker saw and hands the ceremony owner to act on (2026-11-13): empty on a plain era_pull and from an older build.
        ask: crate::network::fgtw::protocol::OwnerAsk,
    },
    /// A sibling's negative answer to our chain_pull: it holds no chains for this token either. All live siblings missing = the fleet truly has nothing, re-key is legitimate.
    ChainPullMissReceived {
        conversation_token: [u8; 32],
        sender_pubkey: DevicePubkey,
    },
    /// A device asking for the membership chain of handle `handle_proof` (`fleet_req`, docs/peers-are-fgtw.md) — the UI answers from the chain it holds if it knows the asking device.
    FleetChainAsked {
        handle_proof: [u8; 32],
        sender_pubkey: DevicePubkey,
        sender_addr: SocketAddr,
    },
    /// A sibling asking for our fan-out of `handle_proof` (`fanout_req`): our state does not open under its key, and it holds revision `held_revision`; the UI answers with the fan-out it holds when that is newer.
    FanoutAsked { handle_proof: [u8; 32], held_revision: u64, sender_pubkey: DevicePubkey, sender_addr: SocketAddr },
    /// A `fleet_req` heard on the beacon port (DEVICES FIRST, ferros 2026-11-10): a device on this link asking for its identity's devices. The UI answers our own identity's: a device our fold knows gets the chain, any other gets our beacon; another identity's gets nothing.
    /// `src` is the asking frame's source, scope id and all: the answers go back to it at the frame and beacon ports.
    LanFleetAsked { handle_proof: [u8; 32], sender_pubkey: DevicePubkey, src: SocketAddr },
    /// A sponsor picked this joining device (`bind_select`): the join thread checks the sender against the fleet's chain and lights green; nothing is bound by it.
    BindSelectReceived { handle_proof: [u8; 32], joiner: [u8; 32], sender_pubkey: DevicePubkey },
    /// A friend's device pushed us its own new address record and it was news: the UI passes it on to our siblings, once (docs/phonebook-web.md "Changes travel to the people who care").
    AddressPushed { record: crate::network::fgtw::PeerRecord },
    /// A membership chain handed to us by a peer (`fleet_resp`): the answer to our ask, or a sponsor's push after it extended its fleet's chain. Opaque bytes here — the UI thread folds, checks the slot and the genesis pin, and adopts only a newer tip (fleet::adopt_chain_bytes).
    FleetChainReceived {
        handle_proof: [u8; 32],
        chain: Vec<u8>,
        sender_pubkey: DevicePubkey,
        sender_addr: SocketAddr,
    },
    /// A contact's rotation (`rotation_push`, ferros PHOTON.md "How contacts keep trusting the person"): opaque bytes here; the UI thread checks it against the chain it holds for `handle_proof` and the identity it pinned, then keeps the alias beside the pin.
    RotationReceived { handle_proof: [u8; 32], rotation: Vec<u8>, sender_pubkey: DevicePubkey },
    /// A joining device's binding request (`bind_req`, docs/pairing-v2.md over the mesh), whole, for the Add machine (fgtw::flow::add) to open and check like a registry row: the bytes, where they came from, and the signer the cheap parse read.
    BindReqFrame {
        bytes: Vec<u8>,
        from: SocketAddr,
        sender_pubkey: DevicePubkey,
    },
    /// A fan-out blob handed to us (`fanout_resp`): the sponsor's grow for a device it just bound, or a sibling's rotation. The UI opens it with this device's own ira.
    FanoutReceived {
        handle_proof: [u8; 32],
        blob: Vec<u8>,
        sender_pubkey: DevicePubkey,
        sender_addr: SocketAddr,
    },
    /// A sibling handed us our fleet's shared state (`fstate_push`), sealed under the fleet key: the UI checks the sender is one of our devices, opens it and merges it.
    FleetStatePushed {
        handle_proof: [u8; 32],
        sealed: Vec<u8>,
        sender_pubkey: DevicePubkey,
    },
    /// A sibling handed us the alias's device list as its slot document (`alias_list`): the UI checks it against the chain it holds and keeps it when newer.
    AliasListPushed { handle_proof: [u8; 32], doc: Vec<u8>, sender_pubkey: DevicePubkey },
    /// A fleet sibling handed us the identity space sealed under the fleet key (`space_push`): the UI opens it and merges it into its own.
    SpacePushed { handle_proof: [u8; 32], sealed: fgtw::space::Sealed, sender_pubkey: DevicePubkey },
    /// A fleet device asks for our copy of the identity space (`space_want`, which ferros's identity service sends while it holds no person key): the UI answers it with a `space_push`.
    SpaceWanted { handle_proof: [u8; 32], sender_pubkey: DevicePubkey },
    /// A sibling asks for our copy of friend `who`'s avatar (`avatar_want`).
    AvatarWanted {
        handle_proof: [u8; 32],
        who: [u8; 32],
        sender_pubkey: DevicePubkey,
    },
    /// A sibling's copy of friend `who`'s avatar, sealed for us (`avatar_give`).
    AvatarGiven {
        handle_proof: [u8; 32],
        who: [u8; 32],
        sealed: Vec<u8>,
        sender_pubkey: DevicePubkey,
    },
    /// A sibling's address book (network/addr_book.rs), sealed for us alone (`addr_book`).
    AddrBookReceived {
        sealed: Vec<u8>,
        sender_pubkey: DevicePubkey,
    },
    /// A signed release manifest a peer handed us (`release_tell`, network/peer_release.rs), not yet verified: the UI checks the sender is a device it knows, then verifies the manifest off its thread.
    ReleaseTold {
        manifest: Vec<u8>,
        sender_pubkey: DevicePubkey,
    },
    /// A device's opened pong tail said which release manifest it holds (network/peer_release.rs): a device holding less is handed ours.
    ReleaseClaimed {
        device: [u8; 32],
        claim: crate::network::peer_release::ReleaseClaim,
    },
/// A device's opened pong tail said which carried document its person holds (network/fgtw/card.rs): a holder of an older one asks for it, a holder of a newer one hands it back.
    CardClaimed { device: [u8; 32], content: [u8; 32], stamp: i64 },
    /// A device asks for the carried document of the person `who` (`card_want`): the UI answers a contact asking for ours, or a device of `who`'s asking for the one we carry for them.
    CardWanted { handle_proof: [u8; 32], who: [u8; 32], sender_pubkey: DevicePubkey },
    /// A carried document handed to us (`card_give`), not yet read: the UI checks whose it is and that a device of theirs signed it.
    CardGiven { handle_proof: [u8; 32], doc: Vec<u8>, sender_pubkey: DevicePubkey },
    /// A departure frame (`depart_req` or `depart_deny`), whole, for the Depart machine (fgtw::flow) to open and check: the bytes, where they came from, and the signer the cheap parse read.
    DepartFrame {
        bytes: Vec<u8>,
        from: SocketAddr,
        sender_pubkey: DevicePubkey,
    },
    /// A sibling's whole epoch state (k ‖ epoch ‖ prev), fleet-key-sealed — the UI thread adopts it if it is ahead of the local spine.
    CkptStateReceived {
        k: u64,
        sealed: Vec<u8>,
        sender_pubkey: DevicePubkey,
    },
    /// Attachment blob arrived over PT (signature verified; sealed under the friendship history key or the fleet key — the UI picks by sender and verifies the content hash after opening).
    AttachBlobReceived {
        conversation_token: [u8; 32],
        content_hash: [u8; 32],
        sealed: Vec<u8>,
        sender_pubkey: DevicePubkey,
        sender_addr: SocketAddr,
    },
    /// Live PT transfer progress (throttled ~500ms): (peer, done, total, outbound) per active sharded transfer. Drives the attachment progress bar.
    AttachProgress(Vec<crate::network::pt::TransferProgress>),
    /// A receiver confirmed an attachment blob arrived + verified + stored — flips the sender's pill to delivered.
    AttachHaveReceived {
        content_hash: [u8; 32],
        sender_pubkey: DevicePubkey,
    },
    /// A device we asked for a blob does not hold it: the fetch moves to the next device on this edge.
    AttachNoneReceived {
        content_hash: [u8; 32],
        sender_pubkey: DevicePubkey,
    },
    /// The transport gave up on reaching a device: PT marked an address dead (a head packet exhausted its retries), or the relay said the recipient is offline.
    /// An ask aimed there will not be answered, so the fetch moves on at this edge.
    PeerUnreachable {
        addr: Option<SocketAddr>,
        device: Option<[u8; 32]>,
    },
    /// A sibling's departure have-set frame (protocol::HoldingsKind): a leaving device's ask or pull, or the answer to OURS. `sealed` = the hash list under the fleet key; the UI gates on sibling membership before opening it.
    HoldingsReceived {
        kind: crate::network::fgtw::protocol::HoldingsKind,
        nonce: [u8; 32],
        sealed: Vec<u8>,
        sender_pubkey: DevicePubkey,
        sender_addr: SocketAddr,
    },
    /// A bridge host's running word on a pigeon we dropped: `got` of `of` chunks sit in its spool. Draws the bar on the pigeon row.
    PigeonAckReceived {
        content_hash: [u8; 32],
        got: u32,
        of: u32,
        sender_pubkey: DevicePubkey,
    },
    /// A chunked blob's manifest arrived (typed attachments Phase 1): sealed like a blob; the UI stores it and starts (or resumes) counting chunks.
    AttachManifestReceived {
        conversation_token: [u8; 32],
        content_hash: [u8; 32],
        sealed: Vec<u8>,
        sender_pubkey: DevicePubkey,
        sender_addr: SocketAddr,
    },
    /// One sealed chunk of a chunked blob; verified against the manifest's chunk hash off-thread, stored at its own address.
    AttachChunkReceived {
        conversation_token: [u8; 32],
        content_hash: [u8; 32],
        index: u32,
        sealed: Vec<u8>,
        sender_pubkey: DevicePubkey,
        sender_addr: SocketAddr,
    },
    /// One sealed chunk of a BRIDGE PIGEON (a file dropped on the bridge) — spooled by network::pigeon and landed in the host shell's cwd, never vault-installed.
    PigeonChunkReceived {
        content_hash: [u8; 32],
        index: u32,
        sealed: Vec<u8>,
        /// The frame's self-description (2026-10-07): the whole file's size and its sealed name — enough to open the spool from any chunk. None from an older sender.
        size: Option<u64>,
        sealed_name: Option<Vec<u8>>,
        sender_pubkey: DevicePubkey,
    },
    /// One document of the fleet's bridge (fgtw BRIDGE.md) from a device whose envelope verified; whether it is a sibling, and what the document is, are the UI thread's to decide (fleet_bridge.rs).
    FleetBridgeReceived {
        doc: Vec<u8>,
        sender_pubkey: DevicePubkey,
    },
    /// One document of the fleet's bridge that arrived as it is, in no envelope, from this address: how a ferros device answers (fgtw BRIDGE.md section 5a). Nothing vouches for the sender; the UI thread takes it only for a session it opened to that address, and the session's own keys decide the rest.
    FleetBridgePlain {
        doc: Vec<u8>,
        from: SocketAddr,
    },
    /// A bridge host's REPAIR ASK for a pigeon we dropped: the slot indices its spool still lacks (read off its zero-scan when it asked). The client seals and sends exactly those.
    PigeonWantReceived {
        content_hash: [u8; 32],
        want: Vec<u32>,
        sender_pubkey: DevicePubkey,
    },
    /// A peer wants the blob for an attachment row it holds (offline race, or a fleet sibling with row-but-no-blob). The UI answers with an attach_blob if the blob is held.
    AttachReqReceived {
        conversation_token: [u8; 32],
        content_hash: [u8; 32],
        /// Resume bitmap (bit i = chunk i wanted); None = everything.
        want: Option<Vec<u8>>,
        /// BLAKE3 of the signed frame: the direct and relay copies of ONE ask carry identical bytes, so the server answers an ask once by this, never by a time window.
        frame_hash: [u8; 32],
        sender_pubkey: DevicePubkey,
        sender_addr: SocketAddr,
    },
    /// Message acknowledgment received (CHAIN format)
    MessageAck {
        /// Privacy-preserving conversation token (smear_hash of sorted participant seeds)
        conversation_token: [u8; 32],
        /// Eagle time oscillations of the message being ACKed
        acked_eagle_time: i64,
        /// BLAKE3 hash of decrypted plaintext - proves they decrypted our message
        plaintext_hash: [u8; 32],
        /// The signing device — the only identity an ACK carries; a GROUP resolves it to the acking party for the per-member ledger (docs/molecules.md step 4).
        sender_pubkey: [u8; 32],
        /// Where the ACK came from: a real address when it arrived direct, `RELAY_ADDR` over the relay pipe.
        /// A receiver ACKs direct only a frame it got direct, so a direct ACK from the validated path is the proof that path carries messages (`Contact::direct_confirmed`).
        sender_addr: SocketAddr,
    },
    /// Avatar request received from a peer - they want our avatar (verified signature)
    AvatarRequestReceived {
        sender_pubkey: DevicePubkey,
        sender_addr: SocketAddr,
    },
    /// Avatar received from a peer in response to our request (verified signature)
    AvatarReceived {
        responder_pubkey: DevicePubkey,
        avatar_vsf: Vec<u8>,
        sender_addr: SocketAddr,
    },
    /// History request received (signature verified; per-contact authorization happens on the UI thread, which owns the contacts + vault).
    HistoryRequestReceived {
        conversation_token: [u8; 32],
        /// Cursor: serve rows strictly older than this (i64::MAX = head page).
        before_osc: i64,
        limit: u32,
        request_id: [u8; 32],
        /// Header creation time — the UI's staleness check.
        sent_osc: i64,
        /// The asker wants the page's relay copy too (None = an asker from before the flag, which always got one).
        relay_copy: Option<bool>,
        sender_pubkey: DevicePubkey,
        sender_addr: SocketAddr,
    },
    /// History page received (signature verified; blob is AEAD-sealed — the UI opens it with the friendship history key, or with the epoch hist_page key when `epoch_k` rides the frame: the fleet route).
    HistoryPageReceived {
        conversation_token: [u8; 32],
        request_id: [u8; 32],
        epoch_k: Option<u64>,
        /// 4-byte blake3 fingerprint of the SEALER's key (wire `skf`, optional) — turns "decrypt failed" into "theirs key#X vs ours key#Y", the attribution the 2026-08-21 era-wedge diagnosis lacked.
        sealer_key_fp: Option<u64>,
        sealed: Vec<u8>,
        sender_pubkey: DevicePubkey,
        sender_addr: SocketAddr,
    },
    /// One of the four blind frames received (blind_put/ack/get/srv — the friend-blinded private-identity-secret S plumbing; signature verified, UI authorizes per-contact and dispatches on `kind`).
    BlindFrameReceived {
        kind: crate::network::fgtw::protocol::BlindFrameKind,
        conversation_token: [u8; 32],
        request_id: [u8; 32],
        /// The 64-byte blind blob (put, srv-hit); empty otherwise.
        blob: Vec<u8>,
        /// srv only: whether the friend held a deposit for the requesting device.
        found: bool,
        /// Header creation time — the UI's staleness check.
        sent_osc: i64,
        sender_pubkey: DevicePubkey,
        sender_addr: SocketAddr,
    },
    /// PT large transfer completed - received data from peer
    PTReceived {
        peer_addr: SocketAddr,
        data: Vec<u8>,
    },
    /// PT outbound transfer completed successfully
    PTSendComplete { peer_addr: SocketAddr },
    /// Full CLUTCH offer received (~548KB with all 8 pubkeys) Payload is already verified and parsed from VSF format.
    ClutchOfferReceived {
        conversation_token: [u8; 32], // Privacy-preserving smear_hash of sorted participant seeds
        offer_provenance: [u8; 32],   // VSF header hp - unique per offer (timestamp entropy)
        sender_pubkey: [u8; 32],      // Device pubkey (verified via signature)
        payload: crate::crypto::clutch::ClutchOfferPayload,
        sender_addr: SocketAddr,
    },
    /// CLUTCH KEM response received (~31KB with 4 ciphertexts) Payload is already verified and parsed from VSF format.
    ClutchKemResponseReceived {
        conversation_token: [u8; 32], // Privacy-preserving smear_hash of sorted participant seeds
        ceremony_id: [u8; 32],        // Deterministic - should match locally computed value
        sender_pubkey: [u8; 32],      // Device pubkey (verified via signature)
        payload: crate::crypto::clutch::ClutchKemResponsePayload,
        sender_addr: SocketAddr,
    },
    /// CLUTCH complete proof received (~200 bytes with eggs_proof) Payload is already verified and parsed from VSF format. Both parties exchange this to verify they derived identical eggs.
    ClutchCompleteReceived {
        conversation_token: [u8; 32], // Privacy-preserving smear_hash of sorted participant seeds
        ceremony_id: [u8; 32],        // Deterministic - should match locally computed value
        sender_pubkey: [u8; 32],      // Device pubkey (verified via signature)
        payload: crate::crypto::clutch::ClutchCompletePayload,
        sender_addr: SocketAddr,
    },
    /// A sibling device of ours answered (a pong we could not match to a ping of ours) from this LAN address: a candidate address for a sibling row that holds none, pinged there; a matched pong validates it.
    SiblingHeardAt { device: [u8; 32], addr: SocketAddr },
    /// LAN peer discovered via broadcast (NAT hairpinning workaround)
    LanPeerDiscovered {
        /// The beaconing DEVICE (the frame's `ke` field) — present on every current beacon; None only for pre-ke frames. This is what lets an own-handle beacon mean something: it names WHICH device of the fleet (or which joining candidate) is on this LAN.
        device_pubkey: Option<[u8; 32]>,
        handle_proof: [u8; 32],
        /// The beaconing device's LAN address at its frame port: V4, or V6 with its scope id for a link-local source (udp::parse_lan_discovery).
        lan_addr: SocketAddr,
        /// Heard on the multicast listener (a beacon sent to everyone), not unicast on the frame port (an answer to one of ours): answers are never answered again, or two devices ping-pong beacons forever (the desktop and the Pro, 2026-11-17, every 100 ms).
        via_multicast: bool,
    },
    /// Our own reflexive (public) address, learned+adopted from peer-echoed reflection (pong `observed_addr` or a `ReflectResponse`). The app stores it as `PhotonApp.our_reflexive`, feeding candidate gathering and the FGTW announce (so our published address is the one seen on the live UDP data socket, not fgtw.org's cone-only TLS view).
    ReflexiveLearned { addr: SocketAddr },
    /// Our own LAN address, learned from our OWN looped-back discovery beacon: its SOURCE address is kernel truth for the interface the beacon actually left on. This is the LAN counterpart of `ReflexiveLearned`, and the fix for the multi-homed hole `get_local_ip` falls into — the routing trick asks which interface reaches the INTERNET, and a phone routing internet over cellular answers with the CLAT/CGNAT interface while its Wi-Fi holds the real LAN address (published record then carried no LAN entry; the peer probed only an unreachable WAN and parked on relay, 2026-08-11).
    OurLanAddrObserved { ip: Ipv4Addr },
    /// A hole-punch to `peer_pubkey` round-tripped: `remote` is a validated direct path. The app records it on the matching contact's `validated_path`, so `race_addrs` prefers it. `peer_pubkey` may be any device in the friend's fleet (match via `Contact::knows_device`).
    PathValidated {
        peer_pubkey: DevicePubkey,
        remote: SocketAddr,
    },
    /// Wi-Fi Direct service discovery heard a provisioned friend's rotating token nearby (docs/offgrid.md). The app decides group formation: if OUR device is the credential's designated GO, create the group; else connect toward the GO.
    WfdFriendNearby { device_pubkey: [u8; 32] },
    /// A Wi-Fi Direct group formed (platform up-call): we hold `our_ip` on the p2p interface; `go_ip` is the group owner's address (ourselves when `is_go`). The app fires the unicast pt_disc exchange so both sides learn each other's p2p socket, then normal punch validation adopts the path.
    WfdGroupUp {
        is_go: bool,
        our_ip: Ipv4Addr,
        go_ip: Ipv4Addr,
    },
    /// The Wi-Fi Direct group tore down (out of range, platform removal). The app clears every contact's `p2p_addr` and any `validated_path` inside 192.168.49/24 so sends fall back instead of black-holing.
    WfdGroupDown,
    /// A friend's pre-provisioned Wi-Fi Direct credential arrived (sealed blob — only the pair's wfd seal key opens it; the app matches by token, opens, adopts iff epoch newer, persists).
    WfdCredReceived {
        conversation_token: [u8; 32],
        sealed: Vec<u8>,
        sender_pubkey: DevicePubkey,
    },
}

impl StatusUpdate {
    /// The verified authoring DEVICE of this update, when it carries one. The app's drain drops any update authored by OUR OWN device before an arm can touch it: a frame we sent can arrive back at us (relay echo, LAN multicast loopback, a send aimed at an endpoint already poisoned to our own address), and every receive arm trusts its sender enough to adopt endpoints, addresses and liveness from it — processing an own frame as peer traffic is how a sibling contact elected US its active device and a ceremony spent a day offering at itself (field, 2026-08-12).
    pub fn sender_device(&self) -> Option<&[u8; 32]> {
        match self {
            StatusUpdate::Online { peer_pubkey, .. } => Some(peer_pubkey.as_bytes()),
            StatusUpdate::ForeignResponder { responder, .. } => Some(responder.as_bytes()),
            StatusUpdate::ChatMessage { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::ChainResetReceived { sender_pubkey, .. } => {
                Some(sender_pubkey.as_bytes())
            }
            StatusUpdate::PongSealMissing { device } => Some(device.as_bytes()),
            StatusUpdate::ChainSyncReceived { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::CkptRootReceived { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::CkptReqReceived { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::ChainPullReceived { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::ChainPullMissReceived { sender_pubkey, .. } => {
                Some(sender_pubkey.as_bytes())
            }
            StatusUpdate::DepartFrame { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::FleetChainAsked { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::FanoutAsked { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::BindReqFrame { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::FanoutReceived { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::FleetStatePushed { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::AliasListPushed { sender_pubkey, .. } | StatusUpdate::SpacePushed { sender_pubkey, .. } | StatusUpdate::SpaceWanted { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::FleetChainReceived { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::RotationReceived { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::ReleaseTold { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::ReleaseClaimed { device, .. } | StatusUpdate::CardClaimed { device, .. } => Some(device),
            StatusUpdate::CardWanted { sender_pubkey, .. } | StatusUpdate::CardGiven { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::AddressPushed { record } => Some(record.device_pubkey.as_bytes()),
            StatusUpdate::BindSelectReceived { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::LanFleetAsked { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::FocusClaimReceived { sender_pubkey, .. } => {
                Some(sender_pubkey.as_bytes())
            }
            StatusUpdate::FriendKnockReceived { sender_pubkey, .. } => {
                Some(sender_pubkey.as_bytes())
            }
            StatusUpdate::AttentionReceived { sender_pubkey, .. } => {
                Some(sender_pubkey.as_bytes())
            }
            StatusUpdate::CkptStateReceived { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::AttachBlobReceived { sender_pubkey, .. } => {
                Some(sender_pubkey.as_bytes())
            }
            StatusUpdate::AttachHaveReceived { sender_pubkey, .. } => {
                Some(sender_pubkey.as_bytes())
            }
            StatusUpdate::AttachNoneReceived { sender_pubkey, .. } => {
                Some(sender_pubkey.as_bytes())
            }
            StatusUpdate::HoldingsReceived { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::PigeonAckReceived { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::PigeonWantReceived { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::FleetBridgeReceived { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::AttachReqReceived { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            StatusUpdate::AvatarRequestReceived { sender_pubkey, .. } => {
                Some(sender_pubkey.as_bytes())
            }
            StatusUpdate::AvatarReceived {
                responder_pubkey, ..
            } => Some(responder_pubkey.as_bytes()),
            StatusUpdate::HistoryRequestReceived { sender_pubkey, .. } => {
                Some(sender_pubkey.as_bytes())
            }
            StatusUpdate::HistoryPageReceived { sender_pubkey, .. } => {
                Some(sender_pubkey.as_bytes())
            }
            StatusUpdate::BlindFrameReceived { sender_pubkey, .. } => {
                Some(sender_pubkey.as_bytes())
            }
            StatusUpdate::ClutchOfferReceived { sender_pubkey, .. } => Some(sender_pubkey),
            StatusUpdate::ClutchKemResponseReceived { sender_pubkey, .. } => Some(sender_pubkey),
            StatusUpdate::ClutchCompleteReceived { sender_pubkey, .. } => Some(sender_pubkey),
            StatusUpdate::PathValidated { peer_pubkey, .. } => Some(peer_pubkey.as_bytes()),
            StatusUpdate::WfdCredReceived { sender_pubkey, .. } => Some(sender_pubkey.as_bytes()),
            _ => None,
        }
    }
}

/// Pending ping waiting for pong.
/// TWO-TIER WINDOW (2026-09-07, the MacBook↔Pixel presence flap): a relay round-trip thru a dozing phone reliably exceeds 5s, so with a single 5s window virtually every pong that DID arrive was demoted to unmatched-salvage — liveness only, no pending purge, no sync tail, and the strike counter marched the device offline between salvages (both sides of a healthy pipe showing each other offline, the 11/12 park). The entry now STRIKES at PING_STRIKE_AFTER (unchanged behavior for dead devices) but stays MATCHABLE by nonce until PING_MATCH_WINDOW — a late matched pong restores full presence semantics; only the address-flavored actions (adoption, PT retarget, reflexive echo) stay gated to fresh matches, holding today's replay posture.
struct PendingPing {
    recipient_pubkey: DevicePubkey,
    provenance_hash: [u8; 32],
    sent_at: Instant,
    /// This entry already cost its device a strike (crossed PING_STRIKE_AFTER unanswered) — one strike per entry, ever; the entry itself lives on for late matching.
    struck: bool,
    /// The address this ping was AIMED at. A fresh nonce-matched pong proves THIS address delivered — so adoption/retarget steer here, never at the pong's arrival source (which an on-path replayer chooses and asymmetric NATs rewrite). Provenance is per-send, so the match identifies exactly one aim.
    target_addr: SocketAddr,
}

/// Unanswered-past-this = one strike toward offline (the historical 5s timeout, unchanged).
const PING_STRIKE_AFTER: Duration = Duration::from_secs(5);
/// Nonce stays matchable this long — covers relay round-trips and doze-delayed replies. A match in (STRIKE_AFTER, MATCH_WINDOW] is LATE: full presence semantics, no address trust.
const PING_MATCH_WINDOW: Duration = Duration::from_secs(90);

/// Contact status checker
///
/// Spawns a background thread to handle async UDP ping/pong and CLUTCH messages. Uses the shared UDP socket from HandleQuery. For large CLUTCH payloads, uses TCP fallback (raw254 not yet implemented).
pub struct StatusChecker {
    /// While true, every direct ping carries a `Reflect` beside it — the UDP-observed self-discovery bootstrap. The app clears it on the first quorum-adopted ReflexiveLearned and re-arms it on a LAN-interface change; default TRUE because a fresh process never has a UDP-confirmed mapping (the announce otherwise publishes the self-claimed bind port, which no NAT honours — field 2026-08-13).
    needs_reflect: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ping_sender: Sender<PingRequest>,
    // NOTE: clutch_sender removed - legacy v1 CLUTCH no longer used
    message_sender: Sender<MessageRequest>,
    ack_sender: Sender<AckRequest>,
    avatar_request_sender: Sender<AvatarRequestSend>,
    avatar_response_sender: Sender<AvatarResponseSend>,
    history_sender: Sender<HistorySendRequest>,
    pt_sender: Sender<PTSendRequest>,
    offer_sender: Sender<ClutchOfferRequest>,
    kem_response_sender: Sender<ClutchKemResponseRequest>,
    complete_proof_sender: Sender<ClutchCompleteRequest>,
    lan_broadcast_sender: Sender<LanBroadcastRequest>,
    clear_pt_sender: Sender<ClearPtSendsRequest>,
    status_receiver: Receiver<StatusUpdate>,
    /// Fire a phonebook-gossip request at a reachable peer (its address). The peer replies with the self-signed peer records it holds, so a device whose own fgtw is unreachable can still learn a friend's address from a friend it CAN reach. Not a relay — only routing records (each independently verifiable) travel, never payload.
    phonebook_req_sender: Sender<SocketAddr>,
}

impl StatusChecker {
    /// Create a new status checker using a shared socket (Desktop version with a fluor wake sender)
    ///
    /// `socket` is the shared UDP socket from HandleQuery (same port announced to FGTW). `keypair` is the device keypair (same one used for FGTW registration). `contacts` is shared with UI - only respond to pings from pubkeys in this list. `sync_records` is shared with UI - provides last_received_ef6 for each conversation. `pong_seal_keys` is shared with UI - the pairwise keys that seal/open each pong's sensitive tail. `event_proxy` is the fluor `WakeSender` used to wake the UI thread when network data arrives (was winit's `EventLoopProxy` pre-migration; HandleQuery took the same path).
    #[cfg(not(target_os = "android"))]
    pub fn new(
        socket: Arc<UdpSocket>,
        keypair: Keypair,
        contacts: ContactPubkeys,
        sync_records: SyncRecordsProvider,
        pong_seal_keys: PongSealKeys,
        event_proxy: Arc<dyn WakeSender<PhotonEvent>>,
        peer_store: Arc<Mutex<crate::network::fgtw::PeerStore>>,
    ) -> Result<Self, String> {
        let needs_reflect = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let needs_reflect_loop = needs_reflect.clone();
        let (ping_tx, ping_rx) = channel::<PingRequest>();
        let (message_tx, message_rx) = channel::<MessageRequest>();
        let (ack_tx, ack_rx) = channel::<AckRequest>();
        let (avatar_request_tx, avatar_request_rx) = channel::<AvatarRequestSend>();
        let (avatar_response_tx, avatar_response_rx) = channel::<AvatarResponseSend>();
        let (history_tx, history_rx) = channel::<HistorySendRequest>();
        let (pt_tx, pt_rx) = channel::<PTSendRequest>();
        let (offer_tx, offer_rx) = channel::<ClutchOfferRequest>();
        let (kem_response_tx, kem_response_rx) = channel::<ClutchKemResponseRequest>();
        let (complete_proof_tx, complete_proof_rx) = channel::<ClutchCompleteRequest>();
        let (lan_broadcast_tx, lan_broadcast_rx) = channel::<LanBroadcastRequest>();
        let (clear_pt_tx, clear_pt_rx) = channel::<ClearPtSendsRequest>();
        let (status_tx, status_rx) = sync_channel::<StatusUpdate>(STATUS_QUEUE_LIMIT);
        let (phonebook_req_tx, phonebook_req_rx) = channel::<SocketAddr>();

        let our_pubkey = DevicePubkey::from_bytes(keypair.public.to_bytes());

        // Log which port we're using
        let local_addr = socket
            .local_addr()
            .map_err(|e| format!("Failed to get local addr: {}", e))?;
        crate::logf!("Status: Using socket on port {}", local_addr.port());

        socket
            .set_nonblocking(true)
            .map_err(|e| format!("Failed to set non-blocking: {}", e))?;

        // Get local IP for TCP listener (and LAN discovery) Use connect-to-external trick to find actual LAN IP (not 0.0.0.0)
        let local_ip = udp::get_local_ip();

        let thread_body = move || {
            crate::log("Status: Background thread started");
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("Failed to create tokio runtime for StatusChecker");

            rt.block_on(async move {
                run_checker(
                    socket,
                    keypair,
                    our_pubkey,
                    local_ip,
                    ping_rx,
                    message_rx,
                    ack_rx,
                    avatar_request_rx,
                    avatar_response_rx,
                    history_rx,
                    pt_rx,
                    offer_rx,
                    kem_response_rx,
                    complete_proof_rx,
                    lan_broadcast_rx,
                    clear_pt_rx,
                    status_tx,
                    contacts,
                    sync_records,
                    pong_seal_keys,
                    Some(event_proxy),
                    phonebook_req_rx,
                    peer_store,
                    needs_reflect_loop,
                )
                .await;
            });
        };

        crate::platform::spawn_at("network-status", crate::platform::Priority::Max, thread_body);

        Ok(Self {
            needs_reflect,
            ping_sender: ping_tx,
            message_sender: message_tx,
            ack_sender: ack_tx,
            avatar_request_sender: avatar_request_tx,
            avatar_response_sender: avatar_response_tx,
            history_sender: history_tx,
            pt_sender: pt_tx,
            offer_sender: offer_tx,
            kem_response_sender: kem_response_tx,
            complete_proof_sender: complete_proof_tx,
            lan_broadcast_sender: lan_broadcast_tx,
            clear_pt_sender: clear_pt_tx,
            status_receiver: status_rx,
            phonebook_req_sender: phonebook_req_tx,
        })
    }

    /// Create a new status checker using a shared socket (Android version - no EventLoopProxy)
    #[cfg(target_os = "android")]
    pub fn new(
        socket: Arc<UdpSocket>,
        keypair: Keypair,
        contacts: ContactPubkeys,
        sync_records: SyncRecordsProvider,
        pong_seal_keys: PongSealKeys,
        peer_store: Arc<Mutex<crate::network::fgtw::PeerStore>>,
    ) -> Result<Self, String> {
        let needs_reflect = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let needs_reflect_loop = needs_reflect.clone();
        let (ping_tx, ping_rx) = channel::<PingRequest>();
        let (message_tx, message_rx) = channel::<MessageRequest>();
        let (ack_tx, ack_rx) = channel::<AckRequest>();
        let (avatar_request_tx, avatar_request_rx) = channel::<AvatarRequestSend>();
        let (avatar_response_tx, avatar_response_rx) = channel::<AvatarResponseSend>();
        let (history_tx, history_rx) = channel::<HistorySendRequest>();
        let (pt_tx, pt_rx) = channel::<PTSendRequest>();
        let (offer_tx, offer_rx) = channel::<ClutchOfferRequest>();
        let (kem_response_tx, kem_response_rx) = channel::<ClutchKemResponseRequest>();
        let (complete_proof_tx, complete_proof_rx) = channel::<ClutchCompleteRequest>();
        let (lan_broadcast_tx, lan_broadcast_rx) = channel::<LanBroadcastRequest>();
        let (clear_pt_tx, clear_pt_rx) = channel::<ClearPtSendsRequest>();
        let (status_tx, status_rx) = sync_channel::<StatusUpdate>(STATUS_QUEUE_LIMIT);
        let (phonebook_req_tx, phonebook_req_rx) = channel::<SocketAddr>();

        let our_pubkey = DevicePubkey::from_bytes(keypair.public.to_bytes());

        // Log which port we're using
        let local_addr = socket
            .local_addr()
            .map_err(|e| format!("Failed to get local addr: {}", e))?;
        crate::logf!("Status: Using socket on port {}", local_addr.port());

        socket
            .set_nonblocking(true)
            .map_err(|e| format!("Failed to set non-blocking: {}", e))?;

        // Get local IP for TCP listener (and LAN discovery)
        let local_ip = udp::get_local_ip();

        let thread_body = move || {
            crate::log("Status: Background thread started");
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("Failed to create tokio runtime for StatusChecker");

            rt.block_on(async move {
                run_checker(
                    socket,
                    keypair,
                    our_pubkey,
                    local_ip,
                    ping_rx,
                    message_rx,
                    ack_rx,
                    avatar_request_rx,
                    avatar_response_rx,
                    history_rx,
                    pt_rx,
                    offer_rx,
                    kem_response_rx,
                    complete_proof_rx,
                    lan_broadcast_rx,
                    clear_pt_rx,
                    status_tx,
                    contacts,
                    sync_records,
                    pong_seal_keys,
                    None,
                    phonebook_req_rx,
                    peer_store,
                    needs_reflect_loop,
                )
                .await;
            });
        };

        crate::platform::spawn_at("network-status", crate::platform::Priority::Max, thread_body);

        Ok(Self {
            needs_reflect,
            ping_sender: ping_tx,
            message_sender: message_tx,
            ack_sender: ack_tx,
            avatar_request_sender: avatar_request_tx,
            avatar_response_sender: avatar_response_tx,
            history_sender: history_tx,
            pt_sender: pt_tx,
            offer_sender: offer_tx,
            kem_response_sender: kem_response_tx,
            complete_proof_sender: complete_proof_tx,
            lan_broadcast_sender: lan_broadcast_tx,
            clear_pt_sender: clear_pt_tx,
            status_receiver: status_rx,
            phonebook_req_sender: phonebook_req_tx,
        })
    }

    /// Request to ping a contact (non-blocking). `relay_to` = peer device keys to also ping over the relay pipe (empty = direct only); set when no direct path is proven so presence works for a relay-only peer.
    /// Flip the reflect-beside-pings bootstrap (see `needs_reflect`). The app clears it on the first quorum-adopted ReflexiveLearned and re-arms it when the LAN interface changes.
    pub fn set_reflect_needed(&self, needed: bool) {
        self.needs_reflect
            .store(needed, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn ping(
        &self,
        peer_addr: SocketAddr,
        peer_pubkey: DevicePubkey,
        punch_candidates: Vec<SocketAddr>,
        relay_to: Vec<[u8; 32]>,
        announce: bool,
    ) {
        crate::log_err!(self.ping_sender.send(PingRequest {
            peer_addr,
            peer_pubkey,
            punch_candidates,
            relay_to,
            announce,
        }), "Status: ping request to the network thread");
    }

    // NOTE: send_clutch() removed - legacy v1 CLUTCH no longer used

    /// Send an encrypted message (non-blocking)
    pub fn send_message(&self, request: MessageRequest) {
        crate::log_err!(self.message_sender.send(request), "Status: message request to the network thread");
    }

    /// Send a message acknowledgment (non-blocking)
    pub fn send_ack(&self, request: AckRequest) {
        crate::log_err!(self.ack_sender.send(request), "Status: ack request to the network thread");
    }

    /// Send an AvatarRequest to a peer asking for their avatar (non-blocking)
    pub fn send_avatar_request(&self, request: AvatarRequestSend) {
        crate::log_err!(self.avatar_request_sender.send(request), "Status: avatar request to the network thread");
    }

    /// Send my avatar back to a peer (non-blocking)
    pub fn send_avatar_response(&self, request: AvatarResponseSend) {
        crate::log_err!(self.avatar_response_sender.send(request), "Status: avatar response to the network thread");
    }

    /// Send a pre-built history frame (hist_req or hist_page) to a peer (non-blocking)
    pub fn send_history(&self, request: HistorySendRequest) {
        crate::log_err!(self.history_sender.send(request), "Status: history frame to the network thread");
    }

    /// A cloneable handle for dispatching history pages from a WORKER thread. Serving a page means reading and decrypting up to 50 vault rows and sealing them — measured at 2.2s on the UI thread, which is what a peer's backfill request felt from the inside. The work moves off the render loop; only this sender needs to travel with it.
    pub fn history_dispatch(&self) -> Sender<HistorySendRequest> {
        self.history_sender.clone()
    }

    /// A cloneable handle for firing ACKs from a worker thread — the chains writer sends each receive's ACK only after its durable write lands (durable-then-signal).
    pub fn ack_dispatch(&self) -> Sender<AckRequest> {
        self.ack_sender.clone()
    }

    /// A cloneable handle for dispatching chat frames from a worker thread — the chains writer transmits each send only after its durable write lands (durable-then-signal).
    pub fn message_dispatch(&self) -> Sender<MessageRequest> {
        self.message_sender.clone()
    }

    /// Start a PT large transfer (non-blocking) Ask a reachable peer (by address) for the peer records it holds — phonebook gossip. Used when our own fgtw is unreachable but a friend is: they answer with self-signed records that merge into the shared peer store, so a friend we can't reach gets learned from one we can.
    pub fn send_phonebook_request(&self, addr: SocketAddr) {
        crate::log_err!(self.phonebook_req_sender.send(addr), "Status: phonebook request to the network thread");
    }

    pub fn send_pt(&self, peer_addr: SocketAddr, data: Vec<u8>) {
        crate::log_err!(self.pt_sender.send(PTSendRequest { peer_addr, data }), "Status: PT send to the network thread");
    }

    /// Send full CLUTCH offer (~548KB) via TCP fallback (non-blocking)
    ///
    /// Uses VSF format with proper signing. Requires:
    /// - ceremony_id: Deterministic from sorted handle_hashes (same on both sides)
    /// - device keys: For Ed25519 signing of the VSF message
    pub fn send_offer(&self, request: ClutchOfferRequest) {
        crate::log_err!(self.offer_sender.send(request), "Status: CLUTCH offer to the network thread");
    }

    /// Send CLUTCH KEM response (~31KB) via TCP fallback (non-blocking)
    ///
    /// Uses VSF format with proper signing. Uses same deterministic ceremony_id.
    pub fn send_kem_response(&self, request: ClutchKemResponseRequest) {
        crate::log_err!(self.kem_response_sender.send(request), "Status: CLUTCH KEM response to the network thread");
    }

    /// Send CLUTCH complete proof (~200 bytes) via TCP fallback (non-blocking)
    ///
    /// Both parties exchange their eggs_proof after computing eggs. Proofs MUST match - if they don't, something is catastrophically wrong.
    pub fn send_complete_proof(&self, request: ClutchCompleteRequest) {
        crate::log_err!(self.complete_proof_sender.send(request), "Status: CLUTCH complete proof to the network thread");
    }

    /// Clone of the proof channel for a deferred send — the ceremony drain attaches it to the durable chains write so the proof fires post-durability (ChainsPostDurable::CeremonyProof).
    pub fn complete_proof_sender(&self) -> Sender<ClutchCompleteRequest> {
        self.complete_proof_sender.clone()
    }

    /// A cloneable handle for off-thread LAN broadcasting — the JOIN loop announces the joining device on the local network with it (the "see local devices" half of add-device).
    pub fn lan_broadcast_handle(&self) -> Sender<LanBroadcastRequest> {
        self.lan_broadcast_sender.clone()
    }

    /// Broadcast presence on LAN for local peer discovery (non-blocking) Solves NAT hairpinning - when peers are on same LAN, they can discover each other's local IPs
    pub fn send_lan_broadcast(&self, our_handle_proof: [u8; 32], our_port: u16) {
        crate::log_err!(self.lan_broadcast_sender.send(LanBroadcastRequest {
            our_handle_proof,
            our_port,
            unicast: None,
        }), "Status: LAN broadcast request to the network thread");
    }

    /// Send ONE pt_disc frame unicast to `target` (the Wi-Fi Direct group-up exchange — see LanBroadcastRequest::unicast).
    pub fn send_lan_unicast(&self, our_handle_proof: [u8; 32], our_port: u16, target: SocketAddr) {
        crate::log_err!(self.lan_broadcast_sender.send(LanBroadcastRequest {
            our_handle_proof,
            our_port,
            unicast: Some(target),
        }), "Status: LAN unicast request to the network thread");
    }

    /// Clear pending PT sends for a peer (non-blocking) NOTE: Currently unused - clearing PT sends during CLUTCH completion was killing ClutchComplete transfers in flight. Left for future use.
    #[allow(dead_code)]
    pub fn clear_pt_sends(&self, peer_addr: SocketAddr) {
        crate::log_err!(self.clear_pt_sender.send(ClearPtSendsRequest { peer_addr }), "Status: clear PT sends to the network thread");
    }

    /// Check for status updates (non-blocking)
    pub fn try_recv(&self) -> Option<StatusUpdate> {
        self.status_receiver.try_recv().ok()
    }
}

/// Wake-sender type alias for optional use. Desktop carries a fluor `WakeSender` (post-migration; was winit's `EventLoopProxy`); Android has no UI-thread wake here (the JNI/Choreographer path drives redraws), so it stays unit.
#[cfg(not(target_os = "android"))]
type OptionalEventProxy = Option<Arc<dyn WakeSender<PhotonEvent>>>;
#[cfg(target_os = "android")]
type OptionalEventProxy = Option<()>;

/// Send a status update and wake the UI thread if a wake sender is available Sentinel `sender_addr` for a CLUTCH StatusUpdate that arrived via the FGTW relay, not a direct socket. The app checks for it to skip address-learning (a relayed message carries no reachable peer address) and to mark the contact reached_via_relay (lime-yellow presence). Unspecified v4:0 — never a real peer address.
pub use pt::RELAY_ADDR;

/// Post the PT answers the manager owes thru the relay (`PTManager::take_relay_owed`): one relay POST each, off the receive loop, with the manager's own keypair, so a one-directional path never livelocks a transfer (the sender hears its SPEC ACK, DATA ACK or COMPLETE thru its pipe when the path back is dead).
fn post_relay_owed(pt: &Arc<Mutex<PTManager>>) {
    let (owed, kp) = {
        let mut m = pt.lock().unwrap();
        let owed = m.take_relay_owed();
        if owed.is_empty() {
            return;
        }
        (owed, m.keypair().clone())
    };
    for (dev, bytes) in owed {
        let kp = kp.clone();
        // ALWAYS, past the relay's "offline" memory: a signed SPEC or DATA from the device just arrived, so it is up whatever the relay said of it earlier (review 2026-12-02: in the one-directional case our pings to it die, no pong ever clears that memory, and every owed answer was dropped before the POST).
        crate::network::fgtw::relay::note_alive(&dev);
        tokio::spawn(async move {
            if let Err(e) = crate::network::fgtw::relay::send_via_relay_always(&kp, &dev, &bytes).await {
                crate::logf!("PT: the relay copy of an answer to {} failed: {}", hex::encode(&dev[..4]), e);
            }
        });
    }
}

/// Send a REPLY (pong, chat ACK, CLUTCH proof ACK) back to whoever sent us the message we're answering.
/// If it arrived directly (`dst` is a real address) this is a plain UDP send. If it arrived over the relay pipe (`dst == RELAY_ADDR`), UDP would black-hole to 0.0.0.0:0 — so instead we relay the reply back to the sender's device key over their pipe. `reply_to_device` is the device key extracted from the inbound message (its signer). This is what makes the relay BIDIRECTIONAL: a pong/ACK returns the same way the message came, so presence flips online on both ends and chat ACKs clear the sender's retransmit.
async fn relay_reply(
    socket: &crate::network::udp::UdpSocket,
    keypair: &crate::network::fgtw::Keypair,
    dst: SocketAddr,
    reply_to_device: &[u8; 32],
    bytes: &[u8],
) {
    if dst == RELAY_ADDR {
        // OFF THE RECEIVE LOOP (2026-10-02, the Nick/Emma wave that warbled): this reply used to be awaited HERE, inside the loop that receives every datagram — a relay round trip of 1.3 to 2.8 s per pong, during which no media was received and every frame behind it aged by that much. The send is its own task now; the loop goes straight back to the socket.
        let kp = keypair.clone();
        let dev = *reply_to_device;
        let bytes = bytes.to_vec();
        tokio::spawn(async move {
            if let Err(e) = crate::network::fgtw::relay::send_via_relay(&kp, &dev, &bytes).await {
                crate::logf!("RELAY: reply to {} failed: {}", hex::encode(&dev[..4]), e);
            }
        });
    } else {
        udp::send(socket, bytes, dst).await;
    }
}

/// The device key a parsed frame names its sender by, whichever form the parser handed back.
trait DeviceKeyBytes {
    fn key_bytes(&self) -> [u8; 32];
}
impl DeviceKeyBytes for [u8; 32] {
    fn key_bytes(&self) -> [u8; 32] {
        *self
    }
}
impl DeviceKeyBytes for DevicePubkey {
    fn key_bytes(&self) -> [u8; 32] {
        self.key
    }
}
impl<T: DeviceKeyBytes> DeviceKeyBytes for &T {
    fn key_bytes(&self) -> [u8; 32] {
        (**self).key_bytes()
    }
}

/// The packet ACK every reliable small frame earns, back the way the frame came: UDP to a direct source, the relay to the sender's device for a frame injected off the pipe (`relay_reply`).
/// Until 2026-12-02 every small-frame arm sent it to the frame's source by UDP, and a relayed frame's source is the RELAY_ADDR sentinel: the desktop log counted `UDP send to [::ffff:0.0.0.0]:0 failed` 256 times in five hours, and the relayed sender's stop-and-wait head waited out its direct leg for an ACK that never left.
async fn packet_ack(socket: &crate::network::udp::UdpSocket, pt: &Arc<Mutex<PTManager>>, keypair: &crate::network::fgtw::Keypair, msg_bytes: &[u8], src_addr: SocketAddr, sender: impl DeviceKeyBytes) {
    crate::logf!("DBG ack sent {} len {} to {}", hex::encode(&blake3::hash(msg_bytes).as_bytes()[..4]), msg_bytes.len(), src_addr);
    let ack = pt.lock().unwrap().build_packet_ack(msg_bytes);
    relay_reply(socket, keypair, src_addr, &sender.key_bytes(), &ack).await;
}

/// How long a history relay post that FAILED keeps its device's slot: the relay client's own timeout (relay.rs), so a dead or unreachable relay is tried once per timeout per device, not once per queued frame.
const HISTORY_RELAY_COOLOFF: Duration = Duration::from_secs(10);

/// The relay copy of a history frame is a lifeline, not a retransmit path (TICKETS "History relay storm": a phone on a bad cellular link made 4,056 timed-out posts in 28 minutes, 2,167 in one minute, because every queued frame spawned its own post toward its sibling). One post in flight per device; after a post that failed the device waits out [`HISTORY_RELAY_COOLOFF`]; after one that succeeded the next goes at once. A frame the budget refuses is dropped, which the requester's rid-dedup and expiry-refetch already tolerate, and which the direct path (PT) does not depend on.
#[derive(Default)]
struct HistoryRelayBudget {
    /// Devices holding the slot: `None` while a post is in flight, `Some(t)` once it failed, until `t`.
    held: Vec<([u8; 32], Option<Instant>)>,
}

impl HistoryRelayBudget {
    /// May a post to `device` start now? Takes the slot when it may.
    fn begin(&mut self, device: [u8; 32], now: Instant) -> bool {
        self.held.retain(|(_, until)| until.map_or(true, |t| now < t));
        if self.held.iter().any(|(d, _)| *d == device) {
            return false;
        }
        self.held.push((device, None));
        true
    }

    /// The post to `device` ended: freed at once when it succeeded, held for the cool-off when it failed.
    fn end(&mut self, device: [u8; 32], ok: bool, now: Instant) {
        self.held.retain(|(d, _)| *d != device);
        if !ok {
            self.held.push((device, Some(now + HISTORY_RELAY_COOLOFF)));
        }
    }
}

/// The slot a started post holds. Dropped without [`HistoryRelaySlot::finish`] (the task was cancelled or panicked) it counts as a failure, so a device can never be left holding a slot nobody will free.
struct HistoryRelaySlot {
    budget: Arc<Mutex<HistoryRelayBudget>>,
    device: [u8; 32],
    done: bool,
}

impl HistoryRelaySlot {
    fn finish(mut self, ok: bool) {
        self.done = true;
        self.budget.lock().unwrap().end(self.device, ok, Instant::now());
    }
}

impl Drop for HistoryRelaySlot {
    fn drop(&mut self) {
        if !self.done {
            self.budget.lock().unwrap().end(self.device, false, Instant::now());
        }
    }
}

/// A direct send PT refused (every address it names stopped answering, `PTManager::refuses`) goes over the relay to the device it was for: a send never goes nowhere.
/// Direct stays first; this is the fallback the refusal used to skip, because the caller's own relay fan-out is empty while a direct path is held (Brittany 2026-11-12, a photon sent only to a dead address and nowhere else for 25 minutes).
/// When the fan-out already names the device, it carries the frame and nothing more is sent.
fn relay_refused_send(
    what: &'static str,
    keypair: &crate::network::fgtw::Keypair,
    peer_addr: SocketAddr,
    recipient: [u8; 32],
    relay_to: &[[u8; 32]],
    bytes: &[u8],
) {
    if relay_to.contains(&recipient) {
        return;
    }
    crate::logf!("PT: {} to {} refused (that address stopped answering) — fell back to the relay for device {}", what, peer_addr, crate::fp(&recipient));
    let kp = keypair.clone();
    let bytes = bytes.to_vec();
    tokio::spawn(async move {
        if let Err(e) = crate::network::fgtw::relay::send_via_relay_always(&kp, &recipient, &bytes).await {
            crate::logf!("RELAY: {} fallback to {} failed: {}", what, hex::encode(&recipient[..4]), e);
        }
    });
}

// The old relay dispatch (split_concatenated_vsf + dispatch_relayed_clutch) is GONE. The pipe injects each relayed frame directly into the receiver's select! as a whole datagram tagged RELAY_ADDR, so the real dispatch parses it — CLUTCH, ping/pong, chat, acks all — with no bespoke relay parser. There is nothing to split either: a WebSocket frame IS one message (no concatenation, unlike the old fetch response).

/// The most StatusUpdates the UI may have waiting (security audit NET-09): the queue used to be unbounded, so a sender the UI could not keep pace with grew it without limit; past this the newest is dropped and counted, never queued.
const STATUS_QUEUE_LIMIT: usize = 1 << 14;

/// NET-09: how many StatusUpdates the full queue has dropped, logged at every power of two.
static STATUS_DROPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn send_status_update(
    status_tx: &SyncSender<StatusUpdate>,
    update: StatusUpdate,
    #[allow(unused_variables)] event_proxy: &OptionalEventProxy,
) {
    // A device proven alive (a pong, salvaged or matched, direct or off the pipe) may have reopened its pipe: the relay's closed verdict for it ends here.
    if let StatusUpdate::Online { peer_pubkey, is_online: true, .. } = &update {
        crate::network::fgtw::relay::note_alive(peer_pubkey.as_bytes());
    }
    // try_send, never send: the receive loop must not block on a UI that is not draining, and a full queue is a fact to log, not to wait on.
    match status_tx.try_send(update) {
        Ok(()) => {}
        Err(TrySendError::Full(_)) => {
            let n = STATUS_DROPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if n.is_power_of_two() {
                crate::logf!("Status: UI queue full at {} updates — dropped #{} (the UI is not draining, or someone is flooding us)", STATUS_QUEUE_LIMIT, n);
            }
        }
        Err(TrySendError::Disconnected(_)) => crate::log("Status: status update to the UI: receiver gone"),
    }
    #[cfg(not(target_os = "android"))]
    if let Some(proxy) = event_proxy {
        if let Err(e) = proxy.send(PhotonEvent::NetworkUpdate) {
            crate::logf!("Status: Failed to send wake event: {}", format!("{:?}", e));
        }
    }
    // Android has no event-loop proxy — the UI thread's tick is Choreographer-driven and stops when the app backgrounds. So the wake instead pokes the foreground service to run a headless protocol tick (advance_protocol), which drains this very update off the channel and advances the ceremony/chain without the screen being on. No-op while foregrounded (the service defers to the live draw) and when the Activity context isn't registered. See docs/background-tick.md.
    #[cfg(target_os = "android")]
    crate::platform::jni_android::request_service_tick();
}

/// Datagrams a beacon listener takes per wake before it gives the worker thread back.
const LAN_DRAIN_BUDGET: usize = 1 << 8;
/// Kernel receive buffer asked for on the main socket and each beacon socket.
#[cfg(not(target_os = "ferros"))]
const RECV_BUFFER: usize = 1 << 22;
/// Log lines about beacon traffic said per second; the rest are counted, and the count is said with the next one.
const LAN_LOG_PER_SECOND: u32 = 1 << 4;

/// A per-second allowance of log lines, rolled over by the next line that asks (no timer).
struct LineBudget {
    window: Option<std::time::Instant>,
    said: u32,
    held: u64,
}

impl LineBudget {
    const fn new() -> Self {
        Self { window: None, said: 0, held: 0 }
    }

    /// `Some(n)`: say the line, `n` lines having been held since the last one said. `None`: hold it.
    fn admit(&mut self, now: std::time::Instant) -> Option<u64> {
        if self.window.is_none_or(|w| now.duration_since(w) >= std::time::Duration::from_secs(1)) {
            self.window = Some(now);
            self.said = 0;
        }
        if self.said == LAN_LOG_PER_SECOND {
            self.held += 1;
            return None;
        }
        self.said += 1;
        Some(std::mem::take(&mut self.held))
    }
}

static LAN_LOG_BUDGET: Mutex<LineBudget> = Mutex::new(LineBudget::new());

/// Whether a line about beacon traffic may be said now. Every record costs more than parsing the beacon it names (6 µs against 1 µs, measured 2026-12-12), and a busy LAN's records push everything else out of the 16 MiB log.
fn admit_lan_line() -> bool {
    let Ok(mut budget) = LAN_LOG_BUDGET.lock() else { return true };
    let Some(held) = budget.admit(std::time::Instant::now()) else { return false };
    drop(budget);
    if held > 0 {
        crate::logf!("LAN: {} beacon lines held back (over {} a second)", held, LAN_LOG_PER_SECOND);
    }
    true
}

/// Ask the kernel for room to hold a burst, and say what it granted: it caps the request at its own limit (`net.core.rmem_max` on Linux) and still answers success.
#[cfg(not(target_os = "ferros"))]
fn grow_recv_buffer(socket: &std::net::UdpSocket, what: &str) {
    let socket = socket2::SockRef::from(socket);
    if let Err(e) = socket.set_recv_buffer_size(RECV_BUFFER) {
        crate::logf!("Status: {}'s receive buffer request refused: {}", what, e);
        return;
    }
    match socket.recv_buffer_size() {
        Ok(got) => crate::logf!("Status: {}'s receive buffer {} KB (asked {} KB)", what, got / 1024, RECV_BUFFER / 1024),
        Err(e) => crate::logf!("Status: could not read {}'s receive buffer size: {}", what, e),
    }
}

/// One datagram from a beacon socket: a discovery beacon, or a `fleet_req`.
fn handle_lan_datagram(
    packet: &[u8],
    src_addr: SocketAddr,
    our_device_pk: &[u8; 32],
    status_tx: &SyncSender<StatusUpdate>,
    event_proxy: &OptionalEventProxy,
) {
    if let Some(update) = parse_lan_discovery(packet, src_addr, our_device_pk, true) {
        send_status_update(status_tx, update, event_proxy);
    } else if let Ok((handle_proof, sender_pubkey)) = crate::network::fgtw::protocol::parse_fleet_req_vsf(packet) {
        // DEVICES FIRST (ferros, 2026-11-10): a fleet_req broadcast on the beacon port by a device on this link looking for its identity's devices; the UI answers it (LanFleetAsked).
        send_status_update(status_tx, StatusUpdate::LanFleetAsked { handle_proof, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey), src: src_addr }, event_proxy);
    } else if udp::parse_lan_discovery(packet, src_addr).is_none() && admit_lan_line() {
        crate::logf!("LAN: {} bytes from {} are neither a beacon nor a fleet ask", packet.len(), src_addr);
    }
}

/// The receive loop of a beacon socket, IPv4 and IPv6 alike. Everything already queued is taken before the task awaits again: at one datagram a wake the kernel's buffer filled during a burst and the rest were dropped.
async fn run_lan_listener(
    socket: crate::network::udp::UdpSocket,
    our_device_pk: [u8; 32],
    status_tx: SyncSender<StatusUpdate>,
    event_proxy: OptionalEventProxy,
) {
    // 64 KiB so a sync-record-laden datagram is never silently truncated (a short recv drops the tail → parse error → one-way presence).
    let mut buf = [0u8; 65536];
    loop {
        match socket.recv_from(&mut buf).await {
            Ok((len, src_addr)) => {
                handle_lan_datagram(&buf[..len], src_addr, &our_device_pk, &status_tx, &event_proxy);
                for _ in 0..LAN_DRAIN_BUDGET {
                    // WouldBlock is the queue drained; a real error comes back from the await above.
                    let Ok((len, src_addr)) = socket.try_recv_from(&mut buf) else { break };
                    handle_lan_datagram(&buf[..len], src_addr, &our_device_pk, &status_tx, &event_proxy);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
            }
            Err(e) => {
                crate::logf!("LAN: beacon socket recv error: {}", e);
                tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
            }
        }
    }
}

/// Most bytes of sync records one pong carries: a UDP datagram holds 65,507, and the rest of the pong (name, profile, release claim) needs room beside them.
const PONG_RECORD_BYTES: usize = 3 << 14;

/// The sync records one pong carries: all of them when they fit. A pong over the datagram limit is not sent at all, so the peer reads us as offline; past it, each pong takes a run from `start` (random per pong), and every conversation is in some pongs. Receivers act only on the records present.
fn records_for_pong(all: &[SyncRecord], start: usize) -> Vec<SyncRecord> {
    // Encoded size of one record, measured 2026-12-12: 250 bytes with one lane head, 95 more per further lane.
    let size = |r: &SyncRecord| 160 + 96 * r.lane_heads.len().max(1);
    if all.iter().map(size).sum::<usize>() <= PONG_RECORD_BYTES {
        return all.to_vec();
    }
    let mut room = PONG_RECORD_BYTES;
    all.iter()
        .cycle()
        .skip(start % all.len())
        .take(all.len())
        .take_while(|r| {
            let fits = size(r) <= room;
            if fits {
                room -= size(r);
            }
            fits
        })
        .cloned()
        .collect()
}

/// Main checker loop running in tokio
// `local_ip` feeds only the desktop TCP listener bind below — live on every target but Android (whose TCP fallback is cfg'd out), so the unused-variable lint is scoped there rather than renaming a genuinely-used parameter.
#[cfg_attr(target_os = "android", allow(unused_variables))]
async fn run_checker(
    std_socket: Arc<UdpSocket>,
    keypair: crate::network::fgtw::Keypair,
    our_pubkey: DevicePubkey,
    local_ip: Option<Ipv4Addr>,
    ping_rx: Receiver<PingRequest>,
    // NOTE: clutch_rx removed - legacy v1 CLUTCH no longer used
    message_rx: Receiver<MessageRequest>,
    ack_rx: Receiver<AckRequest>,
    avatar_request_rx: Receiver<AvatarRequestSend>,
    avatar_response_rx: Receiver<AvatarResponseSend>,
    history_rx: Receiver<HistorySendRequest>,
    pt_rx: Receiver<PTSendRequest>,
    offer_rx: Receiver<ClutchOfferRequest>,
    kem_response_rx: Receiver<ClutchKemResponseRequest>,
    complete_proof_rx: Receiver<ClutchCompleteRequest>,
    lan_broadcast_rx: Receiver<LanBroadcastRequest>,
    clear_pt_rx: Receiver<ClearPtSendsRequest>,
    status_tx: SyncSender<StatusUpdate>,
    contacts: ContactPubkeys,
    sync_records_provider: SyncRecordsProvider,
    pong_seal_keys: PongSealKeys,
    event_proxy: OptionalEventProxy,
    phonebook_req_rx: Receiver<SocketAddr>,
    peer_store: Arc<Mutex<crate::network::fgtw::PeerStore>>,
    needs_reflect: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    use crate::network::udp::UdpSocket as TokioUdpSocket;

    // Raw device pubkey for the LAN-discovery paths: stamped into our outgoing beacon and compared against incoming ones, so a device never learns its own looped-back beacon as a peer address ([u8; 32] is Copy — each spawned listener grabs its own).
    let our_device_pk: [u8; 32] = keypair.public.to_bytes();

    // THE RECEIVE BUFFER (2026-10-02): the kernel's default (a few hundred KB on Android) holds under a second of plaid media; a receive-loop stall past that is dropped frames.
    #[cfg(not(target_os = "ferros"))]
    grow_recv_buffer(&std_socket, "the main socket");
    let cloned = match std_socket.try_clone() {
        Ok(s) => s,
        Err(e) => {
            crate::logf!("Status: Failed to clone socket: {}", e);
            return;
        }
    };

    let socket = match TokioUdpSocket::from_std(cloned) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            crate::logf!("Status: Failed to convert to tokio socket: {}", e);
            return;
        }
    };

    // Start TCP listener for CLUTCH large payloads (same port as UDP) Try IPv6 first (dual-stack), fall back to IPv4 Skip on Android - tokio TcpListener has issues with accept() returning EINVAL
    #[cfg(not(any(target_os = "android", target_os = "ferros")))]
    let tcp_listener = {
        let udp_port = std_socket
            .local_addr()
            .map(|a| a.port())
            .unwrap_or(crate::PHOTON_PORT);
        // Try IPv6 dual-stack first (accepts both IPv4 and IPv6 on most systems)
        let tcp_addr_v6 = SocketAddr::new(
            std::net::IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED),
            udp_port,
        );
        match crate::platform::net::TcpListener::bind(tcp_addr_v6).await {
            Ok(listener) => {
                crate::logf!("Status: TCP listening on [::]:{}  (dual-stack)", udp_port);
                Some(listener)
            }
            Err(_) => {
                // Fall back to IPv4 only
                // No learned LAN address is a WILDCARD bind (0.0.0.0 = all interfaces) — the one place unspecified is a real meaning, stated here instead of minted upstream.
                let tcp_addr_v4 = SocketAddr::new(std::net::IpAddr::V4(local_ip.unwrap_or(Ipv4Addr::UNSPECIFIED)), udp_port);
                match crate::platform::net::TcpListener::bind(tcp_addr_v4).await {
                    Ok(listener) => {
                        crate::logf!("Status: TCP listening on {} (IPv4 only)", tcp_addr_v4);
                        Some(listener)
                    }
                    Err(e) => {
                        crate::logf!("Status: Failed to bind TCP: {}", e);
                        None
                    }
                }
            }
        }
    };

    let pending: Arc<Mutex<Vec<PendingPing>>> = Arc::new(Mutex::new(Vec::new()));

    // Outstanding hole-punch probes, shared with the receiver task: the main loop inserts on send (fired alongside the ping cycle), the receiver resolves on a matching PunchProbeAck → a validated direct path.
    let pending_probes: Arc<Mutex<crate::network::traverse::punch::PendingProbes>> = Arc::new(
        Mutex::new(crate::network::traverse::punch::PendingProbes::new()),
    );
    // THE ASKS WE HAVE OUT (security audit NET-06, NET-07): the provenance hashes of the phonebook requests and reflects this device sent and has not yet heard answered. An answer is taken only when it echoes one of these, so a recorded answer replayed later, or an answer to a question nobody asked, is noise. Bounded at OUTSTANDING_ASKS; the oldest gives way.
    let outstanding_asks: Arc<Mutex<Vec<[u8; 32]>>> = Arc::new(Mutex::new(Vec::new()));

    // Track consecutive failed pings per contact (hysteresis - don't flip offline on 1 lost packet)
    let failed_pings: Arc<Mutex<Vec<([u8; 32], u8)>>> = Arc::new(Mutex::new(Vec::new()));
    const OFFLINE_THRESHOLD: u8 = 3;

    // PT manager for large transfers - shared with receiver task
    let pt: Arc<Mutex<PTManager>> = Arc::new(Mutex::new(PTManager::new(keypair.clone())));

    let socket_recv = socket.clone();
    let pending_recv = pending.clone();
    let pending_probes_recv = pending_probes.clone();
    let outstanding_asks_recv = outstanding_asks.clone();
    let our_pubkey_recv = our_pubkey.clone();
    let keypair_recv = keypair.clone();
    let status_tx_recv = status_tx.clone();
    let contacts_recv = contacts.clone();
    let sync_records_recv = sync_records_provider.clone();
    // The receiver task builds pongs answering pings and opens pong answers; the SEND loop now also needs the map for the boot ANNOUNCE (the unsolicited pong beside the first ping — see PingRequest::announce), so it clones instead of moving.
    let pong_seal_keys_recv = pong_seal_keys.clone();
    let event_proxy_recv = event_proxy.clone();
    let pt_recv = pt.clone();
    let failed_pings_recv = failed_pings.clone();
    let peer_store_recv = peer_store.clone();

    // Spawn multicast listener for LAN peer discovery Multicast is more reliable than broadcast across different network configurations
    {
        let status_tx_mcast = status_tx.clone();
        let event_proxy_mcast = event_proxy.clone();
        tokio::spawn(async move {
            // Photon-specific multicast group in administratively scoped range (239.x.x.x) Address derived from random entropy: 0x68C790 -> 239.104.199.144
            let multicast_addr: Ipv4Addr = Ipv4Addr::new(239, 104, 199, 144);
            let multicast_port = crate::MULTICAST_PORT;

            // Create socket bound to multicast port
            let socket = match UdpSocket::bind(format!("0.0.0.0:{}", multicast_port)) {
                Ok(s) => s,
                Err(e) => {
                    crate::logf!("LAN: Could not bind multicast socket: {}", e);
                    return;
                }
            };

            // Enable broadcast receive (for subnet broadcast fallback)
            crate::log_err!(socket.set_broadcast(true), "LAN: enable broadcast receive");
            #[cfg(not(target_os = "ferros"))]
            grow_recv_buffer(&socket, "a beacon socket");

            // Join the group on the default interface AND on every IPv4 interface by its own address: the default alone is the route's choice, which on Windows is often a virtual adapter (Hyper-V, WSL, a VPN), so a beacon on the real network was never heard (2026-11-28).
            // A join that fails is said and the listener stays: the socket still hears subnet broadcasts, and returning here left a phone on mobile data deaf to the LAN for the whole session (the same day: "No such device").
            let mut joined = 0usize;
            match socket.join_multicast_v4(&multicast_addr, &Ipv4Addr::UNSPECIFIED) {
                Ok(()) => joined += 1,
                Err(e) => crate::logf!("LAN: could not join the multicast group on the default interface: {}", e),
            }
            for own in udp::own_interface_addrs() {
                if let std::net::IpAddr::V4(ip) = own.ip {
                    match socket.join_multicast_v4(&multicast_addr, &ip) {
                        Ok(()) => joined += 1,
                        // The default interface's address is already joined above: that one answers "in use", which is no failure.
                        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {}
                        Err(e) => crate::logf!("LAN: could not join the multicast group on {}: {}", ip, e),
                    }
                }
            }
            crate::logf!("LAN: multicast group joined on {} interface(s); subnet broadcasts are heard either way", joined);

            // Set non-blocking for async
            if let Err(e) = socket.set_nonblocking(true) {
                crate::logf!("LAN: Failed to set non-blocking: {}", e);
                return;
            }

            // Convert to tokio socket
            let socket = match crate::network::udp::UdpSocket::from_std(socket) {
                Ok(s) => s,
                Err(e) => {
                    crate::logf!("LAN: Failed to convert socket: {}", e);
                    return;
                }
            };

            crate::logf!(
                "LAN: Multicast listener on {}:{}",
                multicast_addr,
                multicast_port
            );

            run_lan_listener(socket, our_device_pk, status_tx_mcast, event_proxy_mcast).await;
        });
    }

    // Spawn IPv6 multicast listener for LAN peer discovery
    {
        let status_tx_mcast6 = status_tx.clone();
        let event_proxy_mcast6 = event_proxy.clone();
        tokio::spawn(async move {
            // IPv6 multicast group: ff02::68c7:9014 (link-local scope with our random bytes)
            let multicast_addr: std::net::Ipv6Addr =
                std::net::Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0x68c7, 0x9014);
            let multicast_port = crate::MULTICAST_PORT;

            // Create IPv6-only socket using libc to set IPV6_V6ONLY before binding This prevents dual-stack conflict with the IPv4 multicast socket on same port
            #[cfg(unix)]
            let socket = {
                use std::os::unix::io::FromRawFd;

                let fd = unsafe { libc::socket(libc::AF_INET6, libc::SOCK_DGRAM, 0) };
                if fd < 0 {
                    crate::log("LAN: Could not create IPv6 socket");
                    return;
                }

                // Set IPV6_V6ONLY so this socket only binds IPv6, not dual-stack
                let v6only: libc::c_int = 1;
                let ret = unsafe {
                    libc::setsockopt(
                        fd,
                        libc::IPPROTO_IPV6,
                        libc::IPV6_V6ONLY,
                        &v6only as *const _ as *const libc::c_void,
                        std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                    )
                };
                if ret < 0 {
                    crate::log("LAN: Could not set IPV6_V6ONLY");
                    unsafe { libc::close(fd) };
                    return;
                }

                // Set SO_REUSEADDR for multicast
                let reuseaddr: libc::c_int = 1;
                unsafe {
                    libc::setsockopt(
                        fd,
                        libc::SOL_SOCKET,
                        libc::SO_REUSEADDR,
                        &reuseaddr as *const _ as *const libc::c_void,
                        std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                    )
                };

                // Bind to [::]:port
                #[cfg(target_os = "macos")]
                let addr = libc::sockaddr_in6 {
                    sin6_len: std::mem::size_of::<libc::sockaddr_in6>() as u8,
                    sin6_family: libc::AF_INET6 as u8,
                    sin6_port: multicast_port.to_be(),
                    sin6_flowinfo: 0,
                    sin6_addr: libc::in6_addr { s6_addr: [0u8; 16] },
                    sin6_scope_id: 0,
                };
                #[cfg(not(target_os = "macos"))]
                let addr = libc::sockaddr_in6 {
                    sin6_family: libc::AF_INET6 as u16,
                    sin6_port: multicast_port.to_be(),
                    sin6_flowinfo: 0,
                    sin6_addr: libc::in6_addr { s6_addr: [0u8; 16] },
                    sin6_scope_id: 0,
                };
                let ret = unsafe {
                    libc::bind(
                        fd,
                        &addr as *const _ as *const libc::sockaddr,
                        std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                    )
                };
                if ret < 0 {
                    let err = std::io::Error::last_os_error();
                    crate::logf!("LAN: Could not bind IPv6 multicast socket: {}", err);
                    unsafe { libc::close(fd) };
                    return;
                }

                unsafe { std::net::UdpSocket::from_raw_fd(fd) }
            };

            #[cfg(not(unix))]
            let socket = match UdpSocket::bind(format!("[::]:{}", multicast_port)) {
                Ok(s) => s,
                Err(e) => {
                    crate::logf!("LAN: Could not bind IPv6 multicast socket: {}", e);
                    return;
                }
            };

            #[cfg(not(target_os = "ferros"))]
            grow_recv_buffer(&socket, "a beacon socket");

            // The link-local group is per interface: joined on every interface that carries IPv6 (one join on interface 0 reached one interface, 2026-11-29), the default interface alone when none is listed.
            let mut joined = 0usize;
            for index in udp::interface_indices() {
                match socket.join_multicast_v6(&multicast_addr, index) {
                    Ok(()) => joined += 1,
                    Err(e) => crate::logf!("LAN: IPv6 multicast join on interface {} refused: {}", index, e),
                }
            }
            if joined == 0 {
                if let Err(e) = socket.join_multicast_v6(&multicast_addr, 0) {
                    crate::logf!("LAN: Failed to join IPv6 multicast group: {}", e);
                    return;
                }
                joined = 1;
            }
            crate::logf!("LAN: IPv6 multicast group joined on {} interface(s)", joined);

            if let Err(e) = socket.set_nonblocking(true) {
                crate::logf!("LAN: Failed to set non-blocking: {}", e);
                return;
            }

            let socket = match crate::network::udp::UdpSocket::from_std(socket) {
                Ok(s) => s,
                Err(e) => {
                    crate::logf!("LAN: Failed to convert IPv6 socket: {}", e);
                    return;
                }
            };

            crate::logf!(
                "LAN: IPv6 multicast listener on [{}]:{}",
                multicast_addr,
                multicast_port
            );

            run_lan_listener(socket, our_device_pk, status_tx_mcast6, event_proxy_mcast6).await;
        });
    }

    // Each injected frame carries where it came from: the relay pipe hands `RELAY_ADDR`, a PT transfer no PT arm claimed hands its real sender, a TCP fallback delivery hands `RELAY_ADDR`.
    let (inject_tx, mut inject_rx) = tokio::sync::mpsc::channel::<(Vec<u8>, SocketAddr)>(64);

    // The TCP fallback's receiver: PT sends a payload whole over TCP when its SPEC goes unacked (pt/mod.rs), any kind of frame, and each one goes into the receive loop as if it had arrived there, so every arm and the stranger gate apply to it.
    // Each connection reads on a task of its own under a timeout, capped at a PT transfer's own bound; the frame is injected as `RELAY_ADDR`, never the sender's ephemeral TCP port, which nothing may answer or adopt (2026-11-26: CLUTCH alone was parsed here, everything else dropped, and the read ran on a std stream left non-blocking).
    #[cfg(not(any(target_os = "android", target_os = "ferros")))]
    if let Some(listener) = tcp_listener {
        let inject_tcp = inject_tx.clone();
        tokio::spawn(async move {
            crate::log("Status: TCP receiver task started");
            loop {
                // Async accept - sleeps until connection arrives (no polling)
                match listener.accept().await {
                    Ok((mut stream, src_addr)) => {
                        let inject = inject_tcp.clone();
                        tokio::spawn(async move {
                            let read = crate::network::tcp::recv_async(&mut stream, crate::network::pt::PTSpec::MAX_TOTAL as usize);
                            match tokio::time::timeout(TCP_FALLBACK_READ, read).await {
                                Ok(Ok(data)) => {
                                    crate::logf!("Status: Received {} bytes via TCP from {}", data.len(), src_addr);
                                    crate::log_err!(inject.send((data, RELAY_ADDR)).await, "Status: a TCP delivery into the receive loop");
                                }
                                Ok(Err(e)) => crate::logf!("Status: TCP recv error from {}: {}", src_addr, e),
                                Err(_) => crate::logf!("Status: TCP delivery from {} did not finish in {} s — dropped", src_addr, TCP_FALLBACK_READ.as_secs()),
                            }
                        });
                    }
                    Err(e) => {
                        crate::logf!("Status: TCP accept error: {}", e);
                    }
                }
            }
        });
    }

    // The RELAY PIPE inject channel. Frames that arrive over the live WebSocket pipe are pushed here and the receiver task's select! pulls them out AS IF they'd arrived on the UDP socket, tagged RELAY_ADDR.
    // That means the ENTIRE existing dispatch — PT DATA, ping/pong presence, chat, acks, CLUTCH — runs on relayed bytes with zero bespoke per-message-type handling. A generous bound so a burst (a 548 KB CLUTCH offer arrives as one frame) never blocks the WS reader.
    // VOICE MEDIA egress (docs/waves.md): the engine's packets must leave from THIS socket — the port the peer's NAT already knows — so a dedicated awaited forwarder lives here (the polled request queues would add tens of ms; media gets its own task like the relay pipe).
    {
        let (media_tx, mut media_rx) =
            tokio::sync::mpsc::unbounded_channel::<(Vec<u8>, SocketAddr, crate::wave::MediaKind)>();
        crate::wave::install_media_tx(media_tx);
        let media_socket = socket_recv.clone();
        tokio::spawn(async move {
            while let Some((bytes, addr, kind)) = media_rx.recv().await {
                // On ferros a wave's packets ride WiFi's voice queue and a beam's its video queue: the socket's ring carries the class to ip, which marks them EF or AF41 (docs/ferros-media.md "Network").
                #[cfg(target_os = "ferros")]
                {
                    use crate::platform::ferros_ring::{CLASS_VIDEO, CLASS_VOICE};
                    let class = match kind {
                        crate::wave::MediaKind::Voice => CLASS_VOICE,
                        crate::wave::MediaKind::Video => CLASS_VIDEO,
                    };
                    crate::log_err!(media_socket.send_to_class(&bytes, addr, class).await, "UDP media send to {}", addr);
                }
                #[cfg(not(target_os = "ferros"))]
                {
                    let _ = kind;
                    udp::send(&media_socket, &bytes, addr).await;
                }
            }
        });
    }

    // Spawn RELAY PIPE task — the live bridge for peers with NO direct path (asymmetric reachability: one end IPv6-only, the other IPv4-only). fgtw.org is dual-stack, so both reach it. We hold ONE WebSocket open to our own device's PipeHub (keyed by our device key); a sender's signed `relay` request is forwarded straight down it by the worker — no polling, no store-and-forward, no R2. Every frame received is fed into the inject channel, so it rides the receiver task's real dispatch tagged RELAY_ADDR (the app skips address-learning + marks reached_via_relay). Trust is applied downstream exactly as for a UDP packet (each parser verifies the signature; CLUTCH handlers gate on fold-respecting knows_device). This carries the WHOLE data plane, not just the ceremony — presence and chat ride it too.
    // Runs on EVERY platform including Android, which is the whole reason the relay exists: the peers that need it are on Android. tokio-tungstenite is not target-gated in Cargo and ring/rustls cross-compile under the NDK (the same precedent that un-gated nunc), and this runs in the JNI network runtime too. If a device build ever fails to hold the WS over cellular, that's the thing to chase — not a reason to gate it off, which would strand the exact peers it serves.
    #[cfg(not(target_os = "ferros"))]
    #[cfg(not(target_os = "ferros"))]
    {
        let our_dev_hex = hex::encode(our_device_pk);
        let inject_tx_pipe = inject_tx.clone();
        // Our device key answers the seed's challenge on every fresh pipe; the signature runs here on the network runtime, never the UI thread.
        let pipe_keypair = keypair.clone();
        tokio::spawn(async move {
            use futures::StreamExt;
            use tokio_tungstenite::tungstenite::Message;
            let url = crate::network::http::seed_pipe_url(&our_dev_hex);
            crate::logf!(
                "PIPE: relay pipe task started (dev {}...)",
                &our_dev_hex[..8]
            );
            // The socket itself refuses a message past the relay frame limit (security audit NET-09): tungstenite's default is 64 MiB a message, and any registered device may post an envelope for any pipe.
            let ws_config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
                .max_message_size(Some(crate::network::fgtw::relay::RELAY_FRAME_LIMIT))
                .max_frame_size(Some(crate::network::fgtw::relay::RELAY_FRAME_LIMIT));
            loop {
                match tokio_tungstenite::connect_async_with_config(&url, Some(ws_config), false).await {
                    Ok((ws_stream, _)) => {
                        crate::log("PIPE: connected — relay is a live socket now");
                        crate::network::wfd::set_relay_reachable(true);
                        // KEEPALIVE, because a dead pipe is SILENT: dropping the write half meant no client ping ever went out, so a NAT idle-drop or a sleep/wake killed the TCP underneath and `read.next()` blocked forever — one desktop sat 52 minutes "relay: recipient offline" to every peer while believing it was connected (live fleet, 2026-08-05). A ping every 45s keeps carrier NAT mappings warm (cellular drops idle TCP in minutes); 120s of total silence (pongs count) declares the socket dead and reconnects.
                        let (mut write, mut read) = ws_stream.split();
                        let mut last_inbound = tokio::time::Instant::now();
                        let mut ping_tick =
                            tokio::time::interval(std::time::Duration::from_secs(45));
                        ping_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                        loop {
                            let msg = tokio::select! {
                                m = read.next() => match m {
                                    Some(m) => m,
                                    None => break,
                                },
                                _ = ping_tick.tick() => {
                                    use futures::SinkExt;
                                    if last_inbound.elapsed() >= std::time::Duration::from_secs(120) {
                                        crate::log("PIPE: silent past the liveness window — reconnecting");
                                        break;
                                    }
                                    if write.send(Message::Ping(Default::default())).await.is_err() {
                                        crate::log("PIPE: ping write failed — reconnecting");
                                        break;
                                    }
                                    continue;
                                }
                            };
                            last_inbound = tokio::time::Instant::now();
                            match msg {
                                // The seed's liveness probe is an empty frame: nothing to read.
                                Ok(Message::Binary(data)) if data.is_empty() => {}
                                // The seed's challenge, its first frame on a fresh pipe: the pipe carries nothing for us until our device key answers it (fgtw::pipe's open handshake).
                                Ok(Message::Binary(data)) if let Some(answer) = crate::network::fgtw::relay::pipe_answer(&data, &pipe_keypair) => {
                                    use futures::SinkExt;
                                    match answer {
                                        Ok(answer) => {
                                            if write.send(Message::Binary(answer.into())).await.is_err() {
                                                crate::log("PIPE: answer write failed — reconnecting");
                                                break;
                                            }
                                            crate::log("PIPE: answered the seed's challenge with our device key");
                                        }
                                        Err(e) => crate::logf!("PIPE: seed challenge not answered: {}", e),
                                    }
                                }
                                Ok(Message::Binary(data)) => {
                                    // Peel the authenticated relay envelope the worker now forwards intact. The envelope's presence + valid sender signature IS the domain separator: a frame off the pipe is KNOWN-relayed from device X, ground truth in the bytes, not the RELAY_ADDR sentinel. Inject only the inner payload — it's byte-identical to a direct message, so the dispatch below is untouched.
                                    match crate::network::fgtw::relay::peel_relay_envelope(&data) {
                                        Some((sender_key, inner)) => {
                                            crate::logf!("PIPE: ← {}B envelope from {} → {}B inner (injecting)", data.len(), hex::encode(&sender_key[..4]), inner.len());
                                            // Its pipe is open: a relay send to it is worth trying again.
                                            crate::network::fgtw::relay::note_alive(&sender_key);
                                            // BOUNDED WAIT, never a silent wedge (field 2026-09-15, the no-ring dial): a full inject channel behind a slow dispatcher blocked this send().await forever — reads, keepalives and the liveness window all froze with it, and the pipe sat dead with no log line while the relay kept reporting delivered. Relay frames are datagram-class (senders re-fire); five seconds of backpressure drops the frame LOUDLY and keeps the pipe breathing.
                                            match tokio::time::timeout(std::time::Duration::from_secs(5), inject_tx_pipe.send((inner, RELAY_ADDR))).await {
                                                Ok(Ok(())) => {}
                                                Ok(Err(_)) => {
                                                    // Receiver task gone — the whole status task is tearing down.
                                                    return;
                                                }
                                                Err(_) => {
                                                    crate::logf!("PIPE: inject backpressure — dispatcher hasn't drained in 5s, {}B frame from {} dropped", data.len(), hex::encode(&sender_key[..4]));
                                                }
                                            }
                                        }
                                        None => {
                                            crate::logf!("PIPE: ← {}B dropped — not a valid signed relay envelope", data.len());
                                        }
                                    }
                                }
                                Ok(Message::Close(_)) => {
                                    crate::log("PIPE: server closed");
                                    break;
                                }
                                Ok(_) => {} // text/ping/pong — tungstenite auto-pongs
                                Err(e) => {
                                    crate::logf!("PIPE: read error: {}", e);
                                    break;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        crate::logf!("PIPE: connect failed: {} — retrying", e);
                    }
                }
                // Either arm landing here means the pipe is down — feed the WFD stranded edge until the next successful connect.
                crate::network::wfd::set_relay_reachable(false);
                // Reconnect: hold the pipe open for the life of the session so a relay-only peer stays reachable.
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
    }

    // ferros: the same pipe over a plain `ws://` socket on port 80 (platform/ferros_ws.rs), read on a thread of its own since every wait there is a call the ip server holds.
    // The same handshake, the same envelopes and the same inject channel as above; the keepalive is the wait itself running out.
    #[cfg(target_os = "ferros")]
    {
        use crate::platform::ferros_ws::{Heard, Socket};
        let our_dev_hex = hex::encode(our_device_pk);
        let inject_tx_pipe = inject_tx.clone();
        let pipe_keypair = keypair.clone();
        let rt = tokio::runtime::Handle::current();
        let spawned = std::thread::Builder::new().name("relay-pipe".into()).spawn(move || {
            let path = format!("/pipe?dev={our_dev_hex}");
            crate::logf!("PIPE: relay pipe task started (dev {}...), a plain socket on port 80", &our_dev_hex[..8]);
            // Opens that failed in a row: the wait before the next doubles with each, from 4 s to 256 s, and a network edge ends it at once.
            let mut failures: u32 = 0;
            loop {
                let generation = crate::platform::ferros_net::network_generation();
                match Socket::open(crate::network::http::SEED_HOST, 80, &path, crate::network::fgtw::relay::RELAY_FRAME_LIMIT) {
                    Ok(mut ws) => {
                        crate::log("PIPE: connected — relay is a live socket now");
                        crate::network::wfd::set_relay_reachable(true);
                        failures = 0;
                        let mut last_inbound = std::time::Instant::now();
                        loop {
                            // 45 s a wait, as the other platforms ping; a wait that runs out is the keepalive's tick.
                            let data = match ws.hear(45) {
                                Ok(Heard::Message(data)) => data,
                                Ok(Heard::Alive) => {
                                    last_inbound = std::time::Instant::now();
                                    continue;
                                }
                                Ok(Heard::Quiet) => {
                                    if last_inbound.elapsed() >= std::time::Duration::from_secs(120) {
                                        crate::log("PIPE: silent past the liveness window — reconnecting");
                                        break;
                                    }
                                    if let Err(e) = ws.ping() {
                                        crate::logf!("PIPE: ping write failed ({}) — reconnecting", e);
                                        break;
                                    }
                                    continue;
                                }
                                Ok(Heard::Closed) => {
                                    crate::log("PIPE: server closed");
                                    break;
                                }
                                Err(e) => {
                                    crate::logf!("PIPE: read error: {}", e);
                                    break;
                                }
                            };
                            last_inbound = std::time::Instant::now();
                            // The seed's liveness probe is an empty frame: nothing to read.
                            if data.is_empty() {
                                continue;
                            }
                            if let Some(answer) = crate::network::fgtw::relay::pipe_answer(&data, &pipe_keypair) {
                                match answer {
                                    Ok(answer) => {
                                        if let Err(e) = ws.send_binary(&answer) {
                                            crate::logf!("PIPE: answer write failed ({}) — reconnecting", e);
                                            break;
                                        }
                                        crate::log("PIPE: answered the seed's challenge with our device key");
                                    }
                                    Err(e) => crate::logf!("PIPE: seed challenge not answered: {}", e),
                                }
                                continue;
                            }
                            match crate::network::fgtw::relay::peel_relay_envelope(&data) {
                                Some((sender_key, inner)) => {
                                    crate::logf!("PIPE: ← {}B envelope from {} → {}B inner (injecting)", data.len(), hex::encode(&sender_key[..4]), inner.len());
                                    crate::network::fgtw::relay::note_alive(&sender_key);
                                    // The bounded wait of the other platforms: a dispatcher that has not drained in 5 s costs this frame, never the pipe.
                                    match inject_from_thread(&rt, &inject_tx_pipe, (inner, RELAY_ADDR)) {
                                        Some(true) => {}
                                        // The receiver is gone: the whole status task is ending.
                                        None => return,
                                        Some(false) => crate::logf!("PIPE: inject backpressure — dispatcher hasn't drained in 5s, {}B frame from {} dropped", data.len(), hex::encode(&sender_key[..4])),
                                    }
                                }
                                None => crate::logf!("PIPE: ← {}B dropped — not a valid signed relay envelope", data.len()),
                            }
                        }
                    }
                    Err(e) => {
                        failures += 1;
                        crate::logf!("PIPE: connect failed: {} — the next try at a network edge, or in {} s", e, 1u64 << (failures + 2).min(8));
                    }
                }
                crate::network::wfd::set_relay_reachable(false);
                // No polling (the ferros owner, 2026-11-10): the pipe is opened again on the network's edge (a route come or gone, the ip server's flags). The deadline beside it is for the one thing no edge tells, fgtw.org itself coming back: 4 s after a pipe that was up, doubling with each failed open to 256 s.
                // WHY the min: the shift's amount must stay under the counter's width, and past 2^8 seconds the wait stops growing.
                crate::platform::ferros_net::wait_network_edge(generation, Duration::from_secs(1u64 << (failures + 2).min(8)));
            }
        });
        crate::log_err!(spawned.map(|_| ()), "the relay pipe's thread");
    }

    // The receive loop's own way back into itself: a PT transfer that no PT arm claims is dispatched again as the datagram it is, so every frame kind the UDP path knows works at any size (2026-11-08).
    let inject_tx_pt = inject_tx.clone();

    // Spawn UDP receiver task
    tokio::spawn(async move {
        crate::log("Status: Receiver task started, waiting for UDP packets...");
        // 64 KiB RX buffer: a pong laden with per-conversation sync records exceeds 2 KiB and a short recv silently truncated it → parse error → one-way presence (a peer never saw the other).
        let mut buf = [0u8; 65536];
        // This node's own reflexive (public) address, learned from peer-echoed reflection (pong `observed_addr` + `ReflectResponse`). Local to the long-lived receiver task; each adoption change is pushed to the app as `StatusUpdate::ReflexiveLearned`.
        let mut reflexive = crate::network::traverse::reflexive::ReflexiveState::new();
        // Ingress twin-collapse for chat frames: the SAME frame routinely arrives twice within milliseconds (direct UDP + relay pipe, or LAN + WAN race) and both copies queue toward the UI. The durable rarangi-row dedup catches reprocessing, but collapsing twins HERE cuts the redundant queue traffic and re-ACK spam at the source. TIME-bounded, never count-bounded: only twins inside a short window are collapsed, so a genuine later retransmit (sender's ACK was lost) still reaches the UI's re-ACK path.
        // 2s, deliberately TIGHT. A genuine dual-path twin (direct + relay copies of one send) lands within milliseconds; a same-ciphertext frame seconds later is the sender's RETRANSMIT ladder, and the app layer NEEDS those — they carry the re-ACK-from-storage heal for a lost ACK and the repeat-evidence the garbage-decrypt fork detector counts. At 10s the collapse ate the entire early ladder: a forked chain garbage-decrypted ONCE, the streak froze at 1, no repair ever fired, and the sender's ACK stayed stuck forever (live pair, desktop→phone, 2026-08-02).
        const CHAT_TWIN_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);
        let mut recent_chat_frames: Vec<(([u8; 8], i64, [u8; 8]), std::time::Instant)> = Vec::new();
        // Devices whose sealed pong tail we could not open (no key seeded yet, or a stale key across their re-attest) — logged ONCE per device, not per pong: pongs arrive every cycle and a still-loading key map would otherwise spam a line every few seconds. An entry clears on the first successful open, so a key change that breaks again re-logs.
        let mut pong_open_failed: Vec<[u8; 32]> = Vec::new();
        // The unknown-device ping BREADCRUMB's dedup (the Jon-incident diagnosability fix): this drop used to be a bare `continue` — permanently invisible on both sides. Once per device, CAPPED drop-oldest because it fires pre-signature-verify on attacker-choosable pubkeys (unlike pong_open_failed, which only grows for keyed contacts).
        let mut unknown_ping_logged: Vec<[u8; 32]> = Vec::new();
        let mut stale_ping_logged: Vec<[u8; 32]> = Vec::new();
        // Probe-REFLECTION rate cap: at most one reverse probe per device per minute. Reflection is how the side with NO working candidates ever validates its own direction (see the PunchProbe arm); the cap keeps two reflecting peers from probe ping-pong, and validation quiets both sides naturally (a validated side probes only its validated remote as keepalive).
        let mut reverse_probed: Vec<([u8; 32], std::time::Instant)> = Vec::new();
        // THE LOOP'S OWN CLOCK (2026-10-02, the Emma wave: 30% of her media lost on a LAN while this loop handled a burst of transfer packets): media is dispatched first, but a datagram this loop is still handling is one the socket queues the next behind — the time from one receive to the next receive IS the time media waited. Anything past 20 ms is named with what it was handling.
        let mut handling: Option<(std::time::Instant, &'static str)> = None;
        // RELAY-COORDINATED OPEN rate cap: one burst per device per 10 s (the presence cadence). A ping that reaches us over the relay is the "punch now" nudge the audit found missing (2026-09-17, Jon's Mac ↔ Nick's phone: both sides punched on their own presence cycles, never inside each other's NAT window) — the pinger fired its probes at our candidates the instant before this frame left, so its NAT holds a fresh mapping toward us RIGHT NOW; our probes at its published candidates land inside that window instead of ~10 s later on our own cycle.
        let mut relay_nudged: Vec<([u8; 32], std::time::Instant)> = Vec::new();
        loop {
            if let Some((since, kind)) = handling.take() {
                let spent = since.elapsed();
                if spent.as_millis() >= 20 {
                    crate::logf!("RECV: the receive loop was away {} ms handling a {} datagram — media behind it waited that long", spent.as_millis(), kind);
                }
            }
            // Take the next datagram from EITHER the real UDP socket OR the relay pipe. A pipe frame is handed `RELAY_ADDR` as its source, so everything below this line — the entire ~900-line dispatch — cannot tell a relayed message from a directly-received one, except that RELAY_ADDR tells the app to skip address-learning and mark reached_via_relay. This is the whole reason the pipe is one select! arm and not a parallel dispatch: presence, chat, acks and CLUTCH all reuse the proven receive path.
            // A UDP datagram lands in the fixed 64 KiB `buf`; an injected pipe frame is held in `injected_holder` (owned Vec) because it can be a whole ~548 KB CLUTCH offer — FAR larger than `buf`. Copying it into `buf` truncated it to 64 KiB and the offer never parsed ("Not enough data"), which is why the ceremony stalled over the relay: the offer was injected but chopped to 12% of itself. `msg_bytes` points at whichever holds this iteration's frame.
            let mut injected_holder: Option<Vec<u8>> = None;
            let recv_result: std::io::Result<(usize, SocketAddr)> = tokio::select! {
                r = socket_recv.recv_from(&mut buf) => r,
                injected = inject_rx.recv() => match injected {
                    Some((bytes, from)) => {
                        let n = bytes.len();
                        injected_holder = Some(bytes);
                        Ok((n, from))
                    }
                    None => {
                        // Pipe task dropped its sender — never expected while the session lives; keep serving UDP.
                        continue;
                    }
                },
            };
            match recv_result {
                Ok((len, src_addr)) => {
                    let msg_bytes: &[u8] = match &injected_holder {
                        Some(v) => &v[..len],
                        None => &buf[..len],
                    };

                    handling = Some((
                        std::time::Instant::now(),
                        match msg_bytes.first() {
                            _ if crate::wave::packet::is_media_packet(msg_bytes) => "media",
                            _ if crate::wave::signal::is_express_frame(msg_bytes) => "express",
                            Some(b'd') => "transfer data",
                            Some(b'R') => "vsf",
                            Some(_) if src_addr == RELAY_ADDR => "relay",
                            _ => "other",
                        },
                    ));
                    // VOICE MEDIA FAST PATH (docs/waves.md): one-byte high-ASCII magic check BEFORE the entire parse ladder (every other frame leads with plain ASCII: VSF 'R', PT lowercase) — 50 packets/second must not pay for trial parsing, PT acks, or StatusUpdates. Matches route raw to the wave engine's sink; with no live wave they silently drop (also the correct fate for post-hangup stragglers). The magic collides with nothing here: VSF opens "RÅ<", PT DATA opens with a lowercase stream id.
                    if crate::wave::packet::is_media_packet(msg_bytes) {
                        crate::wave::deliver_media(msg_bytes, src_addr);
                        continue;
                    }
                    // EXPRESS WAVE SIGNALS (signal.rs): same fast-path treatment as media — the sealed out-of-band offer/answer copy that beats the ordered lane. Parked raw; the UI tick trial-opens against its friendship keys.
                    if crate::wave::signal::is_express_frame(msg_bytes) {
                        crate::wave::deliver_express(msg_bytes, src_addr);
                        continue;
                    }
                    // The revival edge for an address PT marked dead (`PTManager::heard_from`): whatever this datagram is, its source answers again.
                    // A relayed frame names no address of the sender's, so it revives nothing.
                    if src_addr != RELAY_ADDR {
                        pt_recv.lock().unwrap().heard_from(src_addr);
                    }

                    // Check for PT DATA packets first (start with 'd') NOTE: Individual DATA packets not logged - only completion/failure
                    if is_pt_data(msg_bytes) {
                        if let Some(data) = PTData::from_bytes(msg_bytes) {
                            // Handle data and collect responses (must drop lock before await)
                            let (ack_bytes, complete_bytes, received_data, inbound_stats) = {
                                // Capture the stream BEFORE `data` is moved into handle_data: completion + drain are stream-scoped so concurrent transfers from the same peer (CLUTCH offer + KEM response) don't get cross-wired and silently dropped.
                                let stream_id = data.stream_id;
                                let mut pt_mgr = pt_recv.lock().unwrap();
                                let ack = pt_mgr.handle_data(src_addr, data, crate::network::pt_now());
                                let complete = pt_mgr.check_inbound_complete(src_addr, stream_id);
                                let stats = pt_mgr.inbound_stats(&src_addr, crate::network::pt_now());
                                let data = if complete.is_some() {
                                    pt_mgr.take_inbound_data(src_addr, stream_id)
                                } else {
                                    None
                                };
                                (ack, complete, data, stats)
                            };
                            // Now send responses (lock is dropped)
                            if let Some(ack) = ack_bytes {
                                udp::send(&socket_recv, &ack, src_addr).await;
                            }
                            // The relay copies the manager owes (a duplicate chunk's ACK, a lost COMPLETE answered again): posted off this loop.
                            post_relay_owed(&pt_recv);
                            if let Some(complete) = complete_bytes {
                                udp::send(&socket_recv, &complete, src_addr).await;
                                if let Some(data) = received_data {
                                    // Log utilization summary
                                    if let Some((packets, bytes, duplicates, duration_ms)) =
                                        inbound_stats
                                    {
                                        let total_recv = packets + duplicates;
                                        let utilization = if total_recv > 0 {
                                            (packets as f64 / total_recv as f64) * 100.0
                                        } else {
                                            100.0
                                        };
                                        let thruput_kbps = if duration_ms > 0 {
                                            (bytes as f64 * 8.0) / (duration_ms as f64)
                                        } else {
                                            0.0
                                        };
                                        let thruput_str = if thruput_kbps >= 1000.0 {
                                            format!("{:.1} Mbps", thruput_kbps / 1000.0)
                                        } else {
                                            format!("{:.0} kbps", thruput_kbps)
                                        };
                                        crate::logf!("PT: ← {} OK | {} | {:.1}s | {} pkts | {:.0}% util ({} dups)", src_addr, thruput_str, duration_ms as f64 / 1000.0, packets, utilization, duplicates);
                                    } else {
                                        crate::logf!(
                                            "PT: ← {} OK | {} bytes",
                                            src_addr,
                                            data.len()
                                        );
                                    }

                                    // Inspect completed PT data via the OPT-IN inspector (PHOTON_INSPECT=net). This call site predated the opt-in gate and dumped a full coloured tree for EVERY completed PT transfer — 200 trees in one 35-minute field log during a page storm, exactly the volume problem the gate exists for (16 MiB self-trim eating whole sessions).
                                    #[cfg(feature = "development")]
                                    {
                                        let msg = crate::network::inspect::vsf_inspect(
                                            &data,
                                            "PT",
                                            "RX",
                                            &src_addr.to_string(),
                                        );
                                        if !msg.is_empty() {
                                            crate::log(&msg);
                                        }
                                    }

                                    // Parse PT data as CLUTCH message and emit appropriate event
                                    use crate::network::fgtw::protocol::{
                                        parse_clutch_complete_vsf_without_recipient_check,
                                        parse_clutch_kem_response_vsf_without_recipient_check,
                                        parse_clutch_offer_vsf_without_recipient_check,
                                    };

                                    // Helper to check if sender is a known contact (defense-in-depth) Note: PT SPEC validation should have already rejected unknown senders
                                    let is_known_sender_pt = |pubkey_bytes: &[u8; 32]| -> bool {
                                        let sender = DevicePubkey::from_bytes(*pubkey_bytes);
                                        let contact_list = contacts_recv.lock().unwrap();
                                        contact_list.iter().any(|p| *p == sender)
                                    };

                                    // Trust gate BEFORE the ~500KB CLUTCH section parse: the signer pubkey is a cheap header extraction (no section walk), so an untrusted sender is dropped before we parse their payload. The per-message checks below remain as defence-in-depth.
                                    if let Ok(signer) =
                                        vsf::verification::extract_signer_pubkey(&data)
                                    {
                                        // A molecule member we never friended passes this gate too (its file frames are admitted below by the conversation they name); every other arm still asks for a contact.
                                        // A device vouched for on this network passes too: its request or chain meets the stranger gate when it is dispatched again below.
                                        if !is_known_sender_pt(&signer) && !molecule_member_device(&signer) && lan_admitted_max(&signer).is_none() {
                                            crate::logf!("PT: CLUTCH message REJECTED before parse - sender not in contacts (pubkey: {})", hex::encode(&signer[..signer.len().min(8)]));
                                            continue;
                                        }
                                    }

                                    // Try to parse as ClutchOffer
                                    if let Ok((
                                        payload,
                                        sender_pubkey,
                                        offer_provenance,
                                        conversation_token,
                                    )) = parse_clutch_offer_vsf_without_recipient_check(&data)
                                    {
                                        // Defense-in-depth: verify sender again
                                        if !is_known_sender_pt(&sender_pubkey) {
                                            crate::logf!("PT: ClutchOffer REJECTED (defense-in-depth) - pubkey: {}", hex::encode(&sender_pubkey[..8]));
                                            continue;
                                        }
                                        crate::log("PT: Parsed as ClutchOffer (VSF verified)");
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::ClutchOfferReceived {
                                                conversation_token,
                                                offer_provenance,
                                                sender_pubkey,
                                                payload,
                                                sender_addr: src_addr,
                                            },
                                            &event_proxy_recv,
                                        );
                                    }
                                    // Try to parse as ClutchKemResponse
                                    else if let Ok((
                                        payload,
                                        sender_pubkey,
                                        ceremony_id,
                                        conversation_token,
                                    )) =
                                        parse_clutch_kem_response_vsf_without_recipient_check(&data)
                                    {
                                        // Defense-in-depth: verify sender again
                                        if !is_known_sender_pt(&sender_pubkey) {
                                            crate::logf!("PT: ClutchKemResponse REJECTED (defense-in-depth) - pubkey: {}", hex::encode(&sender_pubkey[..8]));
                                            continue;
                                        }
                                        crate::log(
                                            "PT: Parsed as ClutchKemResponse (VSF verified)",
                                        );
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::ClutchKemResponseReceived {
                                                conversation_token,
                                                ceremony_id,
                                                sender_pubkey,
                                                payload,
                                                sender_addr: src_addr,
                                            },
                                            &event_proxy_recv,
                                        );
                                    }
                                    // Try to parse as ClutchComplete
                                    else if let Ok((
                                        payload,
                                        sender_pubkey,
                                        ceremony_id,
                                        conversation_token,
                                    )) =
                                        parse_clutch_complete_vsf_without_recipient_check(&data)
                                    {
                                        // Defense-in-depth: verify sender again
                                        if !is_known_sender_pt(&sender_pubkey) {
                                            crate::logf!("PT: ClutchComplete REJECTED (defense-in-depth) - pubkey: {}", hex::encode(&sender_pubkey[..8]));
                                            continue;
                                        }
                                        crate::log("PT: Parsed as ClutchComplete (VSF verified)");
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::ClutchCompleteReceived {
                                                conversation_token,
                                                ceremony_id,
                                                sender_pubkey,
                                                payload,
                                                sender_addr: src_addr,
                                            },
                                            &event_proxy_recv,
                                        );
                                    }
                                    // Try to parse as history request (hist_req)
                                    else if let Ok((payload, sender_pubkey)) =
                                        crate::network::fgtw::protocol::parse_history_request_vsf(
                                            &data,
                                        )
                                    {
                                        // A standing member of the conversation the request names may ask, friend or not (docs/conversations.md Phase 2).
                                        if !(is_known_sender_pt(&sender_pubkey) || molecule_admits(&payload.conversation_token, &sender_pubkey)) {
                                            crate::log("PT: hist_req REJECTED - unknown sender");
                                            continue;
                                        }
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::HistoryRequestReceived {
                                                conversation_token: payload.conversation_token,
                                                before_osc: payload.before_osc,
                                                limit: payload.limit,
                                                request_id: payload.request_id,
                                                sent_osc: payload.sent_osc,
                                                relay_copy: payload.relay_copy,
                                                sender_pubkey: DevicePubkey::from_bytes(
                                                    sender_pubkey,
                                                ),
                                                sender_addr: src_addr,
                                            },
                                            &event_proxy_recv,
                                        );
                                    }
                                    // Try to parse as history page (hist_page)
                                    else if let Ok((
                                        (conversation_token, request_id, epoch_k, sealer_key_fp, sealed),
                                        sender_pubkey,
                                    )) = crate::network::fgtw::protocol::parse_history_page_vsf(
                                        &data,
                                    ) {
                                        if !(is_known_sender_pt(&sender_pubkey) || molecule_admits(&conversation_token, &sender_pubkey)) {
                                            crate::log("PT: hist_page REJECTED - unknown sender");
                                            continue;
                                        }
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::HistoryPageReceived {
                                                conversation_token,
                                                request_id,
                                                epoch_k,
                                                sealer_key_fp,
                                                sealed,
                                                sender_pubkey: DevicePubkey::from_bytes(
                                                    sender_pubkey,
                                                ),
                                                sender_addr: src_addr,
                                            },
                                            &event_proxy_recv,
                                        );
                                    }
                                    // Fleet chain-state replication (chain_sync — a sibling pushing its advanced chains). The UDP-direct arm always knew this kind; large chain blobs (17KB+ for a long friendship) ride PT streams and were completing here only to drop as "claimed by NO parser" (field 2026-09-02, recurring 17331B frames from the phone) — so big chains NEVER replicated and sibling lanes went stale, the desync class the adopt arm exists to prevent.
                                    else if let Ok(((conversation_token, epoch_k, sealed), sender_pubkey)) =
                                        crate::network::fgtw::protocol::parse_chain_sync_vsf(&data)
                                    {
                                        if !is_known_sender_pt(&sender_pubkey) {
                                            crate::log("PT: chain_sync REJECTED - unknown sender");
                                            continue;
                                        }
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::ChainSyncReceived {
                                                conversation_token,
                                                epoch_k,
                                                sealed,
                                                sender_pubkey: DevicePubkey::from_bytes(
                                                    sender_pubkey,
                                                ),
                                            },
                                            &event_proxy_recv,
                                        );
                                    }
                                    // The membership chain, the fleet's state and its fan-out, pushed whole to a sibling: past one datagram they come by PT, where no arm took them until 2026-11-08.
                                    // Field 2026-11-08: a desktop's key move reached its MacBook as "claimed by NO parser" and the MacBook refused the new key for four hours, and every fleet-state push since 2026-11-07 (28 KB) fell the same way.
                                    // The UDP arms are the twins: the chain is adopted by extension against the fold the receiver holds and the others are sealed to the fleet, so a sender not yet known is taken here as it is there.
                                    else if let Ok((handle_proof, chain, sender_pubkey)) = crate::network::fgtw::protocol::parse_fleet_resp_vsf(&data) {
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::FleetChainReceived { handle_proof, chain, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey), sender_addr: src_addr },
                                            &event_proxy_recv,
                                        );
                                    } else if let Ok((handle_proof, rotation, sender_pubkey)) = crate::network::fgtw::protocol::parse_rotation_push_vsf(&data) {
                                        // A contact's rotation is past one datagram (its binding carries every egg), so it comes by PT; the UI checks it against the chain it holds.
                                        send_status_update(&status_tx_recv, StatusUpdate::RotationReceived { handle_proof, rotation, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                    } else if let Ok((handle_proof, sealed, sender_pubkey)) = crate::network::fgtw::protocol::parse_fstate_push_vsf(&data) {
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::FleetStatePushed { handle_proof, sealed, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) },
                                            &event_proxy_recv,
                                        );
                                    } else if let Ok((handle_proof, doc, sender_pubkey)) = crate::network::fgtw::protocol::parse_alias_list_vsf(&data) {
                                        send_status_update(&status_tx_recv, StatusUpdate::AliasListPushed { handle_proof, doc, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                    } else if let Ok((handle_proof, sealed, sender_pubkey)) = crate::network::fgtw::protocol::parse_space_push_vsf(&data) {
                                        send_status_update(&status_tx_recv, StatusUpdate::SpacePushed { handle_proof, sealed, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                    } else if let Ok((handle_proof, who, sender_pubkey)) = crate::network::fgtw::protocol::parse_avatar_want_vsf(&data) {
                                        send_status_update(&status_tx_recv, StatusUpdate::AvatarWanted { handle_proof, who, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                    } else if let Ok((handle_proof, who, sealed, sender_pubkey)) = crate::network::fgtw::protocol::parse_avatar_give_vsf(&data) {
                                        send_status_update(&status_tx_recv, StatusUpdate::AvatarGiven { handle_proof, who, sealed, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                    } else if let Ok((handle_proof, who, sender_pubkey)) = crate::network::fgtw::protocol::parse_card_want_vsf(&data) {
                                        send_status_update(&status_tx_recv, StatusUpdate::CardWanted { handle_proof, who, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                    } else if let Ok((handle_proof, doc, sender_pubkey)) = crate::network::fgtw::protocol::parse_card_give_vsf(&data) {
                                        send_status_update(&status_tx_recv, StatusUpdate::CardGiven { handle_proof, doc, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                    } else if let Ok((sealed, sender_pubkey)) = crate::network::fgtw::protocol::parse_addr_book_vsf(&data) {
                                        // A sibling's address book past one datagram: the UI checks the sender is a live device of ours before opening it.
                                        send_status_update(&status_tx_recv, StatusUpdate::AddrBookReceived { sealed, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                    } else if let Ok((manifest, sender_pubkey)) = crate::network::fgtw::protocol::parse_release_tell_vsf(&data) {
                                        // A signed release manifest from a peer (network/peer_release.rs): past one datagram with every release egg, so it comes by PT; the UI checks the sender and verifies the manifest.
                                        send_status_update(&status_tx_recv, StatusUpdate::ReleaseTold { manifest, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                    } else if let Ok((handle_proof, blob, sender_pubkey)) = crate::network::fgtw::protocol::parse_fanout_resp_vsf(&data) {
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::FanoutReceived { handle_proof, blob, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey), sender_addr: src_addr },
                                            &event_proxy_recv,
                                        );
                                    }
                                    // The checkpoint spine's sibling frames (root hand-off / catch-up request / state serve) — the state serve is the LARGEST fleet frame there is (a whole spine state; the field's 183KB drops), so it rides PT streams and must complete here, not just on the datagram path.
                                    else if let Ok(((k, fanout_epoch, sealed), sender_pubkey)) =
                                        crate::network::fgtw::protocol::parse_ckpt_root_vsf(&data)
                                    {
                                        if !is_known_sender_pt(&sender_pubkey) {
                                            crate::log("PT: ckpt_root REJECTED - unknown sender");
                                            continue;
                                        }
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::CkptRootReceived {
                                                k,
                                                fanout_epoch,
                                                sealed,
                                                sender_pubkey: DevicePubkey::from_bytes(
                                                    sender_pubkey,
                                                ),
                                            },
                                            &event_proxy_recv,
                                        );
                                    } else if let Ok((have_k, sender_pubkey)) =
                                        crate::network::fgtw::protocol::parse_ckpt_req_vsf(&data)
                                    {
                                        if !is_known_sender_pt(&sender_pubkey) {
                                            crate::log("PT: ckpt_req REJECTED - unknown sender");
                                            continue;
                                        }
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::CkptReqReceived {
                                                have_k,
                                                sender_pubkey: DevicePubkey::from_bytes(
                                                    sender_pubkey,
                                                ),
                                                sender_addr: src_addr,
                                            },
                                            &event_proxy_recv,
                                        );
                                    } else if let Ok(((k, sealed), sender_pubkey)) =
                                        crate::network::fgtw::protocol::parse_ckpt_state_vsf(&data)
                                    {
                                        if !is_known_sender_pt(&sender_pubkey) {
                                            crate::log("PT: ckpt_state REJECTED - unknown sender");
                                            continue;
                                        }
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::CkptStateReceived {
                                                k,
                                                sealed,
                                                sender_pubkey: DevicePubkey::from_bytes(
                                                    sender_pubkey,
                                                ),
                                            },
                                            &event_proxy_recv,
                                        );
                                    } else if let Ok(((kind, nonce, sealed), sender_pubkey)) =
                                        crate::network::fgtw::protocol::parse_holdings_vsf(&data)
                                    {
                                        if !is_known_sender_pt(&sender_pubkey) {
                                            crate::log("PT: holdings REJECTED - unknown sender");
                                            continue;
                                        }
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::HoldingsReceived {
                                                kind,
                                                nonce,
                                                sealed,
                                                sender_pubkey: DevicePubkey::from_bytes(
                                                    sender_pubkey,
                                                ),
                                                sender_addr: src_addr,
                                            },
                                            &event_proxy_recv,
                                        );
                                    }
                                    // Attachment blob (the file bytes — the typical PT large transfer)
                                    else if let Ok((
                                        (conversation_token, content_hash, sealed),
                                        sender_pubkey,
                                    )) = crate::network::fgtw::protocol::parse_attach_blob_vsf(
                                        &data,
                                    ) {
                                        if !(is_known_sender_pt(&sender_pubkey) || molecule_admits(&conversation_token, &sender_pubkey)) {
                                            crate::log("PT: attach_blob REJECTED - unknown sender");
                                            continue;
                                        }
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::AttachBlobReceived {
                                                conversation_token,
                                                content_hash,
                                                sealed,
                                                sender_pubkey: DevicePubkey::from_bytes(
                                                    sender_pubkey,
                                                ),
                                                sender_addr: src_addr,
                                            },
                                            &event_proxy_recv,
                                        );
                                    }
                                    // Chunked attachment: manifest, then chunks (typed attachments Phase 1).
                                    else if let Ok(((conversation_token, content_hash, sealed), sender_pubkey)) =
                                        crate::network::fgtw::protocol::parse_attach_manifest_vsf(&data)
                                    {
                                        if !(is_known_sender_pt(&sender_pubkey) || molecule_admits(&conversation_token, &sender_pubkey)) {
                                            crate::log("PT: attach_manifest REJECTED - unknown sender");
                                            continue;
                                        }
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::AttachManifestReceived {
                                                conversation_token,
                                                content_hash,
                                                sealed,
                                                sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                                sender_addr: src_addr,
                                            },
                                            &event_proxy_recv,
                                        );
                                    } else if let Ok((f, sender_pubkey)) =
                                        crate::network::fgtw::protocol::parse_pigeon_chunk_vsf(&data)
                                    {
                                        if !is_known_sender_pt(&sender_pubkey) {
                                            crate::log("PT: pigeon_chunk REJECTED - unknown sender");
                                            continue;
                                        }
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::PigeonChunkReceived {
                                                content_hash: f.hash,
                                                index: f.index,
                                                sealed: f.sealed,
                                                size: f.size,
                                                sealed_name: f.sealed_name,
                                                sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                            },
                                            &event_proxy_recv,
                                        );
                                    } else if src_addr != RELAY_ADDR && fgtw::bridge::carries(&data).is_some() {
                                        // A bridge document in no envelope (a ferros host's answer, a piece of its blob): named by its section alone, read against an open session or dropped.
                                        send_status_update(&status_tx_recv, StatusUpdate::FleetBridgePlain { doc: data.to_vec(), from: src_addr }, &event_proxy_recv);
                                    } else if let Ok((doc, sender_pubkey)) = crate::network::fgtw::protocol::parse_fleet_bridge_vsf(&data) {
                                        // A piece of a blob, or a hello carrying the chain, outgrows one datagram.
                                        if !is_known_sender_pt(&sender_pubkey) {
                                            crate::log("PT: fleet_bridge REJECTED - unknown sender");
                                            continue;
                                        }
                                        send_status_update(&status_tx_recv, StatusUpdate::FleetBridgeReceived { doc, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                    } else if let Ok(((_tok, content_hash, want), sender_pubkey)) =
                                        crate::network::fgtw::protocol::parse_pigeon_want_vsf(&data)
                                    {
                                        // A repair ask for a big pigeon outgrows one datagram and arrives as a whole PT transfer — the same verdict as on the small-frame path.
                                        if !is_known_sender_pt(&sender_pubkey) {
                                            crate::log("PT: pigeon_want REJECTED - unknown sender");
                                            continue;
                                        }
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::PigeonWantReceived { content_hash, want, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) },
                                            &event_proxy_recv,
                                        );
                                    } else if let Ok(((conversation_token, content_hash, index, sealed), sender_pubkey)) =
                                        crate::network::fgtw::protocol::parse_attach_chunk_vsf(&data)
                                    {
                                        if !(is_known_sender_pt(&sender_pubkey) || molecule_admits(&conversation_token, &sender_pubkey)) {
                                            crate::log("PT: attach_chunk REJECTED - unknown sender");
                                            continue;
                                        }
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::AttachChunkReceived {
                                                conversation_token,
                                                content_hash,
                                                index,
                                                sealed,
                                                sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                                sender_addr: src_addr,
                                            },
                                            &event_proxy_recv,
                                        );
                                    }
                                    // A GROUP member handing on another member's frame (`grp_relay`) — the PT copy of a relay too large for one datagram.
                                    else if let Some((update, _relayer)) = data.windows(9).any(|w| w == b"grp_relay").then(|| {
                                        let list = contacts_recv.lock().unwrap();
                                        relayed_group_frame(&data, src_addr, &list)
                                    }).flatten() {
                                        send_status_update(&status_tx_recv, update, &event_proxy_recv);
                                    }
                                    // Attachment blob request (tap on a pill whose blob hasn't arrived)
                                    else if let Ok((
                                        (conversation_token, content_hash, want),
                                        sender_pubkey,
                                    )) = crate::network::fgtw::protocol::parse_attach_req_vsf(
                                        &data,
                                    ) {
                                        if !(is_known_sender_pt(&sender_pubkey) || molecule_admits(&conversation_token, &sender_pubkey)) {
                                            crate::log("PT: attach_req REJECTED - unknown sender");
                                            continue;
                                        }
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::AttachReqReceived {
                                                conversation_token,
                                                content_hash,
                                                want,
                                                frame_hash: *blake3::hash(&data).as_bytes(),
                                                sender_pubkey: DevicePubkey::from_bytes(
                                                    sender_pubkey,
                                                ),
                                                sender_addr: src_addr,
                                            },
                                            &event_proxy_recv,
                                        );
                                    }
                                    // Try to parse as a blind frame (blind_put/ack/get/srv — tiny, but PT delivery is possible under fallback routing)
                                    else if let Some((kind, payload, sender_pubkey)) =
                                        crate::network::fgtw::protocol::parse_any_blind_frame(
                                            &data,
                                        )
                                    {
                                        if !is_known_sender_pt(&sender_pubkey) {
                                            crate::log("PT: blind frame REJECTED - unknown sender");
                                            continue;
                                        }
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::BlindFrameReceived {
                                                kind,
                                                conversation_token: payload.conversation_token,
                                                request_id: payload.request_id,
                                                blob: payload.blob,
                                                found: payload.found,
                                                sent_osc: payload.sent_osc,
                                                sender_pubkey: DevicePubkey::from_bytes(
                                                    sender_pubkey,
                                                ),
                                                sender_addr: src_addr,
                                            },
                                            &event_proxy_recv,
                                        );
                                    } else if let Ok(crate::network::fgtw::protocol::FgtwMessage::AvatarResponse {
                                        timestamp: _,
                                        responder_pubkey,
                                        provenance_hash,
                                        avatar_vsf,
                                    }) = crate::network::fgtw::protocol::FgtwMessage::from_vsf_bytes(&data)
                                    {
                                        // A P2P avatar answer big enough to ride PT (typical: ~24KB AV1) — same verify + emit as the UDP arm. This was the "PT: Received unknown 23.9KB" drop: the PT completion chain knew clutch/hist/blind but not av_resp, so large avatars silently fell thru to the FGTW fallback.
                                        let provenance: [u8; 32] = blake3::hash(&avatar_vsf).into();
                                        if provenance == provenance_hash {
                                            crate::logf!("PT: avatar response reassembled ({} bytes)", avatar_vsf.len());
                                            send_status_update(
                                                &status_tx_recv,
                                                StatusUpdate::AvatarReceived {
                                                    responder_pubkey,
                                                    avatar_vsf,
                                                    sender_addr: src_addr,
                                                },
                                                &event_proxy_recv,
                                            );
                                        } else {
                                            crate::log("PT: avatar response REJECTED (its hash is not its avatar's)");
                                        }
                                    } else {
                                        // BOUNDARY CAPTURE (the large-frame ticket): these bytes are PT-hash-verified, so the receiver provably holds EXACTLY what the sender framed — a frame no parser claims is version skew, a dispatcher gap, or sender-side garbage, never reassembly corruption. Name the evidence in one line: length, magic verdict, and both ends in hex — the head dump CONTAINS the wire header (magic ‖ z ‖ y ‖ b ‖ L lead it), so version and declared length read straight off the hex with no unverified VSF decode at this trust boundary (the gate is right: forensics don't get to parse either).
                                        crate::logf!(
                                            "PT: verified {}B frame from {} claimed by NO parser — magic {} | head {} | tail {}",
                                            data.len(),
                                            src_addr,
                                            if data.len() >= 4 && &data[..3] == "RÅ".as_bytes() && data[3] == b'<' { "ok" } else { "BAD" },
                                            hex::encode(&data[..data.len().min(64)]),
                                            hex::encode(&data[data.len().saturating_sub(64)..]) // WHY/PROOF: a packet shorter than 64 bytes shows whole — its tail starts at 0, not at a wrapped index
                                        );
                                        // No PT arm took it: dispatch it again as the datagram it is, through every arm the UDP path has, with its real sender, the way a relay-pipe frame always went.
                                        // Since v146 a chat row goes direct when a path is trusted, so a row too big for one datagram (bridge output, a long message) came by PT and died here; the bridge's listing on 2026-11-08 left the MacBook holding everything after it behind a chain gap.
                                        match inject_tx_pt.try_send((data, src_addr)) {
                                            Ok(()) => crate::log("PT: handed to the full dispatcher"),
                                            Err(e) => crate::logf!("PT: the dispatcher's queue is full or gone ({}); the frame is dropped and its sender's retry carries it", e),
                                        }
                                    }
                                }
                            }
                        }
                        continue;
                    }

                    // Centralized UDP RX logging - THE ONLY place incoming packets are logged
                    #[cfg(feature = "development")]
                    udp::log_received(msg_bytes, &src_addr);

                    // Handle LAN discovery packets (same port as main socket now)
                    if let Some(lan_update) =
                        parse_lan_discovery(msg_bytes, src_addr, &our_device_pk, false)
                    {
                        send_status_update(&status_tx_recv, lan_update, &event_proxy_recv);
                        continue;
                    }

                    // Try to parse as PT VSF packets (SPEC, ACK, NAK, CONTROL, COMPLETE)
                    if let Some(h) = handling.as_mut() {
                        h.1 = "vsf"; // refined below if a transfer control packet claims it
                    }
                    if let Some(pt_handled) = handle_pt_vsf_packet(
                        msg_bytes,
                        src_addr,
                        &pt_recv,
                        &socket_recv,
                        &status_tx_recv,
                        &event_proxy_recv,
                        &contacts_recv,
                    )
                    .await
                    {
                        if let Some(h) = handling.as_mut() {
                            h.1 = "transfer control";
                        }
                        if pt_handled {
                            continue;
                        }
                    }

                    // Try to parse small direct UDP VSF messages (ClutchComplete, etc.) These are sent directly without PT overhead for efficiency
                    if msg_bytes.len() >= 4
                        && &msg_bytes[0..3] == b"R\xC3\x85"
                        && msg_bytes[3] == b'<'
                    {
                        use crate::network::fgtw::protocol::parse_clutch_complete_vsf_without_recipient_check;

                        // THE STRANGER GATE (security audit NET-09): a signer we do not know — no contact, no sibling, no group member — may only speak the few frames a stranger has business sending: the CLUTCH proof (a freshly reconciled sibling's key is not yet in the allowlist, see below), a friend knock, and the fleet join and chain asks, whose admission the UI thread decides.
                        // Everything else from an unknown key is dropped here on a header read (the signer key and the TOC section name are cheap to pull) before any rung of the ladder hashes and verifies the frame, so a stranger cannot spend our receive loop on signatures that verify under a key they made, nor fill the UI queue with the updates those rungs would emit.
                        // The PT path has carried the same gate since the ~500 KB offer; this is the UDP and relay half of it.
                        // A known device heard under a lattice key our copy of its chain does not hold (fleet::frame_eggs, raised by the parse of an earlier frame): the same stale-fold edge, so the UI reads its fleet again.
                        for moved in crate::network::fgtw::fleet::take_moved() {
                            crate::logf!("Status: {} signs with a lattice key the chain held for it does not name; its frames are refused until its chain is read again", crate::fp(&moved));
                            send_status_update(&status_tx_recv, StatusUpdate::StrangerFrame { sender_pubkey: DevicePubkey::from_bytes(moved) }, &event_proxy_recv);
                        }
                        if let Some((section, signer)) = stranger_refusal(msg_bytes, &contacts_recv, &our_device_pk) {
                            stranger_drop_log(&section, msg_bytes.len(), src_addr, &signer);
                            // The stale-fold edge (field 2026-11-05, Daniel): a contact whose phone moved keys speaks from a key our fold has never seen, and every frame of theirs dies here, the ceremony offer included; the UI re-reads that contact's fleet, once per key per session.
                            send_status_update(&status_tx_recv, StatusUpdate::StrangerFrame { sender_pubkey: DevicePubkey::from_bytes(signer) }, &event_proxy_recv);
                            continue;
                        }

                        // ClutchComplete (the proof) is ~300 bytes and its parser verifies the whole-file signature internally, so parse it UNCONDITIONALLY — no contact-allowlist pre-gate.
                        // The old gate keyed on `contacts_recv`, which is a race for a freshly-reconciled SIBLING device: its key isn't in the allowlist the instant its proof arrives, so the proof fell thru to FgtwMessage::from_vsf_bytes — which does NOT handle clutch_* and emitted "Parse error: got 'clutch_complete'", dropping the proof.
                        // The sender then retransmitted 5× and gave up, and the sibling weave sat "pending" forever.
                        // The gate was a DoS pre-filter meant for the ~500KB offer (which arrives via PT, not here), so it bought nothing on a 300-byte frame while breaking sibling completion.
                        // Trust is still applied downstream: the app's CLUTCH handler gates on fold-respecting knows_device.
                        {
                            if let Ok((payload, sender_pubkey, ceremony_id, conversation_token)) =
                                parse_clutch_complete_vsf_without_recipient_check(msg_bytes)
                            {
                                crate::log("UDP: Received ClutchComplete directly (VSF verified)");
                                // Delivery ack — ClutchComplete is sent as a reliable PT packet; without acking it the sender's stop-and-wait queue head never clears and it blocks every later packet (chat) behind it. Pure transport "bytes got here"; the proof's own convergence logic is layered on top.
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::ClutchCompleteReceived {
                                        conversation_token,
                                        ceremony_id,
                                        sender_pubkey,
                                        payload,
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // ClutchOffer (~548KB) and ClutchKemResponse (~32KB) arriving as a WHOLE frame — this is the RELAY-INJECTED path.
                            // Direct sends shard these thru PT and parse them in the PT-transfer-complete branch above, but a relayed message is injected as one datagram tagged RELAY_ADDR, so it never touches PT and only clutch_complete was parsed here — the offer + KEM were silently dropped, so the ceremony never got past the offer over the relay (presence worked, but no KEM ever came back).
                            // Parse them here too. The parsers verify the signature internally; the app's CLUTCH handler gates action on fold-respecting knows_device.
                            // No packet-ack: unlike a PT-carried frame, a relayed one isn't in a stop-and-wait queue awaiting one.
                            if let Ok((payload, sender_pubkey, offer_provenance, conversation_token)) =
                                crate::network::fgtw::protocol::parse_clutch_offer_vsf_without_recipient_check(msg_bytes)
                            {
                                crate::log("RELAY-INJECT: Received ClutchOffer (VSF verified)");
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::ClutchOfferReceived {
                                        conversation_token,
                                        offer_provenance,
                                        sender_pubkey,
                                        payload,
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            if let Ok((payload, sender_pubkey, ceremony_id, conversation_token)) =
                                crate::network::fgtw::protocol::parse_clutch_kem_response_vsf_without_recipient_check(msg_bytes)
                            {
                                crate::log("RELAY-INJECT: Received ClutchKemResponse (VSF verified)");
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::ClutchKemResponseReceived {
                                        conversation_token,
                                        ceremony_id,
                                        sender_pubkey,
                                        payload,
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // History request (hist_req, ~200B — always rides this small-frame path). MUST packet-ack: it's sent via send_with_pubkey's reliable stop-and-wait queue; an un-acked type retransmits forever and head-of-line-blocks chat.
                            if let Ok((payload, sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_history_request_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::HistoryRequestReceived {
                                        conversation_token: payload.conversation_token,
                                        before_osc: payload.before_osc,
                                        limit: payload.limit,
                                        request_id: payload.request_id,
                                        sent_osc: payload.sent_osc,
                                        relay_copy: payload.relay_copy,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // History page (hist_page — small pages ride this path; big ones arrive via the PT-transfer-complete branch). Same mandatory packet-ack.
                            if let Ok((
                                (conversation_token, request_id, epoch_k, sealer_key_fp, sealed),
                                sender_pubkey,
                            )) =
                                crate::network::fgtw::protocol::parse_history_page_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::HistoryPageReceived {
                                        conversation_token,
                                        request_id,
                                        epoch_k,
                                        sealer_key_fp,
                                        sealed,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // Fleet chain-state replication (chain_sync — a sibling pushing its advanced chains). Same mandatory packet-ack.
                            if let Ok(((conversation_token, epoch_k, sealed), sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_chain_sync_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::ChainSyncReceived {
                                        conversation_token,
                                        epoch_k,
                                        sealed,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // The checkpoint spine's three sibling frames (root hand-off, catch-up request, state serve). Same mandatory packet-ack on each.
                            if let Ok(((k, fanout_epoch, sealed), sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_ckpt_root_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::CkptRootReceived {
                                        k,
                                        fanout_epoch,
                                        sealed,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            if let Ok(((conversation_token, osc, active), sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_focus_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::FocusClaimReceived {
                                        conversation_token,
                                        osc,
                                        active,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            if let Ok((token, sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_friend_knock_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::FriendKnockReceived {
                                        conversation_token: token,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            if let Ok((osc, sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_attention_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::AttentionReceived {
                                        osc,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // Fleet chain-pull request/miss (a fresh sibling asking before it re-keys). Same mandatory packet-ack.
                            if let Ok((conversation_token, sender_pubkey, held_era, held_tag, ask)) =
                                crate::network::fgtw::protocol::parse_chain_pull_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::ChainPullReceived {
                                        conversation_token,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                        held_era,
                                        held_tag,
                                        ask,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // The membership chain over the mesh (fleet_req / fleet_resp): an ask, or a chain handed to us. Same mandatory packet-ack; who may ask and what is adopted is decided on the UI thread, which holds the chains.
                            // A sponsor picked this joining device (bind_select): acked like the others; the UI and the join thread decide whether it means anything.
                            if let Ok((handle_proof, joiner, sender_pubkey)) = crate::network::fgtw::protocol::parse_bind_select_vsf(msg_bytes) {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::BindSelectReceived { handle_proof, joiner, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            if let Ok((handle_proof, sender_pubkey)) = crate::network::fgtw::protocol::parse_fleet_req_vsf(msg_bytes) {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::FleetChainAsked {
                                        handle_proof,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // A sibling whose key does not open our state asks for our fan-out (`fanout_req`); same mandatory packet-ack.
                            if let Ok((handle_proof, held_revision, sender_pubkey)) = crate::network::fgtw::protocol::parse_fanout_req_vsf(msg_bytes) {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::FanoutAsked {
                                        handle_proof,
                                        held_revision,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            if let Ok((handle_proof, chain, sender_pubkey)) = crate::network::fgtw::protocol::parse_fleet_resp_vsf(msg_bytes) {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::FleetChainReceived {
                                        handle_proof,
                                        chain,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // A contact's rotation: the same mandatory packet-ack as the chain it is checked against.
                            if let Ok((handle_proof, rotation, sender_pubkey)) = crate::network::fgtw::protocol::parse_rotation_push_vsf(msg_bytes) {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(&status_tx_recv, StatusUpdate::RotationReceived { handle_proof, rotation, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                continue;
                            }
                            // The join over the mesh: a binding request handed to a sponsor, and a fan-out handed to a newcomer or a sibling. Same mandatory packet-ack.
                            if let Ok((_, _, sender_pubkey)) = crate::network::fgtw::protocol::parse_bind_req_vsf(msg_bytes) {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::BindReqFrame {
                                        bytes: msg_bytes.to_vec(),
                                        from: src_addr,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            if let Ok((handle_proof, sealed, sender_pubkey)) = crate::network::fgtw::protocol::parse_fstate_push_vsf(msg_bytes) {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::FleetStatePushed { handle_proof, sealed, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // The identity space among our own devices, whole in one datagram: ferros's identity service sends its push so, over the relay, and asks for ours with a `space_want`. Until 2026-12-14 only a reassembled transfer was read as a space_push and the ask was read by nothing, so a ferros device whose fgtw.org copy would not open waited on siblings that never answered (the Pro, "unparsed datagram ... got 'space_push'" and "'space_want'" on the desktop).
                            if let Ok((handle_proof, sealed, sender_pubkey)) = crate::network::fgtw::protocol::parse_space_push_vsf(msg_bytes) {
                                packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                send_status_update(&status_tx_recv, StatusUpdate::SpacePushed { handle_proof, sealed, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                continue;
                            }
                            if let Ok((handle_proof, _digest, sender_pubkey)) = crate::network::fgtw::protocol::parse_space_want_vsf(msg_bytes) {
                                packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                send_status_update(&status_tx_recv, StatusUpdate::SpaceWanted { handle_proof, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                continue;
                            }
                            // The carried document: the ask, and a small one whole in a datagram (a large one arrives reassembled, above).
                            if let Ok((handle_proof, who, sender_pubkey)) = crate::network::fgtw::protocol::parse_card_want_vsf(msg_bytes) {
                                packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                send_status_update(&status_tx_recv, StatusUpdate::CardWanted { handle_proof, who, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                continue;
                            }
                            if let Ok((handle_proof, doc, sender_pubkey)) = crate::network::fgtw::protocol::parse_card_give_vsf(msg_bytes) {
                                packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                send_status_update(&status_tx_recv, StatusUpdate::CardGiven { handle_proof, doc, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                continue;
                            }
                            // A friend's avatar among our own devices: the ask, and a small answer (a large one arrives reassembled, above).
                            if let Ok((handle_proof, who, sender_pubkey)) = crate::network::fgtw::protocol::parse_avatar_want_vsf(msg_bytes) {
                                packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                send_status_update(&status_tx_recv, StatusUpdate::AvatarWanted { handle_proof, who, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                continue;
                            }
                            if let Ok((handle_proof, who, sealed, sender_pubkey)) = crate::network::fgtw::protocol::parse_avatar_give_vsf(msg_bytes) {
                                packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                send_status_update(&status_tx_recv, StatusUpdate::AvatarGiven { handle_proof, who, sealed, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                continue;
                            }
                            if let Ok((handle_proof, blob, sender_pubkey)) = crate::network::fgtw::protocol::parse_fanout_resp_vsf(msg_bytes) {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::FanoutReceived {
                                        handle_proof,
                                        blob,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // Bilateral removal: a sibling's departure request. Same mandatory packet-ack.
                            if let Ok((_, _, sender_pubkey, _, _)) =
                                crate::network::fgtw::protocol::parse_depart_req_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::DepartFrame {
                                        bytes: msg_bytes.to_vec(),
                                        from: src_addr,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // A fleet device's Deny of a departure request. Same mandatory packet-ack.
                            if let Ok((_, _, _, _, sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_depart_deny_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::DepartFrame {
                                        bytes: msg_bytes.to_vec(),
                                        from: src_addr,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            if let Ok((conversation_token, sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_chain_pull_miss_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::ChainPullMissReceived {
                                        conversation_token,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            if let Ok((have_k, sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_ckpt_req_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::CkptReqReceived {
                                        have_k,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            if let Ok(((k, sealed), sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_ckpt_state_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::CkptStateReceived {
                                        k,
                                        sealed,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            if let Ok(((kind, nonce, sealed), sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_holdings_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::HoldingsReceived {
                                        kind,
                                        nonce,
                                        sealed,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // Attachment frames on the datagram/relay path (a relay-injected whole frame, or a small blob that fit one packet). Same mandatory packet-ack.
                            if let Ok(((conversation_token, content_hash, sealed), sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_attach_blob_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::AttachBlobReceived {
                                        conversation_token,
                                        content_hash,
                                        sealed,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            if let Ok(((conversation_token, content_hash, sealed), sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_attach_manifest_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::AttachManifestReceived {
                                        conversation_token,
                                        content_hash,
                                        sealed,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            if let Ok((f, sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_pigeon_chunk_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::PigeonChunkReceived {
                                        content_hash: f.hash,
                                        index: f.index,
                                        sealed: f.sealed,
                                        size: f.size,
                                        sealed_name: f.sealed_name,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // A bridge document in no envelope, straight from a device (a ferros host's welcome, answer or refusal): the packet-ack goes back by UDP, the only way such a frame arrives, so no device key is needed for the reply.
                            if src_addr != RELAY_ADDR && fgtw::bridge::carries(msg_bytes).is_some() {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &[0u8; 32]).await;
                                }
                                send_status_update(&status_tx_recv, StatusUpdate::FleetBridgePlain { doc: msg_bytes.to_vec(), from: src_addr }, &event_proxy_recv);
                                continue;
                            }
                            // A document of the fleet's bridge: a small one arrives whole, and so does every one the relay carries; same mandatory packet-ack.
                            if let Ok((doc, sender_pubkey)) = crate::network::fgtw::protocol::parse_fleet_bridge_vsf(msg_bytes) {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(&status_tx_recv, StatusUpdate::FleetBridgeReceived { doc, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                continue;
                            }
                            // A bridge host's repair ask — small, signed, same mandatory packet-ack.
                            if let Ok(((_tok, content_hash, want), sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_pigeon_want_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::PigeonWantReceived { content_hash, want, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            if let Ok(((conversation_token, content_hash, index, sealed), sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_attach_chunk_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::AttachChunkReceived {
                                        conversation_token,
                                        content_hash,
                                        index,
                                        sealed,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            if let Ok(((_tok, content_hash), sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_attach_have_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::AttachHaveReceived {
                                        content_hash,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // "Not held here" — the answer to our ask when that device has none of the blob; same mandatory packet-ack.
                            if let Ok(((_tok, content_hash), sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_attach_none_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::AttachNoneReceived {
                                        content_hash,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // A bridge host's pigeon progress word — small, signed, same mandatory packet-ack; reaches us direct or off the pipe alike.
                            if let Ok(((_tok, content_hash, got, of), sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_pigeon_ack_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::PigeonAckReceived {
                                        content_hash,
                                        got,
                                        of,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // A sibling's address book (network/addr_book.rs), sealed for us alone: small, signed, same mandatory packet-ack; the UI checks the sender is a live device of ours before opening it.
                            if let Ok((sealed, sender_pubkey)) = crate::network::fgtw::protocol::parse_addr_book_vsf(msg_bytes) {
                                packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                send_status_update(&status_tx_recv, StatusUpdate::AddrBookReceived { sealed, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                continue;
                            }
                            // A signed release manifest from a peer (network/peer_release.rs), whole in one frame here when it came off the relay pipe: same mandatory packet-ack; the UI checks the sender and verifies the manifest.
                            if let Ok((manifest, sender_pubkey)) = crate::network::fgtw::protocol::parse_release_tell_vsf(msg_bytes) {
                                packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                send_status_update(&status_tx_recv, StatusUpdate::ReleaseTold { manifest, sender_pubkey: DevicePubkey::from_bytes(sender_pubkey) }, &event_proxy_recv);
                                continue;
                            }
                            // Wi-Fi Direct credential provisioning (docs/offgrid.md) — a small signed frame with a pair-sealed blob; same mandatory packet-ack.
                            if let Ok(((conversation_token, sealed), sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_wfd_cred_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::WfdCredReceived {
                                        conversation_token,
                                        sealed,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // A GROUP member handing on another member's frame (`grp_relay`) — same mandatory packet-ack as every reliable-queue frame.
                            if msg_bytes.windows(9).any(|w| w == b"grp_relay") {
                                let relayed = {
                                    let list = contacts_recv.lock().unwrap();
                                    relayed_group_frame(msg_bytes, src_addr, &list)
                                };
                                if let Some((update, relayer)) = relayed {
                                    // The ACK goes to the member that handed the frame on: the frame's sender at this layer.
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, relayer).await;
                                    send_status_update(&status_tx_recv, update, &event_proxy_recv);
                                    continue;
                                }
                            }
                            if let Ok(((conversation_token, content_hash, want), sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_attach_req_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::AttachReqReceived {
                                        conversation_token,
                                        content_hash,
                                        want,
                                        frame_hash: *blake3::hash(msg_bytes).as_bytes(),
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // Sibling chain-reset (fork repair, ~200B). Same mandatory packet-ack as hist_page — it rides the reliable queue.
                            if let Ok(((conversation_token, sealed), sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_chain_reset_vsf(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::ChainResetReceived {
                                        conversation_token,
                                        sealed,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                            // Blind frames (blind_put/ack/get/srv, ≤~400B — always this small-frame path). Same MANDATORY packet-ack: they ride send_with_pubkey's reliable queue; an un-acked type retransmits forever and head-of-line-blocks chat.
                            if let Some((kind, payload, sender_pubkey)) =
                                crate::network::fgtw::protocol::parse_any_blind_frame(msg_bytes)
                            {
                                {
                                    packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, &sender_pubkey).await;
                                }
                                send_status_update(
                                    &status_tx_recv,
                                    StatusUpdate::BlindFrameReceived {
                                        kind,
                                        conversation_token: payload.conversation_token,
                                        request_id: payload.request_id,
                                        blob: payload.blob,
                                        found: payload.found,
                                        sent_osc: payload.sent_osc,
                                        sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                                        sender_addr: src_addr,
                                    },
                                    &event_proxy_recv,
                                );
                                continue;
                            }
                        }
                    }

                    match FgtwMessage::from_vsf_bytes(msg_bytes) {
                        Ok(message) => {
                            // Delivery ack for EVERY message sent thru PT's reliable stop-and-wait queue (send_with_pubkey), keyed by BLAKE3(bytes), so the sender stops retransmitting and its per-peer FIFO advances. This MUST list every reliably-queued type or that type retransmits FOREVER and head-of-line-blocks chat behind it. AvatarRequest/AvatarResponse were the missing entries: both go out via send_with_pubkey but were never acked, so a post-CLUTCH avatar request retransmitted until it blocked every chat message — the "messages stick" bug, hit hardest against an avatar-less peer that also sends no app-level response. Ping/pong are excluded on purpose: best-effort on their own schedule, NOT queued reliably, so acking them would be pointless noise. CLUTCH proof (ClutchComplete) is acked earlier in its own branch. Packet-acks are pt_ack frames handled earlier (no ack-of-ack). The delivery ack is pure transport "bytes received"; the app still sends its own semantic reply (MessageAck / avatar response).
                            let reliable = matches!(
                                message,
                                FgtwMessage::ChatMessage { .. }
                                    | FgtwMessage::MessageAck { .. }
                                    | FgtwMessage::AvatarRequest { .. }
                                    | FgtwMessage::AvatarResponse { .. }
                                    // Our new address, pushed to friends and the phonebook over the reliable queue (peers.rs). Unacked, it held the queue until the address was declared dead and the photons behind it were dropped.
                                    | FgtwMessage::PhonebookResponse { .. }
                            );
                            if reliable {
                                // Back the way the frame came (`packet_ack`): a relayed frame's ACK rides the relay to its sender's device.
                                let sender = match &message {
                                    FgtwMessage::ChatMessage { sender_pubkey, .. } | FgtwMessage::MessageAck { sender_pubkey, .. } | FgtwMessage::AvatarRequest { sender_pubkey, .. } => sender_pubkey.key,
                                    FgtwMessage::AvatarResponse { responder_pubkey, .. } | FgtwMessage::PhonebookResponse { responder_pubkey, .. } => responder_pubkey.key,
                                    _ => unreachable!("`reliable` names exactly these five"),
                                };
                                packet_ack(&socket_recv, &pt_recv, &keypair_recv, msg_bytes, src_addr, sender).await;
                            }
                            match message {
                                FgtwMessage::StatusPing {
                                    timestamp,
                                    sender_pubkey,
                                    provenance_hash,
                                } => {
                                    // Only respond to contacts (friends only)
                                    let is_contact = {
                                        let list = contacts_recv.lock().unwrap();
                                        list.iter().any(|p| *p == sender_pubkey)
                                    };
                                    if !is_contact {
                                        // BREADCRUMB, once per device (capped): the silent-forever drop that made the Jon incident undiagnosable from the deaf side. A legit-but-unknown device (a friend's fresh sibling our fold hasn't caught up to) dies HERE — the ftip tripwire on our next pong to their KNOWN devices is the heal; this line is the evidence.
                                        if !unknown_ping_logged.contains(sender_pubkey.as_bytes()) {
                                            if unknown_ping_logged.len() >= 64 {
                                                unknown_ping_logged.remove(0);
                                            }
                                            unknown_ping_logged.push(*sender_pubkey.as_bytes());
                                            crate::logf!("Status: ping from unknown device {} dropped — no contact's fold contains it (stale fold on OUR side, a stranger, or a revoked device)", crate::fp(sender_pubkey.as_bytes()));
                                        }
                                        continue;
                                    }

                                    // A ping is unasked, so its stamp is all that says it was made now and not captured last week (NET-04). A stale one is still answered, since the pong is what lets a device with a wrong clock see us; it earns no presence of its own, and ours for them comes from their pong to our own ping.
                                    let fresh = frame_stamp_fresh(timestamp);
                                    if !fresh && !stale_ping_logged.contains(sender_pubkey.as_bytes()) {
                                        // WHY: one line per device, kept to a bound so a stranger's replays cannot grow it.
                                        if stale_ping_logged.len() >= 1 << 6 {
                                            stale_ping_logged.remove(0);
                                        }
                                        stale_ping_logged.push(*sender_pubkey.as_bytes());
                                        crate::logf!("Status: ping from {} carries a stamp {}s from our time — answered, but it earns no presence (a replay, or a clock far from ours)", crate::fp(sender_pubkey.as_bytes()), eagle_time_now().abs_diff(timestamp) / vsf::OSCILLATIONS_PER_SECOND as u64);
                                    }

                                    // Reset failure counter - they're clearly online if they're pinging us
                                    if fresh {
                                        let mut failures = failed_pings_recv.lock().unwrap();
                                        failures.retain(|(k, _)| k != sender_pubkey.as_bytes());
                                    }

                                    // PING REFLECTION — the probe arm's asymmetry killer, on the steadier signal. A DIRECT ping from a known device proves src_addr is a working return path (their NAT opened it toward us), and for a relay-only pair it is the ONLY direct frame that ever arrives: the side with the validated path keeps it warm with pings, so the probe arm's reflection never gets a trigger (field 2026-08-13: Emma direct→Nick while both Nick devices held only her unreachable LAN row and pinged relay forever — both fleets publish self-claimed :4383 records no NAT honours). Probe back at the proven source; the ack validates OUR direction, and its observed-addr echo teaches us the true public mapping our next announce publishes. Relay-injected pings carry the sentinel address, which is_bogus_addr rejects.
                                    if sender_pubkey != our_pubkey_recv
                                        && !crate::network::traverse::gather::is_bogus_addr(
                                            &src_addr,
                                        )
                                    {
                                        let now = std::time::Instant::now();
                                        reverse_probed.retain(|(_, at)| {
                                            now.duration_since(*at)
                                                < std::time::Duration::from_secs(60)
                                        });
                                        if !reverse_probed
                                            .iter()
                                            .any(|(pk, _)| pk == sender_pubkey.as_bytes())
                                        {
                                            reverse_probed.push((*sender_pubkey.as_bytes(), now));
                                            let mut nonce = [0u8; 32];
                                            nonce.copy_from_slice(
                                                blake3::hash(src_addr.to_string().as_bytes())
                                                    .as_bytes(),
                                            );
                                            let (probe_bytes, provenance) =
                                                crate::network::traverse::punch::build_probe(
                                                    &keypair_recv,
                                                    our_pubkey_recv.clone(),
                                                    nonce,
                                                );
                                            {
                                                let mut probes =
                                                    pending_probes_recv.lock().unwrap();
                                                probes.insert(
                                                    provenance,
                                                    sender_pubkey.clone(),
                                                    src_addr,
                                                    now,
                                                );
                                            }
                                            udp::send(&socket_recv, &probe_bytes, src_addr).await;
                                            crate::logf!("TRAVERSE: reflecting probe at pinger {} — their direct ping proved the address, validating our own direction", src_addr);
                                        }
                                    }

                                    // RELAY-COORDINATED SIMULTANEOUS OPEN. A ping over the relay from a known device says: no direct path from them reached us, and they just punched our candidates. Answer inside their window — probe every address their signed record publishes (public, and LAN when it is plausibly ours), so both NATs see outbound traffic toward each other within one round trip. The ack matches by provenance like every other probe and validates the path.
                                    if src_addr == RELAY_ADDR && sender_pubkey != our_pubkey_recv {
                                        let now = std::time::Instant::now();
                                        relay_nudged.retain(|(_, at)| now.duration_since(*at) < std::time::Duration::from_secs(10));
                                        if !relay_nudged.iter().any(|(pk, _)| pk == sender_pubkey.as_bytes()) {
                                            relay_nudged.push((*sender_pubkey.as_bytes(), now));
                                            let record = peer_store_recv.lock().unwrap().get_all_peers().into_iter().find(|p| p.device_pubkey == sender_pubkey);
                                            let mut targets: Vec<SocketAddr> = Vec::new();
                                            if let Some(rec) = record {
                                                if !crate::network::traverse::gather::is_bogus_addr(&rec.ip) {
                                                    targets.push(rec.ip);
                                                }
                                                if let Some(std::net::IpAddr::V4(lan)) = rec.local_ip {
                                                    if fgtw::traverse::gather::peer_lan_reachable(lan, crate::network::udp::get_local_ip()) {
                                                        targets.push(SocketAddr::new(std::net::IpAddr::V4(lan), rec.lan_port()));
                                                    }
                                                }
                                            }
                                            if targets.is_empty() {
                                                crate::logf!("TRAVERSE: relay ping from {} — no published candidate to punch toward (their record holds no public address); only a mapped port or their reflexive can open this", crate::fp(sender_pubkey.as_bytes()));
                                            }
                                            for cand in &targets {
                                                let mut nonce = [0u8; 32];
                                                nonce.copy_from_slice(blake3::hash(format!("nudge:{cand}").as_bytes()).as_bytes());
                                                let (probe_bytes, provenance) = crate::network::traverse::punch::build_probe(&keypair_recv, our_pubkey_recv.clone(), nonce);
                                                pending_probes_recv.lock().unwrap().insert(provenance, sender_pubkey.clone(), *cand, now);
                                                udp::send(&socket_recv, &probe_bytes, *cand).await;
                                                crate::logf!("TRAVERSE: relay ping from {} — punching {} inside their window (coordinated open)", crate::fp(sender_pubkey.as_bytes()), cand);
                                            }
                                        }
                                    }

                                    // Mark sender as online (they pinged us, so they're online!) No sync_records from ping - we'll send our sync info in pong
                                    if fresh {
                                    send_status_update(
                                        &status_tx_recv,
                                        StatusUpdate::Online {
                                            peer_pubkey: sender_pubkey.clone(),
                                            is_online: true,
                                            peer_addr: None, // not adopted from an unsolicited frame (security audit NET-04): the reflected probe's ack validates the path instead
                                            sync_records: vec![],
                                            display_name: None,
                                            avatar_pin: None,
                                            locked_reports: None,
                                            about: None,
                                            fleet_tip: None,
                                            braid: None,
                                            profile_records: Vec::new(),
                                        },
                                        &event_proxy_recv,
                                    );
                                    }

                                    // Send pong (no avatar_id - avatars are fetched by handle)

                                    // Seal the sensitive tail — sync rows, name, avatar pin — to the PINGING device: the pong answers this specific ping, so it seals under exactly that device's pairwise key. No key yet (contact still loading, or a legacy/unknown device) → the pong carries NO sensitive tail at all: presence still works, and the tail arrives once the UI seeds the key. The inputs come from the same places as ever (provider for sync records, statics for own name/pin) — only the wire encoding changed.
                                    let seal_key = {
                                        let keys = pong_seal_keys_recv.lock().unwrap();
                                        keys.get(sender_pubkey.as_bytes()).copied()
                                    };
                                    let sealed = seal_key.and_then(|key| {
                                        let records = records_for_pong(&sync_records_recv.lock().unwrap(), rand::random());
                                        // About only to fleet siblings (disclosure policy, not crypto — the pairwise seal already bounds readers; this bounds what we SAY to a friend).
                                        let about = is_sibling_device(sender_pubkey.as_bytes())
                                            .then(crate::about_string);
                                        match crate::network::fgtw::protocol::seal_pong_sensitive(
                                            &crate::network::fgtw::protocol::PongTail {
                                                sync_records: records,
                                                display_name: profile_name(),
                                                avatar_pin: avatar_pin(),
                                                locked: locked_report(),
                                                about,
                                                // Sent unconditionally: the membership chain is public, the tip discloses nothing; the RECEIVER gates the compare (friend-only, folded-once, not superseded).
                                                fleet_tip: own_fleet_tip(),
                                                braid: Some(crate::crypto::chain::BRAID_CURRENT),
                                                profile: profile_records(),
                                                release: Some(own_release_claim()),
                                                book: Some(peer_store_recv.lock().unwrap().digest()),
                                                card: own_card(),
                                            },
                                            &key,
                                        ) {
                                            Ok(blob) => Some(blob),
                                            Err(e) => {
                                                crate::logf!("Status: pong tail seal failed for {} — sending tail-less: {}", crate::fp(sender_pubkey.as_bytes()), e);
                                                None
                                            }
                                        }
                                    });

                                    // Reflexive echo: tell the pinger the source address we saw its ping arrive from (canonicalised out of the dual-stack `::ffff:` form). This is the peer-echoed STUN primitive — the pinger learns its own public address on the exact UDP socket data flows over. Stays plaintext on purpose: it is the pinger's own address bootstrapping information, useful before any pairing exists.
                                    let pong = FgtwMessage::StatusPong {
                                        timestamp: eagle_time_now(),
                                        responder_pubkey: our_pubkey_recv.clone(),
                                        provenance_hash,
                                        observed_addr: Some(udp::canon_socketaddr(src_addr)),
                                        sealed,
                                    };

                                    let pong_bytes = pong.signed_bytes(&keypair_recv);
                                    if !pong_bytes.is_empty() {
                                        // Route back the way the ping came: UDP if direct, relay-pipe to the pinger's device key if this ping arrived over the relay (RELAY_ADDR).
                                        relay_reply(
                                            &socket_recv,
                                            &keypair_recv,
                                            src_addr,
                                            sender_pubkey.as_bytes(),
                                            &pong_bytes,
                                        )
                                        .await;
                                    }
                                }

                                FgtwMessage::StatusPong {
                                    timestamp: pong_timestamp,
                                    responder_pubkey,
                                    provenance_hash,
                                    observed_addr,
                                    sealed,
                                } => {
                                    // Find and remove matching pending ping
                                    let pending_ping = {
                                        let mut list = pending_recv.lock().unwrap();
                                        if let Some(idx) = list
                                            .iter()
                                            .position(|p| p.provenance_hash == provenance_hash)
                                        {
                                            Some(list.swap_remove(idx))
                                        } else {
                                            None
                                        }
                                    };

                                    // Torch every drop: a pong dying silently in one of these gates is indistinguishable from "peer never answers" in the field (observed: a contact sat TIMEOUT for 20 minutes while its punch acks flowed fine — whether its pongs were absent or discarded was unknowable from the log).
                                    let pending_ping = match pending_ping {
                                        Some(p) => p,
                                        None => {
                                            // LIVENESS SALVAGE: an unmatched pong (doze-delayed past expiry, an answered race twin, a fan-out duplicate) still PROVES the signing device is alive — discarding that fact kept siblings "offline" for whole sessions (hundreds of dropped pongs per day, the fleet-push killswitch + the amber/green ring flap). Verify the signature and count presence ONLY: no address adoption (the source isn't freshness-proven without the nonce match — a replayed pong from an attacker's address could poison the contact's ip), no sync/name/pin (those ride matched pongs). Strikes reset like any live verdict so dead-address fan-out pings can't out-vote a living device.
                                            // REPLAY BOUND (2026-09-07): the salvage credits liveness on signature alone — without a stamp check, a pong captured Tuesday replays fine on Friday and paints a device online (and leaks provable liveness). ±10 min tolerates doze delivery and clock skew; a matched pong needs none of this (the nonce IS freshness).
                                            let stamp_fresh = {
                                                let now = eagle_time_now();
                                                let bound = vsf::OSCILLATIONS_PER_SECOND as u64 * 600;
                                                // WHY/PROOF: `pong_timestamp` is the peer's — `(now - ts).abs()` of a crafted stamp wraps to i64::MIN and passes the bound; abs_diff is exact for every pair.
                                                now.abs_diff(pong_timestamp) <= bound
                                            };
                                            if !stamp_fresh {
                                                crate::logf!(
                                                    "Status: unmatched pong from {} ({}) REJECTED — stamp {}s out of bounds (replay or a badly skewed clock)",
                                                    crate::fp(responder_pubkey.as_bytes()),
                                                    src_addr,
                                                    eagle_time_now().abs_diff(pong_timestamp)
                                                        / vsf::OSCILLATIONS_PER_SECOND as u64
                                                );
                                            } else {
                                                {
                                                    let mut failures =
                                                        failed_pings_recv.lock().unwrap();
                                                    failures.retain(|(k, _)| {
                                                        k != responder_pubkey.as_bytes()
                                                    });
                                                }
                                                // SYNC RECORDS RIDE THE SALVAGE: the sealed tail is device-authenticated by the pairwise AEAD independent of ping-nonce freshness, and lane tips / row digests are replay-safe testimony (a replayed OLD tip clears strictly less; a stale digest at worst re-arms one recovery walk). Dropping them here starved receivers whose pongs consistently race to the wrong provenance — 127 salvaged pongs in one session, ZERO records processed, so the tip-clear/anchor-heal never saw the peer's heads (round-8 field, 2026-08-17). Name/pin/locked stay matched-pong-only: those mutate identity/trust state and lean on the nonce for replay protection.
                                                let salvaged = sealed
                                                    .as_ref()
                                                    .and_then(|blob| {
                                                        let key = pong_seal_keys_recv
                                                            .lock()
                                                            .unwrap()
                                                            .get(responder_pubkey.as_bytes())
                                                            .copied();
                                                        key.and_then(|k| {
                                                            crate::network::fgtw::protocol::open_pong_sensitive(blob, &k).ok()
                                                        })
                                                    })
                                                    .map(|t| (t.sync_records, t.about, t.fleet_tip, t.braid, t.display_name, t.avatar_pin, t.profile, t.release))
                                                    .unwrap_or_default();
                                                // The name and avatar pin ride the salvage too (2026-11-10): an announce pong is how a profile change reaches a friend now rather than at its next ping, and the tail is sealed to this device pair and stamp-bounded above.
                                                let (salvaged, about, fleet_tip, braid, salvaged_name, salvaged_pin, salvaged_profile, salvaged_release) = salvaged;
                                                // The release claim rides the announce too: a fresh build says what it holds on its first cycle, and a peer holding newer hands it over (network/peer_release.rs).
                                                if let Some(claim) = salvaged_release {
                                                    send_status_update(&status_tx_recv, StatusUpdate::ReleaseClaimed { device: *responder_pubkey.as_bytes(), claim }, &event_proxy_recv);
                                                }
                                                crate::logf!("Status: unmatched pong from {} ({}) — liveness + {} sync record(s) (late/twin/announce; no addr adoption)", crate::fp(responder_pubkey.as_bytes()), src_addr, salvaged.len());
                                                // A sibling of ours that answers on this LAN with no address held for it (a ferros Photon behind the identity service's address, 2026-11-17): its source is a candidate the UI pings there, and only a matched pong ever validates it.
                                                let heard = udp::canon_socketaddr(src_addr);
                                                if is_sibling_device(responder_pubkey.as_bytes()) && crate::network::traverse::is_lan_scope(&heard) {
                                                    send_status_update(&status_tx_recv, StatusUpdate::SiblingHeardAt { device: *responder_pubkey.as_bytes(), addr: heard }, &event_proxy_recv);
                                                }
                                                send_status_update(
                                                    &status_tx_recv,
                                                    StatusUpdate::Online {
                                                        peer_pubkey: responder_pubkey,
                                                        is_online: true,
                                                        // No addr ADOPTION — but the relay SENTINEL must survive, or the UI reads this positive report as direct and clears reached_via_relay: a relay-alive contact then rings green "direct via WAN" (field 2026-09-08, Jon on Leviathan). RELAY_ADDR is already the UI's skip-learning sentinel, so passing it adopts nothing.
                                                        peer_addr: (src_addr == RELAY_ADDR).then_some(RELAY_ADDR),
                                                        sync_records: salvaged,
                                                        display_name: salvaged_name,
                                                        avatar_pin: salvaged_pin,
                                                        locked_reports: None,
                                                        // The About IS adopted here (unlike name/pin/locked, which wait for a matched pong): it's the responder's own sealed self-description, and the boot ANNOUNCE (an unsolicited pong) is exactly how a fresh build reaches the fleet page without waiting out ping backoff (2026-08-31).
                                                        about,
                                                        // The boot ANNOUNCE lands in THIS arm (zero provenance never matches a pending ping) — the highest-value tripwire carrier: a fleet that just grew announces on the new sibling's first cycle.
                                                        fleet_tip,
                                                        braid,
                                                        // Owner-signed, so replay-safe in a way the bare fields are not: a replayed older record loses to the held newer one.
                                                        profile_records: salvaged_profile,
                                                    },
                                                    &event_proxy_recv,
                                                );
                                            }
                                            continue;
                                        }
                                    };

                                    // Verify responder matches who we pinged
                                    if responder_pubkey != pending_ping.recipient_pubkey {
                                        // Another device answered this provenance (a fleet sibling heard the fan-out, or a stale contact record routed the ping). The RESPONDER is provably alive if its signature holds — salvage that as presence-only, same terms as the unmatched arm. And the consumed pending entry still belongs to its intended recipient: put it back so their answer (or honest timeout) isn't silently voided.
                                        {
                                            {
                                                let mut failures =
                                                    failed_pings_recv.lock().unwrap();
                                                failures.retain(|(k, _)| {
                                                    k != responder_pubkey.as_bytes()
                                                });
                                            }
                                            // Same salvage as the unmatched arm: the RESPONDER's sealed tail is its own authenticated testimony — a fleet answering fan-out pings from devices we didn't name was the ONLY pong source some sessions ever saw, and 'liveness only' meant zero sync records all session (round-8 field, 2026-08-17). Tips/digests only; the bare name/pin/locked wait for a matched pong.
                                            // The profile RECORDS ride it (FLOWS.md "Profile" P1): they verify themselves against the owner's fold, so who carried them does not matter, and dropping them here is how a friend's avatar pin went missing (Brittany 2026-11-13, ~877 of her pongs answered by another device).
                                            let salvaged = sealed
                                                .as_ref()
                                                .and_then(|blob| {
                                                    let key = pong_seal_keys_recv
                                                        .lock()
                                                        .unwrap()
                                                        .get(responder_pubkey.as_bytes())
                                                        .copied();
                                                    key.and_then(|k| {
                                                        crate::network::fgtw::protocol::open_pong_sensitive(blob, &k).ok()
                                                    })
                                                })
                                                .map(|t| (t.sync_records, t.about, t.fleet_tip, t.braid, t.profile, t.release))
                                                .unwrap_or_default();
                                            let (salvaged, about, fleet_tip, braid, salvaged_profile, salvaged_release) = salvaged;
                                            if let Some(claim) = salvaged_release {
                                                send_status_update(&status_tx_recv, StatusUpdate::ReleaseClaimed { device: *responder_pubkey.as_bytes(), claim }, &event_proxy_recv);
                                            }
                                            // The responder answered for `pinged`: if no fold knows it, the UI refreshes the fold of whoever owns `pinged`.
                                            send_status_update(
                                                &status_tx_recv,
                                                StatusUpdate::ForeignResponder {
                                                    responder: responder_pubkey.clone(),
                                                    pinged: pending_ping.recipient_pubkey.clone(),
                                                },
                                                &event_proxy_recv,
                                            );
                                            crate::logf!("Status: pong answered by {} but we pinged {} — responder counted alive + {} sync record(s), ping re-armed for its recipient", crate::fp(responder_pubkey.as_bytes()), crate::fp(pending_ping.recipient_pubkey.as_bytes()), salvaged.len());
                                            {
                                                let heard = udp::canon_socketaddr(src_addr);
                                                if is_sibling_device(responder_pubkey.as_bytes()) && crate::network::traverse::is_lan_scope(&heard) {
                                                    send_status_update(&status_tx_recv, StatusUpdate::SiblingHeardAt { device: *responder_pubkey.as_bytes(), addr: heard }, &event_proxy_recv);
                                                }
                                            }
                                            send_status_update(
                                                &status_tx_recv,
                                                StatusUpdate::Online {
                                                    peer_pubkey: responder_pubkey,
                                                    is_online: true,
                                                    // Same relay-sentinel passthrough as the unmatched-pong arm (see above): adoption stays off, the tier stays honest.
                                                    peer_addr: (src_addr == RELAY_ADDR).then_some(RELAY_ADDR),
                                                    sync_records: salvaged,
                                                    display_name: None,
                                                    avatar_pin: None,
                                                    locked_reports: None,
                                                    about,
                                                    fleet_tip,
                                                    braid,
                                                    profile_records: salvaged_profile,
                                                },
                                                &event_proxy_recv,
                                            );
                                        }
                                        pending_recv.lock().unwrap().push(pending_ping);
                                        continue;
                                    }

                                    // Peer-echoed reflexive address, from a pong we just signature-verified: OUR public address as this contact saw our ping arrive on the data socket. The pong is contact-gated, so the echo is from a friend → trusted, adopt immediately. On an adoption change, push it to the app as `our_reflexive` (feeds candidate gathering + the announce).
                                    // Freshness: matched within the strike window = the historical fast path, full address trust. A LATE match (relay round-trip, doze) keeps every presence/sync/name semantic below but must not steer addresses — same replay posture as before the two-tier window.
                                    let fresh_match =
                                        pending_ping.sent_at.elapsed() < PING_STRIKE_AFTER;
                                    // The PROVEN address is the one we aimed at (see PendingPing::target_addr) — a real address only; a relay-aimed ping proves reachability, not a path.
                                    let proven_addr = (fresh_match
                                        && pending_ping.target_addr != RELAY_ADDR)
                                        .then_some(pending_ping.target_addr);
                                    if !fresh_match {
                                        crate::logf!(
                                            "Status: late pong matched from {} ({}) after {}s — presence honored, address held",
                                            crate::fp(responder_pubkey.as_bytes()),
                                            src_addr,
                                            pending_ping.sent_at.elapsed().as_secs()
                                        );
                                    }
                                    if let Some(obs) = observed_addr.filter(|_| fresh_match) {
                                        if crate::network::traverse::take_reflexive_reset() {
                                            reflexive.clear();
                                            crate::log("TRAVERSE: reflexive forgotten — the interface changed, relearning from the next pong");
                                        }
                                        if let Some(addr) = reflexive.record(
                                            udp::canon_socketaddr(obs),
                                            *responder_pubkey.as_bytes(),
                                            true,
                                        ) {
                                            crate::logf!("TRAVERSE: reflexive learned = {}", addr);
                                            send_status_update(
                                                &status_tx_recv,
                                                StatusUpdate::ReflexiveLearned { addr },
                                                &event_proxy_recv,
                                            );
                                        }
                                    }

                                    // Reset failure counter on successful pong (prevents bouncing) — and purge the device's OTHER still-pending pings. Each cycle fans pings across every known address (validated + LAN + public); the ones aimed at dead addresses expire 5s later and were each counted as a "consecutive failure", so a device answering perfectly on its LAN path still accrued strikes from its rotated cell address and flapped offline every few cycles (observed as hundreds of offline marks against a handful of online in a single session). One live path answering = the device is alive; the dead paths' pings must not outlive that verdict.
                                    {
                                        let mut failures = failed_pings_recv.lock().unwrap();
                                        failures.retain(|(k, _)| k != responder_pubkey.as_bytes());
                                        let mut list = pending_recv.lock().unwrap();
                                        list.retain(|p| p.recipient_pubkey != responder_pubkey);
                                    }

                                    // THE FROZEN-ADDRESS FIX (2026-09-02): this pong is signature-verified AND nonce-matched, so src_addr is the freshest PROVEN path to this device — re-aim every queued PT item (small packets + un-locked transfers) still burning retry ladders at stale addresses for it. Without this, addresses froze at enqueue and a same-LAN message sat 60s-to-minutes behind sprays at a wrong-subnet v4 and a dead cellular v6 while the proven path idled.
                                    if let Some(addr) = proven_addr {
                                        let mut pt_mgr = pt_recv.lock().unwrap();
                                        pt_mgr.retarget_peer(
                                            responder_pubkey.as_bytes(),
                                            addr,
                                            None,
                                        );
                                    }

                                    // Sensitive tail: an updated peer sends it ONLY sealed — open with the RESPONDING device's pairwise key (the signer, verified just above). A failed open (key not seeded yet, or a stale key across their re-attest) degrades to a tail-less pong: presence still lands, name/pin/sync simply wait for keys — and it logs once per device, not per pong. A legacy peer still sends the plaintext fields; keep honouring them until it updates.
                                    // `testified` = the sealed tail actually opened, so its locked set is this device's word.
                                    let (tail, testified) =
                                        match sealed {
                                            Some(blob) => {
                                                let key = {
                                                    let keys = pong_seal_keys_recv.lock().unwrap();
                                                    keys.get(responder_pubkey.as_bytes()).copied()
                                                };
                                                let opened = key.and_then(|k| {
                                                crate::network::fgtw::protocol::open_pong_sensitive(
                                                    &blob, &k,
                                                )
                                                .ok()
                                            });
                                                match opened {
                                                    Some(tail) => {
                                                        pong_open_failed.retain(|d| {
                                                            d != responder_pubkey.as_bytes()
                                                        });
                                                        (tail, true)
                                                    }
                                                    None => {
                                                        if !pong_open_failed
                                                            .contains(responder_pubkey.as_bytes())
                                                        {
                                                            pong_open_failed
                                                                .push(*responder_pubkey.as_bytes());
                                                            crate::logf!("Status: sealed pong tail from {} unopenable ({}) — treating as tail-less until keys agree", crate::fp(responder_pubkey.as_bytes()), if key.is_some() { "key mismatch" } else { "no pairwise key seeded yet" });
                                                            // Ask the UI thread to reseed the seal map — self-heal for the fresh-device ordering race (the map fills in fold order; a pong racing ahead stayed tail-less forever).
                                                            send_status_update(
                                                                &status_tx_recv,
                                                                StatusUpdate::PongSealMissing {
                                                                    device: responder_pubkey
                                                                        .clone(),
                                                                },
                                                                &event_proxy_recv,
                                                            );
                                                        }
                                                        (crate::network::fgtw::protocol::PongTail::default(), false)
                                                    }
                                                }
                                            }
                                            // No sealed tail: no key for our device on their side yet. Presence stands; the tail arrives once keys are seeded.
                                            None => (crate::network::fgtw::protocol::PongTail::default(), false),
                                        };

                                    // The release claim follows the presence it rides with (network/peer_release.rs): a peer holding less than we do is handed our manifest.
                                    let release_claim = tail.release.map(|claim| (*responder_pubkey.as_bytes(), claim));
                                    // The carried document claim rides the same presence: the UI compares it with what it holds for that person.
                                    let card_claim = tail.card.map(|(content, stamp)| (*responder_pubkey.as_bytes(), content, stamp));
                                    // THE BOOKS DIFFER (2026-11-26): the friend holds a phonebook other than ours, so we ask it for its book, once for this digest of theirs; it sees ours differ in our pong and asks for ours, and both end holding the union (every device keeps the whole phonebook while it fits, owner 2026-11-26).
                                    if let Some(theirs) = tail.book {
                                        if theirs != peer_store_recv.lock().unwrap().digest() {
                                            ask_book(src_addr, *responder_pubkey.as_bytes(), theirs);
                                        }
                                    }
                                    // Send status update with sync_records for retransmit handling
                                    send_status_update(
                                        &status_tx_recv,
                                        StatusUpdate::Online {
                                            peer_pubkey: responder_pubkey,
                                            is_online: true,
                                            // The app-layer adopter sees only the PROVEN aim (fresh match, real address) — never the arrival source, never late matches.
                                            peer_addr: proven_addr,
                                            sync_records: tail.sync_records,
                                            display_name: tail.display_name,
                                            avatar_pin: tail.avatar_pin,
                                            locked_reports: testified.then_some(tail.locked),
                                            about: tail.about,
                                            fleet_tip: tail.fleet_tip,
                                            braid: tail.braid,
                                            profile_records: tail.profile,
                                        },
                                        &event_proxy_recv,
                                    );
                                    if let Some((device, claim)) = release_claim {
                                        send_status_update(&status_tx_recv, StatusUpdate::ReleaseClaimed { device, claim }, &event_proxy_recv);
                                    }
                                    if let Some((device, content, stamp)) = card_claim {
                                        send_status_update(&status_tx_recv, StatusUpdate::CardClaimed { device, content, stamp }, &event_proxy_recv);
                                    }
                                }

                                // NOTE: ClutchOffer, ClutchInit, ClutchResponse, ClutchComplete handlers REMOVED Full 8-primitive CLUTCH uses TCP with ClutchOfferReceived and ClutchKemResponseReceived See docs/clutch.md Section 4.2 for the slot-based ceremony protocol.
                                FgtwMessage::ChatMessage {
                                    timestamp,
                                    conversation_token,
                                    lane,
                                    prev_msg_hp,
                                    ciphertext,
                                    sender_pubkey,
                                    era,
                                } => {
                                    // KNOWN DEVICE ONLY, and BEFORE the presence flip. The frame is self-authenticating (the signature proves possession of the signing key, nothing about WHO), so without this gate any key could flip a peer online, register an address, and inject an unknown-lane frame that drives the receiver's fork detectors — mirror the StatusPing allowlist gate. The full known∧not-refused decision runs on the UI thread (where refused_devices/locked_out live), keyed by sender_pubkey carried below.
                                    let is_contact = {
                                        let list = contacts_recv.lock().unwrap();
                                        list.iter().any(|p| *p == sender_pubkey)
                                    };
                                    // A GROUP member we never friended is admitted for its group's frames only (docs/molecules.md §2): the token scopes the trust at the door.
                                    if !is_contact && !molecule_admits(&conversation_token, &sender_pubkey.key) {
                                        continue;
                                    }

                                    // Twin collapse (see recent_chat_frames above): the same frame arriving via direct AND relay inside the window is one message, not two.
                                    {
                                        let now = std::time::Instant::now();
                                        recent_chat_frames.retain(|(_, at)| {
                                            now.duration_since(*at) < CHAT_TWIN_WINDOW
                                        });
                                        let mut token8 = [0u8; 8];
                                        token8.copy_from_slice(&conversation_token[..8]);
                                        let mut ct8 = [0u8; 8];
                                        ct8.copy_from_slice(
                                            &blake3::hash(&ciphertext).as_bytes()[..8],
                                        );
                                        let key = (token8, timestamp, ct8);
                                        if recent_chat_frames.iter().any(|(k, _)| *k == key) {
                                            crate::logf!("Status: collapsed twin chat frame (eagle_time {}) from {}", timestamp, src_addr);
                                            continue;
                                        }
                                        recent_chat_frames.push((key, now));
                                    }

                                    // A chat IS liveness proof — stronger than a pong. Clear the sender's ping-failure counter and mark them online, so the ping-timeout can't flip a peer offline while they're actively messaging us (the "shows offline but receives messages" bug).
                                    {
                                        let mut failures = failed_pings_recv.lock().unwrap();
                                        failures.retain(|(k, _)| k != sender_pubkey.as_bytes());
                                    }
                                    send_status_update(
                                        &status_tx_recv,
                                        StatusUpdate::Online {
                                            peer_pubkey: sender_pubkey.clone(),
                                            is_online: true,
                                            peer_addr: None, // not adopted from an unsolicited frame (security audit NET-04): the reflected probe's ack validates the path instead
                                            sync_records: vec![],
                                            display_name: None,
                                            avatar_pin: None,
                                            locked_reports: None,
                                            about: None,
                                            fleet_tip: None,
                                            braid: None,
                                            profile_records: Vec::new(),
                                        },
                                        &event_proxy_recv,
                                    );

                                    // NO notification from here: this layer sees only ciphertext, so it can't tell a real friend message from a chain probe or a sibling fleet-sync frame (the over-ding bug), and it can't name the sender. Notifications now fire POST-DECRYPT from the UI receive path (photon_app's ChatMessage handling) with real sender + text — the pre-decrypt path carries nothing because it no longer notifies. On Android that path still runs while backgrounded via the service tick, so the "notification matters exactly when the Activity is dead" property is preserved.

                                    // Forward to UI for decryption
                                    send_status_update(
                                        &status_tx_recv,
                                        StatusUpdate::ChatMessage {
                                            conversation_token,
                                            lane,
                                            prev_msg_hp,
                                            ciphertext,
                                            timestamp,
                                            sender_addr: src_addr,
                                            era,
                                            sender_pubkey,
                                            raw: msg_bytes.to_vec(),
                                            relayed_by: None,
                                        },
                                        &event_proxy_recv,
                                    );
                                }

                                FgtwMessage::MessageAck {
                                    timestamp: _,
                                    conversation_token,
                                    acked_eagle_time,
                                    plaintext_hash,
                                    sender_pubkey,
                                } => {
                                    crate::logf!(
                                        "Status: MESSAGE_ACK received from {} (eagle_time {})",
                                        src_addr,
                                        acked_eagle_time
                                    );

                                    // A signed ACK is liveness proof like a chat (field 2026-10-26, Azie: her phone ACKed every photon for a minute, direct and over the relay, while her ring stayed offline — the open-ping had gone unanswered and only a pong could flip it back). Same treatment as the chat arm: clear the ping-failure count, report the device online.
                                    {
                                        let mut failures = failed_pings_recv.lock().unwrap();
                                        failures.retain(|(k, _)| k != sender_pubkey.as_bytes());
                                    }
                                    send_status_update(
                                        &status_tx_recv,
                                        StatusUpdate::Online {
                                            peer_pubkey: sender_pubkey.clone(),
                                            is_online: true,
                                            peer_addr: None, // not adopted from an unsolicited frame (security audit NET-04): the reflected probe's ack validates the path instead
                                            sync_records: vec![],
                                            display_name: None,
                                            avatar_pin: None,
                                            locked_reports: None,
                                            about: None,
                                            fleet_tip: None,
                                            braid: None,
                                            profile_records: Vec::new(),
                                        },
                                        &event_proxy_recv,
                                    );

                                    send_status_update(
                                        &status_tx_recv,
                                        StatusUpdate::MessageAck {
                                            conversation_token,
                                            acked_eagle_time,
                                            plaintext_hash,
                                            sender_pubkey: sender_pubkey.key,
                                            sender_addr: src_addr,
                                        },
                                        &event_proxy_recv,
                                    );
                                }

                                FgtwMessage::AvatarRequest {
                                    timestamp,
                                    sender_pubkey,
                                    provenance_hash,
                                } => {
                                    crate::logf!(
                                        "Status: AVATAR_REQUEST received from {}",
                                        src_addr
                                    );

                                    // The answer is tens of kilobytes, sent where the request came from: a captured request replayed from another address would aim it there (NET-04).
                                    if !frame_stamp_fresh(timestamp) {
                                        crate::logf!("  -> dropped: its stamp is {}s from our time", eagle_time_now().abs_diff(timestamp) / vsf::OSCILLATIONS_PER_SECOND as u64);
                                        continue;
                                    }

                                    // Verify provenance binds sender_pubkey + timestamp, then the signature
                                    let provenance: [u8; 32] = blake3::hash(
                                        &[
                                            sender_pubkey.as_bytes().as_slice(),
                                            &timestamp.to_le_bytes(),
                                        ]
                                        .concat(),
                                    )
                                    .into();
                                    if provenance != provenance_hash {
                                        crate::log("  -> REJECTED (bad signature)");
                                        continue;
                                    }

                                    send_status_update(
                                        &status_tx_recv,
                                        StatusUpdate::AvatarRequestReceived {
                                            sender_pubkey,
                                            sender_addr: src_addr,
                                        },
                                        &event_proxy_recv,
                                    );
                                }

                                FgtwMessage::AvatarResponse {
                                    timestamp: _,
                                    responder_pubkey,
                                    provenance_hash,
                                    avatar_vsf,
                                } => {
                                    crate::logf!("Status: AVATAR_RESPONSE received from {} ({} bytes avatar)", src_addr, avatar_vsf.len());

                                    // Verify provenance is the avatar bytes' hash, then the signature
                                    let provenance: [u8; 32] = blake3::hash(&avatar_vsf).into();
                                    if provenance != provenance_hash {
                                        crate::log("  -> REJECTED (bad signature)");
                                        continue;
                                    }

                                    send_status_update(
                                        &status_tx_recv,
                                        StatusUpdate::AvatarReceived {
                                            responder_pubkey,
                                            avatar_vsf,
                                            sender_addr: src_addr,
                                        },
                                        &event_proxy_recv,
                                    );
                                }

                                FgtwMessage::Reflect {
                                    timestamp: _,
                                    sender_pubkey: _,
                                    provenance_hash,
                                } => {
                                    // Open-tier STUN: answer ANY signed node (not just contacts) with the source address we observed the request arrive from — this is what lets peers reflect for one another so nobody needs a central STUN server. Reveals only the requester's own address, so it's safe to serve openly; the P4 "serve directory" toggle will gate it (default on).
                                    let resp = FgtwMessage::ReflectResponse {
                                        timestamp: eagle_time_now(),
                                        responder_pubkey: our_pubkey_recv.clone(),
                                        provenance_hash,
                                        observed_addr: udp::canon_socketaddr(src_addr),
                                    };
                                    let resp_bytes = resp.signed_bytes(&keypair_recv);
                                    if !resp_bytes.is_empty() {
                                        udp::send(&socket_recv, &resp_bytes, src_addr).await;
                                    }
                                }

                                FgtwMessage::ReflectResponse {
                                    timestamp: _,
                                    responder_pubkey: _,
                                    provenance_hash,
                                    observed_addr,
                                } => {
                                    // Open-tier reflexive answer. Verify it's a signed reply, then feed the quorum buffer as UNtrusted — a stranger's claim about our address needs corroboration from a second source before we adopt and re-publish it (anti-poison). A contact's echo arrives via the trusted pong path instead.
                                    // ONLY AN ANSWER TO OUR OWN REFLECT COUNTS (security audit NET-07): an unsolicited one from a throwaway key used to cast a vote, and two of them adopted an address of the sender's choosing.
                                    if !take_ask(&outstanding_asks_recv, &provenance_hash) {
                                        continue;
                                    }
                                    if crate::network::traverse::take_reflexive_reset() {
                                        reflexive.clear();
                                        crate::log("TRAVERSE: reflexive forgotten — the interface changed, relearning from the next pong");
                                    }
                                    // The voter is the network origin the answer came from, not the key it was signed with: keys are free, source addresses are not.
                                    let voter: [u8; 32] = *blake3::hash(src_addr.ip().to_string().as_bytes()).as_bytes();
                                    if let Some(addr) = reflexive.record(
                                        udp::canon_socketaddr(observed_addr),
                                        voter,
                                        false,
                                    ) {
                                        crate::logf!("TRAVERSE: reflexive learned = {}", addr);
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::ReflexiveLearned { addr },
                                            &event_proxy_recv,
                                        );
                                    }
                                }

                                FgtwMessage::PunchProbe {
                                    timestamp: _,
                                    sender_pubkey,
                                    provenance_hash,
                                } => {
                                    // NEVER answer our OWN probe reflected back (LAN hairpin / multicast loopback). Our own device is in the contacts list (the self-contact + siblings), so it passes the friend gate below — and ACKing it validates a path TO OURSELVES, which poisons addressing exactly like the 0.0.0.0 sentinel did: sends go to our loopback and relay_to empties out. Observed as a device validating a direct path to its own LAN address.
                                    if sender_pubkey == our_pubkey_recv {
                                        continue;
                                    }
                                    // Friend-tier hole-punch: only a contact/fleet member's probe is answered (the data plane is friend-gated, same set as ping). Receiving the probe means their packet traversed our NAT; replying opens ours toward them, and the ack — echoing their provenance — lets them validate this exact `(local, remote)` path. The ack also carries the address we saw, doubling as a reflexive echo for them.
                                    let is_contact = {
                                        let list = contacts_recv.lock().unwrap();
                                        list.iter().any(|p| *p == sender_pubkey)
                                    };
                                    if !is_contact {
                                        continue;
                                    }
                                    let ack = crate::network::traverse::punch::build_probe_ack(
                                        &keypair_recv,
                                        our_pubkey_recv.clone(),
                                        provenance_hash,
                                        udp::canon_socketaddr(src_addr),
                                    );
                                    if !ack.is_empty() {
                                        udp::send(&socket_recv, &ack, src_addr).await;
                                    }
                                    // PROBE REFLECTION — the asymmetry killer. Their probe reaching us proves src_addr is a WORKING address for this device (their NAT opened toward us; our ack just rode back thru it) — yet we used to discard it after acking, so path validation was ONE-DIRECTIONAL by construction: the side with good candidates validated, the side without stayed relay-only forever (field, 2026-08-11: one end's published record carried no LAN address, so its peer probed only an unreachable WAN — "online but no direct path after 3 cycles — pending relay" — while its own probes kept arriving perfectly). Fire our own probe at the proven source; the existing ack machinery then validates OUR direction (PathValidated → endpoint election), no new wire format, no new trust: the probe was signature-verified against a known device above.
                                    if !crate::network::traverse::gather::is_bogus_addr(&src_addr) {
                                        let now = std::time::Instant::now();
                                        reverse_probed.retain(|(_, at)| {
                                            now.duration_since(*at)
                                                < std::time::Duration::from_secs(60)
                                        });
                                        if !reverse_probed
                                            .iter()
                                            .any(|(pk, _)| pk == sender_pubkey.as_bytes())
                                        {
                                            reverse_probed.push((*sender_pubkey.as_bytes(), now));
                                            let mut nonce = [0u8; 32];
                                            nonce.copy_from_slice(
                                                blake3::hash(src_addr.to_string().as_bytes())
                                                    .as_bytes(),
                                            );
                                            let (probe_bytes, provenance) =
                                                crate::network::traverse::punch::build_probe(
                                                    &keypair_recv,
                                                    our_pubkey_recv.clone(),
                                                    nonce,
                                                );
                                            {
                                                let mut probes =
                                                    pending_probes_recv.lock().unwrap();
                                                probes.insert(
                                                    provenance,
                                                    sender_pubkey.clone(),
                                                    src_addr,
                                                    now,
                                                );
                                            }
                                            udp::send(&socket_recv, &probe_bytes, src_addr).await;
                                            crate::logf!("TRAVERSE: reflecting probe back at {} — their probe proved the address, validating our own direction", src_addr);
                                        }
                                    }
                                }

                                FgtwMessage::PunchProbeAck {
                                    timestamp: _,
                                    responder_pubkey,
                                    provenance_hash,
                                    observed_addr,
                                } => {
                                    // A hole-punch we sent round-tripped. Gate on contact/fleet + signature, fold the reflexive echo the ack carries (trusted — from a contact), then match it to the probe we sent (by provenance) to report the validated direct path.
                                    let is_contact = {
                                        let list = contacts_recv.lock().unwrap();
                                        list.iter().any(|p| *p == responder_pubkey)
                                    };
                                    if !is_contact {
                                        continue;
                                    }
                                    // ONLY AN ACK TO A PROBE STILL OUTSTANDING (security audit NET-07): the observed address used to be adopted as trusted before the ack was matched to anything, so a contact's captured ack replayed later re-pointed our own address.
                                    if !pending_probes_recv.lock().unwrap().contains(&provenance_hash) {
                                        continue;
                                    }
                                    if crate::network::traverse::take_reflexive_reset() {
                                        reflexive.clear();
                                        crate::log("TRAVERSE: reflexive forgotten — the interface changed, relearning from the next pong");
                                    }
                                    if let Some(addr) = reflexive.record(
                                        udp::canon_socketaddr(observed_addr),
                                        *responder_pubkey.as_bytes(),
                                        true,
                                    ) {
                                        crate::logf!("TRAVERSE: reflexive learned = {}", addr);
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::ReflexiveLearned { addr },
                                            &event_proxy_recv,
                                        );
                                    }
                                    // Resolve the probe → validated path. `resolve` removes the entry so a replayed ack can't re-validate.
                                    let resolved = {
                                        pending_probes_recv
                                            .lock()
                                            .unwrap()
                                            .resolve(&provenance_hash)
                                    };
                                    if let Some((peer, target)) = resolved {
                                        // THE PATH IS WHERE THE ANSWER CAME FROM, never merely where the probe went: the answer's source is the one address proven both ways (its datagram reached us, and our reply to it rides the pinhole it just opened).
                                        // Crediting the probed address let an answer from another address validate a path nothing read (Brittany 2026-11-12: probe to ...10d8 answered from ...b379, and every photon after went to ...10d8 alone).
                                        let path = crate::network::traverse::punch::answered_path(target, src_addr);
                                        if udp::canon_socketaddr(path) != udp::canon_socketaddr(target) {
                                            crate::logf!(
                                                "TRAVERSE: the probe went to {} but the answer came from {} — the path is credited to the answer's source",
                                                target,
                                                src_addr
                                            );
                                        }
                                        crate::logf!(
                                            "TRAVERSE: ACK from {} — path validated {}",
                                            src_addr,
                                            path
                                        );
                                        // The path reaches the device that SIGNED the ack, not the one the probe was aimed at.
                                        // Crediting `peer` let another contact's device at the same address (a shared 192.168.1.2 on two home LANs, a sibling behind one NAT) hold a friend's path "validated" forever: the relay leg stayed off, every ping went to the wrong device, and the friend sat offline while chat and ACKs flowed over the relay all day (Daniel 2026-11-06).
                                        if responder_pubkey != peer {
                                            crate::logf!(
                                                "TRAVERSE: the probe at {} was for device {} but device {} answered it — the path is credited to the answerer",
                                                target,
                                                crate::fp(peer.as_bytes()),
                                                crate::fp(responder_pubkey.as_bytes())
                                            );
                                        }
                                        // A signed ack to OUR OWN probe is the device answering directly — liveness as strong as a pong, so it clears the miss count too.
                                        // Mom 2026-10-23: her validated path acked every cycle while no direct pong ever came back, so three missed pings marked her offline, the offline verdict dropped the path, and the next cycle restarted at relay — amber again.
                                        {
                                            let mut failures = failed_pings_recv.lock().unwrap();
                                            failures.retain(|(k, _)| k != responder_pubkey.as_bytes());
                                        }
                                        send_status_update(
                                            &status_tx_recv,
                                            StatusUpdate::PathValidated {
                                                peer_pubkey: responder_pubkey,
                                                remote: path,
                                            },
                                            &event_proxy_recv,
                                        );
                                    }
                                }

                                FgtwMessage::PhonebookRequest {
                                    timestamp,
                                    sender_pubkey,
                                    provenance_hash,
                                } => {
                                    // The answer is the whole book, sent where the request came from: a captured request replayed from another address would hand the book to whoever replayed it (NET-04).
                                    if !frame_stamp_fresh(timestamp) {
                                        crate::logf!("PHONEBOOK: request from {} dropped — its stamp is {}s from our time", crate::fp(sender_pubkey.as_bytes()), eagle_time_now().abs_diff(timestamp) / vsf::OSCILLATIONS_PER_SECOND as u64);
                                        continue;
                                    }
                                    // Peers-are-FGTW gossip: a contact whose own fgtw is unreachable asks us for the peer records we hold. Friend-gated (same set as ping/probe) + signature-verified. We reply with our self-signed records; each verifies on its own, so this relay is untrusted — we can carry a device's entry but can't forge or redirect it.
                                    let is_contact = {
                                        let list = contacts_recv.lock().unwrap();
                                        list.iter().any(|p| *p == sender_pubkey)
                                    };
                                    if !is_contact {
                                        continue;
                                    }
                                    let peers = peer_store_recv.lock().unwrap().get_all_peers();
                                    // Sign the ECHOED request provenance — proves we saw this exact request and are a valid device; the records carry their own trust.
                                    // The whole book in chunks a datagram carries whole, each echoing the request, and over the relay when the request came that way (2026-11-26): one datagram stops fitting at a few dozen records, and a reply to a relayed request sent by UDP went to 0.0.0.0.
                                    for chunk in peers.chunks(PHONEBOOK_CHUNK) {
                                        let resp = FgtwMessage::PhonebookResponse {
                                            timestamp: eagle_time_now(),
                                            responder_pubkey: our_pubkey_recv.clone(),
                                            provenance_hash,
                                            peers: chunk.to_vec(),
                                        };
                                        let resp_bytes = resp.signed_bytes(&keypair_recv);
                                        if !resp_bytes.is_empty() {
                                            relay_reply(&socket_recv, &keypair_recv, src_addr, sender_pubkey.as_bytes(), &resp_bytes).await;
                                        }
                                    }
                                }

                                FgtwMessage::PhonebookResponse {
                                    timestamp: _,
                                    responder_pubkey,
                                    provenance_hash,
                                    peers,
                                } => {
                                    // THE ANSWER IS THE RESPONDER'S, AND TO OUR QUESTION (security audit NET-06): its signature over the echoed provenance was never checked, and a response that answered nothing we asked was merged all the same. A push (one record, the sender's own) is not an answer and stands on its record's own signature.
                                    // A whole book arrives in several chunks (PHONEBOOK_CHUNK), each echoing the one request: the request stays open for all of them, ageing out of the bounded ask ring as newer asks arrive.
                                    let solicited = has_ask(&outstanding_asks_recv, &provenance_hash);
                                    let own_push = peers.len() == 1 && peers[0].device_pubkey.as_bytes() == responder_pubkey.as_bytes();
                                    // A record passed on by one of our own devices (docs/phonebook-web.md "Changes travel to the people who care"): a friend told our sibling where it moved, and our sibling tells us. Each record still verifies by its owner's own signature in merge_peer.
                                    let sibling_pass = !solicited && !own_push && is_sibling_device(responder_pubkey.as_bytes());
                                    if !solicited && !own_push && !sibling_pass {
                                        continue;
                                    }
                                    // A friend answered our phonebook request. Gate on contact (only merge gossip from a friend); each record is self-signed, and `merge_peer` rejects anything that doesn't verify, so a lying responder can't inject forged rows — it can only fail to help. The app harvests the shared store on its next stalled-contact tick.
                                    let is_contact = {
                                        let list = contacts_recv.lock().unwrap();
                                        list.iter().any(|p| *p == responder_pubkey)
                                    };
                                    // A group member we never friended may push its OWN record only (one record, its own device): enough for a group wave to find it, nothing of anyone else's.
                                    let member_push = !is_contact && peers.len() == 1 && peers[0].device_pubkey.as_bytes() == responder_pubkey.as_bytes() && molecule_member_device(responder_pubkey.as_bytes());
                                    // Anyone's own self-signed record is phonebook news: every device keeps the whole phonebook while it fits (owner, 2026-11-26), and the store's friend priority means a stranger's record can never push out a friend's.
                                    let stranger_own = !is_contact && !member_push && own_push;
                                    if !is_contact && !member_push && !stranger_own {
                                        continue;
                                    }
                                    // A signed phonebook answer or push is a device answering, as a pong is: it counts as a node.
                                    peer_store_recv.lock().unwrap().note_heard(responder_pubkey.as_bytes(), true);
                                    // An unsolicited PUSH (one record, the sender's own) rather than an answer to our request.
                                    let is_push = peers.len() == 1 && peers[0].device_pubkey.as_bytes() == responder_pubkey.as_bytes();
                                    let pushed = (is_push && is_contact).then(|| peers[0].clone());
                                    let mut merged = 0usize;
                                    // PUSH ECHOES DON'T RE-AIM, COUNTER-PUSH, OR GET ANSWERED (field 2026-09-13 22:08, the re-aim storm: one real drought push entered the reciprocity pair — re-aim + request-back on receive, answer-with-ourselves on push — and with no damping the two phones ping-ponged pushes at 1 Hz for the rest of the wave, re-aiming at the SAME address every second while the transport drowned). A push naming the address media already aims at changes nothing: it is the reflection of our own push, and every reciprocal action stops at it.
                                    let mut push_echo = false;
                                    {
                                        let wave_peer = crate::wave::wave_peer_device();
                                        let mut store = peer_store_recv.lock().unwrap();
                                        for rec in peers {
                                            // The wave's own peer told us where it moved: aim media there at once rather than waiting for the drought probe (push reroute, 2026-09-11). The record self-verifies inside merge_peer and only a strictly newer one is adopted, so this cannot be replayed backwards. A LAN-scope address is left to the probe's policy — it is only a route if we share that LAN.
                                            let live = wave_peer == Some(*rec.device_pubkey.as_bytes());
                                            let moved_to = rec.ip;
                                            let rec_dev = *rec.device_pubkey.as_bytes();
                                            if store.merge_peer(rec) {
                                                merged += 1;
                                                let lan_scope = matches!(moved_to.ip().to_canonical(), std::net::IpAddr::V4(v4) if crate::network::traverse::gather::is_private_ipv4(v4));
                                                let unchanged = crate::wave::wave_tx_addr().is_some_and(|cur| {
                                                    cur.port() == moved_to.port() && cur.ip().to_canonical() == moved_to.ip().to_canonical()
                                                });
                                                if live && unchanged {
                                                    push_echo = true;
                                                }
                                                if live && !unchanged && !lan_scope && !crate::network::traverse::gather::is_bogus_addr(&moved_to) {
                                                    crate::logf!("WAVE: the wave's peer pushed a new address — media re-aimed at {}", moved_to);
                                                    crate::wave::set_peer_redirect(moved_to);
                                                    // THE OTHER HALF (field 2026-09-12, wifi off mid-wave): we re-aimed at their new cellular address, a carrier NAT that opens only for flows THEY start — and they were still probing our old door. The UI pushes OUR freshest record to this device on the next tick (the store reply below can be stale).
                                                    crate::wave::request_address_push(rec_dev);
                                                }
                                            }
                                        }
                                    }
                                    if merged > 0 {
                                        crate::logf!(
                                            "GOSSIP: merged {} peer record(s) from {}",
                                            merged,
                                            src_addr
                                        );
                                    }
                                    // A friend's own fresh address goes on to our siblings, once: the UI passes it, and a record our sibling passes to us goes no further.
                                    if let (Some(record), true) = (pushed, merged > 0) {
                                        send_status_update(&status_tx_recv, StatusUpdate::AddressPushed { record }, &event_proxy_recv);
                                    }
                                    // ANSWER A PUSH WITH OURSELVES (push reroute, step two, 2026-09-11): the device that just told us where it moved is the one most likely to hold nothing for us. Reply with our own signed record over the relay — only when the push was NEW to us, so the exchange settles after one round each way (our reply is not new to them a second time).
                                    if is_push && merged > 0 && !push_echo && !stranger_own {
                                        let ours = peer_store_recv
                                            .lock()
                                            .unwrap()
                                            .get_all_peers()
                                            .into_iter()
                                            .find(|p| p.device_pubkey.as_bytes() == our_pubkey_recv.as_bytes());
                                        if let Some(rec) = ours {
                                            let provenance = *blake3::hash(rec.device_pubkey.as_bytes()).as_bytes();
                                            let reply = FgtwMessage::PhonebookResponse {
                                                timestamp: eagle_time_now(),
                                                responder_pubkey: our_pubkey_recv.clone(),
                                                provenance_hash: provenance,
                                                peers: vec![rec],
                                            };
                                            let bytes = reply.signed_bytes(&keypair_recv);
                                            if !bytes.is_empty() {
                                                crate::logf!("PHONEBOOK: answering {}'s address push with our own record", crate::fp(responder_pubkey.as_bytes()));
                                                // Its own task, never awaited on the receive loop (see relay_reply).
                                                let kp = keypair_recv.clone();
                                                let dev = *responder_pubkey.as_bytes();
                                                tokio::spawn(async move {
                                                    if let Err(e) = crate::network::fgtw::relay::send_via_relay(&kp, &dev, &bytes).await {
                                                        crate::logf!("PHONEBOOK: push answer failed: {}", e);
                                                    }
                                                });
                                            }
                                        }
                                    }
                                }

                                _ => {
                                    crate::log("Status: Unknown message type received");
                                }
                            }
                        }
                        Err(e) => {
                            // A datagram no parser claims, named in ONE bounded line (security audit NET-10): the old whole-packet hex dump cost three bytes of log and a String per byte received, synchronously on this loop — 85 maximum-size garbage datagrams rolled the entire 16 MiB log and took the forensics with it.
                            unparsed_datagram_log(&e, msg_bytes, src_addr);
                        }
                    }
                }
                Err(_) => {}
            }
        }
    });

    // Attachment progress throttle state (see the PT tick block).
    let mut last_progress_push = std::time::Instant::now();
    let mut last_progress_snap: Vec<crate::network::pt::TransferProgress> = Vec::new();

    // The history relay copy's budget (one post in flight per device, a cool-off after a failed one).
    let history_relay_budget = Arc::new(Mutex::new(HistoryRelayBudget::default()));

    // Main event loop
    loop {
        match ping_rx.try_recv() {
            Ok(request) => {
                let timestamp = eagle_time_now();
                let provenance_hash = compute_provenance_hash(&our_pubkey, timestamp);


                // Send ping (no avatar_id - avatars are fetched by handle)
                let ping = FgtwMessage::StatusPing {
                    timestamp,
                    sender_pubkey: our_pubkey.clone(),
                    provenance_hash,
                };

                let msg_bytes = ping.signed_bytes(&keypair);
                if msg_bytes.is_empty() {
                    crate::logf!("Status: PING build failed for {}", request.peer_addr);
                    continue;
                }

                // Store pending ping
                {
                    let mut list = pending.lock().unwrap();
                    list.push(PendingPing {
                        recipient_pubkey: request.peer_pubkey.clone(),
                        provenance_hash,
                        sent_at: Instant::now(),
                        struck: false,
                        target_addr: request.peer_addr,
                    });
                }

                udp::send(&socket, &msg_bytes, request.peer_addr).await;

                // UDP-OBSERVED SELF-DISCOVERY (the record-heal bootstrap): while the app holds no UDP-confirmed reflexive, every direct ping carries a Reflect beside it. Any signed node answers with the source it saw; two distinct answers pass the anti-poison quorum, ReflexiveLearned adopts, and the next announce publishes the TRUE mapping instead of the self-claimed bind port (field 2026-08-13: both Nick devices published identical :4383 records no NAT honours, stranding every peer without a working record on relay). Self-extinguishing — the app drops the flag on the first quorum-adopted learn. Reuses the ping's signed provenance; the serve arm only verifies the signature and echoes the observed source.
                if needs_reflect.load(std::sync::atomic::Ordering::Relaxed)
                    && !crate::network::traverse::gather::is_bogus_addr(&request.peer_addr)
                {
                    note_ask(&outstanding_asks, provenance_hash);
                    let reflect = FgtwMessage::Reflect {
                        timestamp,
                        sender_pubkey: our_pubkey.clone(),
                        provenance_hash,
                    };
                    let reflect_bytes = reflect.signed_bytes(&keypair);
                    if !reflect_bytes.is_empty() {
                        udp::send(&socket, &reflect_bytes, request.peer_addr).await;
                    }
                }

                // BOOT ANNOUNCE (see PingRequest::announce): one unsolicited pong beside the first ping to each sibling — the pong's sealed tail is the ONLY carrier of per-device About, so without this a freshly updated device teaches its peers nothing until THEIR backoff (up to ~an hour) next pings us (field 2026-08-31: fleet page showed 71.0 for a host running 71.1 until the guest restarted). Zero provenance is the established unmatched-pong shape — the peer's "pinged 00000000" arm ingests the tail, counts us alive, and re-arms its own ping.
                if request.announce {
                    let a_prov = [0u8; 32];
                    let seal_key = {
                        let keys = pong_seal_keys.lock().unwrap();
                        keys.get(request.peer_pubkey.as_bytes()).copied()
                    };
                    let sealed = seal_key.and_then(|key| {
                        let records = records_for_pong(&sync_records_provider.lock().unwrap(), rand::random());
                        let about = is_sibling_device(request.peer_pubkey.as_bytes())
                            .then(crate::about_string);
                        crate::network::fgtw::protocol::seal_pong_sensitive(
                            &crate::network::fgtw::protocol::PongTail {
                                sync_records: records,
                                display_name: profile_name(),
                                avatar_pin: avatar_pin(),
                                locked: locked_report(),
                                about,
                                fleet_tip: own_fleet_tip(),
                                braid: Some(crate::crypto::chain::BRAID_CURRENT),
                                profile: profile_records(),
                                release: Some(own_release_claim()),
                                book: Some(peer_store.lock().unwrap().digest()),
                                card: own_card(),
                            },
                            &key,
                        )
                        .ok()
                    });
                    let announce = FgtwMessage::StatusPong {
                        timestamp: eagle_time_now(),
                        responder_pubkey: our_pubkey.clone(),
                        provenance_hash: a_prov,
                        observed_addr: None,
                        sealed,
                    };
                    let a_bytes = announce.signed_bytes(&keypair);
                    if !a_bytes.is_empty() {
                        if !crate::network::traverse::gather::is_bogus_addr(&request.peer_addr) {
                            udp::send(&socket, &a_bytes, request.peer_addr).await;
                        }
                        for dev in &request.relay_to {
                            let kp = keypair.clone();
                            let dev = *dev;
                            let bytes = a_bytes.clone();
                            tokio::spawn(async move {
                                let sent = crate::network::fgtw::relay::send_via_relay(&kp, &dev, &bytes).await;
                                crate::log_err!(sent, "RELAY: announce over the relay pipe");
                            });
                        }
                    }
                }

                // No direct path → also ping over the relay pipe so PRESENCE works for a relay-only peer.
                // The peer receives it on its pipe and pongs back over its own pipe; each side flips the other online (reached_via_relay). Best-effort — a live pipe means the peer is reachable; a dropped frame just means they're offline, which a missed pong already conveys.
                // DETACHED, never awaited in the ping loop. Each relayed ping is an HTTPS round trip to the worker — ~1.3s when the recipient is offline — and awaiting them in sequence serialised the whole presence sweep behind the slowest unreachable contact: 8.1 seconds of frozen UI in one measured stall, which is what a sweep across several dozing peers costs. Presence is best-effort by design, so the result is worth nothing to us here: a live pipe means they are reachable and a dropped frame means they are not, which the missed pong already conveys.
                for dev in &request.relay_to {
                    let kp = keypair.clone();
                    let dev = *dev;
                    let bytes = msg_bytes.clone();
                    tokio::spawn(async move {
                        if let Err(e) =
                            crate::network::fgtw::relay::send_via_relay(&kp, &dev, &bytes).await
                        {
                            crate::logf!("RELAY: ping to {} failed: {}", hex::encode(&dev[..4]), e);
                        }
                    });
                }

                // Fire hole-punch probes at the peer's candidates (piggybacked on the ping cycle). Sending each probe opens our NAT toward that candidate; a friend's ack — matched by provenance in `pending_probes` — validates that path. Candidates arrive best-first, so the first to round-trip (usually the lowest-latency path) wins. The nonce is derived from the candidate so concurrent probes get distinct provenances.
                for cand in &request.punch_candidates {
                    let mut nonce = [0u8; 32];
                    nonce.copy_from_slice(blake3::hash(cand.to_string().as_bytes()).as_bytes());
                    let (probe_bytes, provenance) = crate::network::traverse::punch::build_probe(
                        &keypair,
                        our_pubkey.clone(),
                        nonce,
                    );
                    {
                        let mut probes = pending_probes.lock().unwrap();
                        probes.insert(
                            provenance,
                            request.peer_pubkey.clone(),
                            *cand,
                            Instant::now(),
                        );
                    }
                    udp::send(&socket, &probe_bytes, *cand).await;
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
        }

        // Fire any queued phonebook-gossip requests: ask a reachable peer for the peer records it holds, so a friend we CAN'T reach (our fgtw is flaky) is learned from one we can. Small signed control message, best-effort like a ping; the response merges into the shared store.
        while let Ok(addr) = phonebook_req_rx.try_recv() {
            let ts = eagle_time_now();
            let prov = compute_provenance_hash(&our_pubkey, ts);
            note_ask(&outstanding_asks, prov);
            let req = FgtwMessage::PhonebookRequest {
                timestamp: ts,
                sender_pubkey: our_pubkey.clone(),
                provenance_hash: prov,
            };
            let bytes = req.signed_bytes(&keypair);
            if !bytes.is_empty() {
                udp::send(&socket, &bytes, addr).await;
            }
        }
        // The books a pong said differ (`ask_book`): each asked where its friend was heard, over the relay when that is where it came from.
        let book_asks: Vec<(SocketAddr, [u8; 32])> = std::mem::take(&mut *BOOK_ASKS.lock().unwrap());
        for (addr, device) in book_asks {
            let ts = eagle_time_now();
            let prov = compute_provenance_hash(&our_pubkey, ts);
            note_ask(&outstanding_asks, prov);
            // Signed like the direct ask above: a phonebook request is a signed frame, and the unsigned encoder panics on one (the stand-in aborted here 2026-12-23, its first book ask over the relay).
            let bytes = FgtwMessage::PhonebookRequest { timestamp: ts, sender_pubkey: our_pubkey.clone(), provenance_hash: prov }.signed_bytes(&keypair);
            if !bytes.is_empty() {
                relay_reply(&socket, &keypair, addr, &device, &bytes).await;
            }
        }

        // Drop hole-punch probes that never round-tripped (unreachable candidate / symmetric NAT), so pending_probes doesn't grow unbounded across ping cycles.
        {
            pending_probes.lock().unwrap().expire(Instant::now());
        }

        // Strike pings unanswered past PING_STRIKE_AFTER, but keep them MATCHABLE until PING_MATCH_WINDOW (two-tier window — see PendingPing). Hysteresis unchanged: offline only after OFFLINE_THRESHOLD consecutive failures.
        {
            let mut list = pending.lock().unwrap();
            let mut failures = failed_pings.lock().unwrap();
            let now = Instant::now();
            let timeout = PING_STRIKE_AFTER;

            // Find newly-struck pings and increment failure counters — ONE strike per device per sweep, however many of its pings expired. The multi-address fan-out (validated + LAN + public) parks several pings per device per cycle; counting each expiry burned the 3-strike "consecutive failures" budget in a single cycle (the field log's same-millisecond 2/3→3/3 pairs), turning one round of dead addresses into an instant offline. Each entry strikes at most ONCE (struck flag), so the longer matchable tail never re-strikes.
            let mut expired: Vec<_> = list
                .iter()
                .filter(|ping| !ping.struck && now.duration_since(ping.sent_at) >= timeout)
                .map(|ping| ping.recipient_pubkey.clone())
                .collect();
            expired.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
            expired.dedup();

            for pubkey in expired {
                let pubkey_bytes = *pubkey.as_bytes();
                // Find or insert entry with linear search
                let count =
                    if let Some(entry) = failures.iter_mut().find(|(k, _)| *k == pubkey_bytes) {
                        // WHY/PROOF: a u8 of failed pings to one peer — an unreachable device passes 255, and a wrap would reset its count below the threshold it gates.
                        entry.1 = entry.1.saturating_add(1);
                        entry.1
                    } else {
                        failures.push((pubkey_bytes, 1));
                        1
                    };

                if count >= OFFLINE_THRESHOLD {
                    // Enough consecutive failures - mark offline
                    crate::logf!(
                        "Status: TIMEOUT ({} consecutive) - {} marked offline",
                        count,
                        hex::encode(&pubkey_bytes[..8])
                    );
                    send_status_update(
                        &status_tx,
                        StatusUpdate::Online {
                            peer_pubkey: pubkey,
                            is_online: false,
                            peer_addr: None,      // No address for offline
                            sync_records: vec![], // No sync for offline
                            display_name: None,
                            avatar_pin: None,
                            locked_reports: None,
                            about: None,
                            fleet_tip: None,
                            braid: None,
                            profile_records: Vec::new(),
                        },
                        &event_proxy,
                    );
                    // Reset counter after marking offline (so we can detect coming back online)
                    failures.retain(|(k, _)| *k != pubkey_bytes);
                } else {
                    crate::logf!(
                        "Status: TIMEOUT ({}/{}) - {} (waiting for more failures before offline)",
                        count,
                        OFFLINE_THRESHOLD,
                        hex::encode(&pubkey_bytes[..8])
                    );
                }
            }

            for ping in list.iter_mut() {
                if now.duration_since(ping.sent_at) >= timeout {
                    ping.struck = true;
                }
            }
            list.retain(|ping| now.duration_since(ping.sent_at) < PING_MATCH_WINDOW);
        }

        // NOTE: "Process CLUTCH requests" block REMOVED Full 8-primitive CLUTCH uses ClutchOfferRequest and ClutchKemResponseRequest which are processed below using TCP/PT transport.

        // Process message requests (encrypted chat messages - CHAIN format) Routed thru PT for unified transport (UDP → TCP after 1s → relay fallback)
        while let Ok(request) = message_rx.try_recv() {
            // Use the eagle_time from encryption - nonce is derived from this so we MUST use the same timestamp the sender encrypted with
            let timestamp = request.eagle_time;

            crate::logf!(
                "Status: Sending CHAT_MESSAGE to {} (tok {}...) via PT",
                request.peer_addr,
                hex::encode(&request.conversation_token[..4])
            );

            let msg = FgtwMessage::ChatMessage {
                timestamp,
                conversation_token: request.conversation_token,
                lane: request.lane,
                prev_msg_hp: request.prev_msg_hp,
                ciphertext: request.ciphertext,
                sender_pubkey: our_pubkey.clone(),
                era: request.era,
            };

            let msg_bytes = msg.signed_bytes(&keypair);
            if !msg_bytes.is_empty() {
                // Direct leg — ONLY for a peer that actually has a direct address. A relay-only peer arrives here carrying `RELAY_ADDR` (the caller says so explicitly: "peer_addr is unused for delivery here … the relay_to carries it"), and handing that to PT's RELIABLE queue enqueues a packet that can never be ACKed, burns the whole retry ladder, and head-of-line-blocks the real messages behind it — 86% of one device's PT retransmits were exactly this.
                // Same guard the history drain below already applies for the same reason; the relay fan-out that follows is the delivery path for these peers and is deliberately left outside the `if`.
                if !crate::network::traverse::gather::is_bogus_addr(&request.peer_addr) {
                    // Route thru PT - handles UDP, TCP after 1s, relay fallback
                    let (pt_bytes, refused) = {
                        let mut pt_mgr = pt.lock().unwrap();
                        let refused = pt_mgr.refuses(request.peer_addr, None, msg_bytes.len());
                        let bytes = pt_mgr.send_with_pubkey(
                            request.peer_addr,
                            msg_bytes.clone(),
                            Some(request.recipient_pubkey),
                            crate::network::pt_now(),
                        );
                        (bytes, refused)
                    };
                    if refused {
                        relay_refused_send("chat", &keypair, request.peer_addr, request.recipient_pubkey, &request.relay_to, &msg_bytes);
                    }
                    // PT returns the first wire bytes to send, or EMPTY if this packet queued behind an in-flight one for this peer (stop-and-wait) — in that case tick() sends it once the head is acked. Don't emit an empty datagram.
                    if !pt_bytes.is_empty() {
                        udp::send(&socket, &pt_bytes, request.peer_addr).await;
                        // Race the alt path with the SAME wire bytes (best-effort duplicate, not a second PT transfer). The reachable address delivers; the receiver dedupes by eagle_time and its ACK is deterministic, so a redelivery just yields a free re-ACK. This is why chat now reaches an off-LAN peer: PT/reliability tracks the primary, but the message rides both addresses on every attempt, and the message-layer retransmit keeps re-spraying both until the ACK clears it.
                        if let Some(alt) = request.alt_addr {
                            udp::send(&socket, &pt_bytes, alt).await;
                        }
                    }
                }
                // No direct path → also send the WHOLE chat VSF (not the PT shard) over the relay pipe.
                // The peer receives it on its pipe and its dispatch decrypts + ACKs exactly as a direct message; the ACK returns over the peer's pipe. Chat now works with no direct path.
                // DETACHED like the ping relay legs: each relayed send is an HTTPS round trip (~1.3s against an offline recipient), and awaiting them inline serialised this whole drain loop — a retransmit burst put every queued ACK 5-10 seconds behind the spray (field log, 2026-08-09: ACK queued at :04.8, dispatched :14.4). Best-effort by design; the message-layer retransmit is the reliability.
                for dev in &request.relay_to {
                    let kp = keypair.clone();
                    let dev = *dev;
                    let bytes = msg_bytes.clone();
                    tokio::spawn(async move {
                        if let Err(e) =
                            crate::network::fgtw::relay::send_via_relay_always(&kp, &dev, &bytes).await
                        {
                            crate::logf!("RELAY: chat to {} failed: {}", hex::encode(&dev[..4]), e);
                        }
                    });
                }
            }
        }

        // Process history frames (hist_req / hist_page) — pre-built + signed on the UI thread; this loop just routes them thru PT (UDP → TCP after 1s → relay) and races the alt path with the SAME wire bytes, exactly like chat. Requester/server both dedup (rid), so redelivery is free.
        while let Ok(request) = history_rx.try_recv() {
            // A peer with no reachable direct address rides the relay IMMEDIATELY (whole frame down the pipe, like chat's relay_to) — PT's ladder-then-relay needs ~31s of failures, longer than the history requester's expiry, so relay-only pairs starved forever on it.
            if !request.peer_addr.ip().is_unspecified() {
                let (pt_bytes, refused) = {
                    let mut pt_mgr = pt.lock().unwrap();
                    let refused = pt_mgr.refuses(request.peer_addr, None, request.vsf_bytes.len());
                    let bytes = pt_mgr.send_tagged(
                        request.peer_addr,
                        None,
                        request.vsf_bytes.clone(),
                        Some(request.recipient_pubkey),
                        request.tag,
                        crate::network::pt_now(),
                    );
                    (bytes, refused)
                };
                if refused {
                    relay_refused_send("history", &keypair, request.peer_addr, request.recipient_pubkey, &request.relay_to, &request.vsf_bytes);
                }
                if !pt_bytes.is_empty() {
                    udp::send(&socket, &pt_bytes, request.peer_addr).await;
                    if let Some(alt) = request.alt_addr {
                        udp::send(&socket, &pt_bytes, alt).await;
                    }
                }
            }
            // DETACHED for the same reason as the chat drain above: pages are big, HTTPS trips are slow, and the requester's rid-dedup + expiry-refetch already tolerate loss and reorder.
            for dev in &request.relay_to {
                let kp = keypair.clone();
                let dev = *dev;
                // One history post in flight per device: a frame that finds the slot taken or cooling off goes by the direct path alone (the requester re-asks what never arrives).
                if !history_relay_budget.lock().unwrap().begin(dev, Instant::now()) {
                    continue;
                }
                let slot = HistoryRelaySlot { budget: history_relay_budget.clone(), device: dev, done: false };
                let bytes = request.vsf_bytes.clone();
                let (tx, proxy) = (status_tx.clone(), event_proxy.clone());
                tokio::spawn(async move {
                    let sent = crate::network::fgtw::relay::send_via_relay(&kp, &dev, &bytes).await;
                    slot.finish(sent.is_ok());
                    if let Err(e) = sent {
                        crate::logf!("RELAY: history to {} failed: {}", hex::encode(&dev[..4]), e);
                        // The relay's word is authoritative: a waiting ask aimed at this device moves on.
                        if e.contains("recipient offline") {
                            send_status_update(&tx, StatusUpdate::PeerUnreachable { addr: None, device: Some(dev) }, &proxy);
                        }
                    }
                });
            }
        }

        // Process ACK requests (message acknowledgments - CHAIN format) Routed thru PT for unified transport (UDP → TCP after 1s → relay fallback)
        while let Ok(request) = ack_rx.try_recv() {
            let timestamp = eagle_time_now();

            crate::logf!(
                "Status: Sending MESSAGE_ACK to {} (eagle_time {}) via PT",
                request.peer_addr,
                request.acked_eagle_time
            );

            let msg = FgtwMessage::MessageAck {
                timestamp,
                conversation_token: request.conversation_token,
                acked_eagle_time: request.acked_eagle_time,
                plaintext_hash: request.plaintext_hash,
                sender_pubkey: our_pubkey.clone(),
            };

            let msg_bytes = msg.signed_bytes(&keypair);
            if !msg_bytes.is_empty() {
                // Direct leg only when there IS a direct address — same reasoning as the chat drain above: a relay-only peer's ACK arrives with `RELAY_ADDR`, and enqueueing that reliably would block the per-peer FIFO with a packet nothing can ever ACK.
                // `relay_to` below is this ACK's real path (that is exactly what the field is for), so the guard costs nothing here.
                if !crate::network::traverse::gather::is_bogus_addr(&request.peer_addr) {
                    // Route thru PT - handles UDP, TCP after 1s, relay fallback
                    let (pt_bytes, refused) = {
                        let mut pt_mgr = pt.lock().unwrap();
                        let refused = pt_mgr.refuses(request.peer_addr, None, msg_bytes.len());
                        let bytes = pt_mgr.send_with_pubkey(
                            request.peer_addr,
                            msg_bytes.clone(),
                            Some(request.recipient_pubkey),
                            crate::network::pt_now(),
                        );
                        (bytes, refused)
                    };
                    if refused {
                        relay_refused_send("ack", &keypair, request.peer_addr, request.recipient_pubkey, &request.relay_to, &msg_bytes);
                    }
                    // Empty = queued behind an in-flight packet (stop-and-wait); tick() will send it.
                    if !pt_bytes.is_empty() {
                        udp::send(&socket, &pt_bytes, request.peer_addr).await;
                    }
                }
                // No direct path → relay the whole ACK VSF so it returns over the sender's pipe.
                // DETACHED like the chat drain: an inline await here put the NEXT queued ACK a full HTTPS round trip behind this one. The sender's retransmit re-provokes a lost ACK (the receiver's re-ACK is deterministic), so best-effort holds.
                for dev in &request.relay_to {
                    let kp = keypair.clone();
                    let dev = *dev;
                    let bytes = msg_bytes.clone();
                    tokio::spawn(async move {
                        if let Err(e) =
                            crate::network::fgtw::relay::send_via_relay_always(&kp, &dev, &bytes).await
                        {
                            crate::logf!("RELAY: ack to {} failed: {}", hex::encode(&dev[..4]), e);
                        }
                    });
                }
            }
        }

        // Process avatar request sends (ask a mutual contact for their avatar) Routed thru PT for unified transport (UDP → TCP after 1s → relay fallback)
        while let Ok(request) = avatar_request_rx.try_recv() {
            let timestamp = eagle_time_now();

            // provenance = BLAKE3(sender_pubkey || timestamp) - same shape as a signed ping
            let provenance_hash: [u8; 32] = blake3::hash(
                &[our_pubkey.as_bytes().as_slice(), &timestamp.to_le_bytes()].concat(),
            )
            .into();

            // A relay-only peer has no direct address, and AvatarRequestSend carries no `relay_to` — so there is no path for this frame at all. Say so and drop it here rather than handing `RELAY_ADDR` to PT: the guard in send_with_pubkey_and_alt would refuse it anyway, and a silent refusal deep in the transport reads as "sent" from up here.
            // The avatar is not lost — it falls back to the FGTW blob fetch (the same path used when a peer is offline), and the next pong with a fresh avatar_ts re-triggers a request once a direct path exists.
            if crate::network::traverse::gather::is_bogus_addr(&request.peer_addr) {
                crate::logf!("Status: AVATAR_REQUEST to {}... skipped — relay-only peer, no direct path (avatar falls back to the FGTW blob fetch)", hex::encode(&request.recipient_pubkey[..4]));
                continue;
            }

            crate::logf!(
                "Status: Sending AVATAR_REQUEST to {} via PT",
                request.peer_addr
            );

            let msg = FgtwMessage::AvatarRequest {
                timestamp,
                sender_pubkey: our_pubkey.clone(),
                provenance_hash,
            };

            let msg_bytes = msg.signed_bytes(&keypair);
            if !msg_bytes.is_empty() {
                // Route thru PT - handles UDP, TCP after 1s, relay fallback
                let pt_bytes = {
                    let mut pt_mgr = pt.lock().unwrap();
                    pt_mgr.send_with_pubkey(
                        request.peer_addr,
                        msg_bytes.clone(),
                        Some(request.recipient_pubkey),
                        crate::network::pt_now(),
                    )
                };
                // Empty = queued behind an in-flight packet (stop-and-wait); tick() will send it.
                if !pt_bytes.is_empty() {
                    udp::send(&socket, &pt_bytes, request.peer_addr).await;
                }
            }
        }

        // Process avatar response sends (return our own avatar to a requesting peer) Routed thru PT for unified transport (UDP → TCP after 1s → relay fallback)
        while let Ok(request) = avatar_response_rx.try_recv() {
            // Defence-in-depth: never device-sign and ship an FGTW error frame as an avatar (the caller validates+decodes first, but a poisoned frame reaching here would be signed as a real avatar the friend can't decode). The full decode needs the seed, so here we reject only the cheap-to-detect error frame; the seed-gated decode happens upstream.
            if let Some((reason, detail)) = fgtw::client::error_frame(&request.avatar_vsf) {
                crate::logf!(
                    "Status: refusing to serve avatar error frame {}: {}",
                    reason,
                    detail
                );
                continue;
            }
            // Same as the request side: no direct address and no `relay_to` on this type means no path. Drop it loudly instead of letting PT's guard swallow it. The requester recovers via the FGTW blob fetch.
            if crate::network::traverse::gather::is_bogus_addr(&request.peer_addr) {
                crate::logf!("Status: AVATAR_RESPONSE to {}... skipped — relay-only peer, no direct path (they fetch the blob from FGTW instead)", hex::encode(&request.recipient_pubkey[..4]));
                continue;
            }

            let timestamp = eagle_time_now();

            // provenance = BLAKE3(avatar_vsf) - the signature covers the avatar bytes' hash
            let provenance_hash: [u8; 32] = blake3::hash(&request.avatar_vsf).into();

            crate::logf!(
                "Status: Sending AVATAR_RESPONSE to {} ({} bytes avatar) via PT",
                request.peer_addr,
                request.avatar_vsf.len()
            );

            let msg = FgtwMessage::AvatarResponse {
                timestamp,
                responder_pubkey: our_pubkey.clone(),
                provenance_hash,
                avatar_vsf: request.avatar_vsf,
            };

            let msg_bytes = msg.signed_bytes(&keypair);
            if !msg_bytes.is_empty() {
                // Route thru PT - handles UDP, TCP after 1s, relay fallback
                let pt_bytes = {
                    let mut pt_mgr = pt.lock().unwrap();
                    pt_mgr.send_with_pubkey(
                        request.peer_addr,
                        msg_bytes.clone(),
                        Some(request.recipient_pubkey),
                        crate::network::pt_now(),
                    )
                };
                // Empty = queued behind an in-flight packet (stop-and-wait); tick() will send it.
                if !pt_bytes.is_empty() {
                    udp::send(&socket, &pt_bytes, request.peer_addr).await;
                }
            }
        }

        // Process PT send requests (large transfers)
        while let Ok(request) = pt_rx.try_recv() {
            crate::logf!(
                "PT: Starting outbound transfer to {} ({} bytes)",
                request.peer_addr,
                request.data.len()
            );
            let bytes_to_send = {
                let mut pt_mgr = pt.lock().unwrap();
                pt_mgr.send(request.peer_addr, request.data, crate::network::pt_now())
            };
            udp::send(&socket, &bytes_to_send, request.peer_addr).await;
        }

        // Process full CLUTCH offer requests (PT/UDP primary, TCP fallback) Uses VSF format with Ed25519 signature for verification
        while let Ok(request) = offer_rx.try_recv() {
            // VSF bytes already built by caller (to capture offer_provenance)
            let vsf_bytes = request.vsf_bytes;

            crate::logf!(
                "Status: Sending ClutchOffer to {} ({} bytes VSF) via PT/UDP",
                request.peer_addr,
                vsf_bytes.len()
            );

            // VSF inspection for development builds
            #[cfg(feature = "development")]
            {
                if let Ok(inspection) = vsf::inspect::inspect_vsf(&vsf_bytes) {
                    crate::logf!("Status: ClutchOffer VSF:\n{}", inspection);
                }
            }

            // Send via PT - handles retries/fallback internally. Races LAN vs WAN if alt given.
            let (bytes_to_send, refused) = {
                let mut pt_mgr = pt.lock().unwrap();
                let refused = pt_mgr.refuses(request.peer_addr, request.alt_addr, vsf_bytes.len());
                let bytes = pt_mgr.send_with_pubkey_and_alt(
                    request.peer_addr,
                    request.alt_addr,
                    vsf_bytes.clone(),
                    Some(request.recipient_pubkey),
                    crate::network::pt_now(),
                );
                (bytes, refused)
            };
            if refused {
                relay_refused_send("ceremony step", &keypair, request.peer_addr, request.recipient_pubkey, &request.relay_to, &vsf_bytes);
            }
            udp::send(&socket, &bytes_to_send, request.peer_addr).await;
            if let Some(alt) = request.alt_addr {
                udp::send(&socket, &bytes_to_send, alt).await;
            }
            // No direct path proven → store on the relay in parallel. A peer we can't reach directly (asymmetric reachability — one end v6-only, the other v4-only behind symmetric NAT) still gets the offer via dual-stack fgtw.org. We relay explicitly here because the direct transfer keeps getting cancelled on address churn before its own retry-threshold relay fallback could fire.
            let mut relayed = 0usize;
            for dev in &request.relay_to {
                match crate::network::fgtw::relay::send_via_relay_always(&keypair, dev, &vsf_bytes).await {
                    Ok(()) => {
                        relayed += 1;
                        crate::logf!("RELAY: ClutchOffer delivered to {}", hex::encode(&dev[..4]))
                    }
                    Err(e) => crate::logf!(
                        "RELAY: ClutchOffer to {} did not land: {}",
                        hex::encode(&dev[..4]),
                        e
                    ),
                }
            }
            // Nothing landed anywhere: no direct path took it and every device's pipe was closed, so this ~570KB offer was discarded in full (the pipe has no mailbox). Say so plainly — the old code logged "stored" for exactly this case and the ceremony then stalled with nothing in either log to explain it. The re-fire rides the existing edges: the doorbell wakes a dozing peer, and the offer re-sends when they come back.
            if !request.relay_to.is_empty() && relayed == 0 {
                crate::logf!(
                    "CLUTCH: offer reached NOBODY — {} device(s) all offline; waiting for the peer to wake (doorbell) rather than re-blasting {}KB",
                    request.relay_to.len(),
                    vsf_bytes.len() / 1024
                );
            }
        }

        // Process CLUTCH KEM response requests
        while let Ok(request) = kem_response_rx.try_recv() {
            use crate::network::fgtw::protocol::build_clutch_kem_response_vsf;

            let vsf_bytes = match build_clutch_kem_response_vsf(
                &request.conversation_token,
                &request.ceremony_id,
                &request.payload,
                &request.device_pubkey,
                &request.device_secret,
            ) {
                Ok(bytes) => bytes,
                Err(e) => {
                    crate::logf!("Status: Failed to build ClutchKemResponse: {}", e);
                    continue;
                }
            };

            crate::logf!(
                "Status: Sending ClutchKemResponse to {} ({} bytes)",
                request.peer_addr,
                vsf_bytes.len()
            );

            #[cfg(feature = "development")]
            if let Ok(inspection) = vsf::inspect::inspect_vsf(&vsf_bytes) {
                crate::logf!("Status: ClutchKemResponse VSF:\n{}", inspection);
            }

            // Send via PT - handles retries/fallback internally. Races LAN vs WAN if alt given.
            let (bytes_to_send, refused) = {
                let mut pt_mgr = pt.lock().unwrap();
                let refused = pt_mgr.refuses(request.peer_addr, request.alt_addr, vsf_bytes.len());
                let bytes = pt_mgr.send_with_pubkey_and_alt(
                    request.peer_addr,
                    request.alt_addr,
                    vsf_bytes.clone(),
                    Some(request.recipient_pubkey),
                    crate::network::pt_now(),
                );
                (bytes, refused)
            };
            if refused {
                relay_refused_send("ceremony step", &keypair, request.peer_addr, request.recipient_pubkey, &request.relay_to, &vsf_bytes);
            }
            udp::send(&socket, &bytes_to_send, request.peer_addr).await;
            if let Some(alt) = request.alt_addr {
                udp::send(&socket, &bytes_to_send, alt).await;
            }
            for dev in &request.relay_to {
                match crate::network::fgtw::relay::send_via_relay_always(&keypair, dev, &vsf_bytes).await {
                    Ok(()) => crate::logf!(
                        "RELAY: ClutchKemResponse relayed to {}",
                        hex::encode(&dev[..4])
                    ),
                    Err(e) => crate::logf!("RELAY: ClutchKemResponse did not land: {}", e),
                }
            }
        }

        // Process CLUTCH complete proof requests
        while let Ok(request) = complete_proof_rx.try_recv() {
            use crate::network::fgtw::protocol::build_clutch_complete_vsf;

            let vsf_bytes = match build_clutch_complete_vsf(
                &request.conversation_token,
                &request.ceremony_id,
                &request.payload,
                &request.device_pubkey,
                &request.device_secret,
            ) {
                Ok(bytes) => bytes,
                Err(e) => {
                    crate::logf!("Status: Failed to build ClutchComplete: {}", e);
                    continue;
                }
            };

            crate::logf!(
                "Status: Sending ClutchComplete to {} ({} bytes)",
                request.peer_addr,
                vsf_bytes.len()
            );

            #[cfg(feature = "development")]
            if let Ok(inspection) = vsf::inspect::inspect_vsf(&vsf_bytes) {
                crate::logf!("Status: ClutchComplete VSF:\n{}", inspection);
            }

            // Send via PT - handles retries/fallback internally. Races LAN vs WAN if alt given. (Complete proof is small and sent directly, so racing here is just dual UDP send.)
            let (bytes_to_send, refused) = {
                let mut pt_mgr = pt.lock().unwrap();
                let refused = pt_mgr.refuses(request.peer_addr, request.alt_addr, vsf_bytes.len());
                let bytes = pt_mgr.send_with_pubkey_and_alt(
                    request.peer_addr,
                    request.alt_addr,
                    vsf_bytes.clone(),
                    Some(request.recipient_pubkey),
                    crate::network::pt_now(),
                );
                (bytes, refused)
            };
            if refused {
                relay_refused_send("ceremony step", &keypair, request.peer_addr, request.recipient_pubkey, &request.relay_to, &vsf_bytes);
            }
            udp::send(&socket, &bytes_to_send, request.peer_addr).await;
            if let Some(alt) = request.alt_addr {
                udp::send(&socket, &bytes_to_send, alt).await;
            }
            for dev in &request.relay_to {
                match crate::network::fgtw::relay::send_via_relay_always(&keypair, dev, &vsf_bytes).await {
                    Ok(()) => crate::logf!(
                        "RELAY: ClutchComplete relayed to {}",
                        hex::encode(&dev[..4])
                    ),
                    Err(e) => crate::logf!("RELAY: ClutchComplete did not land: {}", e),
                }
            }
        }

        // Process LAN discovery requests via multicast (more reliable than broadcast)
        while let Ok(request) = lan_broadcast_rx.try_recv() {
            // WAVE-ACTIVE QUIESCENCE: while the audio session is live, the periodic multicast/broadcast beacons stand down (Emma's 2026-09-01 wave log: discovery churn every ~3s riding the same socket + recv path as the media). The request is consumed (not queued — the next periodic sweep re-fires after the wave), and the UNICAST form still flows: WFD group-up needs it and it's one targeted frame.
            if crate::wave::MEDIA_QUIET.load(std::sync::atomic::Ordering::Relaxed)
                && request.unicast.is_none()
            {
                continue;
            }
            let packet =
                udp::build_lan_discovery(request.our_handle_proof, request.our_port, our_device_pk);

            // Unicast form (Wi-Fi Direct group-up, and the answer to a joiner's beacon): one targeted frame, no multicast/broadcast legs — from the MAIN socket, so a host firewall that admits only answers (this dev box's, 2026-10-26) opens the return path for the peer's frames to our 4383.
            if let Some(target) = request.unicast {
                udp::send(&socket, &packet, target).await;
                crate::logf!("LAN: unicast pt_disc {} bytes to {}", packet.len(), target);
                continue;
            }

            // IPv4 multicast: 239.104.199.144 (from random entropy 0x68C790)
            let mcast_v4 = SocketAddr::new(
                std::net::IpAddr::V4(Ipv4Addr::new(239, 104, 199, 144)),
                crate::MULTICAST_PORT,
            );

            // IPv6 multicast: ff02::68c7:9014 (link-local scope with our random bytes)
            let mcast_v6 = SocketAddr::new(
                std::net::IpAddr::V6(std::net::Ipv6Addr::new(
                    0xff02, 0, 0, 0, 0, 0, 0x68c7, 0x9014,
                )),
                crate::MULTICAST_PORT,
            );

            // Send to IPv4 multicast
            if let Ok(mcast_sock) = UdpSocket::bind("0.0.0.0:0") {
                crate::log_err!(mcast_sock.set_multicast_ttl_v4(1), "LAN: multicast TTL");
                crate::log_err!(udp::send_sync(&mcast_sock, &packet, mcast_v4), "LAN: IPv4 multicast send");
                crate::logf!("LAN: Multicast {} bytes to {}", packet.len(), mcast_v4);
            }

            // Send to IPv6 multicast (hop limit is 1 by default for link-local), once per interface: a link-local group address with the interface's scope id leaves by that interface, and an unscoped send reaches the default one alone.
            if let Ok(mcast_sock) = UdpSocket::bind("[::]:0") {
                let indices = udp::interface_indices();
                if indices.is_empty() {
                    crate::log_err!(udp::send_sync(&mcast_sock, &packet, mcast_v6), "LAN: IPv6 multicast send");
                    crate::logf!("LAN: Multicast {} bytes to {}", packet.len(), mcast_v6);
                } else {
                    for index in &indices {
                        let scoped = SocketAddr::V6(std::net::SocketAddrV6::new(std::net::Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0x68c7, 0x9014), crate::MULTICAST_PORT, 0, *index));
                        crate::log_err!(udp::send_sync(&mcast_sock, &packet, scoped), "LAN: IPv6 multicast send");
                    }
                    crate::logf!("LAN: Multicast {} bytes to {} on {} interface(s)", packet.len(), mcast_v6, indices.len());
                }
            }

            // Also each IPv4 network's subnet broadcast (many routers block multicast): the default route's network with its real mask where the system says it, and every other interface's network as a /24, so a machine whose default is a virtual adapter or a VPN still reaches the network it shares with the device beside it (2026-11-28).
            // A directed broadcast leaves by the interface on that subnet, whatever the default route is.
            let mut targets: Vec<(Ipv4Addr, Ipv4Addr)> = udp::get_broadcast_addr().into_iter().collect();
            for own in udp::own_interface_addrs() {
                if let std::net::IpAddr::V4(ip) = own.ip {
                    if !targets.iter().any(|(_, l)| *l == ip) {
                        let o = ip.octets();
                        targets.push((Ipv4Addr::new(o[0], o[1], o[2], 255), ip));
                    }
                }
            }
            if let Ok(bcast_sock) = UdpSocket::bind("0.0.0.0:0") {
                crate::log_err!(bcast_sock.set_broadcast(true), "LAN: enable broadcast send");
                for (broadcast, local_ip) in targets {
                    let bcast_addr = SocketAddr::new(std::net::IpAddr::V4(broadcast), crate::MULTICAST_PORT);
                    crate::log_err!(udp::send_sync(&bcast_sock, &packet, bcast_addr), "LAN: subnet broadcast send");
                    crate::logf!("LAN: Broadcast {} bytes to {} (from {})", packet.len(), bcast_addr, local_ip);
                }
            }
        }

        // Process clear PT sends requests (when CLUTCH completes)
        while let Ok(request) = clear_pt_rx.try_recv() {
            let mut pt_mgr = pt.lock().unwrap();
            pt_mgr.clear_outbound(&request.peer_addr);
        }

        // PT periodic tick - handles timeouts, retries, TCP+relay fallback
        {
            let mut pt_mgr = pt.lock().unwrap();
            // Throttled transfer-progress push (attachment bars): only sharded transfers exist here, only pushed when the snapshot changed. ~2Hz keeps the pill honest without spamming the UI channel.
            if last_progress_push.elapsed() >= std::time::Duration::from_millis(500) {
                last_progress_push = std::time::Instant::now();
                let snap = pt_mgr.transfer_progress();
                if snap != last_progress_snap {
                    last_progress_snap = snap.clone();
                    send_status_update(
                        &status_tx,
                        StatusUpdate::AttachProgress(snap),
                        &event_proxy,
                    );
                }
            }
            let to_send = pt_mgr.tick(crate::network::pt_now());
            let newly_dead = pt_mgr.take_newly_dead();
            let keypair_for_relay = pt_mgr.keypair().clone();
            drop(pt_mgr);
            // A dead address is the edge a waiting ask needs: nothing sent there will be answered.
            for addr in newly_dead {
                send_status_update(&status_tx, StatusUpdate::PeerUnreachable { addr: Some(addr), device: None }, &event_proxy);
            }

            for tick in to_send {
                // Always send UDP first — UDP is the preferred path (PT shards over it).
                udp::send(&socket, &tick.wire_bytes, tick.peer_addr).await;

                // TCP fallback: send the WHOLE VSF payload once (set by PT tick after the UDP SPEC went ~1s unacked). Not the PT shard — TCP is reliable + ordered and the VSF `l` field self-frames the length, so the receiver's tcp::recv reads it whole and the existing CLUTCH dispatch parses it directly.
                // DETACHED, for the same reason the relay leg below is: `send_tcp` carries a 10s connect timeout, and awaiting it inline let one blackholed peer (a dead IPv6 route → "TCP connect timeout" / "No route to host") stall the WHOLE PT tick — every other peer's ladder, the progress push, and the drains behind this loop waited on it (field: multi-second gaps in the tail ending at a TCP-timeout line). Fire-and-forget: the send self-frames and the receiver dispatches it directly, so nothing in this loop depends on its result; a failure just logs. Whether relay is also attempted is decided by `tick.relay` (set by an earlier PT tick), not by this attempt's outcome, so detaching changes no fallback-ladder decision.
                if let Some(tcp_payload) = tick.tcp_payload {
                    let peer_addr = tick.peer_addr;
                    tokio::spawn(async move {
                        if let Err(e) = crate::network::tcp::send_tcp(&tcp_payload, peer_addr).await {
                            crate::logf!("PT: TCP send failed to {}: {}", peer_addr, e);
                        }
                    });
                }

                // If both UDP and TCP exhausted, try relay via /conduit
                // DETACHED like every other relay leg in this loop: the HTTPS trip blocked the whole PT tick, so every OTHER peer's ladder (and the drains behind this loop) waited on this one's relay round trip. The offline-parking verdict still lands — the task carries its own handle to the PT manager.
                if let Some(relay_info) = tick.relay {
                    crate::logf!(
                        "PT: Relaying to {} via /conduit",
                        hex::encode(&relay_info.recipient_pubkey[..4])
                    );
                    let kp = keypair_for_relay.clone();
                    let pt_for_park = pt.clone();
                    let peer_addr = tick.peer_addr;
                    let (tx, proxy) = (status_tx.clone(), event_proxy.clone());
                    tokio::spawn(async move {
                        match crate::network::fgtw::relay::send_via_relay_always(
                            &kp,
                            &relay_info.recipient_pubkey,
                            &relay_info.payload,
                        )
                        .await
                        {
                            Ok(()) => {
                                crate::log("PT: Relay send succeeded");
                            }
                            Err(e) => {
                                // OFFLINE VERDICT PARKS THE LADDER: the relay is authoritative — "recipient offline (frame discarded)" means every further direct retry + TCP connect + relay POST is guaranteed waste, and seven offline fleets' ladders running their full backoff schedules was a sustained retransmit storm (field, 2026-08-09: 32 retransmits in 31s, UI ticks to 1075ms riding it). Clear this peer's outbounds; the came-online edge (pong → retransmit sweep / attach re-request) re-serves the payload when the device actually returns.
                                if e.contains("recipient offline") {
                                    let mut pt_mgr = pt_for_park.lock().unwrap();
                                    pt_mgr.clear_outbound(&peer_addr);
                                    crate::logf!("PT: relay says recipient offline — parking the ladder to {} (re-serves on the came-online edge)", peer_addr);
                                    send_status_update(&tx, StatusUpdate::PeerUnreachable { addr: Some(peer_addr), device: Some(relay_info.recipient_pubkey) }, &proxy);
                                } else {
                                    crate::logf!("PT: Relay send failed: {}", e);
                                }
                            }
                        }
                    });
                }
            }
        }
    }
}

/// Verify Ed25519 signature on provenance hash
/// A `grp_relay` frame (a GROUP member handing on another member's original frame) → the chat update it carries, or `None` to drop it.
/// The relayer must be a known device or a device of that group; the inner frame must be a chat frame of the SAME group, signed by a device that may write in it, exactly as if it had come direct.
/// No presence flip and no address adoption for the author: the frame came from the relayer, not from them.
/// Returns the update and the relaying member's device key (the frame's sender at the transport, owed the packet ACK).
fn relayed_group_frame(data: &[u8], src_addr: SocketAddr, known: &[DevicePubkey]) -> Option<(StatusUpdate, [u8; 32])> {
    let ((token, inner), relayer) = crate::network::fgtw::protocol::parse_grp_relay_vsf(data).ok()?;
    if !known.iter().any(|p| *p.as_bytes() == relayer) && !molecule_admits(&token, &relayer) {
        crate::log("RELAY: group relay from an unknown device — dropped");
        return None;
    }
    let FgtwMessage::ChatMessage { timestamp, conversation_token, lane, prev_msg_hp, ciphertext, sender_pubkey, era } = FgtwMessage::from_vsf_bytes(&inner).ok()? else {
        crate::log("RELAY: group relay carried no chat frame — dropped");
        return None;
    };
    if conversation_token != token {
        crate::log("RELAY: group relay's frame names another conversation — dropped");
        return None;
    }
    let author_known = known.iter().any(|p| *p == sender_pubkey) || molecule_admits(&conversation_token, &sender_pubkey.key);
    if !author_known {
        crate::log("RELAY: group relay's frame fails its author's checks — dropped");
        return None;
    }
    crate::logf!("RELAY: frame {} of {} handed on by {}", timestamp, hex::encode(&conversation_token[..4]), hex::encode(&relayer[..4]));
    Some((StatusUpdate::ChatMessage { conversation_token, lane, prev_msg_hp, ciphertext, timestamp, sender_addr: src_addr, era, sender_pubkey, raw: inner, relayed_by: Some(relayer) }, relayer))
}

/// How many of our own asks are remembered while unanswered.
const OUTSTANDING_ASKS: usize = 1 << 6;

/// How long one TCP fallback delivery may take to arrive whole: a full PT transfer (16 MiB) at a slow uplink's few Mbit/s, with margin.
#[cfg(not(any(target_os = "android", target_os = "ferros")))]
const TCP_FALLBACK_READ: std::time::Duration = std::time::Duration::from_secs(1 << 6);

/// Records in one phonebook answer datagram: four signed records and the envelope stay under a path MTU of 1280 bytes, so no chunk is ever fragmented.
const PHONEBOOK_CHUNK: usize = 1 << 2;

/// Phonebook asks the receive loop queues for the send loop: where the friend was heard (RELAY_ADDR when over the relay) and its device key.
static BOOK_ASKS: Mutex<Vec<(SocketAddr, [u8; 32])>> = Mutex::new(Vec::new());
/// The (friend device, its book digest) pairs already asked for: a friend whose book stays different (records our fleet gate refuses, say) is asked once per digest of its, not every pong.
static BOOK_ASKED: Mutex<Vec<([u8; 32], [u8; 32])>> = Mutex::new(Vec::new());
/// How many asked pairs are remembered: well past the friends a device pongs with between two changes of a book.
const BOOK_ASKED_MAX: usize = 1 << 6;

/// Ask `device` (heard at `from`) for its phonebook, unless this digest of its book was asked for already.
fn ask_book(from: SocketAddr, device: [u8; 32], digest: [u8; 32]) {
    {
        let mut asked = BOOK_ASKED.lock().unwrap();
        if asked.iter().any(|a| *a == (device, digest)) {
            return;
        }
        asked.retain(|(d, _)| *d != device);
        if asked.len() >= BOOK_ASKED_MAX {
            asked.remove(0);
        }
        asked.push((device, digest));
    }
    crate::logf!("PHONEBOOK: {}'s book differs from ours — asking for it", crate::fp(&device));
    BOOK_ASKS.lock().unwrap().push((from, device));
}

/// Remember an ask this device just sent, by the provenance hash its answer must echo.
fn note_ask(asks: &Mutex<Vec<[u8; 32]>>, provenance: [u8; 32]) {
    if let Ok(mut a) = asks.lock() {
        if a.len() >= OUTSTANDING_ASKS {
            a.remove(0);
        }
        a.push(provenance);
    }
}

/// Whether `provenance` echoes an ask this device sent, the ask left open for further answers to it (a phonebook in several chunks); it ages out of the bounded ask ring.
fn has_ask(asks: &Mutex<Vec<[u8; 32]>>, provenance: &[u8; 32]) -> bool {
    asks.lock().map(|a| a.contains(provenance)).unwrap_or(false)
}

/// Whether `provenance` echoes an ask this device sent, the ask spent by this answer (an answer that comes once, as a reflect does).
fn take_ask(asks: &Mutex<Vec<[u8; 32]>>, provenance: &[u8; 32]) -> bool {
    match asks.lock() {
        Ok(mut a) => match a.iter().position(|p| p == provenance) {
            Some(i) => {
                a.remove(i);
                true
            }
            None => false,
        },
        Err(_) => false,
    }
}

// NOTE: compute_clutch_provenance and compute_clutch_complete_provenance REMOVED They were only used by the legacy v1 ClutchOffer/ClutchInit/ClutchResponse/ClutchComplete Full 8-primitive CLUTCH uses different provenance via build_clutch_offer_vsf()

/// Handle PT VSF packets (SPEC, ACK, NAK, CONTROL, COMPLETE) Returns Some(true) if packet was handled, Some(false) if not a PT packet, None on error
///
/// Security: SPEC packets are only accepted from known contacts (sender pubkey validated)
async fn handle_pt_vsf_packet(
    msg_bytes: &[u8],
    src_addr: SocketAddr,
    pt: &Arc<Mutex<PTManager>>,
    socket: &Arc<crate::network::udp::UdpSocket>,
    status_tx: &SyncSender<StatusUpdate>,
    event_proxy: &OptionalEventProxy,
    contacts: &ContactPubkeys,
) -> Option<bool> {
    // Try to parse as PT packet (supports both header-only and section formats)
    let parsed = parse_pt_packet(msg_bytes)?;

    match parsed {
        // Header-only format (new compact format)
        ParsedPtPacket::HeaderOnly {
            name,
            provenance_hash,
            values,
        } => {
            match name.as_str() {
                "pt_ack" => {
                    if let Some(ack) = PTAck::from_vsf_header(provenance_hash, &values) {
                        // Handle ACK - state transitions happen in handle_ack Completion check and cleanup handled by main loop via transfer_id
                        let response_packets = {
                            let mut pt_mgr = pt.lock().unwrap();
                            pt_mgr.handle_ack(src_addr, ack, crate::network::pt_now())
                        };
                        // Each to the path it is for: a relayed ACK's source is the sentinel, and DATA sent back there went nowhere.
                        for (dst, pkt) in response_packets {
                            udp::send(socket, &pkt, dst).await;
                        }
                        return Some(true);
                    }
                }
                "pt_nak" => {
                    if let Some(nak) = PTNak::from_vsf_header(&values) {
                        // NOTE: NAK not logged individually - handled silently
                        let response_packets = {
                            let mut pt_mgr = pt.lock().unwrap();
                            pt_mgr.handle_nak(src_addr, nak, crate::network::pt_now())
                        };
                        for pkt in response_packets {
                            udp::send(socket, &pkt, src_addr).await;
                        }
                        return Some(true);
                    }
                }
                "pt_ctrl" => {
                    if let Some(control) = PTControl::from_vsf_header(&values) {
                        // NOTE: CONTROL not logged - handled silently
                        let mut pt_mgr = pt.lock().unwrap();
                        pt_mgr.handle_control(src_addr, control);
                        return Some(true);
                    }
                }
                "pt_done" => {
                    if let Some(complete) = PTComplete::from_vsf_header(provenance_hash, &values) {
                        // Log completion (success or failure)
                        if !complete.success {
                            crate::logf!("PT: Transfer FAILED from {}", src_addr);
                        }
                        // Handle completion - state transitions happen in handle_complete Completion check and cleanup handled by main loop via transfer_id
                        {
                            let mut pt_mgr = pt.lock().unwrap();
                            pt_mgr.handle_complete(src_addr, complete, crate::network::pt_now());
                        }
                        return Some(true);
                    }
                }
                _ => {}
            }
        }

        // Section format (SPEC uses full section, not header-only)
        ParsedPtPacket::Section {
            name,
            fields,
            sender_pubkey,
            provenance_hash,
            signature,
        } => {
            if name == "pt_spec" {
                if let Some(spec) = PTSpec::from_vsf_fields(&fields) {
                    // A SPEC whose shape no sender of ours makes is dropped before anything is allocated for it (security audit NET-01).
                    if !spec.well_formed() {
                        crate::logf!("PT: SPEC REJECTED from {} — malformed ({} packets of {} B for {} B)", src_addr, spec.total_packets, spec.packet_size, spec.total_size);
                        return Some(true);
                    }
                    // SECURITY: only a SPEC SIGNED by a known contact's device opens a transfer (it allocates the whole announced size); the header's key alone is a claim anyone can copy from the phonebook (security audit NET-01).
                    let signed = match (sender_pubkey, signature) {
                        (Some(k), Some(sig)) => spec.signed_by(&provenance_hash, &k, &sig),
                        _ => false,
                    };
                    let is_known_contact = match sender_pubkey.filter(|_| signed) {
                        Some(pubkey_bytes) => {
                            let sender = DevicePubkey::from_bytes(pubkey_bytes);
                            let contact_list = contacts.lock().unwrap();
                            contact_list.iter().any(|p| *p == sender)
                        }
                        None => false, // No pubkey = unsigned = reject
                    };
                    // A device the UI vouched for on this network (a joiner beaconing under our handle, or a sponsor of the fleet we are joining) opens one signed transfer up to the size it was vouched for.
                    let vouched = !is_known_contact
                        && sender_pubkey
                            .filter(|_| signed)
                            .and_then(|k| lan_admitted_max(&k))
                            .is_some_and(|max| spec.total_size <= max);
                    if vouched {
                        crate::logf!("PT: SPEC from {} admitted: a device vouched for on this network ({} B)", src_addr, spec.total_size);
                    }
                    // A device asking to join from another network (handed over the internet, the joiner's far rung): admitted only while the Fleet page is open here (deaf ears otherwise) and only up to a binding request's size; the stranger gate then lets nothing but the request through, and the request proves itself with the identity's co-signature.
                    let vouched = vouched
                        || (!is_known_contact
                            && ADD_PAGE_OPEN.load(std::sync::atomic::Ordering::Relaxed)
                            && spec.total_size <= BIND_REQ_MAX
                            && sender_pubkey.filter(|_| signed).is_some_and(|k| {
                                admit_lan_device(k, BIND_REQ_MAX);
                                crate::logf!("PT: SPEC from {} admitted while the Fleet page is open: a device we do not know yet ({} B)", src_addr, spec.total_size);
                                true
                            }));

                    if !is_known_contact && !vouched {
                        crate::logf!(
                            "PT: SPEC REJECTED from {} - sender not in contacts (pubkey: {})",
                            src_addr,
                            sender_pubkey
                                .map(|p| hex::encode(&p[..8]))
                                .unwrap_or_else(|| "none".to_string())
                        );
                        // A SIGNED announcement from an unknown key is the stale-fold edge (see StatusUpdate::StrangerFrame); an unsigned one is noise and raises nothing.
                        if let Some(pubkey_bytes) = sender_pubkey.filter(|_| signed) {
                            send_status_update(status_tx, StatusUpdate::StrangerFrame { sender_pubkey: DevicePubkey::from_bytes(pubkey_bytes) }, event_proxy);
                        }
                        // Silent drop - don't send ACK, don't accept transfer
                        return Some(true);
                    }

                    let spec_ack = {
                        let mut pt_mgr = pt.lock().unwrap();
                        if let Some(repeat) = pt_mgr.spec_known(src_addr, &spec, sender_pubkey) {
                            // Already ours, one transfer kept, nothing more said: another path's first copy (the raced alternate) is answered by that path alone; the SAME path's repeat (the sender's first ACK lost on the way back) is answered by the path and once by the relay. Until 2026-12-02 every known SPEC earned the relay POST, so every LAN+WAN race cost one with both paths alive.
                            if repeat {
                                pt_mgr.spec_ack_repeat(&spec, sender_pubkey.filter(|_| signed))
                            } else {
                                pt_mgr.spec_ack_bytes(&spec)
                            }
                        } else {
                            crate::logf!(
                                "PT: SPEC accepted from {} - {} packets, {} bytes",
                                src_addr,
                                spec.total_packets,
                                spec.total_size
                            );
                            pt_mgr.handle_spec(src_addr, spec, sender_pubkey, crate::network::pt_now())
                        }
                    };
                    udp::send(socket, &spec_ack, src_addr).await;
                    post_relay_owed(pt);
                    return Some(true);
                }
            }
        }
    }

    Some(false)
}

/// Beacons heard under a handle by device, newest last, for a thread that asks the LAN a question and waits for its answer (the new device's look-up, `lan_fleet_heard`); the UI keeps its own record.
/// Bounded: a handle proof is public, so a stranger can beacon under it with a fresh key each time.
static LAN_HANDLES: std::sync::Mutex<Vec<([u8; 32], [u8; 32], std::time::Instant)>> = std::sync::Mutex::new(Vec::new());
static LAN_HANDLES_HEARD: std::sync::Condvar = std::sync::Condvar::new();
const LAN_HANDLES_KEPT: usize = 1 << 4;

fn note_lan_handle(handle_proof: [u8; 32], device: [u8; 32]) {
    if let Ok(mut g) = LAN_HANDLES.lock() {
        g.retain(|(h, d, _)| !(*h == handle_proof && *d == device));
        g.push((handle_proof, device, std::time::Instant::now()));
        if g.len() > LAN_HANDLES_KEPT {
            g.remove(0);
        }
    }
    LAN_HANDLES_HEARD.notify_all();
}

/// A device other than `me` that beaconed under `handle_proof` at or after `since`, waiting until `until` for one: the LAN's answer to "does this handle have devices here?".
pub fn lan_fleet_heard(handle_proof: &[u8; 32], me: &[u8; 32], since: std::time::Instant, until: std::time::Instant) -> Option<[u8; 32]> {
    let mut g = LAN_HANDLES.lock().ok()?;
    loop {
        if let Some((_, d, _)) = g.iter().rev().find(|(h, d, at)| h == handle_proof && d != me && *at >= since) {
            return Some(*d);
        }
        let now = std::time::Instant::now();
        if now >= until {
            return None;
        }
        g = LAN_HANDLES_HEARD.wait_timeout(g, until - now).ok()?.0;
    }
}

/// Ask every device on this link for `handle_proof`'s fleet: the `fleet_req` frame to the beacon port by IPv4 multicast, IPv6 multicast, the all-ones broadcast and each IPv4 interface's subnet broadcast. A device of that fleet answers with its beacon (LanFleetAsked), heard on our beacon port.
pub fn lan_fleet_ask(frame: &[u8]) {
    let port = crate::MULTICAST_PORT;
    let mut targets: Vec<SocketAddr> = vec![
        SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::new(239, 104, 199, 144)), port),
        SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::BROADCAST), port),
    ];
    for own in udp::own_interface_addrs() {
        if let std::net::IpAddr::V4(ip) = own.ip {
            let o = ip.octets();
            targets.push(SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::new(o[0], o[1], o[2], 255)), port));
        }
    }
    if let Some((b, _)) = udp::get_broadcast_addr() {
        targets.push(SocketAddr::new(std::net::IpAddr::V4(b), port));
    }
    if let Ok(s) = UdpSocket::bind("0.0.0.0:0") {
        crate::log_err!(s.set_broadcast(true), "LAN: broadcast for the fleet ask");
        crate::log_err!(s.set_multicast_ttl_v4(1), "LAN: multicast TTL for the fleet ask");
        for t in &targets {
            crate::log_err!(udp::send_sync(&s, frame, *t), "LAN: the fleet ask");
        }
    }
    // The IPv6 group once per interface, as the beacon goes (an unscoped send leaves by the default interface alone, and the joiner this ask is for may sit on another link, review 2026-12-02); unscoped only where the system names no interface.
    let mut v6_sends = 0usize;
    if let Ok(s) = UdpSocket::bind("[::]:0") {
        let group = std::net::Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0x68c7, 0x9014);
        let indices = udp::interface_indices();
        if indices.is_empty() {
            crate::log_err!(udp::send_sync(&s, frame, SocketAddr::new(std::net::IpAddr::V6(group), port)), "LAN: the fleet ask over IPv6");
            v6_sends = 1;
        } else {
            for index in &indices {
                crate::log_err!(udp::send_sync(&s, frame, SocketAddr::V6(std::net::SocketAddrV6::new(group, port, 0, *index))), "LAN: the fleet ask over IPv6");
            }
            v6_sends = indices.len();
        }
    }
    crate::logf!("LAN: asked this link for a fleet ({} IPv4 target(s), IPv6 multicast on {} interface(s))", targets.len(), v6_sends);
}

/// Parse LAN discovery packet from main UDP socket Returns StatusUpdate::LanPeerDiscovered if valid, None otherwise
fn parse_lan_discovery(
    packet: &[u8],
    src_addr: SocketAddr,
    our_device_pubkey: &[u8; 32],
    via_multicast: bool,
) -> Option<StatusUpdate> {
    let (handle_proof, lan_addr, beacon_device) = udp::parse_lan_discovery(packet, src_addr)?;
    let port = lan_addr.port();
    // Our own beacon loops back to us (multicast loopback + broadcast self-delivery). Pre-fleet that was harmless — our own handle_proof was never a contact — but the self-conversation makes our handle a contact, so accepting our own beacon overwrites that contact's LAN address with OUR OWN IP and every send boomerangs back to ourselves (observed: phone retransmitting to itself for 20+ minutes). The fleet shares one handle_proof, so self is detected by the beacon's device key; the source-IP test is only the fallback for pre-ke beacons, and it misses on multi-homed devices (Android wifi + cellular CLAT have different IPs and get_local_ip sees the cellular one).
    match beacon_device {
        Some(ke) if ke == *our_device_pubkey => {
            // OUR OWN beacon is not just noise to drop — its looped-back SOURCE is our LAN address on the interface the beacon actually left, which is exactly what the multi-homed get_local_ip hole loses. Hand it to the app so the published record carries a real LAN entry.
            if let SocketAddr::V4(v4) = src_addr {
                if udp::is_usable_lan_ipv4(*v4.ip()) {
                    return Some(StatusUpdate::OurLanAddrObserved { ip: *v4.ip() });
                }
            }
            return None;
        }
        // A pre-ke beacon from one of our own interfaces (any family).
        None if matches!(lan_addr.ip(), std::net::IpAddr::V4(v4) if udp::get_local_ip() == Some(v4)) || udp::own_interface_addrs().iter().any(|a| a.ip == lan_addr.ip()) => return None,
        _ => {}
    }
    if admit_lan_line() {
        crate::logf!(
            "LAN: Received discovery from {} (handle_proof: {}..., port: {})",
            src_addr,
            hex::encode(&handle_proof[..4]),
            port
        );
    }
    if let Some(d) = beacon_device {
        note_lan_handle(handle_proof, d);
    }
    Some(StatusUpdate::LanPeerDiscovered {
        device_pubkey: beacon_device,
        handle_proof,
        lan_addr,
        via_multicast,
    })
}

/// Parsed PT packet info - either from header inline field or section body
enum ParsedPtPacket {
    /// Header-only format: (pt_name:value1,value2,...) with provenance hash
    HeaderOnly {
        name: String,
        provenance_hash: [u8; 32],
        values: Vec<vsf::VsfType>,
    },
    /// Section format: [pt_name (field:value)...] with optional sender pubkey from signature
    Section {
        name: String,
        fields: Vec<(String, vsf::VsfType)>,
        /// Sender's Ed25519 public key from the header — a CLAIM until `signature` verifies under it.
        sender_pubkey: Option<[u8; 32]>,
        /// The header's provenance hash and Ed25519 signature, for the receiver to verify against the section it signs.
        provenance_hash: [u8; 32],
        signature: Option<[u8; 64]>,
    },
}

/// Parse VSF PT packet - supports both header-only and section formats
fn parse_pt_packet(bytes: &[u8]) -> Option<ParsedPtPacket> {
    use vsf::file_format::VsfHeader;

    let (header, header_end) = VsfHeader::decode(bytes).ok()?;

    // Extract provenance hash from header
    let provenance_hash = match &header.provenance_hash {
        vsf::VsfType::hp(hash) if hash.len() == 32 => {
            let mut arr = [0u8; 32];
            arr.copy_from_slice(hash);
            arr
        }
        _ => return None,
    };

    // Check for header-only format first (inline fields like pt_ack, pt_nak, pt_ctrl, pt_done) These have fields with values directly in the header, no section body
    for field in &header.fields {
        if field.name.starts_with("pt_") && field.offset_bytes == 0 && field.size_bytes == 0 {
            // This is a header-only field with inline values We need to re-parse to get the actual values
            if let Some(values) = parse_header_inline_values(bytes, &field.name) {
                return Some(ParsedPtPacket::HeaderOnly {
                    name: field.name.clone(),
                    provenance_hash,
                    values,
                });
            }
        }
    }

    // Extract sender pubkey from header signature (if present) This is the Ed25519 public key used to sign the packet
    let sender_pubkey = match &header.signer_pubkey {
        Some(vsf::VsfType::ke(key)) if key.len() == 32 => {
            let mut arr = [0u8; 32];
            arr.copy_from_slice(key);
            Some(arr)
        }
        _ => None,
    };

    let signature = match &header.signature {
        Some(vsf::VsfType::ge(sig)) => <[u8; 64]>::try_from(sig.as_slice()).ok(),
        _ => None,
    };

    // Fall back to section body parsing — primary_section resolves the near-form name from the header TOC (the knowledge lives in the vsf crate now).
    let section = header.primary_section(bytes, header_end).ok()?;
    let section_name = section.name.clone();

    let fields: Vec<(String, vsf::VsfType)> = section
        .fields
        .iter()
        .filter_map(|f| f.values.first().map(|v| (f.name.clone(), v.clone())))
        .collect();

    Some(ParsedPtPacket::Section {
        name: section_name,
        fields,
        sender_pubkey,
        provenance_hash,
        signature,
    })
}

/// Parse inline values from a header field by name Returns the values for (name:val1,val2,...) format
fn parse_header_inline_values(bytes: &[u8], target_name: &str) -> Option<Vec<vsf::VsfType>> {
    use vsf::file_format::VsfHeader;

    let (header, _) = VsfHeader::decode(bytes).ok()?;

    // Find the target field in the header and return its inline values
    header
        .fields
        .iter()
        .find(|f| f.name == target_name)
        .map(|f| f.inline_values.clone())
}

/// Parse VSF fields from bytes (legacy section-only format) Parse a PT VSF packet, returns (section_name, fields)
#[allow(dead_code)]
fn parse_pt_vsf_fields(bytes: &[u8]) -> Option<(String, Vec<(String, vsf::VsfType)>)> {
    match parse_pt_packet(bytes)? {
        ParsedPtPacket::Section { name, fields, .. } => Some((name, fields)),
        ParsedPtPacket::HeaderOnly { .. } => None, // Can't convert header-only to named fields
    }
}

/// A frame handed into the receive loop's channel from a plain thread (ferros's relay pipe), waiting at most five seconds for room: Some(true) handed over, Some(false) no room in time, None when the receiver is gone.
/// The timeout is made INSIDE the block: tokio builds its timer where `timeout` is called, and called as `block_on`'s argument that is the calling thread, outside every runtime, which panics "there is no reactor running" (the Pro, 2026-12-13 15:57:48, at the first relayed frame, 14 s after launch).
#[cfg(any(target_os = "ferros", test))]
fn inject_from_thread(rt: &tokio::runtime::Handle, tx: &tokio::sync::mpsc::Sender<(Vec<u8>, SocketAddr)>, item: (Vec<u8>, SocketAddr)) -> Option<bool> {
    match rt.block_on(async { tokio::time::timeout(std::time::Duration::from_secs(5), tx.send(item)).await }) {
        Ok(Ok(())) => Some(true),
        Ok(Err(_)) => None,
        Err(_) => Some(false),
    }
}

/// The pipe's thread hands a frame to a current-thread runtime's receive loop, as ferros's relay pipe does, and it arrives.
#[cfg(test)]
#[test]
fn a_plain_thread_injects_into_the_receive_loop() {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<(Vec<u8>, SocketAddr)>(1);
    let (handle_tx, handle_rx) = std::sync::mpsc::channel();
    let (got_tx, got_rx) = std::sync::mpsc::channel();
    let looping = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        handle_tx.send(rt.handle().clone()).unwrap();
        rt.block_on(async move {
            let first = rx.recv().await;
            got_tx.send(first.map(|(b, _)| b)).unwrap();
        });
    });
    let rt = handle_rx.recv().unwrap();
    let addr: SocketAddr = "127.0.0.1:1".parse().unwrap();
    assert_eq!(inject_from_thread(&rt, &tx, (vec![7, 8, 9], addr)), Some(true));
    assert_eq!(got_rx.recv().unwrap(), Some(vec![7, 8, 9]));
    looping.join().unwrap();
}

#[cfg(test)]
mod lan_look_tests {
    use super::{lan_fleet_heard, note_lan_handle};
    use std::time::{Duration, Instant};

    /// The new device's look-up hears a device of its handle that beaconed since it asked, never itself, never another handle's, and waits no longer than its window.
    #[test]
    fn the_link_answers_for_a_handle_and_only_that_handle() {
        let (hp, other_hp, me, dev) = ([0x51; 32], [0x52; 32], [0x53; 32], [0x54; 32]);
        let since = Instant::now();
        note_lan_handle(other_hp, dev);
        note_lan_handle(hp, me);
        let until = Instant::now() + Duration::from_millis(1 << 6);
        assert_eq!(lan_fleet_heard(&hp, &me, since, until), None, "our own beacon and another handle's are no answer");
        assert!(Instant::now() >= until, "silence waits the window out");
        note_lan_handle(hp, dev);
        assert_eq!(lan_fleet_heard(&hp, &me, since, Instant::now() + Duration::from_secs(1)), Some(dev));
        assert_eq!(lan_fleet_heard(&hp, &me, Instant::now() + Duration::from_millis(1), Instant::now() + Duration::from_millis(1 << 2)), None, "a beacon before the ask began is not its answer");
    }
}

#[cfg(test)]
mod line_budget_tests {
    use super::{LineBudget, LAN_LOG_PER_SECOND};
    use std::time::{Duration, Instant};

    /// The allowance is said, the excess is held and counted, and the next second says the count once.
    #[test]
    fn a_flood_is_counted_not_logged() {
        let mut budget = LineBudget::new();
        let start = Instant::now();
        for _ in 0..LAN_LOG_PER_SECOND {
            assert_eq!(budget.admit(start), Some(0));
        }
        assert_eq!(budget.admit(start), None);
        assert_eq!(budget.admit(start + Duration::from_millis(999)), None);
        assert_eq!(budget.admit(start + Duration::from_secs(1)), Some(2));
        assert_eq!(budget.admit(start + Duration::from_secs(1)), Some(0));
    }
}

#[cfg(test)]
mod pong_record_tests {
    use super::{records_for_pong, SyncRecord};
    use crate::network::fgtw::protocol::{seal_pong_sensitive, PongTail};

    fn records(n: usize, lanes: usize) -> Vec<SyncRecord> {
        (0..n)
            .map(|i| {
                let mut token = [0u8; 32];
                token[..8].copy_from_slice(&(i as u64).to_le_bytes());
                SyncRecord {
                    conversation_token: token,
                    last_received_osc: i64::MAX / 2,
                    row_count: u32::MAX,
                    row_digest: [0x5C; 32],
                    lane_heads: (0..lanes).map(|l| ([l as u8; 32], i64::MAX / 2)).collect(),
                    era_index: u64::MAX / 2,
                    era_tag: u32::MAX,
                }
            })
            .collect()
    }

    #[test]
    fn a_set_that_fits_goes_whole_and_in_order() {
        let all = records(100, 2);
        assert_eq!(records_for_pong(&all, 57), all);
    }

    /// Past the limit the tail still seals under a datagram, and successive starts reach every conversation.
    #[test]
    fn an_oversized_set_is_sliced_to_a_sendable_tail() {
        for lanes in [0, 1, 2, 8] {
            let all = records(1000, lanes);
            let first = records_for_pong(&all, 0);
            let sealed = seal_pong_sensitive(&PongTail { sync_records: first.clone(), ..Default::default() }, &[9; 32]).unwrap();
            assert!(sealed.len() < 56_000, "{} lanes: the sealed tail is {} bytes", lanes, sealed.len());
            let mut seen: Vec<[u8; 32]> = Vec::new();
            for start in (0..all.len()).step_by(first.len()) {
                seen.extend(records_for_pong(&all, start).iter().map(|r| r.conversation_token));
            }
            seen.sort_unstable();
            seen.dedup();
            assert_eq!(seen.len(), all.len(), "{} lanes", lanes);
        }
    }
}

#[cfg(test)]
mod history_relay_budget_tests {
    use super::*;

    /// One post in flight per device; a failure holds the slot for the cool-off, a success frees it at once; devices do not share slots.
    #[test]
    fn one_post_in_flight_per_device_and_a_cool_off_after_a_failure() {
        let (a, b) = ([1u8; 32], [2u8; 32]);
        let t0 = Instant::now();
        let mut budget = HistoryRelayBudget::default();
        assert!(budget.begin(a, t0), "the first post starts");
        assert!(!budget.begin(a, t0), "a second one waits while the first is in flight");
        assert!(budget.begin(b, t0), "another device has its own slot");
        budget.end(a, true, t0);
        assert!(budget.begin(a, t0), "a post that succeeded frees the slot at once");
        budget.end(a, false, t0);
        assert!(!budget.begin(a, t0), "a post that failed holds the slot");
        assert!(!budget.begin(a, t0 + HISTORY_RELAY_COOLOFF - Duration::from_millis(1)), "...until the cool-off is over");
        assert!(budget.begin(a, t0 + HISTORY_RELAY_COOLOFF), "...and then the next goes");
    }

    /// A slot dropped without finishing (a cancelled task) counts as a failure, not as a slot held forever.
    #[test]
    fn a_dropped_slot_is_a_failure() {
        let a = [3u8; 32];
        let budget = Arc::new(Mutex::new(HistoryRelayBudget::default()));
        assert!(budget.lock().unwrap().begin(a, Instant::now()));
        drop(HistoryRelaySlot { budget: budget.clone(), device: a, done: false });
        let now = Instant::now();
        assert!(!budget.lock().unwrap().begin(a, now), "cooling off");
        assert!(budget.lock().unwrap().begin(a, now + HISTORY_RELAY_COOLOFF), "and free after it");
    }
}
