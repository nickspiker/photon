//! Friendship types for per-conversation encryption.
//!
//! A "friendship" is a deterministic conversation identifier derived from the sorted handle hashes of all participants. This enables:
//!
//! - **Self-notes**: 1 participant (handle_hash of self)
//! - **DMs**: 2 participants
//! - **Groups**: N participants
//!
//! Each friendship has N chains (one per participant), where each person only advances their own chain on ACK.

use crate::crypto::chain::{Chain, CHAIN_SIZE};

/// Ceremony ID: deterministic CLUTCH ceremony identifier.
///
/// Derived via spaghettify from handle_hashes + sorted ping provenances:
/// 1. Fast base: `BLAKE3("PHOTON_CEREMONY_v1" || sorted_handle_hashes)`
/// 2. Nonce: Sorted ping provenances (unique per ceremony via timestamps)
/// 3. Final: `spaghettify(base || sorted_provenances...)`
///
/// Same value on all participants' devices - both parties collect all pings. Unique per ceremony due to nanosecond timestamps in ping provenances. No memory-hard step needed - timestamp entropy defeats rainbow tables.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct CeremonyId(pub [u8; 32]);

impl CeremonyId {
    /// Derive ceremony ID base from participant handle hashes (fast step).
    ///
    /// This is the deterministic BLAKE3 hash that identifies the participants. Handle hashes are sorted for canonical ordering.
    pub fn derive_base(handle_hashes: &[[u8; 32]]) -> [u8; 32] {
        // Sort for canonical ordering
        let mut sorted = handle_hashes.to_vec();
        sorted.sort();

        let mut hasher = blake3::Hasher::new();
        hasher.update(b"PHOTON_CEREMONY_v\x02");
        for hash in &sorted {
            hasher.update(hash);
        }
        *hasher.finalize().as_bytes()
    }

    /// Derive full ceremony ID from handle_hashes and ping provenances.
    ///
    /// Uses spaghettify to mix:
    /// - Base: BLAKE3(domain || sorted_handle_hashes) - identifies participants
    /// - Nonce: Sorted ping provenances - unique per ceremony (timestamp entropy)
    ///
    /// Ping provenances are BLAKE3(sender_pubkey || timestamp_nanos) from each party's ping. Both parties collect all pings, sort them, and derive the same ceremony_id deterministically.
    ///
    /// No memory-hard computation needed - nanosecond timestamps provide enough entropy to defeat rainbow table attacks.
    pub fn derive(handle_hashes: &[[u8; 32]], ping_provenances: &[[u8; 32]]) -> Self {
        use ihi::spaghettify;

        let base = Self::derive_base(handle_hashes);

        // Sort provenances for canonical ordering (should already be sorted, but ensure)
        let mut sorted_provs = ping_provenances.to_vec();
        sorted_provs.sort();

        // Build input: base || sorted_provenances
        let mut input = Vec::with_capacity(32 + 32 * sorted_provs.len());
        input.extend_from_slice(&base);
        for prov in &sorted_provs {
            input.extend_from_slice(prov);
        }

        // Spaghettify: domain-separated, maximally weird mixing
        let ceremony_id = spaghettify(&input);
        Self(ceremony_id)
    }

    /// Create from raw bytes (32 bytes)
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Get the raw bytes
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl std::fmt::Debug for CeremonyId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CeremonyId({})", hex::encode(&self.0[..8]))
    }
}

/// A BOND's id (docs/conversations.md §0, §7): one per pair of people, the secure channel adding a friend creates, never a listed conversation.
/// `BLAKE3-derive_key("photon.bond.id.v1", lower party ‖ higher party)` — domain-separated from every conversation id, so a pair's bond and the pair's two-member conversation can never collide.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct BondId(pub [u8; 32]);

impl BondId {
    /// The bond between two parties — the same value whichever side computes it.
    pub fn derive(a: &[u8; 32], b: &[u8; 32]) -> Self {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        let mut h = blake3::Hasher::new_derive_key("photon.bond.id.v1");
        h.update(lo);
        h.update(hi);
        BondId(*h.finalize().as_bytes())
    }
    /// The bond's wire token (the `conversation_token` role on its frames): only the two parties can compute it.
    pub fn token(&self) -> [u8; 32] {
        *blake3::Hasher::new_derive_key("photon.bond.token.v1").update(&self.0).finalize().as_bytes()
    }
}

/// Friendship ID: deterministic conversation identifier.
///
/// Derived as `BLAKE3("PHOTON_FRIENDSHIP_v1" || sorted_handle_hashes)` Same value on all participants' devices.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FriendshipId(pub [u8; 32]);

impl FriendshipId {
    /// Derive friendship ID from participant handle hashes.
    ///
    /// Handle hashes are sorted for canonical ordering - the same participants will always produce the same friendship ID regardless of order.
    pub fn derive(handle_hashes: &[[u8; 32]]) -> Self {
        // Sort for canonical ordering
        let mut sorted = handle_hashes.to_vec();
        sorted.sort();

        let mut hasher = blake3::Hasher::new();
        hasher.update(b"PHOTON_FRIENDSHIP_v\x02");
        for hash in &sorted {
            hasher.update(hash);
        }
        Self(*hasher.finalize().as_bytes())
    }

    /// Create from raw bytes (32 bytes)
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Get the raw bytes
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Get base64url encoding for filesystem paths
    pub fn to_base64(&self) -> String {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        URL_SAFE_NO_PAD.encode(self.0)
    }

    /// Parse from base64url string
    pub fn from_base64(s: &str) -> Option<Self> {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        let bytes = URL_SAFE_NO_PAD.decode(s).ok()?;
        if bytes.len() != 32 {
            return None;
        }
        let mut arr = [0u8; 32];
        arr.copy_from_slice(&bytes);
        Some(Self(arr))
    }
}

impl std::fmt::Debug for FriendshipId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FriendshipId({})", hex::encode(&self.0[..8]))
    }
}

impl std::fmt::Display for FriendshipId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_base64())
    }
}

// Domain separation for hash chain pointers
const DOMAIN_MSG_HP: &[u8] = b"PHOTON_MSG_HP_v\x02";
const DOMAIN_ANCHOR: &[u8] = b"PHOTON_ANCHOR_v\x02";

/// Reliability backoff for unacked outgoing messages. A message is (re)sent until an ACK arrives or we hit `MAX_SEND_ATTEMPTS`; between sends we wait `retry_delay_osc(attempts)` — exponential from ~1s, doubling, capped at ~30s. Covers both a dropped message AND a dropped ACK (the sender just keeps resending; the receiver dedupes by eagle_time and its ACK is deterministic, so a re-ACK is free). These live on `PendingMessage` and are runtime-only (not persisted).
const RETRY_BASE_SECS: u64 = 1;
const RETRY_CAP_SECS: u64 = 30;
pub const MAX_SEND_ATTEMPTS: u8 = 8;

/// How many un-ACKed messages a lane may have in flight at once (advance-on-send makes pipelining safe; each frame encrypts at its own position). Held at 4 while pre-hardening receivers may still be in the field: their now-removed gap-streak fork trigger fired at 8 buffered frames, so a burst must stay well under that. Lift once the fleet has updated.
pub const IN_FLIGHT_WINDOW: usize = 4;

/// Backoff delay (in eagle-time oscillations) before the `attempts`-th send's resend: 1s, 2s, 4s, 8s, 16s, then capped at 30s. `attempts` is 1-based (1 = after the first transmit).
fn retry_delay_osc(attempts: u8) -> i64 {
    // WHY: `attempts` is 0 before the first send.
    // PROOF: attempt 0 waits the base delay (shift 0) — a plain subtraction would wrap to 255 and the `min(6)` cap would hide it as the longest wait. The cap itself keeps `1 << shift` inside the i64 delay.
    let shift = attempts.saturating_sub(1).min(6);
    let secs = (RETRY_BASE_SECS << shift).min(RETRY_CAP_SECS);
    (secs * vsf::OSCILLATIONS_PER_SECOND) as i64
}

/// Per-participant encryption chains for a friendship.
///
/// Each participant has their own chain (16KB). When sending, use sender's chain. When receiving ACK, advance sender's chain. This prevents race conditions in simultaneous sends and scales to N-party conversations.
///
/// ## Hash Chain Protocol
///
/// Every message includes `prev_msg_hp` - a hash pointer to the previous message. This creates a cryptographic chain that:
/// - Provides message ordering (can detect missing/out-of-order)
/// - Enables resync (request messages after known hash)
/// - Prevents replay (each message uniquely identified)
///
/// The hash chain is separate from encryption chain advancement:
/// - **Hash chain**: Links messages for ordering/integrity
/// - **Encryption chain**: Advances on ACK for forward secrecy
#[derive(Clone)]
pub struct FriendshipChains {
    /// Friendship ID (derived from sorted handle_hashes)
    pub friendship_id: FriendshipId,

    /// Privacy-preserving conversation token for wire format. Derived via smear_hash(sorted_participant_seeds) - only participants can compute. Replaces cleartext handle_hashes in messages.
    pub conversation_token: [u8; 32],

    /// One chain per LANE (docs/lanes.md) — a lane is one device's ratchet, derived from `lane_root` ‖ its wire label, device identity nowhere in the derivation. Index matches `lane_labels`.
    chains: Vec<Chain>,

    /// Participant IDENTITY pids (sorted) — conversation membership only: the token, the friendship id, and contact resolution key on these. Chain state does NOT: that moved to lanes, because an identity is many devices and a ratchet with many writers forks.
    participants: Vec<[u8; 32]>,

    /// Lane labels, parallel to every per-lane vec below. 32 random bytes minted by the SENDING device at its first send and carried on every frame — anyone holding `lane_root` derives the lane from the label alone (receive-anywhere), and nothing pubkey-derived ever rides the wire (pseudonymity). Arrival-ordered, never sorted: labels have no canonical order and need none.
    lane_labels: Vec<[u8; 32]>,

    /// Advance count per lane — the checkpoint ordering key: a replicated copy of a lane is adopted iff its position is strictly greater (a fast-forward of a deterministic replay, always safe). Index matches `lane_labels`.
    lane_positions: Vec<u64>,

    /// The label OUR device minted — the ONE lane this device may advance (writer discipline: every other lane is receive-only here, which is what makes forks impossible instead of healed). `None` until our first send mints it.
    our_label: Option<[u8; 32]>,

    /// Last plaintext per lane (for salt derivation). Index matches `lane_labels`. Empty Vec = first message on that lane. Used to derive salt: `derive_salt(prev_plaintext, chain)`
    last_plaintexts: Vec<Vec<u8>>,

    /// Pending sent messages awaiting ACK (for our chain only). When we send, we store plaintext here. On ACK, we advance and clear. Vec because we can send multiple messages before receiving ACKs.
    pub pending_messages: Vec<PendingMessage>,
    /// Runtime-only: a lane rotation happened and nothing has been heard from the friend since (no row, no ACK on any lane), so another rotation cannot help: the fault is on their side, not in our lane state.
    pub rotation_unheard: bool,
    /// Runtime-only: the hold above was logged once (cleared with it).
    pub rotation_hold_logged: bool,

    /// Last received message time per participant (for duplicate detection). Index matches chain index. None = no message received yet from that sender. If incoming message has eagle_time <= this value, it's a duplicate (skip).
    last_received_times: Vec<Option<i64>>,

    // ==================== HASH CHAIN STATE ====================
    /// First message anchor per participant (deterministic starting point). Derived from: BLAKE3(DOMAIN_ANCHOR || participant_handle_hash || chain_fingerprint) where chain_fingerprint = BLAKE3(chain[256..512]). Both parties compute identical anchors from CLUTCH ceremony.
    first_message_anchors: Vec<[u8; 32]>,

    /// Last received message hash per participant (for hash chain verification). Index matches chain index. None = no message received yet → expect anchor. On receive: verify prev_msg_hp == this value (or anchor if None). After successful decrypt: update to msg_hp of received message.
    last_received_hashes: Vec<Option<[u8; 32]>>,

    /// Last sent message hash (for our chain only). Used as prev_msg_hp in next outgoing message. None = first message → use our anchor. Updated after each send (before ACK - hash chain is independent).
    last_sent_hash: Option<[u8; 32]>,

    // ==================== BIDIRECTIONAL ENTROPY STATE ====================
    /// Last received weave hash (for bidirectional entropy mixing). Derived from: hash(DOMAIN || eagle_time || msg_hp || plaintext) This prevents brute-forcing even if plaintext is guessable. When we send, we mix this into our chain advancement. Updated after each successful decrypt.
    last_received_weave: Option<[u8; 32]>,

    /// Last sent weave hash (what we sent = what they received). When receiver advances their view of our chain, they use this to match what we used for mixing when we received their ACK. Updated after each send.
    last_sent_weave: Option<[u8; 32]>,

    /// Hash pointer of the message whose weave we last incorporated. Included in outgoing messages as `their_incorporated_hp`. Acts as implicit ACK - tells peer we received up to this message.
    last_incorporated_hp: Option<[u8; 32]>,

    /// Buffer for out-of-order messages (gap handling). When we receive a message with prev_msg_hp that doesn't match our last_received_hash, we store it here until the gap is filled.
    gap_buffer: Vec<BufferedMessage>,

    /// Friend-history bulk key: seals history-recovery pages between the participants, OUTSIDE the ratchet. Derived once at ceremony birth (`from_clutch`) via spaghettify over the pristine active chains — identical on both sides exactly then, divergent after any advance. `None` for chains loaded from pre-feature vaults (recovery unavailable until their next re-key, which is the recovery scenario anyway). Persisted with the chains; zeroized on supersede.
    history_key: Option<[u8; 32]>,

    /// The LANE ROOT (docs/lanes.md): the 32-byte secret every per-device lane derives from — lane = expand(root ‖ wire label), device identity nowhere in the derivation. Born beside `history_key` from the same pristine-chains moment; the lanes themselves materialize on demand once the lane wire lands. Persisted (schema v8); zeroized on supersede, same custody as the chain links beside it.
    lane_root: Option<[u8; 32]>,
    /// When this blob's ceremony COMPLETED (eagle time) — the ERA stamp. Two blobs over one friendship with different lane_roots are different ceremonies, and this decides which era supersedes in `merge_lanes_from` (newer wins wholesale). 0 on blobs persisted before the field existed, so any freshly-woven era beats a legacy one.
    pub genesis_osc: i64,

    /// Eagle-time of the last LOCAL mutation of this chain state (send prepare, ACK advance, receive advance, plaintext update). The fleet chain-replication ordering key: a sibling's pushed copy is adopted iff its stamp is NEWER than ours — "if another device is ahead, I just catch up". Persisted (schema v7); 0 for pre-feature vaults (any replicated copy beats an unstamped one).
    pub mutated_osc: i64,

    // ==================== ERA STATE (docs/lanes.md, era ratchet 2026-09-08) ====================
    /// Monotonic within a lineage; 0 = the ceremony-born era. Agreed on the wire at every transition, never guessed locally.
    pub era_index: u64,
    /// One-way image of the era-0 root (clutch::era_lineage). Woven transitions inherit it; a fresh CLUTCH mints a new one.
    pub era_lineage: [u8; 32],
    /// The braid the CURRENT era weaves (crypto::chain::BRAID_*), agreed at the ceremony that minted it. A light ratchet inherits it; a ceremony (fresh or woven) sets it; a retired era keeps its own so stragglers still open. Persisted; v1 for blobs from before the field.
    pub braid: u8,
    /// Which era each lane belongs to — parallel to lane_labels. Current-era lanes carry era_index; a retired era's lanes keep their old index and are read-only.
    lane_eras: Vec<u64>,
    /// The previous era, kept READ-ONLY for a bounded straggler window after a cutover: its lanes still decrypt and ACK, nothing new is ever sent on them.
    retired: Option<RetiredEra>,
    /// The next era, derived but not yet written to — the two-phase cutover's first phase.
    pending: Option<PendingEra>,
    /// Rows exchanged on the current era since it began — the standing-cadence ratchet edge (never a timer).
    pub rows_since_ratchet: u32,

    // ==================== GROUP STATE (docs/molecules.md, schema v9 additive) ====================
    /// True when this blob is a GROUP's chain state: the friendship_id IS the group id (stable, never participant-derived), the token is the group token, the participant set is mutable behind the id, and inbound trust for its frames consults MoleculePeer instead of Contact.
    pub molecule: bool,
    /// The group's ROSTER, as roster-codec bytes (docs/molecules.md step 6): rides the chains blob so fleet chain replication carries membership with the keys — no new plane. Set on every roster edge (bumps mutated_osc so the replication pushes); merged, never adopted wholesale, on the receiving sibling. Empty on a friendship blob.
    molecule_roster: Vec<u8>,
    /// OUR device's published group-scoped KEM decapsulation bundles (docs/molecules.md §3): a group era's fresh secret arrives as a wrap encapsulated to the bundle we published in our member record, possibly minted while we slept — so unlike a friendship's RAM-only EraEphemeral these persist here, the same custody class as the lane links beside them. Newest-last; superseded bundles zeroize on rotation.
    molecule_kems: Vec<crate::crypto::era::EraDecapKeys>,

    // ==================== BOND STATE (docs/conversations.md §7) ====================
    /// TRUE when this blob is a BOND: the secure channel a pair of friends holds, never a listed conversation — it carries control rows only (invitations, joins, era deliveries), and its id and token are the bond's own.
    pub bond: bool,
    /// On a two-member conversation's chains: the era its bond was split from. Anyone holding that era could derive the bond, so it is NEVER handed to anyone else — a join mints past it first. `None` = no bond was split from these chains.
    pub bond_split_era: Option<u64>,
}

/// A retired era: root + history key held only so straggler frames on its lanes still decrypt and ACK. Dropped (zeroized) on an observed edge — never a timer.
#[derive(Clone, Debug, PartialEq)]
pub struct RetiredEra {
    pub era_index: u64,
    pub lane_root: [u8; 32],
    pub history_key: Option<[u8; 32]>,
    pub tag: u32,
    /// The braid that era wove — a straggler on it must be opened with the same strands its sender wove.
    pub braid: u8,
    /// Current-era frames from the peer still to be seen before this era is dropped (RETIRED_ERA_GRACE_ROWS at cutover, decremented per frame).
    pub grace_left: u32,
    /// The era that replaced this one came from a FULL ceremony (supersede), not an in-band light ratchet (cutover). A friend still on it cannot catch up on its own — nothing it holds derives the new era — so the owner re-keys it instead of waiting (field 2026-09-28, Emma stranded on era#0 while we held era#1).
    pub heavy: bool,
}

/// The era a heavy weave ratchets FROM (stage 4): a snapshot of the current era taken when the ceremony round completes, plus the ceremony id as the transcript. Secret material — zeroized on drop.
#[derive(Clone)]
pub struct EraPrior {
    pub era_index: u64,
    pub era_lineage: [u8; 32],
    pub lane_root: [u8; 32],
    pub history_key: Option<[u8; 32]>,
    pub transcript: [u8; 32],
}

impl Drop for EraPrior {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.lane_root.zeroize();
        if let Some(hk) = self.history_key.as_mut() {
            hk.zeroize();
        }
    }
}

/// A derived-but-not-live era. Both sides hold it before either writes to it; the cutover edge (an observed ACK, or the first inbound frame on it) flips it to current.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingEra {
    pub era_index: u64,
    pub lane_root: [u8; 32],
    pub history_key: Option<[u8; 32]>,
    pub tag: u32,
    /// Eagle time of the row whose ACK is the responder's cutover edge (the RatchetResp, or the completion probe); None on the initiator and on adopting siblings.
    pub resp_osc: Option<i64>,
}

/// Which era a lane or a frame belongs to, relative to this blob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EraSlot {
    Current,
    Retired,
    Pending,
}

/// Straggler window after a cutover: current-era frames from the peer seen before the retired era is dropped. A row-count edge, not a timer.
pub const RETIRED_ERA_GRACE_ROWS: u32 = 64;

/// A message buffered due to a gap in the hash chain (out-of-order delivery). Held until its predecessor arrives and the gap fills. Buffered BEFORE decrypt, so the message's own `msg_hp` is not yet known (it needs the plaintext hash); we key purely on the `prev_msg_hp` it awaits. When a successful decrypt advances `last_received_hash` to some `H`, every buffered entry with `prev_msg_hp == H` becomes contiguous and is reprocessed (which can cascade).
#[derive(Clone)]
pub struct BufferedMessage {
    /// The predecessor hash this message is waiting on (its on-wire `prev_msg_hp`).
    pub prev_msg_hp: [u8; 32],
    /// Sender's handle hash.
    pub sender_handle_hash: [u8; 32],
    /// Eagle time of the message (oscillations).
    pub eagle_time: i64,
    /// Encrypted ciphertext (decrypted when the gap fills).
    pub ciphertext: Vec<u8>,
    /// Sender address, so the reprocess path can ACK exactly as the live path would.
    pub sender_addr: std::net::SocketAddr,
    /// The signing device pubkey, so a replayed frame re-enters the receive arm carrying the same identity the known∧not-refused gate needs.
    pub sender_pubkey: [u8; 32],
}

/// A sent message awaiting ACK confirmation.
///
/// Stored in pending_messages until ACKed. Contains everything needed to:
/// 1. Match incoming ACK (eagle_time + plaintext_hash)
/// 2. Advance chain on ACK (plaintext_hash)
/// 3. Resend if no ACK (ciphertext + prev_msg_hp)
/// 4. Derive next message's salt (plaintext)
///
/// After ACK: removed from pending, chain advances, forward secrecy kicks in. Without ACK: can be resent from ciphertext (still have encrypted form).
#[derive(Clone)]
pub struct PendingMessage {
    /// Eagle time oscillations of this message (for ACK matching and nonce)
    pub eagle_time: i64,
    /// Plaintext content (needed for salt derivation of next message)
    pub plaintext: Vec<u8>,
    /// BLAKE3 hash of plaintext (for ACK verification and chain advancement)
    pub plaintext_hash: [u8; 32],
    /// Hash pointer to previous message (for hash chain continuity)
    pub prev_msg_hp: [u8; 32],
    /// This message's hash pointer (becomes prev for next message)
    pub msg_hp: [u8; 32],
    /// Encrypted ciphertext (for resend without re-encryption)
    pub ciphertext: Vec<u8>,
    /// The braid's woven peer strands frozen at send time — the EXACT plaintext bytes of the (up to two) prior peer messages this message braided in, already sorted by eagle_time. Frozen so `process_ack` advances our chain with the identical strands the receiver used to advance its copy (the receiver resolves them from the two eagle_times on the wire). Length 0 = anchor (wove nothing), 1 = single strand (early conversation), 2 = full braid.
    pub woven_strands: Vec<Vec<u8>>,
    /// Reliability (runtime-only, NOT persisted): how many times we've (re)sent this message. The first transmit counts as attempt 1. Used to drive exponential backoff and to give up after a ceiling so an undeliverable message surfaces instead of resending forever.
    pub attempts: u8,
    /// Reliability (runtime-only, NOT persisted): the eagle-time oscillation at which this message is next eligible for resend. The tick-driven retransmit sweep resends any unacked pending whose `next_retry_osc` has passed, then pushes this out by the next backoff step. Set on first send.
    pub next_retry_osc: i64,
    /// GROUP (docs/molecules.md step 4): the parties this row has to reach (the standing set at send time, minus us), and the parties whose ACK has arrived. A friendship row keeps both empty and clears on the one ACK as ever; a group row clears only when `acked_by ⊇ targets`. Persisted in the group blob only; `retarget` shrinks the targets on a leave.
    pub targets: Vec<crate::types::PartyId>,
    pub acked_by: Vec<crate::types::PartyId>,
}

// ============================================================================ Hash Chain Derivation Functions ============================================================================

/// Derive first message anchor for a participant's hash chain.
///
/// Anchor = BLAKE3(DOMAIN_ANCHOR || handle_hash || chain_fingerprint) where chain_fingerprint = BLAKE3(active_chain_bytes).
///
/// Both parties compute identical anchors from CLUTCH ceremony output.
fn derive_anchor(handle_hash: &[u8; 32], chain: &Chain) -> [u8; 32] {
    // Chain fingerprint: hash of active portion (links[256..512])
    let active_bytes = chain.to_bytes();
    let active_portion = &active_bytes[CHAIN_SIZE / 2..]; // 8KB active links
    let chain_fingerprint = blake3::hash(active_portion);

    let mut hasher = blake3::Hasher::new();
    hasher.update(DOMAIN_ANCHOR);
    hasher.update(handle_hash);
    hasher.update(chain_fingerprint.as_bytes());
    *hasher.finalize().as_bytes()
}

/// Derive message hash pointer (provenance hash) for hash chain.
///
/// msg_hp = BLAKE3(DOMAIN_MSG_HP || prev_msg_hp || plaintext_hash || eagle_time_bytes)
///
/// This creates a cryptographic chain where each message's identity depends on:
/// - The entire history (via prev_msg_hp)
/// - The content (plaintext_hash)
/// - The timestamp (eagle_time)
pub fn derive_msg_hp(
    prev_msg_hp: &[u8; 32],
    plaintext_hash: &[u8; 32],
    eagle_time: i64,
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(DOMAIN_MSG_HP);
    hasher.update(prev_msg_hp);
    hasher.update(plaintext_hash);
    hasher.update(&eagle_time.to_le_bytes());
    *hasher.finalize().as_bytes()
}

/// Derive weave hash for bidirectional entropy mixing.
///
/// The weave incorporates the full message context (timestamp, msg_hp, plaintext) into a 32-byte hash. This prevents brute-forcing even if the plaintext is guessable ("ok", "yes", etc.) because the exact timestamp acts as a nonce.
///
/// Domain: PHOTON_WEAVE_v0
pub fn derive_weave_hash(eagle_time: i64, msg_hp: &[u8; 32], plaintext: &[u8]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"PHOTON_WEAVE_v\x01");
    hasher.update(&eagle_time.to_le_bytes());
    hasher.update(msg_hp);
    hasher.update(plaintext);
    *hasher.finalize().as_bytes()
}

impl FriendshipChains {
    /// Initialize chains from CLUTCH shared secrets.
    ///
    /// Defense-in-depth key derivation without keyspace compression:
    ///
    /// 1. **Avalanche expansion**: 640B eggs → 2MB memory-hard mixed buffer
    /// 2. **Domain separation**: Each participant gets unique XOF-expanded state
    /// 3. **Truncate-and-append**: 256 rounds of smear_hash, accumulating links
    /// 4. **Algorithm diversity**: smear_hash uses BLAKE3 ⊕ SHA3 ⊕ SHA512
    ///
    /// Security survives if ANY layer remains unbroken:
    /// - 20 eggs from 8 algorithms (4 classical + 4 post-quantum)
    /// - Memory-hard 2MB intermediate state
    /// - Three hash algorithms in parallel (smear_hash)
    /// - No compression: full entropy preserved thru derivation
    pub fn from_clutch(participants: &[[u8; 32]], eggs: &[[u8; 32]]) -> Self {
        Self::from_clutch_woven(participants, eggs, None, crate::crypto::chain::BRAID_V1)
    }

    /// A ceremony WITH THE PRIOR WOVEN IN (stage 4, plan §2 heavy path): the birth root and history key are computed exactly as for a fresh ceremony, then folded thru `derive_era_keys` with the prior era's root and history key (`fresh` = birth_root ‖ birth_hk, `transcript` = the ceremony id). The result inherits the prior's lineage at index+1, so sibling replication orders it by index and a departed device holding the old era — and even the whole ceremony transcript — cannot derive it without the fresh eggs. `None` = a fresh channel: era 0 of a new lineage.
    pub fn from_clutch_woven(participants: &[[u8; 32]], eggs: &[[u8; 32]], prior: Option<&EraPrior>, braid: u8) -> Self {
        let mut sorted = participants.to_vec();
        sorted.sort();
        Self::from_clutch_woven_as(FriendshipId::derive(&sorted), crate::crypto::clutch::derive_conversation_token(&sorted), participants, eggs, prior, braid)
    }

    /// A friend ceremony's output is the pair's BOND (docs/conversations.md §7): the same derivation as [`Self::from_clutch_woven`], born under the bond's id and token (so its lane root, history key and every era it weaves are bound to the bond), flagged a bond. The pair's conversations are keyed separately, by a mint delivered over this bond.
    pub fn bond_from_clutch_woven(bond: BondId, participants: &[[u8; 32]], eggs: &[[u8; 32]], prior: Option<&EraPrior>, braid: u8) -> Self {
        let mut chains = Self::from_clutch_woven_as(FriendshipId::from_bytes(bond.0), bond.token(), participants, eggs, prior, braid);
        chains.bond = true;
        chains
    }

    /// The ceremony derivation under an explicit id and token: the id is bound into the lane root, the history key and every woven era.
    fn from_clutch_woven_as(friendship_id: FriendshipId, conversation_token: [u8; 32], participants: &[[u8; 32]], eggs: &[[u8; 32]], prior: Option<&EraPrior>, braid: u8) -> Self {
        use crate::crypto::clutch::{avalanche_expand_eggs, derive_chain_from_avalanche, ClutchEggs};

        // Sort participants for canonical ordering
        let mut sorted_participants = participants.to_vec();
        sorted_participants.sort();

        // Step 1: Expand eggs to 2MB (memory-hard, no compression)
        let eggs_struct = ClutchEggs {
            eggs: eggs.to_vec(),
        };
        let mut avalanche = avalanche_expand_eggs(&eggs_struct);

        // Step 2: derive the per-participant ACTIVE material — NOT to keep (lanes replaced participant chains), but because the history key and lane root were always derived from these pristine bytes and every v8 blob in the field carries roots born this way. The material lives exactly long enough to seed the two keys, then scrubs.
        let mut active_snapshots: Vec<Vec<u8>> = Vec::with_capacity(sorted_participants.len());
        for participant in &sorted_participants {
            active_snapshots.push(derive_chain_from_avalanche(&avalanche, participant));
        }
        // The 2 MB expansion is egg material; the snapshots are all that is wanted from it (CSTV-08).
        {
            use zeroize::Zeroize;
            avalanche.zeroize();
        }

        // Friend-history bulk key — derived HERE, at ceremony birth, from the pristine active chains (the one moment both sides are byte-identical). Every completion path flows thru from_clutch, so this is the single derivation site. See crypto::clutch::derive_history_key.
        let (history_key, lane_root) = {
            let refs: Vec<&[u8]> = active_snapshots.iter().map(|v| v.as_slice()).collect();
            (
                crate::crypto::clutch::derive_history_key(friendship_id.as_bytes(), &refs),
                // The lane root shares the birth moment and the input discipline — distinct domain, so the two keys are unrelated (docs/lanes.md).
                crate::crypto::clutch::derive_lane_root(friendship_id.as_bytes(), &refs),
            )
        };
        // The snapshots duplicate live chain secret material — scrub them.
        for snap in active_snapshots.iter_mut() {
            use zeroize::Zeroize;
            snap.zeroize();
        }
        // WEAVE (stage 4): with a prior, the birth pair is only the fresh material of the next era of the prior's lineage.
        let (history_key, lane_root, era_index, era_lineage) = match prior {
            Some(p) => {
                use zeroize::Zeroize;
                let mut fresh_in = Vec::with_capacity(64);
                fresh_in.extend_from_slice(&lane_root);
                fresh_in.extend_from_slice(&history_key);
                let fresh = crate::crypto::era::derive_era_fresh(&[("clutch_birth", fresh_in.clone())]);
                let (root, hk) = crate::crypto::era::derive_era_keys(friendship_id.as_bytes(), p.era_index + 1, &p.lane_root, p.history_key.as_ref(), &fresh, &p.transcript);
                fresh_in.zeroize();
                let mut birth_root = lane_root;
                let mut birth_hk = history_key;
                birth_root.zeroize();
                birth_hk.zeroize();
                (hk, root, p.era_index + 1, p.era_lineage)
            }
            None => (history_key, lane_root, 0, crate::crypto::clutch::era_lineage(&lane_root)),
        };

        // Lanes are born EMPTY: each device mints its own at first send, and every receive materializes the sender's from root ‖ label. A ceremony creates the shared root, never the ratchets (docs/lanes.md).
        Self {
            friendship_id,
            conversation_token,
            chains: Vec::new(),
            participants: sorted_participants,
            lane_labels: Vec::new(),
            lane_positions: Vec::new(),
            our_label: None,
            last_plaintexts: Vec::new(),
            pending_messages: Vec::new(),
            rotation_unheard: false,
            rotation_hold_logged: false,
            last_received_times: Vec::new(),
            first_message_anchors: Vec::new(),
            last_received_hashes: Vec::new(),
            last_sent_hash: None,
            // Bidirectional entropy state (initialized empty)
            last_received_weave: None,
            last_sent_weave: None,
            last_incorporated_hp: None,
            gap_buffer: Vec::new(),
            history_key: Some(history_key),
            era_lineage,
            lane_root: Some(lane_root),
            genesis_osc: crate::network::time_base::now_osc(),
            mutated_osc: 0,
            era_index,
            lane_eras: Vec::new(),
            retired: None,
            pending: None,
            rows_since_ratchet: 0,
            braid,
            molecule: false,
            molecule_kems: Vec::new(),
            molecule_roster: Vec::new(),
            bond: false,
            bond_split_era: None,
        }
    }

    /// A GROUP's chain state (docs/molecules.md): the root arrives from the founder or a sponsor over an existing pairwise braid — there is NO ceremony, nothing derives from eggs. The friendship id IS the group id, the token is the group token, and lanes grow from the delivered root exactly as a friendship's do (`derive_lane_active` is root-agnostic — pinned in types::group tests). `era_lineage` comes from the genesis record (the founder computes `clutch::era_lineage(&root)` at mint; a joiner adopts it from the invite, whatever era it lands in).
    pub fn from_molecule_root(molecule_id: crate::types::molecule::MoleculeId, participants: &[[u8; 32]], molecule_root: [u8; 32], molecule_history_key: [u8; 32], era_index: u64, era_lineage: [u8; 32]) -> Self {
        let mut sorted_participants = participants.to_vec();
        sorted_participants.sort();
        Self {
            friendship_id: FriendshipId::from_bytes(molecule_id.0),
            conversation_token: molecule_id.token(),
            chains: Vec::new(),
            participants: sorted_participants,
            lane_labels: Vec::new(),
            lane_positions: Vec::new(),
            our_label: None,
            last_plaintexts: Vec::new(),
            pending_messages: Vec::new(),
            rotation_unheard: false,
            rotation_hold_logged: false,
            last_received_times: Vec::new(),
            first_message_anchors: Vec::new(),
            last_received_hashes: Vec::new(),
            last_sent_hash: None,
            last_received_weave: None,
            last_sent_weave: None,
            last_incorporated_hp: None,
            gap_buffer: Vec::new(),
            history_key: Some(molecule_history_key),
            lane_root: Some(molecule_root),
            genesis_osc: crate::network::time_base::now_osc(),
            mutated_osc: 0,
            era_index,
            era_lineage,
            lane_eras: Vec::new(),
            retired: None,
            pending: None,
            rows_since_ratchet: 0,
            braid: crate::crypto::chain::BRAID_V1,
            molecule: true,
            molecule_kems: Vec::new(),
            molecule_roster: Vec::new(),
            bond: false,
            bond_split_era: None,
        }
    }

    /// The BOND this friendship's chains split off (docs/conversations.md §7): fresh chain state under the bond's id and token, its lane root and history key derived one-way from the era these chains hold right now (`derive_bond_split`), the same parties and braid.
    /// Both sides call this on the same era and land on the same bond. `None` when these chains hold no lane root yet (nothing to split from).
    pub fn bond_split_of(&self, bond_id: BondId) -> Option<Self> {
        let root = self.lane_root?;
        let (bond_root, bond_hk) = crate::crypto::era::derive_bond_split(&bond_id.0, &root, self.history_key.as_ref());
        let mut bond = Self::from_molecule_root(crate::types::molecule::MoleculeId(bond_id.0), &self.participants, bond_root, bond_hk, 0, crate::crypto::clutch::era_lineage(&bond_root));
        bond.conversation_token = bond_id.token();
        bond.braid = self.braid;
        bond.molecule = false;
        bond.bond = true;
        Some(bond)
    }

    /// Create from serialized data (for loading from storage).
    pub fn from_storage_v3(
        friendship_id: FriendshipId,
        participants: Vec<[u8; 32]>,
        chain_bytes: &[u8],
        last_sent_hash: Option<[u8; 32]>,
        mut last_received_hashes: Vec<Option<[u8; 32]>>,
        pending_messages: Vec<PendingMessage>,
        last_received_weave: Option<[u8; 32]>,
        last_sent_weave: Option<[u8; 32]>,
        last_incorporated_hp: Option<[u8; 32]>,
    ) -> Option<Self> {
        use crate::crypto::clutch::derive_conversation_token;

        let chain_count = participants.len();
        if chain_bytes.len() != CHAIN_SIZE * chain_count {
            return None;
        }

        let mut chains = Vec::with_capacity(chain_count);
        for i in 0..chain_count {
            let start = i * CHAIN_SIZE;
            let end = start + CHAIN_SIZE;
            let chain = Chain::from_full_bytes(&chain_bytes[start..end])?;
            chains.push(chain);
        }

        // Derive conversation token from participants
        let conversation_token = derive_conversation_token(&participants);

        // Initialize last_plaintexts with empty vecs (will be populated on first message)
        let last_plaintexts = vec![Vec::new(); participants.len()];

        // Initialize last_received_times with None (will be populated on first message)
        let last_received_times = vec![None; participants.len()];

        // Derive first_message_anchors for each participant's hash chain These are deterministic from chain state, so we recompute them
        let first_message_anchors: Vec<[u8; 32]> = participants
            .iter()
            .zip(chains.iter())
            .map(|(handle_hash, chain)| derive_anchor(handle_hash, chain))
            .collect();

        // Use provided last_received_hashes, or initialize to None if empty
        if last_received_hashes.is_empty() {
            last_received_hashes = vec![None; participants.len()];
        }

        Some(Self {
            friendship_id,
            conversation_token,
            chains,
            participants,
            last_plaintexts,
            pending_messages,
            rotation_unheard: false,
            rotation_hold_logged: false,
            last_received_times,
            first_message_anchors,
            last_received_hashes,
            last_sent_hash,
            // Bidirectional entropy state from storage
            last_received_weave,
            last_sent_weave,
            last_incorporated_hp,
            lane_labels: Vec::new(), // pre-lane blob: lanes are absent by definition (the loader installs v8 lanes separately)
            lane_positions: Vec::new(),
            our_label: None,
            gap_buffer: Vec::new(), // Gap buffer is transient, not persisted
            history_key: None,      // pre-v6 file: no history key (set by the loader when present)
            lane_root: None,        // loader installs it from a v8 file
            genesis_osc: 0,
            mutated_osc: 0,
            era_index: 0,
            era_lineage: [0u8; 32], // loader sets it, deriving from the root when the blob predates eras
            lane_eras: Vec::new(),
            retired: None,
            pending: None,
            rows_since_ratchet: 0,
            braid: crate::crypto::chain::BRAID_V1,
            molecule: false,
            molecule_kems: Vec::new(),
            molecule_roster: Vec::new(),
            bond: false,
            bond_split_era: None,
        })
    }

    /// Create from serialized data (for loading from storage) - v4 with last_plaintexts.
    pub fn from_storage_v4(
        friendship_id: FriendshipId,
        participants: Vec<[u8; 32]>,
        chain_bytes: &[u8],
        last_sent_hash: Option<[u8; 32]>,
        last_received_hashes: Vec<Option<[u8; 32]>>,
        pending_messages: Vec<PendingMessage>,
        last_received_weave: Option<[u8; 32]>,
        last_sent_weave: Option<[u8; 32]>,
        last_incorporated_hp: Option<[u8; 32]>,
        last_plaintexts: Vec<Vec<u8>>,
    ) -> Option<Self> {
        // Delegate to v5 with empty last_received_times (will be initialized)
        Self::from_storage_v5(
            friendship_id,
            participants,
            chain_bytes,
            last_sent_hash,
            last_received_hashes,
            pending_messages,
            last_received_weave,
            last_sent_weave,
            last_incorporated_hp,
            last_plaintexts,
            Vec::new(), // No persisted times in v4
        )
    }

    pub fn from_storage_v5(
        friendship_id: FriendshipId,
        participants: Vec<[u8; 32]>,
        _legacy_chain_bytes: &[u8],
        last_sent_hash: Option<[u8; 32]>,
        _legacy_last_received_hashes: Vec<Option<[u8; 32]>>,
        pending_messages: Vec<PendingMessage>,
        last_received_weave: Option<[u8; 32]>,
        last_sent_weave: Option<[u8; 32]>,
        last_incorporated_hp: Option<[u8; 32]>,
        _legacy_last_plaintexts: Vec<Vec<u8>>,
        _legacy_last_received_times: Vec<Option<i64>>,
    ) -> Option<Self> {
        use crate::crypto::clutch::derive_conversation_token;

        // The lanes flag-day retired per-participant chain state: the `_legacy_*` args are accepted (old blobs still carry them) and DISCARDED — a lane is derived from root ‖ label, never resurrected from participant bytes. Lanes install separately (`install_lanes`) when the blob carries them; a legacy blob yields laneless chains and the loader drops its pendings (they were built for the retired wire).
        let conversation_token = derive_conversation_token(&participants);

        Some(Self {
            friendship_id,
            conversation_token,
            chains: Vec::new(),
            participants,
            last_plaintexts: Vec::new(),
            pending_messages,
            rotation_unheard: false,
            rotation_hold_logged: false,
            last_received_times: Vec::new(),
            first_message_anchors: Vec::new(),
            last_received_hashes: Vec::new(),
            last_sent_hash,
            // Bidirectional entropy state from storage
            last_received_weave,
            last_sent_weave,
            last_incorporated_hp,
            lane_labels: Vec::new(),
            lane_positions: Vec::new(),
            our_label: None,
            gap_buffer: Vec::new(), // Gap buffer is transient, not persisted
            history_key: None,      // pre-v6 file default: loader sets it when the field is present
            lane_root: None,        // loader installs it from a v8 file
            genesis_osc: 0,
            mutated_osc: 0,
            era_index: 0,
            era_lineage: [0u8; 32], // loader sets it, deriving from the root when the blob predates eras
            lane_eras: Vec::new(),
            retired: None,
            pending: None,
            rows_since_ratchet: 0,
            braid: crate::crypto::chain::BRAID_V1,
            molecule: false,
            molecule_kems: Vec::new(),
            molecule_roster: Vec::new(),
            bond: false,
            bond_split_era: None,
        })
    }

    /// The friend-history bulk key (None = pre-feature chains; recovery unavailable until re-key).
    pub fn history_key(&self) -> Option<&[u8; 32]> {
        self.history_key.as_ref()
    }

    /// Install the history key (storage loader, after a v6 file carried one).
    pub fn set_history_key(&mut self, key: Option<[u8; 32]>) {
        self.history_key = key;
    }

    /// Scrub the history key (supersede on re-key / delete): zeroize then drop.
    pub fn zeroize_history_key(&mut self) {
        use zeroize::Zeroize;
        if let Some(k) = self.history_key.as_mut() {
            k.zeroize();
        }
        self.history_key = None;
    }

    /// The lane root (docs/lanes.md) — the secret every per-device lane derives from.
    pub fn lane_root(&self) -> Option<&[u8; 32]> {
        self.lane_root.as_ref()
    }

    /// Install the lane root (storage loader, from a v8 file).
    pub fn set_lane_root(&mut self, root: Option<[u8; 32]>) {
        self.lane_root = root;
    }

    /// Scrub the lane root (supersede on re-key / delete) — every lane grown from it dies with it.
    pub fn zeroize_lane_root(&mut self) {
        use zeroize::Zeroize;
        if let Some(k) = self.lane_root.as_mut() {
            k.zeroize();
        }
        self.lane_root = None;
    }

    /// OUR device's published group KEM decapsulation bundles, newest-last (docs/molecules.md §3). Empty on a friendship, and on a group device that has not yet published its member record.
    pub fn molecule_kems(&self) -> &[crate::crypto::era::EraDecapKeys] {
        &self.molecule_kems
    }

    /// The roster bytes riding this group blob (empty on a friendship, or before the first roster edge).
    pub fn molecule_roster(&self) -> &[u8] {
        &self.molecule_roster
    }

    /// Set the roster bytes (a roster edge): bumps `mutated_osc` so chain replication pushes membership with the keys.
    pub fn set_molecule_roster(&mut self, bytes: Vec<u8>) {
        if !self.molecule || self.molecule_roster == bytes {
            return;
        }
        self.molecule_roster = bytes;
        self.mutated_osc = vsf::eagle_time_oscillations();
    }

    /// Install the persisted bundle set wholesale (the storage loader). Replaced bundles zeroize in their Drop.
    pub fn set_molecule_kems(&mut self, kems: Vec<crate::crypto::era::EraDecapKeys>) {
        self.molecule_kems = kems;
    }

    /// Publish a fresh bundle: newest-last, keeping ONE superseded bundle beside it — a wrap minted before our rotation frame landed still targets the old one; anything older zeroizes on the spot.
    pub fn push_molecule_kem(&mut self, keys: crate::crypto::era::EraDecapKeys) {
        self.molecule_kems.push(keys);
        while self.molecule_kems.len() > 2 {
            self.molecule_kems.remove(0);
        }
    }

    /// Serialize all chains to bytes (for storage).
    pub fn chains_to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(CHAIN_SIZE * self.chains.len());
        for chain in &self.chains {
            bytes.extend(chain.to_bytes());
        }
        bytes
    }

    /// Get the friendship ID.
    pub fn id(&self) -> &FriendshipId {
        &self.friendship_id
    }

    /// Get participant handle_hashes (sorted).
    pub fn participants(&self) -> &[[u8; 32]] {
        &self.participants
    }

    /// A GROUP's chains follow its roster's standing set (sorted, deduplicated); returns whether it changed. A friendship's pair never changes this way.
    pub fn set_molecule_participants(&mut self, standing: &[[u8; 32]]) -> bool {
        if !self.molecule {
            return false;
        }
        let mut sorted = standing.to_vec();
        sorted.sort();
        sorted.dedup();
        if sorted.is_empty() || sorted == self.participants {
            return false;
        }
        self.participants = sorted;
        true
    }

    /// Find chain index for a participant.
    fn participant_index(&self, handle_hash: &[u8; 32]) -> Option<usize> {
        self.participants.binary_search(handle_hash).ok()
    }

    /// Get current encryption key for a LANE (by its wire label).
    pub fn current_key(&self, lane_label: &[u8; 32]) -> Option<&[u8; 32]> {
        let idx = self.lane_index(lane_label)?;
        Some(self.chains[idx].current_key())
    }

    /// Advance a participant's chain after ACK.
    ///
    /// Call this when we receive confirmation that a message was decrypted.
    ///
    /// Advance a participant's chain, braiding in `their_plaintexts` (the woven peer strands — two for a full braid, or fewer early in the conversation; the caller passes them sorted by eagle_time so both peers frame identically).
    pub fn advance(
        &mut self,
        lane_label: &[u8; 32],
        eagle_time: &vsf::EagleTime,
        our_plaintext: &[u8],
        their_plaintexts: &[&[u8]],
    ) -> bool {
        // Fleet chain-replication ordering key: every local mutation stamps NOW (see mutated_osc).
        self.mutated_osc = vsf::eagle_time_oscillations();
        if let Some(idx) = self.lane_index(lane_label) {
            self.chains[idx].advance(eagle_time, our_plaintext, their_plaintexts);
            // The checkpoint ordering key: strictly-greater position = a fast-forward of this same deterministic replay.
            self.lane_positions[idx] += 1;
            true
        } else {
            false
        }
    }

    /// Get a lane's chain by label (debugging/inspection/serialization).
    pub fn chain(&self, lane_label: &[u8; 32]) -> Option<&Chain> {
        let idx = self.lane_index(lane_label)?;
        Some(&self.chains[idx])
    }

    /// Number of participants in this friendship.
    pub fn participant_count(&self) -> usize {
        self.participants.len()
    }

    /// Total size in bytes (N × 16KB).
    pub fn total_size(&self) -> usize {
        CHAIN_SIZE * self.chains.len()
    }

    /// Get last plaintext for a lane (for salt derivation). Returns empty slice for the first message on that lane.
    pub fn last_plaintext(&self, lane_label: &[u8; 32]) -> &[u8] {
        if let Some(idx) = self.lane_index(lane_label) {
            &self.last_plaintexts[idx]
        } else {
            &[]
        }
    }

    /// Get the "other" participant in a 2-party conversation. Returns None for self-notes (1-party) or group chats (3+ party).
    pub fn other_participant(&self, our_handle_hash: &[u8; 32]) -> Option<&[u8; 32]> {
        if self.participants.len() != 2 {
            return None;
        }
        if &self.participants[0] == our_handle_hash {
            Some(&self.participants[1])
        } else if &self.participants[1] == our_handle_hash {
            Some(&self.participants[0])
        } else {
            None // We're not in this conversation
        }
    }

    /// Update last plaintext for a participant's chain after successful decrypt/send.
    pub fn set_last_plaintext(&mut self, lane_label: &[u8; 32], plaintext: Vec<u8>) {
        // Fleet chain-replication ordering key: every local mutation stamps NOW (see mutated_osc).
        self.mutated_osc = vsf::eagle_time_oscillations();
        if let Some(idx) = self.lane_index(lane_label) {
            self.last_plaintexts[idx] = plaintext;
        }
    }

    /// Check if a message is a duplicate (already received from this sender). Returns true if this is a duplicate and should be skipped.
    pub fn is_duplicate(&self, lane_label: &[u8; 32], eagle_time: i64) -> bool {
        if let Some(idx) = self.lane_index(lane_label) {
            if let Some(last_time) = self.last_received_times[idx] {
                // Duplicate if eagle_time <= last received (exact match or older)
                return eagle_time <= last_time;
            }
        }
        false
    }

    /// Mark a message as received (update last received time for deduplication).
    pub fn mark_received(&mut self, lane_label: &[u8; 32], eagle_time: i64) {
        if let Some(idx) = self.lane_index(lane_label) {
            // Tip-consistency guard: this is the conversation's high-water mark (the contiguous tip that becomes `last_received_osc`). It must only ever move FORWARD — a buffered / out-of-order ("ahead") message must never reach here (it's gated behind verify_chain_link and only processed in order, so its eagle_time is always strictly newer than the prior tip). If this ever fires, a non-contiguous message inflated the high-water mark, which would falsely tell the peer "I have everything up to here" and suppress a needed resend.
            #[cfg(feature = "development")]
            if let Some(prev) = self.last_received_times[idx] {
                debug_assert!(
                    eagle_time > prev,
                    "mark_received went backward/non-monotonic: prev={} new={} — a buffered/out-of-order message inflated the contiguous tip",
                    prev,
                    eagle_time
                );
            }
            self.last_received_times[idx] = Some(eagle_time);
        }
        self.heard_from_friend();
    }

    /// Index of a lane by its wire label (arrival order, linear scan — fleets are single-digit).
    fn lane_index(&self, label: &[u8; 32]) -> Option<usize> {
        self.lane_labels.iter().position(|l| l == label)
    }

    /// Materialize the lane a label names, deriving it from `lane_root` if it doesn't exist yet — the receive-anywhere primitive: any device holding the root can build any lane from its label alone. `None` only when the blob predates lanes (no root) — the flag-day re-clutch case.
    pub fn ensure_lane(&mut self, label: &[u8; 32]) -> Option<usize> {
        self.ensure_lane_era(label, EraSlot::Current)
    }

    /// Materialize the lane a label names under the era a slot names — the receive-anywhere primitive, era-aware: a retired era's lanes still decrypt stragglers, a pending era's lanes decrypt the peer's first frames on it. A lane already known keeps its era.
    pub fn ensure_lane_era(&mut self, label: &[u8; 32], slot: EraSlot) -> Option<usize> {
        if let Some(i) = self.lane_index(label) {
            return Some(i);
        }
        // A lane belongs to a ROOT (its chain derives from it), so the stamp is the root's tag — never the era index: a fresh ceremony over an existing friendship mints index 0 again, and an index stamp made the retire edge take the new era's lanes down with the old (desktop, 2026-09-08).
        let (root, era) = match slot {
            EraSlot::Current => {
                let root = self.lane_root?;
                (root, u64::from(crate::crypto::clutch::era_tag(&root)))
            }
            EraSlot::Retired => {
                let r = self.retired.as_ref()?;
                (r.lane_root, u64::from(r.tag))
            }
            EraSlot::Pending => {
                let p = self.pending.as_ref()?;
                (p.lane_root, u64::from(p.tag))
            }
        };
        let active = crate::crypto::clutch::derive_lane_active(&root, label);
        let mut full_chain = vec![0u8; CHAIN_SIZE];
        full_chain[CHAIN_SIZE / 2..].copy_from_slice(&active);
        let chain = Chain::from_full_bytes(&full_chain).expect("lane chain is 16KB");
        // The anchor binds the LABEL (not a device id) to the chain fingerprint — same construction as ever, identity-free like everything lane-shaped.
        let anchor = derive_anchor(label, &chain);
        self.lane_labels.push(*label);
        self.lane_positions.push(0);
        self.chains.push(chain);
        self.last_plaintexts.push(Vec::new());
        self.first_message_anchors.push(anchor);
        self.last_received_hashes.push(None);
        self.last_received_times.push(None);
        self.lane_eras.push(era);
        Some(self.lane_labels.len() - 1)
    }

    /// The era a known lane belongs to (by the tag of the root it was derived from); None for a label this blob has never materialized.
    /// The braid a frame on this lane was woven with: a retired era's own, else the current era's (a pending era is the current era's light ratchet and weaves the same).
    pub fn braid_for_label(&self, label: &[u8; 32]) -> u8 {
        match self.era_slot_for_label(label) {
            Some(EraSlot::Retired) => self.retired.as_ref().map_or(self.braid, |r| r.braid),
            _ => self.braid,
        }
    }

    pub fn era_slot_for_label(&self, label: &[u8; 32]) -> Option<EraSlot> {
        let i = self.lane_index(label)?;
        let e = self.lane_eras[i];
        if self.era_tag().is_some_and(|t| u64::from(t) == e) {
            Some(EraSlot::Current)
        } else if self.retired.as_ref().is_some_and(|r| u64::from(r.tag) == e) {
            Some(EraSlot::Retired)
        } else if self.pending.as_ref().is_some_and(|p| u64::from(p.tag) == e) {
            Some(EraSlot::Pending)
        } else {
            None
        }
    }

    /// The stamp a sibling's replicated lane carries, normalized: a blob from a build that stamped lanes with the era INDEX (or a ceremony-born blob with no stamps) reads as that blob's current era.
    fn lane_stamp_from(other: &FriendshipChains, i: usize) -> u64 {
        let current = other.era_tag().map(u64::from).unwrap_or(0);
        match other.lane_eras.get(i).copied() { // WHY/PROOF: `other` is a sibling's chains off fleet sync — its lane-era column can be shorter than its lane list
            None => current,
            Some(v) if v == other.era_index => current,
            Some(v) => v,
        }
    }

    /// Route a frame by its public era tag: None = a legacy peer (current era, garbage still to the fork detector). Some(tag) matching nothing we hold = a stale or unknown era, to be dropped without counting as fork evidence.
    pub fn era_slot_for_tag(&self, tag: Option<u32>) -> Option<EraSlot> {
        let Some(t) = tag else { return Some(EraSlot::Current) };
        if Some(t) == self.era_tag() {
            Some(EraSlot::Current)
        } else if self.pending.as_ref().is_some_and(|p| p.tag == t) {
            Some(EraSlot::Pending)
        } else if self.retired.as_ref().is_some_and(|r| r.tag == t) {
            Some(EraSlot::Retired)
        } else {
            None
        }
    }

    /// The current era's public tag (None before any root exists).
    pub fn era_tag(&self) -> Option<u32> {
        self.lane_root.as_ref().map(crate::crypto::clutch::era_tag)
    }

    pub fn retired_era(&self) -> Option<&RetiredEra> {
        self.retired.as_ref()
    }

    /// Loader only: reinstate a persisted retired era (its lanes are already installed with their era stamps).
    pub fn set_retired_era(&mut self, r: RetiredEra) {
        self.retired = Some(r);
    }

    pub fn pending_era(&self) -> Option<&PendingEra> {
        self.pending.as_ref()
    }

    /// The era stamp of a known lane: the tag of the root it derives from.
    pub fn lane_era(&self, label: &[u8; 32]) -> Option<u64> {
        self.lane_index(label).map(|i| self.lane_eras[i])
    }

    /// Is this lane one a message may still be SENT on? Only current-era lanes are writable; a retired era's lanes are read-only by construction.
    pub fn lane_is_writable(&self, label: &[u8; 32]) -> bool {
        self.era_slot_for_label(label) == Some(EraSlot::Current)
    }

    /// Drop a pending era that can never complete (the initiator minted new ephemerals, or ours are gone): the next Init installs afresh.
    pub fn clear_pending(&mut self) {
        self.pending = None;
    }

    /// Phase 1 of a cutover: hold the next era beside the current one. Idempotent for the same root.
    pub fn install_pending(&mut self, pending: PendingEra) {
        if self.pending.as_ref().is_some_and(|p| p.lane_root == pending.lane_root) {
            return;
        }
        self.pending = Some(pending);
        self.mutated_osc = vsf::eagle_time_oscillations();
    }

    /// Phase 2 of a cutover: the pending era becomes current; the current era becomes retired (read-only, straggler window); our lane and pendings reset the way rotate_our_lane does, so the caller re-serves undelivered rows on a fresh lane under the new root. Returns (old tag, new tag, retired pending count).
    pub fn cut_over_to_pending(&mut self) -> Option<(u32, u32, usize)> {
        let next = self.pending.take()?;
        let old_root = self.lane_root?;
        let old_tag = crate::crypto::clutch::era_tag(&old_root);
        self.drop_retired_era();
        self.retired = Some(RetiredEra {
            era_index: self.era_index,
            lane_root: old_root,
            history_key: self.history_key,
            tag: old_tag,
            grace_left: RETIRED_ERA_GRACE_ROWS,
            braid: self.braid,
            heavy: false,
        });
        self.lane_root = Some(next.lane_root);
        self.history_key = next.history_key;
        self.era_index = next.era_index;
        self.genesis_osc = crate::network::time_base::now_osc();
        let retired = self.pending_messages.len();
        self.pending_messages.clear();
        self.our_label = None;
        self.last_sent_hash = None;
        self.rows_since_ratchet = 0;
        self.mutated_osc = vsf::eagle_time_oscillations();
        Some((old_tag, next.tag, retired))
    }

    /// A completed ceremony (or a sibling's replicated newer era) supersedes the current era: the incoming blob's root, keys and lanes become current, ours become RETIRED rather than destroyed — the straggler window the old wholesale replace never had. Device-local send state resets as at any cutover.
    pub fn supersede_with(&mut self, other: &FriendshipChains) {
        // The era we already hold: nothing to supersede. A ceremony round that completes twice (every re-sent offer re-triggered completion — desktop 2026-09-08, "3dbe5401 → 3dbe5401") must not retire the current era against itself and reset our lane for nothing.
        if self.lane_root.is_some() && self.lane_root == other.lane_root {
            return;
        }
        if let (Some(old_root), Some(_)) = (self.lane_root, other.lane_root) {
            self.drop_retired_era();
            self.retired = Some(RetiredEra {
                era_index: self.era_index,
                lane_root: old_root,
                history_key: self.history_key,
                tag: crate::crypto::clutch::era_tag(&old_root),
                grace_left: RETIRED_ERA_GRACE_ROWS,
                braid: self.braid,
                heavy: true,
            });
        }
        self.lane_root = other.lane_root;
        self.braid = other.braid;
        self.history_key = other.history_key;
        self.genesis_osc = other.genesis_osc;
        self.era_index = other.era_index;
        self.era_lineage = other.era_lineage;
        self.pending = other.pending.clone();
        // The old era's lanes stay (read-only, tagged with the old index); the new era's lanes join them.
        for (i, label) in other.lane_labels.iter().enumerate() {
            if self.lane_index(label).is_some() {
                continue;
            }
            self.lane_labels.push(*label);
            self.lane_positions.push(other.lane_positions[i]);
            self.chains.push(other.chains[i].clone());
            self.last_plaintexts.push(other.last_plaintexts[i].clone());
            self.first_message_anchors.push(other.first_message_anchors[i]);
            self.last_received_hashes.push(other.last_received_hashes[i]);
            self.last_received_times.push(other.last_received_times[i]);
            self.lane_eras.push(Self::lane_stamp_from(other, i));
        }
        self.our_label = None;
        self.pending_messages.clear();
        self.last_sent_hash = None;
        self.gap_buffer.clear();
        self.rows_since_ratchet = 0;
        self.mutated_osc = vsf::eagle_time_oscillations();
    }

    /// Drop the retired era: zeroize its keys and remove its lanes. Called on the retire edge (peer heads caught up, the grace window spent, or the next cutover).
    pub fn drop_retired_era(&mut self) -> bool {
        use zeroize::Zeroize;
        let Some(mut r) = self.retired.take() else { return false };
        let dead: Vec<usize> = (0..self.lane_labels.len()).filter(|&i| self.lane_eras[i] == u64::from(r.tag)).collect();
        for i in dead.into_iter().rev() {
            self.lane_labels.remove(i);
            self.lane_positions.remove(i);
            self.chains.remove(i);
            self.last_plaintexts.remove(i);
            self.first_message_anchors.remove(i);
            self.last_received_hashes.remove(i);
            self.last_received_times.remove(i);
            self.lane_eras.remove(i);
        }
        r.lane_root.zeroize();
        if let Some(hk) = r.history_key.as_mut() {
            hk.zeroize();
        }
        self.mutated_osc = vsf::eagle_time_oscillations();
        true
    }

    /// One current-era frame from the peer seen after a cutover: spend one unit of the retired era's grace; true when the window is spent and the caller should drop it.
    pub fn note_current_era_frame(&mut self) -> bool {
        self.rows_since_ratchet += 1; // u32 of rows since the last ratchet — the ratchet fires every 256
        let Some(r) = self.retired.as_mut() else { return false };
        // WHY: the caller drops the retired era when this returns true, but frames keep arriving until that lands.
        // PROOF: at 0 the grace stays 0 and keeps answering true; a plain subtraction would wrap to ~2^32 frames of grace and resurrect the retired era.
        r.grace_left = r.grace_left.saturating_sub(1);
        r.grace_left == 0
    }

    /// RETIRED-LANE GC (field 2026-08-28, the 8.1MB chains blob): rotation mints a fresh lane and the dead one's 16KB chain stayed forever — the Emma wedge's rotate→re-serve→exhaust→rotate loop minted ~490 lanes and the blob's whole-put churn raced the vault fence into the recurring degraded banner. A lane with NO receipt ever and not currently ours is EXACTLY the state `ensure_lane` re-derives from `lane_root` + label on demand (position 0, empty plaintext, derivable anchor) — dropping it is lossless by construction. Keep the newest `keep_recent` such lanes (grace for an in-flight first frame); prune the rest. Peer lanes (any receipt) and our active lane are never touched.
    /// Total materialized lanes (all states) — the GC bound watches this.
    pub fn lane_count(&self) -> usize {
        self.lane_labels.len()
    }

    pub fn prune_retired_lanes(&mut self, keep_recent: usize) -> usize {
        let dead: Vec<usize> = (0..self.lane_labels.len())
            .filter(|&i| {
                self.last_received_times[i].is_none()
                    && Some(self.lane_labels[i]) != self.our_label
            })
            .collect();
        if dead.len() <= keep_recent {
            return 0;
        }
        let drop_set: crate::linear_map::SortedSet<usize> =
            dead[..dead.len() - keep_recent].iter().copied().collect();
        let mut i = 0usize;
        let mut dropped = 0usize;
        let total = self.lane_labels.len();
        let mut src = 0usize;
        while src < total {
            if drop_set.contains(&src) {
                self.lane_labels.remove(i);
                self.lane_positions.remove(i);
                self.chains.remove(i);
                self.last_plaintexts.remove(i);
                self.first_message_anchors.remove(i);
                self.last_received_hashes.remove(i);
                self.last_received_times.remove(i);
                self.lane_eras.remove(i);
                dropped += 1;
            } else {
                i += 1;
            }
            src += 1;
        }
        if dropped > 0 {
            self.mutated_osc = vsf::eagle_time_oscillations();
        }
        dropped
    }

    /// OUR lane's label, minting it on first use — the one lane this device may ever advance. `None` only pre-lanes (no root).
    pub fn mint_our_lane(&mut self) -> Option<[u8; 32]> {
        if let Some(l) = self.our_label {
            return Some(l);
        }
        let label: [u8; 32] = rand::random();
        self.ensure_lane(&label)?;
        self.our_label = Some(label);
        // A fresh lane's hash chain starts at ITS anchor — the send tip is blob-level state, and a value carried over from the pre-lane era (or a retired lane) poisons the first frame with a prev nobody can match: the receiver expects the anchor, forever (live-pair wedge, 2026-08-03).
        self.last_sent_hash = None;
        self.mutated_osc = vsf::eagle_time_oscillations();
        Some(label)
    }

    /// Can a device holding this blob WRITE the braid — i.e. mint and advance its own lane? True from the moment the lane root exists, which only ever happens post-ceremony (`from_clutch`) — so on a sibling-replicated copy, a live root IS the proof the friendship completed somewhere in the fleet (per-device lanes: any device with the root transmits itself instead of forwarding thru the chain owner).
    pub fn lane_capable(&self) -> bool {
        self.lane_root.is_some()
    }

    /// The label our device minted, if any.
    pub fn our_label(&self) -> Option<&[u8; 32]> {
        self.our_label.as_ref()
    }

    /// Install lane state loaded from storage (loader only) — parallel vecs, index-aligned.
    #[allow(clippy::too_many_arguments)]
    pub fn install_lanes(
        &mut self,
        labels: Vec<[u8; 32]>,
        positions: Vec<u64>,
        chains: Vec<Chain>,
        last_plaintexts: Vec<Vec<u8>>,
        last_received_hashes: Vec<Option<[u8; 32]>>,
        last_received_times: Vec<Option<i64>>,
        our_label: Option<[u8; 32]>,
        lane_eras: Vec<u64>,
    ) {
        // Stamps are root TAGS. A blob written by a build that stamped the era INDEX (schema v8 before 2026-09-08) is read as: the current index ⇒ the current tag, the retired index ⇒ the retired tag, the pending index ⇒ the pending tag — a legacy blob (no stamps) is every lane current. Where a fresh ceremony left current and retired both at index 0, those lanes all read as current: read-only by the label rule anyway, and the retire edge drops the root.
        let current = self.era_tag().map(u64::from).unwrap_or(0);
        let retired = self.retired.as_ref().map(|r| (r.era_index, u64::from(r.tag)));
        let pending = self.pending.as_ref().map(|p| (p.era_index, u64::from(p.tag)));
        let mut lane_eras: Vec<u64> = lane_eras
            .into_iter()
            .map(|v| {
                if v == self.era_index {
                    current
                } else if let Some((_, tag)) = retired.filter(|(idx, _)| *idx == v) {
                    tag
                } else if let Some((_, tag)) = pending.filter(|(idx, _)| *idx == v) {
                    tag
                } else {
                    v
                }
            })
            .collect();
        lane_eras.resize(labels.len(), current);
        self.lane_eras = lane_eras;
        self.first_message_anchors = labels
            .iter()
            .zip(chains.iter())
            .map(|(label, chain)| derive_anchor(label, chain))
            .collect();
        self.lane_labels = labels;
        self.lane_positions = positions;
        self.chains = chains;
        self.last_plaintexts = last_plaintexts;
        self.last_received_hashes = last_received_hashes;
        self.last_received_times = last_received_times;
        self.our_label = our_label;
    }

    /// Strip everything DEVICE-LOCAL from a replicated copy before adopting it wholesale: the sender's minted label, its pendings, its send tip. Adopting those would make this device WRITE on the sender's lane — the exact two-writer fork lanes exist to end.
    pub fn sanitize_replicated(&mut self) {
        self.our_label = None;
        self.pending_messages.clear();
        self.last_sent_hash = None;
    }

    /// True when the two blobs grew from DIFFERENT lane roots — a re-key minted a new era. Era-divergent blobs must never lane-merge: the merge adopts a root only where one is absent, so it would strand the old-era holder on dead chains while stacking new-era labels it derives garbage for.
    pub fn differs_in_era_from(&self, other: &FriendshipChains) -> bool {
        !self.awaiting_root() && !other.awaiting_root() && self.lane_root != other.lane_root
    }

    /// A group JOIN placeholder: the chains a device holds between tapping Bind and the wrap's arrival, carrying only its KEM decapsulation keys under an all-zero root (or none).
    /// It is no era at all — any real root supersedes it, and it never supersedes anything.
    pub fn awaiting_root(&self) -> bool {
        self.lane_root.map_or(true, |r| r == [0u8; 32])
    }

    /// A sibling blob whose CURRENT root is our PENDING root has cut over ahead of us — not a supersede, a "cut over now" (merge_lanes_from handles it).
    pub fn other_is_our_pending(&self, other: &FriendshipChains) -> bool {
        self.pending.as_ref().is_some_and(|p| Some(p.lane_root) == other.lane_root)
    }

    /// True when `other` is a DIFFERENT era that provably superseded ours — the caller replaces this blob wholesale (sanitized). The ceremony's GENESIS stamp decides, not `mutated_osc`: the dead era's clock does not actually go quiet — retransmit and gap bookkeeping keep bumping it, so the stale sibling could out-tick a freshly-woven era indefinitely (live pair, 2026-08-05). Genesis is written once at completion and never moves.
    /// EQUAL genesis (the 0==0 legacy tie in practice): the old mutated_osc fallback NEVER converged — both siblings keep out-ticking their own era with held-message commits and retransmit bookkeeping, each refusing the other forever (field-caught 2026-08-21: fid ae1311ac, `ours genesis 0 vs incoming 0`, standing refusal both directions). The lane_root's byte order is a DETERMINISTIC winner every device computes identically, so the fleet converges in one push; if it happens to settle on the era the friend can't read, the very next garbage streak fires a re-key whose fresh era carries a REAL genesis and supersedes cleanly everywhere — convergence first, correctness by the ceremony that follows.
    pub fn era_superseded_by(&self, other: &FriendshipChains) -> bool {
        if !self.differs_in_era_from(other) {
            return false;
        }
        // Within one lineage the ratchet index is the truth (2026-09-08); across lineages the rules below stand.
        if self.era_lineage == other.era_lineage && self.era_index != other.era_index {
            return other.era_index > self.era_index;
        }
        // TWO MINTS OF ONE GROUP ERA (2026-11-01, Emma and Brittany: two of the sponsor's devices each answered a Join and minted era 1 — 256da35c and f6e94668 — and each side dropped the other's frames for good): the lower root wins, a fact every member and every sibling computes alike. genesis_osc is each device's own cutover clock and picks differently on each side.
        if self.molecule && self.era_lineage == other.era_lineage {
            return other.lane_root < self.lane_root;
        }
        if self.genesis_osc != other.genesis_osc {
            return other.genesis_osc > self.genesis_osc;
        }
        other.lane_root > self.lane_root
    }

    /// Merge a sibling's replicated copy, LANE-WISE (docs/lanes.md checkpoints): a lane we lack is taken whole; a lane we hold is replaced iff the incoming position is STRICTLY greater — a fast-forward of the same deterministic replay, always safe. Device-local state (our label, pendings, send tip, weave view) stays OURS untouched; the root and history key adopt only where we lack them. Replaces whole-blob newest-wins, whose fork window was both devices overwriting each other's live lanes. Returns whether anything changed. SAME-ERA ONLY: the caller must judge `differs_in_era_from` first — a re-keyed root never merges, it supersedes wholesale.
    pub fn merge_lanes_from(&mut self, other: &FriendshipChains) -> bool {
        // A JOIN PLACEHOLDER meeting the group's real keys (a sibling bound first, or its wrap landed there): take the era wholesale, keeping our own KEM keys for the next mint's wrap to this device.
        if self.molecule && self.awaiting_root() && !other.awaiting_root() {
            let kems = std::mem::take(&mut self.molecule_kems);
            self.lane_root = None;
            self.supersede_with(other);
            for k in kems {
                self.push_molecule_kem(k);
            }
            return true;
        }
        // ERA SUPERSEDE: different lane_roots are different CEREMONIES over one friendship — a re-key happened, and lane-merging across eras is meaningless (labels derive under different roots). Keeping an existing root forever left a parked sibling on yesterday's era pushing stale frames the friend's gap repair read as a fork — it discarded a freshly-woven chain 15 seconds after completion (live pair, 2026-08-05). The newer genesis adopts WHOLESALE and the superseded era's lanes, pendings, and send state die with it; the older side keeps ours and converges when our push reaches it.
        if self.other_is_our_pending(other) {
            // The sibling cut over to the era we were holding as pending: follow it, then take its lanes like any same-era merge.
            self.cut_over_to_pending();
        } else if self.differs_in_era_from(other) {
            if !self.era_superseded_by(other) {
                return false;
            }
            // Newer era wins WHOLESALE — but the one we held becomes RETIRED (its lanes still decrypt stragglers) instead of dying on the spot (2026-09-08).
            self.supersede_with(other);
            return true;
        }
        let mut changed = false;
        // ONE ERA, ONE INDEX (2026-11-13): a sibling that relabelled this very era past every index the friend showed (bonds.rs `deliver_own_era_whole`) carries the higher index, and ours follows so the fleet advertises and mints from the same one.
        if self.lane_root.is_some() && self.lane_root == other.lane_root && other.era_index > self.era_index {
            self.era_index = other.era_index;
            changed = true;
        }
        // A pending era the sibling holds and we don't (the owner minted it; siblings hold it so the peer's first frame on it decrypts anywhere).
        if let Some(p) = other.pending.as_ref() {
            if p.era_index > self.era_index && self.pending.as_ref().map_or(true, |mine| mine.era_index < p.era_index) {
                self.pending = Some(p.clone());
                changed = true;
            }
        }
        if self.lane_root.is_none() && other.lane_root.is_some() {
            self.lane_root = other.lane_root;
            changed = true;
        }
        if self.history_key.is_none() && other.history_key.is_some() {
            self.history_key = other.history_key;
            changed = true;
        }
        for (i, label) in other.lane_labels.iter().enumerate() {
            match self.lane_index(label) {
                None => {
                    self.lane_labels.push(*label);
                    self.lane_positions.push(other.lane_positions[i]);
                    self.chains.push(other.chains[i].clone());
                    self.last_plaintexts.push(other.last_plaintexts[i].clone());
                    self.first_message_anchors
                        .push(other.first_message_anchors[i]);
                    self.last_received_hashes
                        .push(other.last_received_hashes[i]);
                    self.last_received_times.push(other.last_received_times[i]);
                    self.lane_eras.push(Self::lane_stamp_from(other, i));
                    changed = true;
                }
                Some(mine) => {
                    // Never fast-forward the lane WE write: our pendings reference our chain position, and a sibling's copy of our lane is at best a mirror of our past.
                    if Some(*label) == self.our_label {
                        continue;
                    }
                    if other.lane_positions[i] > self.lane_positions[mine] {
                        self.lane_positions[mine] = other.lane_positions[i];
                        self.chains[mine] = other.chains[i].clone();
                        self.last_plaintexts[mine] = other.last_plaintexts[i].clone();
                        self.last_received_hashes[mine] = other.last_received_hashes[i];
                        self.last_received_times[mine] = other.last_received_times[i];
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.mutated_osc = vsf::eagle_time_oscillations();
            // A sibling still carrying a pre-GC graveyard blob must not re-infect a pruned one — sweep after every adopt, same rule as rotation and load.
            let pruned = self.prune_retired_lanes(8);
            if pruned > 0 {
                crate::logf!("LANE: pruned {} retired lane(s) after sibling merge (graveyard re-import blocked)", pruned);
            }
        }
        changed
    }

    /// A lane's advance position (the checkpoint ordering key).
    pub fn lane_position(&self, label: &[u8; 32]) -> Option<u64> {
        self.lane_index(label).map(|i| self.lane_positions[i])
    }

    /// Every lane as (label, position) — the checkpoint summary a merge compares.
    pub fn lane_summary(&self) -> Vec<([u8; 32], u64)> {
        self.lane_labels
            .iter()
            .copied()
            .zip(self.lane_positions.iter().copied())
            .collect()
    }

    /// A replication SUBSET: a copy carrying only the lanes named in `labels`, with device-local state (pendings, gap buffer, send tip, weave view) stripped. This is what a per-lane checkpoint push serializes — a sibling's `merge_lanes_from` adopts these lanes and leaves the rest, so we transmit ONLY the lane(s) that advanced instead of the whole chains blob (docs/lanes.md checkpoints; the whole-blob push it replaces re-sent every lane on every mutation — one friendship at 5 device-lanes was an 85KB frame decrypted on the render thread every tick). Root, history key, genesis, participants and token ride so the receiver's era check and token match still work. Never carries pendings: those reference OUR chain position and a sibling never advances our lane (writer discipline), so they are pure waste on the wire.
    pub fn replication_subset(&self, labels: &[[u8; 32]]) -> FriendshipChains {
        let keep: Vec<usize> = self
            .lane_labels
            .iter()
            .enumerate()
            .filter(|(_, l)| labels.contains(l))
            .map(|(i, _)| i)
            .collect();
        let pick_hashes = |v: &Vec<Option<[u8; 32]>>| keep.iter().map(|&i| v[i]).collect();
        FriendshipChains {
            friendship_id: self.friendship_id,
            participants: self.participants.clone(),
            conversation_token: self.conversation_token,
            lane_labels: keep.iter().map(|&i| self.lane_labels[i]).collect(),
            lane_positions: keep.iter().map(|&i| self.lane_positions[i]).collect(),
            chains: keep.iter().map(|&i| self.chains[i].clone()).collect(),
            last_plaintexts: keep
                .iter()
                .map(|&i| self.last_plaintexts[i].clone())
                .collect(),
            last_received_times: keep.iter().map(|&i| self.last_received_times[i]).collect(),
            first_message_anchors: keep
                .iter()
                .map(|&i| self.first_message_anchors[i])
                .collect(),
            last_received_hashes: pick_hashes(&self.last_received_hashes),
            // Device-local — never replicated, never adopted by a sibling.
            our_label: None,
            pending_messages: Vec::new(),
            rotation_unheard: false,
            rotation_hold_logged: false,
            gap_buffer: Vec::new(),
            last_sent_hash: None,
            last_received_weave: None,
            last_sent_weave: None,
            last_incorporated_hp: None,
            // Era + custody: the receiver needs these for differs_in_era_from and to adopt a root it lacks.
            history_key: self.history_key,
            lane_root: self.lane_root,
            genesis_osc: self.genesis_osc,
            mutated_osc: self.mutated_osc,
            era_index: self.era_index,
            era_lineage: self.era_lineage,
            lane_eras: keep.iter().map(|&i| self.lane_eras[i]).collect(),
            retired: self.retired.clone(),
            pending: self.pending.clone(),
            rows_since_ratchet: self.rows_since_ratchet,
            // The era's braid rides every replicated copy: a sibling adopting this era must weave exactly what its peer weaves.
            braid: self.braid,
            molecule: self.molecule,
            // Per-DEVICE, like our_label: every device publishes its own bundle in its member record, so a sibling never adopts ours.
            molecule_kems: Vec::new(),
            molecule_roster: self.molecule_roster.clone(),
            bond: self.bond,
            bond_split_era: self.bond_split_era,
        }
    }

    // ==================== HASH CHAIN METHODS ====================

    /// Get the first message anchor for a lane. Used as prev_msg_hp for the first message on it.
    pub fn get_anchor(&self, lane_label: &[u8; 32]) -> Option<&[u8; 32]> {
        let idx = self.lane_index(lane_label)?;
        Some(&self.first_message_anchors[idx])
    }

    /// Get prev_msg_hp for the next outgoing message. Returns last_sent_hash if we've sent messages, otherwise OUR lane's anchor.
    pub fn get_prev_msg_hp(&self) -> Option<[u8; 32]> {
        if let Some(hash) = self.last_sent_hash {
            Some(hash)
        } else {
            // First message - use our lane's anchor
            self.get_anchor(&self.our_label?).copied()
        }
    }

    /// Get the expected prev_msg_hp for incoming message from a sender. Returns their last_received_hash, or their anchor if first message.
    pub fn get_expected_prev_hp(&self, lane_label: &[u8; 32]) -> Option<[u8; 32]> {
        let idx = self.lane_index(lane_label)?;
        if let Some(hash) = self.last_received_hashes[idx] {
            Some(hash)
        } else {
            // First message from them - expect their anchor
            Some(self.first_message_anchors[idx])
        }
    }

    /// Verify hash chain link: check if received prev_msg_hp matches expected.
    ///
    /// Returns Ok(()) if chain is valid, Err with expected hash if mismatch. Caller can use the expected hash to request resync.
    pub fn verify_chain_link(
        &self,
        lane_label: &[u8; 32],
        received_prev_msg_hp: &[u8; 32],
    ) -> Result<(), [u8; 32]> {
        let expected = self.get_expected_prev_hp(lane_label).ok_or([0u8; 32])?;

        if received_prev_msg_hp == &expected {
            Ok(())
        } else {
            Err(expected)
        }
    }

    /// Update hash chain state after successfully receiving and decrypting a message. Call this AFTER verify_chain_link succeeds and decrypt succeeds.
    pub fn update_received_hash(&mut self, lane_label: &[u8; 32], msg_hp: [u8; 32]) {
        // Fleet chain-replication ordering key: every local mutation stamps NOW (see mutated_osc).
        self.mutated_osc = vsf::eagle_time_oscillations();
        if let Some(idx) = self.lane_index(lane_label) {
            self.last_received_hashes[idx] = Some(msg_hp);
        }
        self.heard_from_friend();
    }

    /// Reliability sweep: collect every unacked pending message whose backoff deadline has passed, bump its attempt count + next deadline, and return the data needed to resend it. Drives the tick-based retransmit so a dropped message OR a dropped ACK self-heals (we keep resending until the ACK lands; the receiver dedupes by eagle_time). Messages that have exhausted `MAX_SEND_ATTEMPTS` are NOT returned here (the caller treats them as undelivered) but are left in pending so a late ACK can still clear them.
    ///
    /// Returns `(eagle_time, prev_msg_hp, ciphertext, attempts_now, exhausted)` per due message.
    /// Anything still waiting on an ACK? The per-tick retransmit scan asks this before it builds routes.
    pub fn has_pending_messages(&self) -> bool {
        !self.pending_messages.is_empty()
    }

    pub fn collect_due_retransmits(
        &mut self,
        now_osc: i64,
    ) -> Vec<(i64, [u8; 32], Vec<u8>, u8, bool)> {
        let mut due = Vec::new();
        for msg in self.pending_messages.iter_mut() {
            if msg.attempts >= MAX_SEND_ATTEMPTS {
                continue; // exhausted — don't resend, but keep pending for a possible late ACK
            }
            if now_osc < msg.next_retry_osc {
                continue; // not due yet
            }
            msg.attempts += 1;
            let exhausted = msg.attempts >= MAX_SEND_ATTEMPTS;
            msg.next_retry_osc = now_osc + retry_delay_osc(msg.attempts);
            due.push((
                msg.eagle_time,
                msg.prev_msg_hp,
                msg.ciphertext.clone(),
                msg.attempts,
                exhausted,
            ));
        }
        due
    }

    /// GROUP: the parties a pending still owes — `None` when it is not pending (or not a group blob).
    /// A pending (unacked) message of ours stamped at or after `since`: what an update swap waits out, bounded by the stamp so a friend offline for days never holds a device (2026-11-30: a Windows device restarted into v161 seven seconds after its person sent a photon, which read as a crash).
    pub fn has_pending_since(&self, since: i64) -> bool {
        self.pending_messages.iter().any(|m| m.eagle_time >= since)
    }

    pub fn pending_unacked(&self, eagle_time: i64) -> Option<Vec<crate::types::PartyId>> {
        // An untargeted pending (written before every conversation named its targets) owes whoever its route is: None.
        self.pending_messages.iter().find(|m| m.eagle_time == eagle_time && !m.targets.is_empty()).map(|m| m.targets.iter().filter(|p| !m.acked_by.contains(p)).copied().collect())
    }

    /// Drop every pending the peer's contiguous lane tip proves placed: their sync record testified "everything up to here, received in order", so these rows are delivered — and holding them can wedge the in-flight window PERMANENTLY when the rows predate ack_hash persistence (the peer can never re-ACK them; the ACK that would imply-clear them needs a fresh send the full window blocks — round-5's chicken-and-egg, 'flushed 0/4', field 2026-08-16). Same testimony `rearm_pending_after` already trusts to pick what to RESEND; this just stops pretending the delivered half is still in flight. Device-local, no mutated_osc stamp (siblings never adopt pendings).
    /// THE TIP NAMES A FRAME, NOT A TIME: it is the stamp of the newest frame the peer placed on our lane, and a re-serve rides the lane at its row's ORIGINAL (older) stamp, so a stamp below the tip says nothing about whether that frame was placed.
    /// Only the pending carrying the tip's own stamp is a frame the peer provably placed, and the in-order lane places everything sent before it (list order = send order = lane position); with no such pending nothing is cleared, and each row waits for its own ACK.
    /// Clearing every stamp at or below the tip marked four re-served rows delivered with no ACK from the friend, while her chain had not followed them (Brittany 2026-11-12, 01:37-01:39).
    pub fn clear_pending_up_to(&mut self, tip_osc: i64) -> usize {
        match self.tip_frame_index(tip_osc) {
            Some(i) => self.pending_messages.drain(..=i).count(),
            None => 0,
        }
    }

    /// The pending the peer's lane tip names: the FIRST one carrying the tip's stamp, since that frame or one before it set the tip, and naming an earlier frame only ever clears less.
    fn tip_frame_index(&self, tip_osc: i64) -> Option<usize> {
        self.pending_messages.iter().position(|m| m.eagle_time == tip_osc)
    }

    /// Re-arm (reset the retransmit backoff for) pending messages NEWER than the peer's contiguous tip `tip_osc` that have already EXHAUSTED `MAX_SEND_ATTEMPTS`. Drives stall recovery: a receiver stalled on a gap keeps advertising its contiguous tip (its `last_received_osc`) in every ping's sync record; if the gap-filling message was one the sender already gave up on, this revives it so `collect_due_retransmits` will send it again. Without this, a message lost past 8 attempts is permanently undelivered and the receiver stays stuck forever. Non-exhausted pendings are left alone (their normal backoff already covers them). Returns how many were re-armed.
    ///
    /// `tip_osc` is the stamp of the peer's newest CONTIGUOUS frame on our lane, so everything SENT after the pending carrying that stamp is fair game to resend: the missing message or a successor the peer is buffering behind it.
    /// Sent after, never stamped after: a re-serve rides the lane at its row's original older stamp, and judging by stamp left an unplaced re-serve below the tip never resent (see `clear_pending_up_to`). With no pending at the tip's stamp, none is proven placed and every given-up one is revived.
    pub fn rearm_pending_after(&mut self, tip_osc: i64, now_osc: i64) -> usize {
        let mut rearmed = 0;
        let from = self.tip_frame_index(tip_osc).map_or(0, |i| i + 1);
        for msg in self.pending_messages.iter_mut().skip(from) {
            if msg.attempts >= MAX_SEND_ATTEMPTS {
                msg.attempts = 0;
                msg.next_retry_osc = now_osc; // due immediately
                rearmed += 1;
            }
        }
        rearmed
    }

    /// True when OUR lane is empirically DEAD to the peer: they are ALIVE and advertising the ANCHOR (zero receipts, tip 0) while our oldest pending has exhausted its full retry ladder — direct, TCP, relay — without one ACK.
    /// This is the field wedge of 2026-08-09 (receiver lost/never-held the lane state, sender mid-chain): 2,913 retransmit lines in one overnight log, every frame gap-buffered by the peer as "ahead of us", give-up → stall-recovery re-arm → give-up, forever.
    /// Exhaustion is the gate that keeps a healthy first burst (pendings genuinely in flight toward a fresh lane) from reading as a wedge: a live peer ACKs a linkable frame well inside MAX_SEND_ATTEMPTS.
    /// The old anchor-link discriminator (`prev_msg_hp != anchor` — "if they can link our resend, let the retransmit carry it") is GONE: an anchor-linkable frame the peer holds from the pre-ack_hash era gets dedup-skipped WITHOUT a re-ACK, so its resends exhaust forever while the detector insisted the lane was fine — wedged in the gap between three mechanisms (round-6 field, 2026-08-17: four pendings, window shut, tip honestly 0, no rotation). Exhausted-at-a-live-anchor is a dead lane whatever the hashes say; rotation re-serves the rows at their original stamps and the peer's content dedup makes that lossless.
    pub fn our_lane_wedged_at_peer_anchor(&self, tip_osc: i64) -> bool {
        if tip_osc != 0 {
            return false;
        }
        if self.our_label.is_none() {
            return false;
        }
        // A rotation already happened and the friend has sent nothing since (no row, no ACK on any lane): their device cannot read us, which a fresh lane does not change (2026-11-30: 107 rotations in four hours toward a friend whose re-keyed phone never answered one row).
        if self.rotation_unheard {
            return false;
        }
        let Some(oldest) = self.pending_messages.first() else {
            return false;
        };
        oldest.attempts >= MAX_SEND_ATTEMPTS
    }

    /// Something arrived from the friend (a row on any lane, an ACK): their device holds this friendship's keys, so the wedge heal may rotate again if it must.
    fn heard_from_friend(&mut self) {
        self.rotation_unheard = false;
        self.rotation_hold_logged = false;
    }

    /// The wedge shows (peer at the anchor, the oldest pending exhausted) but a rotation already went unheard: true once per hold, for the log line.
    pub fn rotation_hold_edge(&mut self, tip_osc: i64) -> bool {
        if tip_osc != 0 || !self.rotation_unheard || self.rotation_hold_logged {
            return false;
        }
        let exhausted = self.pending_messages.first().is_some_and(|m| m.attempts >= MAX_SEND_ATTEMPTS);
        if exhausted {
            self.rotation_hold_logged = true;
        }
        exhausted
    }

    /// LANE ROTATION — the wedge heal: retire the dead lane, mint a fresh one. The "era-supersede should retire the orphan lane" repair, minus the era: same root, no ceremony, no key material touched. The receiver materializes the new lane from its wire label on first frame (`ensure_lane`) and expects its anchor — a slate it can actually link.
    /// The retired pendings are DROPPED, not carried: their frozen ciphertext is position-N under the dead lane's keys, unlinkable and undecryptable by construction. Their CONTENT survives as undelivered rows — the caller flushes those thru the normal send path, which rebuilds fresh frames at the ORIGINAL eagle_times, so row identity stays fleet-wide and history converges (the receiver's row insert dedupes by eagle_time and adopts; a frame the peer secretly already had just yields a free re-ACK).
    /// The dead lane's state stays behind receive-only (bytes, not risk) — label GC is the Phase C rotation sweep. Returns (dead_label, fresh_label, retired_pending_count); `None` for pre-lane blobs (no root — they cannot wedge this way and cannot rotate).
    pub fn rotate_our_lane(&mut self) -> Option<([u8; 32], [u8; 32], usize)> {
        self.lane_root?;
        let dead = self.our_label?;
        let retired = self.pending_messages.len();
        self.pending_messages.clear();
        self.rotation_unheard = true;
        self.rotation_hold_logged = false;
        self.our_label = None;
        let fresh = self.mint_our_lane()?;
        // Every rotation sweeps its own graveyard — the Phase C GC, arrived (see prune_retired_lanes): without it a rotation loop minted 490 lanes × 16KB into one blob.
        let pruned = self.prune_retired_lanes(8);
        if pruned > 0 {
            crate::logf!("LANE: pruned {} retired receipt-less lane(s) at rotation (re-derivable from the root on demand)", pruned);
        }
        Some((dead, fresh, retired))
    }

    /// Get last_sent_hash (for debugging/logging).
    pub fn last_sent_hash(&self) -> Option<&[u8; 32]> {
        self.last_sent_hash.as_ref()
    }

    /// Get all last_plaintexts (for serialization).
    pub fn last_plaintexts(&self) -> &Vec<Vec<u8>> {
        &self.last_plaintexts
    }

    /// Get all last_received_times (for serialization).
    pub fn last_received_times(&self) -> &Vec<Option<i64>> {
        &self.last_received_times
    }

    /// Per-lane contiguous heads: (lane_label, last_received_osc) for every lane we've received a frame on. This is what a peer needs to know EXACTLY which of its lanes we're missing — a single max-across-lanes tip over-reports for a multi-device sender (a fast lane's tip hides a slow lane's gap), suppressing the slow lane's resends. Lanes with no receipt yet are omitted (their absence tells the peer "send from the anchor").
    pub fn lane_heads(&self) -> Vec<([u8; 32], i64)> {
        self.lane_labels
            .iter()
            .zip(self.last_received_times.iter())
            .filter_map(|(label, tip)| tip.map(|t| (*label, t)))
            .collect()
    }

    /// Get last_received_hash for a sender (for debugging/logging).
    pub fn last_received_hash(&self, sender_handle_hash: &[u8; 32]) -> Option<&[u8; 32]> {
        let idx = self.participant_index(sender_handle_hash)?;
        self.last_received_hashes[idx].as_ref()
    }

    /// Get all last_received_hashes (for persistence).
    pub fn last_received_hashes(&self) -> &[Option<[u8; 32]>] {
        &self.last_received_hashes
    }

    /// Get pending messages (for persistence).
    pub fn pending_messages(&self) -> &[PendingMessage] {
        &self.pending_messages
    }

    /// Add a pending message (after sending, before ACK).
    ///
    /// Stores everything needed for:
    /// - ACK matching (eagle_time + plaintext_hash)
    /// - Chain advancement on ACK (plaintext_hash)
    /// - Resend capability (ciphertext + prev_msg_hp)
    /// - Next message derivation (plaintext for salt, msg_hp for prev)
    pub fn add_pending(
        &mut self,
        eagle_time: i64,
        plaintext: Vec<u8>,
        plaintext_hash: [u8; 32],
        prev_msg_hp: [u8; 32],
        msg_hp: [u8; 32],
        ciphertext: Vec<u8>,
        woven_strands: Vec<Vec<u8>>,
    ) {
        self.pending_messages.push(PendingMessage {
            eagle_time,
            plaintext,
            plaintext_hash,
            prev_msg_hp,
            msg_hp,
            ciphertext,
            // Freeze the braid's woven strands for THIS step so the matching process_ack advances with the exact bytes the receiver used, regardless of later receives.
            woven_strands,
            // First transmit counts as attempt 1; schedule the first resend one backoff step out.
            attempts: 1,
            next_retry_osc: eagle_time + retry_delay_osc(1),
            targets: Vec::new(),
            acked_by: Vec::new(),
        });

        // Update last_sent_hash for next message's prev_msg_hp
        self.last_sent_hash = Some(msg_hp);
    }

    /// Encrypt a fresh outgoing message on OUR chain and record it pending.
    ///
    /// The exact inverse of the receive path: derive the salt from our previous plaintext, generate the scratch pad, encrypt with our current chain key. `plaintext` is the already-VSF-encoded message body (the `(message: x{text}, hp{incorporated_hp}, hR{pad})` field the receiver parses) — the caller builds it so this layer stays agnostic to message shape.
    ///
    /// ADVANCES OUR LANE ON SEND. The ciphertext is frozen at the current position, then the lane ratchets forward immediately so the next message encrypts at the next position (pipelining, up to the caller's in-flight window). This is crypto-identical to the old ACK-time advance — same eagle_time, same salt-text as `our_plaintext`, same frozen strands the receiver resolves from the wire — only earlier; the receiver still advances on decrypt, so the two copies stay in lockstep. It also makes a mid-flight restart safe: the advance persists with the chain, so a reloaded pending (whose `woven_strands` aren't persisted) never re-advances and cannot fork.
    ///
    /// Returns `(ciphertext, prev_msg_hp, msg_hp, plaintext_hash)` for the wire send, or `None` if `our_handle_hash` isn't a participant. `plaintext` is the FULL flattened VSF payload (`(message: x{}, hp{}, hR{pad})`) — this is what goes on the wire (encrypted) and what both sides hash for `msg_hp`/ACK. `salt_text` is the bare message x-text only: the salt source + the `our_plaintext` fed to the braid's `derive_fresh_link` on ACK-advance. The two are SEPARATE on purpose — the random `hR` pad and the public `hp` are traffic-analysis/wire concerns, never chain-key material, and keeping them out of the chain ingredient keeps it valid UTF-8 (so it stores losslessly) and matches the receiver, which advances + salts from the decrypted x-text only.
    /// Returns `(ciphertext, prev_msg_hp, msg_hp, plaintext_hash, lane_label)` — the label rides every frame so any holder of the lane root can derive the decrypting lane (docs/lanes.md). Mints OUR lane on first send; writer discipline is structural: this is the only method that ever advances it.
    pub fn prepare_send(
        &mut self,
        plaintext: Vec<u8>,
        salt_text: Vec<u8>,
        eagle_time: i64,
        woven_strands: Vec<Vec<u8>>,
    ) -> Option<(Vec<u8>, [u8; 32], [u8; 32], [u8; 32], [u8; 32])> {
        self.mint_our_lane()?;
        let (ciphertext, prev_msg_hp, msg_hp, plaintext_hash, our_label, expected_key) =
            self.prepare_send_encrypt(&plaintext, eagle_time)?;
        if !self.prepare_send_commit(
            &our_label,
            &expected_key,
            ciphertext.clone(),
            prev_msg_hp,
            msg_hp,
            plaintext_hash,
            salt_text,
            eagle_time,
            woven_strands,
        ) {
            return None;
        }
        Some((ciphertext, prev_msg_hp, msg_hp, plaintext_hash, our_label))
    }

    /// The PURE half of prepare_send: encrypt at our lane's CURRENT position against &self — no mutation, so a worker can run it on a clone while the UI thread stays free (the scratch is the memory-hard cost). The lane must already be minted (`mint_our_lane` at dispatch — once per era, cheap enough inline). Returns the wire tuple plus `expected_key`, the lane key the ciphertext was minted under: the commit half CAS-checks it, so anything that moved OUR lane in between (an era adopt is the only writer besides the send commit itself — one writer per lane) voids the ciphertext instead of forking the lane.
    pub fn prepare_send_encrypt(
        &self,
        plaintext: &[u8],
        eagle_time: i64,
    ) -> Option<(Vec<u8>, [u8; 32], [u8; 32], [u8; 32], [u8; 32], [u8; 32])> {
        use crate::crypto::chain::{derive_salt, encrypt_layers, generate_scratch};
        let our_label = *self.our_label()?;
        let our_idx = self.lane_index(&our_label)?;
        let our_chain = &self.chains[our_idx];

        // Salt from our previous plaintext (empty on the first message) — both sides derive the same salt for the same chain position.
        let salt = derive_salt(&self.last_plaintexts[our_idx], our_chain);
        let scratch = generate_scratch(our_chain, &salt);
        let et = vsf::EagleTime::from_oscillations(eagle_time);
        let ciphertext = encrypt_layers(plaintext, our_chain, &scratch, &et);

        // Mirror the receiver's "CHAIN DECRYPT" line so both sides can be diffed: for a given eagle_time the key/salt FINGERPRINTS here MUST equal the decrypt fingerprints on the peer, or the chains have diverged. last_plaintext_len flags the lossy-storage class of bug (a non-empty prev that round-tripped thru storage must be byte-identical on both ends).
        // The fingerprints are BLAKE3(key)/BLAKE3(salt), never the key/salt bytes themselves: a submitted log is readable by anyone who knows the handle, so no ratchet key material may appear. The hash is non-invertible and still equal iff both sides derived the same value, so the divergence diff is unchanged.
        let key_fp = hex::encode(&blake3::hash(&our_chain.current_key()[..]).as_bytes()[..4]);
        let salt_fp = hex::encode(&blake3::hash(&salt[..]).as_bytes()[..4]);
        crate::logf!("CHAIN ENCRYPT: lane = {}..., key#{}, salt#{}, eagle_time = {}, last_plaintext_len = {}, ciphertext_len = {}", hex::encode(&our_label[..4]), key_fp, salt_fp, eagle_time, self.last_plaintexts[our_idx].len(), ciphertext.len());

        // First message uses our anchor as prev_msg_hp (matches get_expected_prev_hp on the receiver).
        let prev_msg_hp = self
            .last_sent_hash
            .unwrap_or(self.first_message_anchors[our_idx]);
        // Hash + msg_hp are over the FULL payload (the receiver hashes the full decrypted bytes too).
        let plaintext_hash = *blake3::hash(plaintext).as_bytes();
        let msg_hp = derive_msg_hp(&prev_msg_hp, &plaintext_hash, eagle_time);

        Some((
            ciphertext,
            prev_msg_hp,
            msg_hp,
            plaintext_hash,
            our_label,
            *our_chain.current_key(),
        ))
    }

    /// The COMMIT half of prepare_send: CAS the lane against the key the encrypt snapshot was minted under — any mismatch (an advance or era swap landed while the worker ran) returns false and mutates NOTHING, so the caller drops the ciphertext and the held-row sweep re-encrypts at the fresh position. On a match: ratchet forward and record the pending, exactly the old inline tail. Writer discipline is unchanged — this is still the only path that advances OUR lane.
    pub fn prepare_send_commit(
        &mut self,
        our_label: &[u8; 32],
        expected_key: &[u8; 32],
        ciphertext: Vec<u8>,
        prev_msg_hp: [u8; 32],
        msg_hp: [u8; 32],
        plaintext_hash: [u8; 32],
        salt_text: Vec<u8>,
        eagle_time: i64,
        woven_strands: Vec<Vec<u8>>,
    ) -> bool {
        // WRITER DISCIPLINE, enforced (docs/lanes.md §invariant): a device advances ONLY the lane whose label it minted — every other lane is receive-only replay here. This is the property that makes single-writer forks impossible instead of healed; a commit on a foreign label is a BUG upstream, never a recoverable state. Loud refusal, zero mutation (the repo builds with debug-assertions off everywhere, so a refusal IS the enforcement — a panic would be dead code).
        if Some(our_label) != self.our_label.as_ref() {
            crate::logf!(
                "LANE VIOLATION: send-commit on non-minted lane {} (ours: {}) — refused, single-writer rule",
                hex::encode(&our_label[..4]),
                self.our_label
                    .map(|l| hex::encode(&l[..4]))
                    .unwrap_or_else(|| "none".into())
            );
            return false;
        }
        let Some(our_idx) = self.lane_index(our_label) else {
            return false;
        };
        if self.chains[our_idx].current_key() != expected_key {
            return false;
        }
        // Fleet chain-replication ordering key: every local mutation stamps NOW (see mutated_osc).
        self.mutated_osc = vsf::eagle_time_oscillations();
        let et = vsf::EagleTime::from_oscillations(eagle_time);

        // ADVANCE ON SEND: ratchet our lane forward now, with the SAME arguments the old ACK-path used (this message's eagle_time, its salt-text as our_plaintext, the frozen strands) and set last_plaintext to the salt-text for the next message's salt. Done via borrows BEFORE add_pending moves salt_text/woven_strands.
        {
            let strand_refs: Vec<&[u8]> = woven_strands.iter().map(|s| s.as_slice()).collect();
            self.advance(our_label, &et, &salt_text, &strand_refs);
        }
        if let Some(idx) = self.lane_index(our_label) {
            self.last_plaintexts[idx] = salt_text.clone();
        }

        // Pending stores the SALT-TEXT + frozen strands for retransmit and ACK matching. The ACK is now a pure delivery receipt (the chain already moved); the strands stay frozen only so a retransmit resends byte-identically.
        self.add_pending(
            eagle_time,
            salt_text,
            plaintext_hash,
            prev_msg_hp,
            msg_hp,
            ciphertext,
            woven_strands,
        );
        true
    }

    /// Record which parties a just-committed pending has to reach — any conversation, any size (docs/conversations.md Phase 2: a pair's is its one other party, a group's every standing member but us).
    pub fn set_pending_targets(&mut self, eagle_time: i64, targets: Vec<crate::types::PartyId>) {
        if let Some(m) = self.pending_messages.iter_mut().find(|m| m.eagle_time == eagle_time) {
            let mut t = targets;
            t.sort_unstable();
            t.dedup();
            m.targets = t;
        }
    }

    /// GROUP: a member left (or lost standing) — it is no longer owed any pending; a row whose remaining targets are all acked clears. Returns the eagle times that just completed.
    pub fn retarget_pendings(&mut self, standing: &[crate::types::PartyId]) -> Vec<i64> {
        if !self.molecule {
            return Vec::new();
        }
        let mut done = Vec::new();
        for m in self.pending_messages.iter_mut() {
            m.targets.retain(|p| standing.binary_search(p).is_ok());
            if !m.targets.is_empty() && m.targets.iter().all(|p| m.acked_by.contains(p)) {
                done.push(m.eagle_time);
            }
        }
        self.pending_messages.retain(|m| !done.contains(&m.eagle_time));
        if !done.is_empty() {
            self.mutated_osc = vsf::eagle_time_oscillations();
        }
        done
    }

    /// GROUP: how far a pending row has travelled — (acked, targets). `None` = not pending (delivered, or never sent here).
    pub fn pending_progress(&self, eagle_time: i64) -> Option<(usize, usize)> {
        self.pending_messages.iter().find(|m| m.eagle_time == eagle_time).map(|m| (m.acked_by.len(), m.targets.len()))
    }

    /// THE ACK LEDGER, any size (docs/conversations.md Phase 2): mark `acker` on the row and — because a receiver processes OUR lane strictly in order — on every pending SENT before it too, when the ACK's hash names this very frame (the implied-ACK rule, per party); a pending clears when its acked set covers its targets, and one that names no targets (written before every conversation carried them, or an ACK with no attributed party) clears on any ACK, as a pair's always did.
    /// Matched on eagle_time ALONE: a device physically cannot emit two messages at the same 704 ps tick (braid.md §1.5). The plaintext hash never gates the row itself, only what it implies about the rows before it — it covers the random pad, so any re-encryption of one message changes it (field 2026-08-08: a hard hash gate leaked the pending and the message retransmitted forever while the peer re-ACKed each copy).
    /// Returns the eagle times that just completed (their rows flip `delivered`). Under advance-on-send the ACK is a pure receipt: it never advances the chain.
    pub fn process_ack_by(&mut self, acked_eagle_time: i64, acker: Option<crate::types::PartyId>, acked_plaintext_hash: Option<&[u8; 32]>) -> Vec<i64> {
        let Some(idx) = self.pending_messages.iter().position(|m| m.eagle_time == acked_eagle_time) else {
            return Vec::new();
        };
        self.heard_from_friend();
        // WHAT THE ACK PROVES. Its hash is the hash of the frame the receiver PLACED for that row: this very frame when the hashes match (the pad makes every encryption's hash its own), a different frame or a content stand-in when they differ.
        // A mismatch is a receiver that holds the row but answered from storage without placing this frame (a re-serve that arrived out of order, Brittany 2026-11-12): the row is delivered, but nothing about the lane positions before it follows.
        let placed = acked_plaintext_hash.map_or(true, |h| self.pending_messages[idx].plaintext_hash == *h);
        if !placed {
            crate::logf!("CHAT: ACK hash mismatch for eagle_time {} — the peer holds the row but did not place this frame; clearing this row only, no earlier pending implied", acked_eagle_time);
        }
        let mut done = Vec::new();
        let mut targeted = false;
        // The in-order lane implies every pending SENT before a placed frame, by list position (send order), never by stamp: a re-serve at an older stamp sits later on the lane than the rows stamped after it.
        for m in self.pending_messages.iter_mut().enumerate().filter(|(i, _)| *i == idx || (placed && *i < idx)).map(|(_, m)| m) {
            if let Some(a) = acker.filter(|a| !m.acked_by.contains(a)) {
                m.acked_by.push(a);
                m.acked_by.sort_unstable();
            }
            targeted |= !m.targets.is_empty();
            if m.targets.is_empty() || m.targets.iter().all(|p| m.acked_by.contains(p)) {
                done.push(m.eagle_time);
            }
        }
        self.pending_messages.retain(|m| !done.contains(&m.eagle_time));
        if done.len() > 1 {
            crate::logf!("CHAT: {} older pending(s) implied-delivered by the ACK for eagle_time {} (in-order lane)", done.len() - 1, acked_eagle_time);
        }
        // A targeted ledger is fleet-visible progress (who still owes it); an untargeted clear is device-local bookkeeping, as it always was.
        if targeted {
            self.mutated_osc = vsf::eagle_time_oscillations();
        }
        done
    }

    /// [`Self::process_ack_by`] for an ACK attributed to no party — completes untargeted pendings only.
    pub fn process_ack(&mut self, acked_eagle_time: i64, acked_plaintext_hash: &[u8; 32]) -> bool {
        !self.process_ack_by(acked_eagle_time, None, Some(acked_plaintext_hash)).is_empty()
    }


    /// Get the most recent pending plaintext (for salt derivation of next send). If no pending messages, returns last_plaintext for our chain.
    pub fn current_send_plaintext(&self) -> &[u8] {
        // If we have pending messages, use the last one's plaintext
        if let Some(last_pending) = self.pending_messages.last() {
            &last_pending.plaintext
        } else if let Some(l) = self.our_label {
            // Otherwise use the last acked plaintext from our lane
            self.last_plaintext(&l)
        } else {
            &[]
        }
    }

    // ==================== BIDIRECTIONAL ENTROPY METHODS ====================

    /// Get the last received weave hash (for bidirectional entropy mixing). Returns None if no messages received yet.
    pub fn last_received_weave(&self) -> Option<&[u8; 32]> {
        self.last_received_weave.as_ref()
    }

    /// Get the hash pointer of the message we last incorporated. Include this in outgoing messages as `their_incorporated_hp`.
    pub fn last_incorporated_hp(&self) -> Option<&[u8; 32]> {
        self.last_incorporated_hp.as_ref()
    }

    /// Update bidirectional entropy state after successful decrypt. Call this AFTER verify_chain_link succeeds and decrypt succeeds.
    ///
    /// Derives a weave hash from the full message context (timestamp, msg_hp, plaintext). This prevents brute-forcing even if plaintext is guessable.
    pub fn update_received_for_mixing(
        &mut self,
        eagle_time: i64,
        msg_hp: [u8; 32],
        plaintext: &[u8],
    ) {
        // Fleet chain-replication ordering key: every local mutation stamps NOW (see mutated_osc).
        self.mutated_osc = vsf::eagle_time_oscillations();
        let weave = derive_weave_hash(eagle_time, &msg_hp, plaintext);
        self.last_received_weave = Some(weave);
        self.last_incorporated_hp = Some(msg_hp);
        // Braid strands now come from the message DB at send time, not this snapshot.
    }

    /// Get the last sent weave hash (what we sent = what they received). Used by receiver to advance their view of our chain with matching entropy.
    pub fn last_sent_weave(&self) -> Option<&[u8; 32]> {
        self.last_sent_weave.as_ref()
    }

    /// Update sent weave after sending a message. Call this after add_pending() to track what weave the receiver will use.
    ///
    /// Derives a weave hash from the full message context (timestamp, msg_hp, plaintext).
    pub fn update_sent_for_mixing(&mut self, eagle_time: i64, msg_hp: [u8; 32], plaintext: &[u8]) {
        let weave = derive_weave_hash(eagle_time, &msg_hp, plaintext);
        self.last_sent_weave = Some(weave);
    }

    /// Look up a pending message's plaintext by its msg_hp. Used by receiver to get the plaintext for bidirectional weave.
    pub fn get_pending_plaintext_by_hp(&self, msg_hp: &[u8; 32]) -> Option<&[u8]> {
        self.pending_messages
            .iter()
            .find(|m| &m.msg_hp == msg_hp)
            .map(|m| m.plaintext.as_slice())
    }

    // ==================== GAP BUFFER METHODS ====================

    /// Buffer a message received out of order (its `prev_msg_hp` doesn't match what we've received so far). Keyed on the awaited `prev_msg_hp`; deduped on (lane, eagle_time, prev_msg_hp) since `msg_hp` is unknown pre-decrypt.
    pub fn buffer_for_gap(
        &mut self,
        prev_msg_hp: [u8; 32],
        sender_handle_hash: [u8; 32],
        eagle_time: i64,
        ciphertext: Vec<u8>,
        sender_addr: std::net::SocketAddr,
        sender_pubkey: [u8; 32],
    ) {
        // Don't buffer duplicates: the same lane, tick AND predecessor is the same frame.
        // The predecessor is part of the key because a re-serve carries its row's original tick at a NEW lane position: keyed on the tick alone, a buffered earlier copy of the row swallowed the re-serve, and the lane never followed it.
        if self.gap_buffer.iter().any(|b| {
            b.sender_handle_hash == sender_handle_hash && b.eagle_time == eagle_time && b.prev_msg_hp == prev_msg_hp
        }) {
            return;
        }

        self.gap_buffer.push(BufferedMessage {
            prev_msg_hp,
            sender_handle_hash,
            eagle_time,
            ciphertext,
            sender_addr,
            sender_pubkey,
        });
        // Bounded: an unfillable gap (forged frames, a peer that re-keyed away) must not grow RAM forever — evict oldest, the retransmit path re-serves anything real that gets dropped.
        const GAP_BUFFER_CAP: usize = 256;
        if self.gap_buffer.len() > GAP_BUFFER_CAP {
            self.gap_buffer.remove(0);
        }
    }

    /// Check if we have buffered messages waiting for a specific prev_msg_hp. Returns the buffered messages that can now be processed.
    pub fn take_buffered_for(&mut self, filled_msg_hp: &[u8; 32]) -> Vec<BufferedMessage> {
        let mut ready = Vec::new();
        let mut remaining = Vec::new();

        for buffered in self.gap_buffer.drain(..) {
            if &buffered.prev_msg_hp == filled_msg_hp {
                ready.push(buffered);
            } else {
                remaining.push(buffered);
            }
        }

        self.gap_buffer = remaining;
        ready
    }

    /// Get count of buffered messages (for debugging/logging).
    pub fn gap_buffer_count(&self) -> usize {
        self.gap_buffer.len()
    }

    /// Clear all buffered messages (e.g., on resync).
    pub fn clear_gap_buffer(&mut self) {
        self.gap_buffer.clear();
    }

    /// The signers (address, device) of every frame waiting in the gap buffer for the row stamped `eagle_time`, one entry per device: who to ACK once that row's content is held by another path.
    pub fn gap_waiting_for(&self, eagle_time: i64) -> Vec<(std::net::SocketAddr, [u8; 32])> {
        let mut out: Vec<(std::net::SocketAddr, [u8; 32])> = Vec::new();
        for b in self.gap_buffer.iter().filter(|b| b.eagle_time == eagle_time) {
            if !out.iter().any(|(_, d)| *d == b.sender_pubkey) {
                out.push((b.sender_addr, b.sender_pubkey));
            }
        }
        out
    }
}

impl std::fmt::Debug for FriendshipChains {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "FriendshipChains {{ id: {:?}, {} participants, {} bytes }}",
            self.friendship_id,
            self.participants.len(),
            self.total_size()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A device that tapped Bind holds a rootless JOIN PLACEHOLDER; a sibling's real group keys must replace it, and it must never replace them (Nick's desktop 2026-10-24 refused the Mac's keys as an "elder era" and bound a second time).
    #[test]
    fn join_placeholder_yields_to_real_keys() {
        let gid = crate::types::molecule::MoleculeId([7u8; 32]);
        let parties = [[1u8; 32], [2u8; 32]];
        let mut holder = FriendshipChains::from_molecule_root(gid, &parties, [0u8; 32], [0u8; 32], 0, [7u8; 32]);
        let real = FriendshipChains::from_molecule_root(gid, &parties, [9u8; 32], [8u8; 32], 2, [5u8; 32]);
        assert!(holder.awaiting_root() && !real.awaiting_root());
        assert!(!holder.differs_in_era_from(&real), "a placeholder is no era to compare");
        let mut kept = real.clone();
        assert!(!kept.merge_lanes_from(&holder) || kept.lane_root() == Some(&[9u8; 32]), "a placeholder never replaces real keys");
        assert_eq!(kept.lane_root(), Some(&[9u8; 32]));
        assert!(holder.merge_lanes_from(&real));
        assert_eq!(holder.lane_root(), Some(&[9u8; 32]));
        assert_eq!(holder.era_index, 2);
        assert!(holder.retired_era().is_none(), "the placeholder leaves no retired era behind");
    }

    /// GOLDEN (docs/conversations.md Phase 0): the derivations every stored conversation and every live wire token rest on.
    /// The convergence moves code around them; if one of these values changes, a stored row table or a token moved with it.
    #[test]
    fn golden_conversation_derivations() {
        let (a, b) = ([1u8; 32], [2u8; 32]);
        let got = [
            hex::encode(FriendshipId::derive(&[a]).0),
            hex::encode(FriendshipId::derive(&[a, b]).0),
            hex::encode(crate::crypto::clutch::derive_conversation_token(&[a, b])),
            hex::encode(crate::types::molecule::MoleculeId::from_nonce(&[7u8; 32]).0),
            hex::encode(crate::types::molecule::MoleculeId::from_nonce(&[7u8; 32]).token()),
            {
                let (root, hk) = crate::crypto::era::derive_era_keys(&[3u8; 32], 1, &[4u8; 32], Some(&[5u8; 32]), &[6u8; 32], &[8u8; 32]);
                format!("{}{}", hex::encode(root), hex::encode(hk))
            },
            hex::encode(crate::crypto::era::derive_era_transcript(&[9u8; 32], 2, &[10u8; 32], crate::crypto::era::KEM_SET_DEFAULT, &crate::crypto::era::EraKemWire::default(), &crate::crypto::era::EraKemWire::default())),
        ];
        let want: [&str; 7] = [
            "aa0b17d16eccf6d9c470ea79002286bba17ae4604572809bf7ff28f4ee482219",
            "8eaf2fe01e749ea4caa436cb1ece517fde3542753f6ad2b5706f94cc6fc0ec1a",
            "2598cca5e613118b935bce6201d470fe5ff9906b5a724d48d2cbf2faffe68e1f",
            "4b051420adc3f3c6141871e63488b1119cf21a2e385f7175a1a5a9ed4fa77c07",
            "1ac57707167996096303225f358263d364a1e63028c78ed80540447b528052fe",
            "0c3b94e9dda645637faa55c81824caf091f41ca35b0db1e8afb5995453996da50fed57979476db7118835e0604fdd57a30fc4159f44a977df465316d93105053",
            "1fc5121d6197ced4883efba10e3397d12c3ec81fa48c44741b6da31359022d34",
        ];
        for (g, w) in got.iter().zip(want) {
            assert_eq!(g, w, "a conversation derivation moved");
        }
    }

    /// The bond split (docs/conversations.md §7): both sides land on one bond from the era they share, and nothing about the bond equals the conversation it split from.
    #[test]
    fn a_bond_splits_identically_on_both_sides_and_shares_nothing_with_its_conversation() {
        let (a, b) = ([1u8; 32], [2u8; 32]);
        let bond_id = BondId::derive(&a, &b);
        assert_eq!(bond_id, BondId::derive(&b, &a), "the same bond whichever side computes it");
        assert_ne!(bond_id.0, FriendshipId::derive(&[a, b]).0, "a bond id never collides with the pair's conversation id");
        let conv = FriendshipChains::from_molecule_root(crate::types::molecule::MoleculeId(FriendshipId::derive(&[a, b]).0), &[a, b], [7u8; 32], [8u8; 32], 3, [9u8; 32]);
        let (ours, theirs) = (conv.bond_split_of(bond_id).expect("a rooted era splits"), conv.clone().bond_split_of(bond_id).expect("a rooted era splits"));
        assert_eq!(ours.lane_root(), theirs.lane_root());
        assert_eq!(ours.history_key(), theirs.history_key());
        assert_ne!(ours.lane_root(), conv.lane_root(), "the bond's root is not the conversation's");
        assert_ne!(ours.history_key(), conv.history_key());
        assert_eq!(ours.conversation_token, bond_id.token());
        assert_ne!(ours.conversation_token, conv.conversation_token);
        assert_eq!(*ours.id(), FriendshipId::from_bytes(bond_id.0));
        assert!(!ours.molecule && ours.era_index == 0);
        // A different conversation era splits a different bond: the split binds to the era it ran on.
        let later = FriendshipChains::from_molecule_root(crate::types::molecule::MoleculeId(FriendshipId::derive(&[a, b]).0), &[a, b], [17u8; 32], [8u8; 32], 4, [9u8; 32]);
        assert_ne!(later.bond_split_of(bond_id).unwrap().lane_root(), ours.lane_root());
    }

    #[test]
    fn test_friendship_id_derive() {
        let alice = [1u8; 32];
        let bob = [2u8; 32];

        // Same result regardless of order
        let id1 = FriendshipId::derive(&[alice, bob]);
        let id2 = FriendshipId::derive(&[bob, alice]);
        assert_eq!(id1.0, id2.0);

        // Different participants = different ID
        let charlie = [3u8; 32];
        let id3 = FriendshipId::derive(&[alice, charlie]);
        assert_ne!(id1.0, id3.0);
    }

    #[test]
    fn test_friendship_id_self_notes() {
        // Self-notes: just your own handle_hash
        let me = [42u8; 32];
        let id = FriendshipId::derive(&[me]);

        // Should be consistent
        let id2 = FriendshipId::derive(&[me]);
        assert_eq!(id.0, id2.0);
    }

    #[test]
    fn test_friendship_id_base64_roundtrip() {
        let id = FriendshipId::derive(&[[1u8; 32], [2u8; 32]]);
        let encoded = id.to_base64();
        let decoded = FriendshipId::from_base64(&encoded).unwrap();
        assert_eq!(id.0, decoded.0);
    }

    #[test]
    fn test_friendship_chains_from_clutch() {
        let alice = [1u8; 32];
        let bob = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();

        let mut chains = FriendshipChains::from_clutch(&[alice, bob], &eggs);

        // Lanes are born EMPTY — a ceremony creates the shared root, never the ratchets.
        assert_eq!(chains.participant_count(), 2);
        assert_eq!(chains.total_size(), 0);
        assert!(chains.lane_root().is_some());

        // Participants should be sorted
        let participants = chains.participants();
        assert!(participants[0] < participants[1]);

        // A label materializes a lane from the root; an unknown label has no key until ensured.
        let label = [7u8; 32];
        assert!(chains.current_key(&label).is_none());
        assert!(chains.ensure_lane(&label).is_some());
        assert!(chains.current_key(&label).is_some());
        assert_eq!(chains.lane_position(&label), Some(0));

        // Our own lane mints once and is stable.
        let ours = chains.mint_our_lane().unwrap();
        assert_eq!(chains.mint_our_lane().unwrap(), ours);
        assert!(chains.current_key(&ours).is_some());
    }

    /// The 8.1MB graveyard (field 2026-08-28): 490 rotations minted 490 dead 16KB lanes into one blob. Rotation now sweeps — lane count stays bounded under arbitrary rotation churn — and the prune is LOSSLESS: a pruned label re-derives from the root with the identical key, and a peer lane WITH receipts is never touched.
    #[test]
    fn rotation_churn_stays_bounded_and_prune_is_lossless() {
        let alice = [1u8; 32];
        let bob = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut chains = FriendshipChains::from_clutch(&[alice, bob], &eggs);

        // A peer lane with a receipt — must survive every sweep.
        let peer_label = [9u8; 32];
        chains.ensure_lane(&peer_label).unwrap();
        chains.mark_received(&peer_label, 12345);
        let peer_key_before = chains.current_key(&peer_label).copied();

        chains.mint_our_lane().unwrap();
        for _ in 0..100 {
            chains.rotate_our_lane().unwrap();
        }
        assert!(
            chains.lane_count() <= 11,
            "100 rotations must not accumulate lanes (got {})",
            chains.lane_count()
        );
        assert_eq!(
            chains.current_key(&peer_label).copied(),            peer_key_before,
            "a receipted peer lane survives the sweep untouched"
        );

        // Losslessness: a pruned retired label re-derives the identical lane key on demand.
        let ghost = [0x42u8; 32];
        chains.ensure_lane(&ghost).unwrap();
        let ghost_key = chains.current_key(&ghost).copied();
        for _ in 0..12 {
            chains.rotate_our_lane().unwrap(); // push the ghost past the keep window
        }
        assert!(chains.lane_index(&ghost).is_none(), "the receipt-less ghost was pruned");
        chains.ensure_lane(&ghost).unwrap();
        assert_eq!(
            chains.current_key(&ghost).copied(),
            ghost_key,
            "re-derivation from the root reproduces the pruned lane exactly"
        );
    }

    #[test]
    fn per_device_lanes_converge_on_cross_merge() {
        // Two of OUR devices, one friendship: each mints its own lane and advances it independently (per-device lanes), then each merges the other's replicated copy. The property Nick asked for outright: all copies converge to the union of lanes at max positions, device-local send state untouched — a join-semilattice, order-free.
        let alice = [1u8; 32];
        let bob = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut dev_a = FriendshipChains::from_clutch(&[alice, bob], &eggs);
        let mut dev_b = dev_a.clone();
        dev_b.sanitize_replicated(); // dev_b holds the sibling-replicated copy: no label, no pendings, no send tip

        let (_, _, _, _, lane_a) = dev_a
            .prepare_send(b"from a".to_vec(), b"from a".to_vec(), 1_000, vec![])
            .unwrap();
        let (_, _, _, _, lane_b) = dev_b
            .prepare_send(b"from b".to_vec(), b"from b".to_vec(), 1_001, vec![])
            .unwrap();
        assert_ne!(lane_a, lane_b, "each device mints its OWN lane");

        // Cross-replicate: each side merges a sanitized copy of the other.
        let mut a_copy = dev_a.clone();
        a_copy.sanitize_replicated();
        let mut b_copy = dev_b.clone();
        b_copy.sanitize_replicated();
        assert!(dev_a.merge_lanes_from(&b_copy));
        assert!(dev_b.merge_lanes_from(&a_copy));

        // Converged: identical lane sets at identical positions on both devices…
        let mut sum_a = dev_a.lane_summary();
        let mut sum_b = dev_b.lane_summary();
        sum_a.sort();
        sum_b.sort();
        assert_eq!(sum_a, sum_b, "lane-wise merge converges every copy");
        // …while each device still owns exactly its own lane and pendings.
        assert_eq!(dev_a.our_label(), Some(&lane_a));
        assert_eq!(dev_b.our_label(), Some(&lane_b));
        assert_eq!(dev_a.pending_messages.len(), 1);
        assert_eq!(dev_b.pending_messages.len(), 1);
        // A re-merge of the same copies is a no-op: the semilattice has settled.
        assert!(!dev_a.merge_lanes_from(&b_copy));
    }

    #[test]
    fn sibling_pids_key_distinct_friendships_and_chains() {
        // Fleet weave: sibling ceremonies key the braid on device-derived party ids instead of the (shared) handle_hash. The chain machinery is opaque to WHAT the 32 bytes are — prove a 3-device fleet yields 3 distinct friendship ids, and that pid-keyed chains resolve both participants and advance exactly like handle-keyed ones.
        let pids: Vec<[u8; 32]> = [[1u8; 32], [2u8; 32], [3u8; 32]]
            .iter()
            .map(|d| crate::crypto::clutch::sibling_party_id(d))
            .collect();

        let mut fids = Vec::new();
        for i in 0..pids.len() {
            for j in (i + 1)..pids.len() {
                let f_ab = FriendshipId::derive(&[pids[i], pids[j]]);
                let f_ba = FriendshipId::derive(&[pids[j], pids[i]]);
                assert_eq!(f_ab.0, f_ba.0, "friendship id must be order-independent");
                fids.push(f_ab.0);
            }
        }
        fids.sort_unstable();
        fids.dedup();
        assert_eq!(
            fids.len(),
            3,
            "each sibling pair must get a distinct friendship id"
        );

        // pid-keyed IDENTITY layer: other_participant round-trips; the ratchets are lane-keyed and identity-free.
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut chains = FriendshipChains::from_clutch(&[pids[0], pids[1]], &eggs);
        assert_eq!(chains.other_participant(&pids[0]), Some(&pids[1]));
        let (a, b) = ([0xA0u8; 32], [0xB0u8; 32]);
        chains.ensure_lane(&a).unwrap();
        chains.ensure_lane(&b).unwrap();
        let key_b_before = *chains.current_key(&b).unwrap();
        let eagle_time = vsf::EagleTime::from_oscillations(vsf::eagle_time_oscillations());
        assert!(chains.advance(&a, &eagle_time, &[0xAA; 32], &[]));
        assert_eq!(*chains.current_key(&b).unwrap(), key_b_before);
    }

    #[test]
    fn test_friendship_chains_advance() {

        let alice = [1u8; 32];
        let bob = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();

        let mut chains = FriendshipChains::from_clutch(&[alice, bob], &eggs);
        let (lane_a, lane_b) = ([0x11u8; 32], [0x22u8; 32]);
        chains.ensure_lane(&lane_a).unwrap();
        chains.ensure_lane(&lane_b).unwrap();

        // Save original keys
        let a_key_before = *chains.current_key(&lane_a).unwrap();
        let b_key_before = *chains.current_key(&lane_b).unwrap();

        // Advance one lane (no bidirectional entropy for this test)
        let eagle_time = vsf::EagleTime::from_oscillations(vsf::eagle_time_oscillations());
        let plaintext_hash = [0xAA; 32];
        assert!(chains.advance(&lane_a, &eagle_time, &plaintext_hash, &[]));

        // Its key changes AND its position moves — the checkpoint ordering key.
        assert_ne!(a_key_before, *chains.current_key(&lane_a).unwrap());
        assert_eq!(chains.lane_position(&lane_a), Some(1));

        // The other lane is untouched: one writer per lane, no cross-talk.
        assert_eq!(b_key_before, *chains.current_key(&lane_b).unwrap());
        assert_eq!(chains.lane_position(&lane_b), Some(0));
    }

    #[test]
    fn test_friendship_chains_storage_roundtrip() {
        let alice = [1u8; 32];
        let bob = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();

        // Lane-wise sibling merge (the checkpoint rule): greater position fast-forwards, our own lane never adopts, device-local state never crosses.
        let mut ours = FriendshipChains::from_clutch(&[alice, bob], &eggs);
        let mut theirs = FriendshipChains::from_clutch(&[alice, bob], &eggs);
        let our_lane = ours.mint_our_lane().unwrap();
        let their_lane = theirs.mint_our_lane().unwrap();
        let et = vsf::EagleTime::from_oscillations(vsf::eagle_time_oscillations());
        // The sibling advanced its own lane twice; we have never seen that lane.
        theirs.advance(&their_lane, &et, &[1u8; 8], &[]);
        theirs.advance(&their_lane, &et, &[2u8; 8], &[]);
        assert!(ours.merge_lanes_from(&theirs));
        assert_eq!(ours.lane_position(&their_lane), Some(2));
        // Their copy must NOT have become our writable lane.
        assert_eq!(ours.our_label(), Some(&our_lane));
        // A re-merge of the same state is a no-op — echoes die on the position gate.
        assert!(!ours.merge_lanes_from(&theirs));
        // A merge never rewinds: our record of their lane outrunning their copy stays put.
        let stale = theirs.clone();
        theirs.advance(&their_lane, &et, &[3u8; 8], &[]);
        assert!(ours.merge_lanes_from(&theirs));
        assert!(!ours.merge_lanes_from(&stale));
        assert_eq!(ours.lane_position(&their_lane), Some(3));
    }

    #[test]
    fn era_divergent_blobs_never_lane_merge_and_newer_era_supersedes() {
        let alice = [1u8; 32];
        let bob = [2u8; 32];
        let old_eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let new_eggs: Vec<[u8; 32]> = (0..8).map(|i| [0x40 + i as u8; 32]).collect();

        // Same friendship, two ceremonies: different eggs mint a different lane root — a re-key era.
        let mut old_era = FriendshipChains::from_clutch(&[alice, bob], &old_eggs);
        let mut new_era = FriendshipChains::from_clutch(&[alice, bob], &new_eggs);
        old_era.mint_our_lane().unwrap();
        assert!(old_era.differs_in_era_from(&new_era));

        // The era judgment is the mutated clock, both directions.
        let new_lane = new_era.mint_our_lane().unwrap();
        let et = vsf::EagleTime::from_oscillations(vsf::eagle_time_oscillations());
        new_era.advance(&new_lane, &et, &[1u8; 8], &[]);
        assert!(old_era.era_superseded_by(&new_era));
        assert!(!new_era.era_superseded_by(&old_era));

        // Same era never reads as divergent — the lane merge path stays theirs.
        let same = new_era.clone();
        assert!(!new_era.differs_in_era_from(&same));
    }

    #[test]
    fn test_friendship_chains_deterministic() {
        let alice = [1u8; 32];
        let bob = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();

        // Two ceremonies from the same inputs agree on id + root — and therefore on EVERY lane either side ever derives from a label. This is the both-sides property the whole receive-anywhere design stands on.
        let mut chains1 = FriendshipChains::from_clutch(&[alice, bob], &eggs);
        let mut chains2 = FriendshipChains::from_clutch(&[bob, alice], &eggs); // Different order

        // Same friendship ID
        assert_eq!(chains1.id().0, chains2.id().0);

        let label = [0x5Au8; 32];
        chains1.ensure_lane(&label).unwrap();
        chains2.ensure_lane(&label).unwrap();
        assert_eq!(
            chains1.current_key(&label).unwrap(),
            chains2.current_key(&label).unwrap()
        );
        assert_eq!(chains1.get_anchor(&label), chains2.get_anchor(&label));
    }

    /// THE lockstep property (docs/lanes.md): a receiver processing a lane's frames in order holds byte-identical lane state to the sender, which now advances on SEND — across multiple messages, so the salt chain (last_plaintext) is proven too. This is the whole contract: one writer, any number of deterministic followers.
    #[test]
    fn send_and_receive_advance_stay_in_lockstep_on_a_lane() {
        use crate::crypto::chain::{
            decrypt_layers, derive_salt, generate_scratch, CURRENT_KEY_INDEX,
        };
        let alice = [1u8; 32];
        let bob = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut sender = FriendshipChains::from_clutch(&[alice, bob], &eggs);
        let mut receiver = FriendshipChains::from_clutch(&[bob, alice], &eggs);

        for (osc, text) in [(1_000i64, b"hello".as_slice()), (2_000, b"again")] {
            let (ct, prev, msg_hp, ph, lane) = sender
                .prepare_send(text.to_vec(), text.to_vec(), osc, vec![])
                .unwrap();
            // Receiver materializes the lane from the label alone and walks the hash chain.
            receiver.ensure_lane(&lane).unwrap();
            assert!(receiver.verify_chain_link(&lane, &prev).is_ok());
            let chain = receiver.chain(&lane).unwrap().clone();
            let salt = derive_salt(receiver.last_plaintext(&lane), &chain);
            let scratch = generate_scratch(&chain, &salt);
            let et = vsf::EagleTime::from_oscillations(osc);
            let plain = decrypt_layers(&ct, &chain, CURRENT_KEY_INDEX, &scratch, &et);
            assert_eq!(plain, text, "decrypt must invert encrypt at every step");
            receiver.advance(&lane, &et, text, &[]);
            receiver.set_last_plaintext(&lane, text.to_vec());
            receiver.update_received_hash(&lane, msg_hp);
            // The sender already advanced on send; the ACK is a pure receipt that matches + clears the pending, and both sides sit on the same key.
            assert!(sender.process_ack(osc, &ph));
            assert_eq!(
                sender.current_key(&lane).unwrap(),
                receiver.current_key(&lane).unwrap(),
                "lane keys diverged after osc {osc}"
            );
            assert_eq!(sender.lane_position(&lane), receiver.lane_position(&lane));
        }
    }

    /// PIPELINING: advance-on-send lets a sender emit a burst of frames with NO ACK between them, each encrypted at its own position, and a receiver walking them in order decrypts every one and lands byte-identical. This is what the in-flight window makes safe and what the serial gate used to forbid.
    #[test]
    fn a_pipelined_burst_decrypts_in_order_and_stays_in_lockstep() {
        use crate::crypto::chain::{
            decrypt_layers, derive_salt, generate_scratch, CURRENT_KEY_INDEX,
        };
        let alice = [1u8; 32];
        let bob = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut sender = FriendshipChains::from_clutch(&[alice, bob], &eggs);
        let mut receiver = FriendshipChains::from_clutch(&[bob, alice], &eggs);

        // Burst FIVE messages with no ACK in between — the sender advances on each send.
        let texts: [&[u8]; 5] = [b"one", b"two", b"three", b"four", b"five"];
        let mut sent = Vec::new();
        for (i, text) in texts.iter().enumerate() {
            let osc = 1_000i64 + i as i64;
            let (ct, prev, msg_hp, ph, lane) = sender
                .prepare_send(text.to_vec(), text.to_vec(), osc, vec![])
                .unwrap();
            sent.push((ct, prev, msg_hp, ph, lane, osc, text.to_vec()));
        }
        // All five are in flight at once — the crypto layer imposes no serial limit (the in-flight window is UI-level flow control in chain_transmit, not here).
        assert_eq!(sender.pending_messages.len(), 5);

        // Receiver processes them strictly in order — each decrypts at its own position.
        for (ct, prev, msg_hp, _ph, lane, osc, text) in &sent {
            receiver.ensure_lane(lane).unwrap();
            assert!(
                receiver.verify_chain_link(lane, prev).is_ok(),
                "burst frame osc {osc} did not link in order"
            );
            let chain = receiver.chain(lane).unwrap().clone();
            let salt = derive_salt(receiver.last_plaintext(lane), &chain);
            let scratch = generate_scratch(&chain, &salt);
            let et = vsf::EagleTime::from_oscillations(*osc);
            let plain = decrypt_layers(ct, &chain, CURRENT_KEY_INDEX, &scratch, &et);
            assert_eq!(&plain, text, "pipelined frame osc {osc} failed to decrypt");
            receiver.advance(lane, &et, text, &[]);
            receiver.set_last_plaintext(lane, text.clone());
            receiver.update_received_hash(lane, *msg_hp);
        }

        // ACKs arrive in ANY order and only clear pendings — the chains already agree. The lane is strictly in-order, so the NEWEST ack implies delivery of everything older (one ACK clears the whole burst); a straggler ACK for an already-implied row is a harmless no-op, never an error.
        let lane = sent[0].4;
        let mut acks = sent.iter().rev();
        let (_ct, _prev, _msg_hp, ph, _lane, osc, _text) = acks.next().unwrap();
        assert!(sender.process_ack(*osc, ph));
        assert!(
            sender.pending_messages.is_empty(),
            "the newest ACK must imply-deliver the whole in-order burst"
        );
        for (_ct, _prev, _msg_hp, ph, _lane, osc, _text) in acks {
            assert!(
                !sender.process_ack(*osc, ph),
                "an implied-delivered row's straggler ACK is a no-op"
            );
        }
        assert_eq!(
            sender.current_key(&lane).unwrap(),
            receiver.current_key(&lane).unwrap(),
            "sender and receiver diverged after a pipelined burst"
        );
        assert_eq!(sender.lane_position(&lane), receiver.lane_position(&lane));
    }

    /// The off-thread send split: an encrypt snapshot whose lane MOVED before the commit (an era adopt racing the worker) must be VOIDED by the CAS — commit returns false and mutates nothing, so the held-row sweep re-encrypts at the fresh position instead of forking the lane. A same-position commit lands identically to the old inline prepare_send.
    #[test]
    fn send_commit_cas_voids_a_stale_encrypt_and_mutates_nothing() {
        let alice = [1u8; 32];
        let bob = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut sender = FriendshipChains::from_clutch(&[alice, bob], &eggs);
        sender.mint_our_lane().unwrap();

        // Snapshot-encrypt at the current position (the worker's half).
        let (_ct, _prev, _hp, _ph, lane, expected_key) =
            sender.prepare_send_encrypt(b"stale", 1_000).unwrap();

        // The lane moves while the worker runs (any advance — here a plain send landing first).
        sender
            .prepare_send(b"raced".to_vec(), b"raced".to_vec(), 1_001, vec![])
            .unwrap();
        let key_after_race = *sender.current_key(&lane).unwrap();
        let pendings_after_race = sender.pending_messages.len();

        // The stale commit must void: false, and NOTHING mutated.
        let committed = sender.prepare_send_commit(
            &lane,
            &expected_key,
            b"dead-ciphertext".to_vec(),
            [0u8; 32],
            [0u8; 32],
            [0u8; 32],
            b"stale".to_vec(),
            1_000,
            vec![],
        );
        assert!(!committed, "a stale encrypt committed past the CAS");
        assert_eq!(
            sender.current_key(&lane).unwrap(),
            &key_after_race,
            "a voided commit still advanced the lane"
        );
        assert_eq!(
            sender.pending_messages.len(),
            pendings_after_race,
            "a voided commit still recorded a pending"
        );

        // A fresh snapshot at the NEW position commits cleanly — the recovery path the sweep takes.
        let (ct2, prev2, hp2, ph2, lane2, key2) =
            sender.prepare_send_encrypt(b"fresh", 1_002).unwrap();
        assert!(sender.prepare_send_commit(
            &lane2,
            &key2,
            ct2,
            prev2,
            hp2,
            ph2,
            b"fresh".to_vec(),
            1_002,
            vec![],
        ));
        assert_eq!(sender.pending_messages.len(), pendings_after_race + 1);
    }

    /// REGRESSION (field, 2026-08-08): an ACK whose plaintext_hash differs from the frozen pending — because the random hR pad made the hash unstable, or a re-encrypt raced — must STILL clear the pending, matched on eagle_time alone. When it didn't, the pending leaked and the message retransmitted forever while the peer re-ACKed every copy.
    #[test]
    fn process_ack_clears_on_eagle_time_even_when_hash_differs() {
        let alice = [1u8; 32];
        let bob = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut sender = FriendshipChains::from_clutch(&[alice, bob], &eggs);

        let osc = 4_242i64;
        let (_ct, _prev, _msg_hp, ph, _lane) = sender
            .prepare_send(b"hi".to_vec(), b"hi".to_vec(), osc, vec![])
            .unwrap();
        assert_eq!(sender.pending_messages.len(), 1);

        // A wrong hash for the RIGHT eagle_time still clears the pending (soft-check, not a gate).
        let wrong_hash = [0xABu8; 32];
        assert_ne!(&wrong_hash, &ph, "test needs a genuinely different hash");
        assert!(sender.process_ack(osc, &wrong_hash));
        assert!(
            sender.pending_messages.is_empty(),
            "pending must clear on eagle_time match despite the hash mismatch — else it retransmits forever"
        );

        // An ACK for an eagle_time we never sent still matches nothing.
        assert!(!sender.process_ack(9_999, &ph));
    }

    /// GROUP per-member ACK ledger (docs/molecules.md step 4): three targets; an ACK marks its party on the row and — the in-order lane — on every older pending; a row clears only when every target acked; a leave shrinks the targets and can complete a row; the friendship path is untouched.
    #[test]
    fn group_ack_ledger_clears_only_when_every_target_acked() {
        let gid = crate::types::molecule::MoleculeId::from_nonce(&[3u8; 32]);
        let (a, b, c) = ([0xA0u8; 32], [0xB0u8; 32], [0xC0u8; 32]);
        let mut g = FriendshipChains::from_molecule_root(gid, &[[0x01; 32], a, b, c], [7u8; 32], [8u8; 32], 0, [9u8; 32]);
        let t1 = 1_000i64;
        let t2 = 2_000i64;
        g.prepare_send(b"one".to_vec(), b"one".to_vec(), t1, vec![]).unwrap();
        g.prepare_send(b"two".to_vec(), b"two".to_vec(), t2, vec![]).unwrap();
        g.set_pending_targets(t1, vec![a, b, c]);
        g.set_pending_targets(t2, vec![c, b, a]);
        assert_eq!(g.pending_progress(t1), Some((0, 3)));
        // b ACKs the SECOND row: implied for the first too (in-order lane), per party.
        assert!(g.process_ack_by(t2, Some(b), None).is_empty());
        assert_eq!(g.pending_progress(t1), Some((1, 3)));
        assert_eq!(g.pending_progress(t2), Some((1, 3)));
        assert_eq!(g.pending_unacked(t1), Some(vec![a, c]));
        // a ACKs the first row only.
        assert!(g.process_ack_by(t1, Some(a), None).is_empty());
        assert_eq!(g.pending_progress(t1), Some((2, 3)));
        assert_eq!(g.pending_progress(t2), Some((1, 3)));
        // c ACKs the first: it completes; the second still owes a and c.
        assert_eq!(g.process_ack_by(t1, Some(c), None), vec![t1]);
        assert_eq!(g.pending_progress(t1), None);
        assert_eq!(g.pending_unacked(t2), Some(vec![a, c]));
        // c leaves: the second row's targets shrink to {a, b}; b acked, a has not — still pending.
        assert!(g.retarget_pendings(&[[0x01; 32], a, b]).is_empty());
        assert_eq!(g.pending_unacked(t2), Some(vec![a]));
        // a leaves too: nobody owed but b, who acked — the row completes on the retarget edge.
        assert_eq!(g.retarget_pendings(&[[0x01; 32], b]), vec![t2]);
        assert!(g.pending_messages.is_empty());
        // A duplicate ACK for a cleared row matches nothing.
        assert!(g.process_ack_by(t1, Some(a), None).is_empty());
        // A friendship blob ignores the group ledger entirely.
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut f = FriendshipChains::from_clutch(&[[1u8; 32], [2u8; 32]], &eggs);
        f.prepare_send(b"x".to_vec(), b"x".to_vec(), 5, vec![]).unwrap();
        f.set_pending_targets(5, vec![a]);
        assert_eq!(f.pending_messages[0].targets, vec![a], "a pair pending names its one other party (one ledger at any size)");
        assert!(f.process_ack_by(5, Some(b), None).is_empty(), "an ACK from someone it was not for completes nothing");
        assert_eq!(f.process_ack_by(5, Some(a), None), vec![5], "the one ACK it owes clears it");
    }

    /// PER-LANE REPLICATION: a subset carrying only some lanes must round-trip thru merge_lanes_from and adopt EXACTLY those lanes at their real positions, leaving other lanes untouched — index-alignment across the parallel per-lane vecs is load-bearing (a slip corrupts a lane's chain/position/anchors).
    #[test]
    fn replication_subset_adopts_only_named_lanes_at_the_right_position() {
        let alice = [1u8; 32];
        let bob = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        // A source holding two peer lanes at different positions.
        let mut src = FriendshipChains::from_clutch(&[alice, bob], &eggs);
        let lane_a = [0xAAu8; 32];
        let lane_b = [0xBBu8; 32];
        src.ensure_lane(&lane_a).unwrap();
        src.ensure_lane(&lane_b).unwrap();
        // Advance lane_a twice, lane_b once (distinct positions to catch an index slip).
        let et = vsf::EagleTime::from_oscillations(1);
        src.advance(&lane_a, &et, b"a1", &[]);
        src.advance(&lane_a, &et, b"a2", &[]);
        src.advance(&lane_b, &et, b"b1", &[]);
        let pos_a = src.lane_position(&lane_a).unwrap();
        let pos_b = src.lane_position(&lane_b).unwrap();
        assert_ne!(pos_a, pos_b, "test needs distinct positions");

        // A subset of just lane_a.
        let subset = src.replication_subset(&[lane_a]);
        assert_eq!(
            subset.lane_summary().len(),
            1,
            "subset carries only the named lane"
        );
        assert!(
            subset.pending_messages.is_empty(),
            "subset never carries pendings"
        );

        // A fresh receiver adopts the subset: it gains lane_a at pos_a and knows nothing of lane_b.
        let mut rx = FriendshipChains::from_clutch(&[bob, alice], &eggs);
        assert!(rx.merge_lanes_from(&subset));
        assert_eq!(
            rx.lane_position(&lane_a),
            Some(pos_a),
            "adopted lane_a at its real position"
        );
        assert_eq!(
            rx.lane_position(&lane_b),
            None,
            "lane_b not in the subset, so not adopted"
        );

        // Now push lane_b's subset separately — it adopts alongside, lane_a unchanged.
        let subset_b = src.replication_subset(&[lane_b]);
        assert!(rx.merge_lanes_from(&subset_b));
        assert_eq!(rx.lane_position(&lane_a), Some(pos_a));
        assert_eq!(rx.lane_position(&lane_b), Some(pos_b));
    }

    #[test]
    fn test_gap_buffer_keys_on_prev_and_drains_on_fill() {
        // Layer 1: an out-of-order message is buffered on the prev_msg_hp it awaits, and is released by take_buffered_for ONLY when that exact predecessor's msg_hp fills. This is the wiring the receive path relies on to replay buffered messages strictly in order.
        let alice = [1u8; 32];
        let bob = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut chains = FriendshipChains::from_clutch(&[alice, bob], &eggs);

        let addr: std::net::SocketAddr = "127.0.0.1:9000".parse().unwrap();
        let prev_a = [0xA1u8; 32]; // predecessor msg2 is waiting on
        let prev_b = [0xB2u8; 32]; // a different predecessor

        // Buffer msg2 (awaiting prev_a) and an unrelated msg (awaiting prev_b).
        chains.buffer_for_gap(prev_a, bob, 1000, vec![1, 2, 3], addr, bob);
        chains.buffer_for_gap(prev_b, bob, 1001, vec![4, 5, 6], addr, bob);
        assert_eq!(chains.gap_buffer_count(), 2);

        // Duplicate (same sender + same eagle_time) is not re-buffered.
        chains.buffer_for_gap(prev_a, bob, 1000, vec![1, 2, 3], addr, bob);
        assert_eq!(chains.gap_buffer_count(), 2);

        // Filling an unrelated hash releases nothing.
        assert!(chains.take_buffered_for(&[0xFFu8; 32]).is_empty());
        assert_eq!(chains.gap_buffer_count(), 2);

        // Filling prev_a releases exactly msg2; the prev_b waiter stays buffered.
        let ready = chains.take_buffered_for(&prev_a);
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].eagle_time, 1000);
        assert_eq!(ready[0].ciphertext, vec![1, 2, 3]);
        assert_eq!(chains.gap_buffer_count(), 1);

        let ready_b = chains.take_buffered_for(&prev_b);
        assert_eq!(ready_b.len(), 1);
        assert_eq!(ready_b[0].eagle_time, 1001);
        assert_eq!(chains.gap_buffer_count(), 0);
    }

    /// One row at two lane positions is two frames: a re-serve carries its row's original stamp behind a different predecessor, so the buffer holds both and releases whichever predecessor fills (Brittany 2026-11-12: a re-serve that beat its predecessor was dropped, and the lane never followed it).
    #[test]
    fn the_gap_buffer_keeps_a_re_serve_beside_an_earlier_copy_of_its_row() {
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut chains = FriendshipChains::from_clutch(&[[1u8; 32], [2u8; 32]], &eggs);
        let addr: std::net::SocketAddr = "127.0.0.1:9000".parse().unwrap();
        let lane = [0x1Au8; 32];
        let (original_prev, reserve_prev) = ([0xA1u8; 32], [0xB2u8; 32]);
        chains.buffer_for_gap(original_prev, lane, 1000, vec![1], addr, [7; 32]);
        chains.buffer_for_gap(reserve_prev, lane, 1000, vec![2], addr, [7; 32]);
        assert_eq!(chains.gap_buffer_count(), 2, "the re-serve is a different frame of the same row");
        chains.buffer_for_gap(reserve_prev, lane, 1000, vec![2], addr, [7; 32]);
        assert_eq!(chains.gap_buffer_count(), 2, "its own retransmit is the same frame");
        let ready = chains.take_buffered_for(&reserve_prev);
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].ciphertext, vec![2], "the re-serve replays once its predecessor is the head");
        assert_eq!(chains.gap_buffer_count(), 1);
    }

    /// Two blobs run a cutover from one shared pending era: both land on the same root/index/tag, the old era is RETIRED (still decrypts), our lane and pendings reset, and dropping the retired era zeroizes it and removes its lanes.
    #[test]
    fn cutover_retires_the_old_era_readable_then_drops_it() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut x = FriendshipChains::from_clutch(&[a, b], &eggs);
        let mut y = FriendshipChains::from_clutch(&[a, b], &eggs);
        assert_eq!(x.era_index, 0);
        assert_eq!(x.era_lineage, y.era_lineage, "same eggs ⇒ same lineage");
        let old_root = *x.lane_root().unwrap();
        let old_label = x.mint_our_lane().unwrap();
        assert_eq!(x.era_slot_for_label(&old_label), Some(EraSlot::Current));
        let next_root = [7u8; 32];
        let pending = PendingEra {
            era_index: 1,
            lane_root: next_root,
            history_key: Some([8u8; 32]),
            tag: crate::crypto::clutch::era_tag(&next_root),
            resp_osc: None,
        };
        x.install_pending(pending.clone());
        y.install_pending(pending.clone());
        assert_eq!(x.era_slot_for_tag(Some(pending.tag)), Some(EraSlot::Pending));
        // A peer lane on the pending era materializes from the pending root, stamped with that root's tag.
        let peer_label = [9u8; 32];
        assert!(y.ensure_lane_era(&peer_label, EraSlot::Pending).is_some());
        assert_eq!(y.lane_era(&peer_label), Some(u64::from(pending.tag)), "stamped with the pending root's tag");
        let (old_tag, new_tag, _) = x.cut_over_to_pending().expect("cut over");
        assert_eq!(old_tag, crate::crypto::clutch::era_tag(&old_root));
        assert_eq!(new_tag, pending.tag);
        assert_eq!(x.era_index, 1);
        assert_eq!(x.lane_root(), Some(&next_root));
        assert_eq!(x.era_slot_for_label(&old_label), Some(EraSlot::Retired), "the old lane is still known, read-only");
        assert!(!x.lane_is_writable(&old_label));
        assert_eq!(x.our_label(), None, "our label never outlives its era");
        assert_eq!(x.era_slot_for_tag(Some(old_tag)), Some(EraSlot::Retired));
        assert_eq!(x.era_slot_for_tag(Some(0xDEAD_BEEF)), None, "an unknown tag routes nowhere");
        assert_eq!(x.era_slot_for_tag(None), Some(EraSlot::Current), "a legacy frame is current");
        y.cut_over_to_pending().expect("cut over");
        assert_eq!(x.lane_root(), y.lane_root(), "both sides land on one root");
        assert_eq!(x.era_index, y.era_index);
        // The grace window is a row-count edge: spend it and the retired era drops, zeroized, lanes gone.
        for _ in 0..(RETIRED_ERA_GRACE_ROWS - 1) {
            assert!(!x.note_current_era_frame());
        }
        assert!(x.note_current_era_frame(), "the last grace row says drop");
        assert!(x.drop_retired_era());
        assert!(x.retired_era().is_none());
        assert_eq!(x.era_slot_for_label(&old_label), None, "the retired era's lanes are gone");
        assert!(!x.drop_retired_era(), "nothing left to drop");
    }

    /// Era order: within a lineage the index rules (even against an older genesis); across lineages the newer genesis rules; a sibling whose current root is our pending root is "cut over now", not a supersede.
    #[test]
    fn era_order_is_index_within_lineage_and_genesis_across() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let other_eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8 + 50; 32]).collect();
        let base = FriendshipChains::from_clutch(&[a, b], &eggs);
        let mut ratcheted = base.clone();
        ratcheted.install_pending(PendingEra { era_index: 1, lane_root: [3u8; 32], history_key: None, tag: crate::crypto::clutch::era_tag(&[3u8; 32]), resp_osc: None });
        ratcheted.cut_over_to_pending().unwrap();
        // Make the ratcheted era LOOK older by genesis: the index must still win inside the lineage.
        ratcheted.genesis_osc = 1;
        let mut older = base.clone();
        older.genesis_osc = 1_000;
        assert!(older.era_superseded_by(&ratcheted), "index 1 beats index 0 in one lineage regardless of genesis");
        assert!(!ratcheted.era_superseded_by(&older));
        let mut fresh = FriendshipChains::from_clutch(&[a, b], &other_eggs);
        fresh.genesis_osc = 2_000;
        assert_ne!(fresh.era_lineage, ratcheted.era_lineage);
        assert!(ratcheted.era_superseded_by(&fresh), "across lineages the newer genesis wins");
        let mut holder = base.clone();
        holder.install_pending(PendingEra { era_index: 1, lane_root: [3u8; 32], history_key: None, tag: crate::crypto::clutch::era_tag(&[3u8; 32]), resp_osc: None });
        assert!(holder.other_is_our_pending(&ratcheted));
        assert!(holder.merge_lanes_from(&ratcheted) || holder.era_index == 1, "merge follows the sibling's cutover");
        assert_eq!(holder.era_index, 1);
        assert_eq!(holder.lane_root(), ratcheted.lane_root());
        assert!(holder.retired_era().is_some(), "the era it held is retired, not destroyed");
    }

    /// TWO MINTS OF ONE GROUP ERA (2026-11-01, Emma and Brittany): the same index in the same lineage under two roots — the lower root wins on every device, whichever cut over first by its own clock.
    #[test]
    fn a_group_era_fork_resolves_to_the_lower_root_everywhere() {
        let gid = crate::types::molecule::MoleculeId([5u8; 32]);
        let lineage = [9u8; 32];
        let mut low = FriendshipChains::from_molecule_root(gid, &[[1u8; 32], [2u8; 32]], [0x25u8; 32], [1u8; 32], 1, lineage);
        let mut high = FriendshipChains::from_molecule_root(gid, &[[1u8; 32], [2u8; 32]], [0xf6u8; 32], [2u8; 32], 1, lineage);
        low.genesis_osc = 2_000;
        high.genesis_osc = 1_000;
        assert!(high.era_superseded_by(&low), "the lower root wins although its cutover clock is later");
        assert!(!low.era_superseded_by(&high));
    }
    #[test]
    fn fresh_ceremony_supersede_keeps_the_new_lanes_when_both_eras_are_index_zero() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let eggs2: Vec<[u8; 32]> = (0..8).map(|i| [i as u8 + 100; 32]).collect();
        let mut x = FriendshipChains::from_clutch(&[a, b], &eggs);
        let old_label = x.mint_our_lane().unwrap();
        let y = FriendshipChains::from_clutch(&[a, b], &eggs2);
        assert_eq!(x.era_index, y.era_index, "two ceremony-born eras share index 0 — the stamp must not be the index");
        assert_ne!(x.lane_root(), y.lane_root());
        x.supersede_with(&y);
        assert_eq!(x.era_slot_for_label(&old_label), Some(EraSlot::Retired));
        let new_label = x.mint_our_lane().unwrap();
        assert_eq!(x.era_slot_for_label(&new_label), Some(EraSlot::Current));
        assert!(x.drop_retired_era());
        assert_eq!(x.lane_index(&old_label), None, "the retired era's lane is gone");
        assert!(x.lane_index(&new_label).is_some(), "the current era's lane survives the retire edge");
        assert!(x.lane_is_writable(&new_label));
        // Re-completing the round we already hold supersedes nothing: our lane stays and no era retires.
        let same = x.clone();
        x.supersede_with(&same);
        assert_eq!(x.our_label(), Some(&new_label));
        assert!(x.retired_era().is_none());
    }


    /// The light ratchet end to end on two blobs (crypto/era.rs): the responder installs the derived era PENDING and keeps its lane; the initiator cuts over on the Resp; the responder cuts over on the ACK edge; both land on one root with the old era retired, and a departed-device snapshot of the old era cannot derive the new one.
    #[test]
    fn light_ratchet_lands_both_sides_on_one_root() {
        use crate::crypto::era::{derive_era_keys, derive_era_transcript, era_decapsulate, era_encapsulate, era_keygen, KEM_SET_DEFAULT};
        let a = [1u8; 32];
        let b = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut init = FriendshipChains::from_clutch(&[a, b], &eggs);
        let mut resp = init.clone();
        let init_label = init.mint_our_lane().unwrap();
        let resp_label = resp.mint_our_lane().unwrap();
        let old_root = *init.lane_root().unwrap();
        let old_tag = init.era_tag().unwrap();
        let fid = *init.friendship_id.as_bytes();
        let token = init.conversation_token;
        // Initiator mints; responder encapsulates and installs pending.
        let eph = era_keygen(init.era_index + 1, old_tag, KEM_SET_DEFAULT);
        let (resp_wire, f_r) = era_encapsulate(&eph.init_wire, KEM_SET_DEFAULT).unwrap();
        let t = derive_era_transcript(&token, 1, &eph.nonce, KEM_SET_DEFAULT, &eph.init_wire, &resp_wire);
        let (root_r, hk_r) = derive_era_keys(&fid, 1, &old_root, resp.history_key(), &f_r, &t);
        resp.install_pending(PendingEra { era_index: 1, lane_root: root_r, history_key: Some(hk_r), tag: crate::crypto::clutch::era_tag(&root_r), resp_osc: Some(4242) });
        assert_eq!(resp.lane_root(), Some(&old_root), "the responder keeps chatting on the old era");
        assert_eq!(resp.our_label(), Some(&resp_label));
        // Initiator decapsulates, derives the same keys, cuts over at once.
        let f_i = era_decapsulate(&eph, &resp_wire).unwrap();
        let (root_i, hk_i) = derive_era_keys(&fid, 1, &old_root, init.history_key(), &f_i, &t);
        assert_eq!((root_i, hk_i), (root_r, hk_r));
        init.install_pending(PendingEra { era_index: 1, lane_root: root_i, history_key: Some(hk_i), tag: crate::crypto::clutch::era_tag(&root_i), resp_osc: None });
        let (from, to, _) = init.cut_over_to_pending().unwrap();
        assert_eq!(from, old_tag);
        assert_eq!(init.lane_root(), Some(&root_i));
        assert_eq!(init.era_index, 1);
        assert_eq!(init.era_slot_for_label(&init_label), Some(EraSlot::Retired), "our old lane is read-only now");
        assert_eq!(init.our_label(), None);
        // Responder cuts over on the ACK edge (resp_osc match) and lands on the same root.
        assert_eq!(resp.pending_era().and_then(|p| p.resp_osc), Some(4242));
        resp.cut_over_to_pending().unwrap();
        assert_eq!(resp.lane_root(), init.lane_root());
        assert_eq!(resp.era_tag(), Some(to));
        assert_eq!(resp.era_lineage, init.era_lineage, "a woven transition keeps the lineage");
        assert!(resp.retired_era().is_some() && init.retired_era().is_some());
        // Post-compromise: the old root alone (a revoked sibling's snapshot) does not reach the new era without the fresh secret.
        let (wrong, _) = derive_era_keys(&fid, 1, &old_root, resp.history_key(), &[0u8; 32], &t);
        assert_ne!(wrong, root_r);
    }

    /// The woven ceremony (stage 4): same eggs + same prior ⇒ one era on both sides at index+1 of the prior's lineage; the same eggs WITHOUT the prior are a different, fresh channel; the prior's root is load-bearing; and a sibling holding the prior era adopts the woven one by index within the lineage.
    #[test]
    fn woven_ceremony_inherits_the_lineage_and_needs_the_prior_root() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let eggs2: Vec<[u8; 32]> = (0..8).map(|i| [i as u8 + 50; 32]).collect();
        let prior_era = FriendshipChains::from_clutch(&[a, b], &eggs);
        let prior = EraPrior { era_index: prior_era.era_index, era_lineage: prior_era.era_lineage, lane_root: *prior_era.lane_root().unwrap(), history_key: prior_era.history_key().copied(), transcript: [9u8; 32] };
        let x = FriendshipChains::from_clutch_woven(&[a, b], &eggs2, Some(&prior), crate::crypto::chain::BRAID_V1);
        let y = FriendshipChains::from_clutch_woven(&[a, b], &eggs2, Some(&prior), crate::crypto::chain::BRAID_V1);
        assert_eq!(x.lane_root(), y.lane_root());
        assert_eq!(x.history_key(), y.history_key());
        assert_eq!(x.era_index, 1);
        assert_eq!(x.era_lineage, prior_era.era_lineage, "a woven transition inherits the lineage");
        let fresh = FriendshipChains::from_clutch(&[a, b], &eggs2);
        assert_ne!(fresh.lane_root(), x.lane_root(), "the same eggs without the prior are a different channel");
        assert_eq!(fresh.era_index, 0);
        assert_ne!(fresh.era_lineage, x.era_lineage);
        let other_prior = EraPrior { era_index: prior.era_index, era_lineage: prior.era_lineage, lane_root: [7u8; 32], history_key: prior.history_key, transcript: prior.transcript };
        let z = FriendshipChains::from_clutch_woven(&[a, b], &eggs2, Some(&other_prior), crate::crypto::chain::BRAID_V1);
        assert_ne!(z.lane_root(), x.lane_root(), "the prior root is load-bearing");
        // A sibling still on the prior era adopts the woven era by index within the lineage, retiring its own.
        let mut sibling = prior_era.clone();
        let sib_label = sibling.mint_our_lane().unwrap();
        assert!(sibling.era_superseded_by(&x));
        assert!(sibling.merge_lanes_from(&x.replication_subset(&[])));
        assert_eq!(sibling.era_index, 1);
        assert_eq!(sibling.lane_root(), x.lane_root());
        assert_eq!(sibling.era_slot_for_label(&sib_label), Some(EraSlot::Retired));
    }

    /// A sibling that supersedes by replication keeps the old era retired (stragglers decrypt) and adopts a pending era the owner minted.
    #[test]
    fn replication_supersede_retires_and_carries_pending() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut owner = FriendshipChains::from_clutch(&[a, b], &eggs);
        let mut sibling = owner.clone();
        let sib_label = sibling.mint_our_lane().unwrap();
        owner.install_pending(PendingEra { era_index: 1, lane_root: [4u8; 32], history_key: Some([5u8; 32]), tag: crate::crypto::clutch::era_tag(&[4u8; 32]), resp_osc: Some(42) });
        // Same era, pending only: the sibling adopts the pending without cutting over.
        assert!(sibling.merge_lanes_from(&owner.replication_subset(&[])));
        assert_eq!(sibling.pending_era().map(|p| p.era_index), Some(1));
        assert_eq!(sibling.era_index, 0);
        assert_eq!(sibling.our_label(), Some(&sib_label), "a pending adopt never touches our lane");
        owner.cut_over_to_pending().unwrap();
        let owner_label = owner.mint_our_lane().unwrap();
        let subset = owner.replication_subset(&[owner_label]);
        assert_eq!(subset.lane_era(&owner_label), owner.era_tag().map(u64::from));
        assert!(sibling.merge_lanes_from(&subset));
        assert_eq!(sibling.era_index, 1);
        assert_eq!(sibling.era_slot_for_label(&sib_label), Some(EraSlot::Retired));
        assert_eq!(sibling.era_slot_for_label(&owner_label), Some(EraSlot::Current));
        assert_eq!(sibling.our_label(), None);
    }

    #[test]
    fn era_supersede_newer_genesis_wins_wholesale_and_older_never_merges() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        let eggs_old: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let eggs_new: Vec<[u8; 32]> = (0..8).map(|i| [i as u8 + 100; 32]).collect();
        let mut old_era = FriendshipChains::from_clutch(&[a, b], &eggs_old);
        let mut new_era = FriendshipChains::from_clutch(&[a, b], &eggs_new);
        assert!(
            old_era.differs_in_era_from(&new_era),
            "distinct eggs must derive distinct roots"
        );
        old_era.genesis_osc = 100;
        new_era.genesis_osc = 200;
        // The dead era's clock keeps ticking (retransmit bookkeeping) — mutated_osc must NOT outvote genesis.
        old_era.mutated_osc = 9_999_999;
        new_era.mutated_osc = 1;
        let label = new_era.mint_our_lane().expect("new era mints a lane");
        let mut adopter = old_era;
        // LABEL ROTATION AT THE RE-KEY EPOCH (lanes.md §labels): the adopter minted a label under the OLD root — it must die with the era, and the fresh mint must differ, so labels never outlive the key material under them.
        let old_label = adopter.mint_our_lane().expect("old era mints a lane");
        assert!(
            adopter.merge_lanes_from(&new_era),
            "older era must adopt the newer wholesale"
        );
        assert_eq!(adopter.lane_root(), new_era.lane_root(), "root replaced");
        assert_eq!(adopter.genesis_osc, 200);
        assert!(
            adopter.lane_index(&label).is_some(),
            "newer era's lanes came along"
        );
        assert!(
            adopter.pending_messages.is_empty(),
            "device-local state stripped on era adopt"
        );
        assert_eq!(
            adopter.our_label(),
            None,
            "the old era's minted label must NOT survive the supersede"
        );
        let reminted = adopter
            .mint_our_lane()
            .expect("adopter re-mints under the new root");
        assert_ne!(
            reminted, old_label,
            "the fresh label rotates — a label never outlives its era"
        );
        // The reverse direction: the newer era must refuse the older blob entirely.
        let mut fresh = FriendshipChains::from_clutch(&[a, b], &eggs_new);
        fresh.genesis_osc = 200;
        let mut stale = FriendshipChains::from_clutch(&[a, b], &eggs_old);
        stale.genesis_osc = 100;
        stale.mutated_osc = 9_999_999;
        assert!(
            !fresh.merge_lanes_from(&stale),
            "a superseded era must never merge back in"
        );
        assert_eq!(fresh.genesis_osc, 200);
    }

    /// Writer discipline is ENFORCED, not documented: committing a send on a lane this device did not mint is refused with zero mutation. This is the invariant that makes single-writer forks impossible instead of healed.
    #[test]
    fn send_commit_on_foreign_lane_is_refused() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut chains = FriendshipChains::from_clutch(&[a, b], &eggs);
        chains.mint_our_lane().unwrap();
        let foreign = [0xEEu8; 32];
        chains.ensure_lane(&foreign);
        let pos_before = chains.lane_position(&foreign).unwrap();
        let committed = chains.prepare_send_commit(
            &foreign,
            &[0u8; 32],
            vec![],
            [0u8; 32],
            [0u8; 32],
            [0u8; 32],
            vec![],
            1,
            vec![],
        );
        assert!(!committed, "a foreign-lane commit must be refused");
        assert_eq!(
            chains.lane_position(&foreign).unwrap(),
            pos_before,
            "and must mutate nothing"
        );
        assert!(chains.pending_messages.is_empty());
    }

    #[test]
    fn test_retry_backoff_schedule() {
        // 1s, 2s, 4s, 8s, 16s, then capped at 30s, 30s…
        let s = |secs: u64| (secs * vsf::OSCILLATIONS_PER_SECOND) as i64;
        assert_eq!(retry_delay_osc(1), s(1));
        assert_eq!(retry_delay_osc(2), s(2));
        assert_eq!(retry_delay_osc(3), s(4));
        assert_eq!(retry_delay_osc(4), s(8));
        assert_eq!(retry_delay_osc(5), s(16));
        assert_eq!(retry_delay_osc(6), s(30)); // 32 capped to 30
        assert_eq!(retry_delay_osc(7), s(30));
        assert_eq!(retry_delay_osc(200), s(30)); // no overflow at large attempts
    }

    #[test]
    fn test_collect_due_retransmits_backoff_and_giveup() {
        let alice = [1u8; 32];
        let bob = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut chains = FriendshipChains::from_clutch(&[alice, bob], &eggs);

        // Record one pending message at t0 (attempts=1, next_retry = t0 + 1s).
        let t0 = 1_000_000_000i64;
        chains.add_pending(
            t0,
            vec![1],
            [0xAA; 32],
            [0; 32],
            [9; 32],
            vec![7, 7, 7],
            vec![],
        );

        // Before the first deadline: nothing due.
        assert!(chains.collect_due_retransmits(t0).is_empty());

        // One second later: exactly one due, attempt becomes 2, ciphertext preserved.
        let one_s = vsf::OSCILLATIONS_PER_SECOND as i64;
        let due = chains.collect_due_retransmits(t0 + one_s);
        assert_eq!(due.len(), 1);
        let (et, _prev, ct, attempts, exhausted) = &due[0];
        assert_eq!(*et, t0);
        assert_eq!(*ct, vec![7, 7, 7]);
        assert_eq!(*attempts, 2);
        assert!(!exhausted);

        // Immediately after, not due again (deadline pushed out by the 2s backoff step).
        assert!(chains.collect_due_retransmits(t0 + one_s).is_empty());

        // Drive it to the give-up ceiling by always asking far in the future.
        let mut last_attempts = 2u8;
        let mut saw_exhausted = false;
        for k in 1..20 {
            let due = chains.collect_due_retransmits(t0 + one_s * 60 * k);
            if let Some((_, _, _, attempts, exhausted)) = due.first() {
                last_attempts = *attempts;
                if *exhausted {
                    saw_exhausted = true;
                }
            } else {
                break; // exhausted messages are no longer returned
            }
        }
        assert!(saw_exhausted, "should report exhausted at the ceiling");
        assert_eq!(last_attempts, MAX_SEND_ATTEMPTS);

        // After give-up the message is still pending (a late ACK can clear it) but never resent again.
        assert!(chains
            .collect_due_retransmits(t0 + one_s * 1_000_000)
            .is_empty());
    }

    #[test]
    fn test_rearm_pending_after_revives_given_up_gap_filler() {
        let alice = [1u8; 32];
        let bob = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut chains = FriendshipChains::from_clutch(&[alice, bob], &eggs);
        let one_s = vsf::OSCILLATIONS_PER_SECOND as i64;
        let t0 = 1_000_000_000i64;

        // Two pending messages: an older one at t0 and a newer one at t0+10s.
        chains.add_pending(t0, vec![1], [0xAA; 32], [0; 32], [9; 32], vec![1], vec![]);
        chains.add_pending(
            t0 + 10 * one_s,
            vec![2],
            [0xBB; 32],
            [9; 32],
            [10; 32],
            vec![2],
            vec![],
        );

        // Exhaust both by asking far in the future repeatedly.
        for k in 1..20 {
            chains.collect_due_retransmits(t0 + one_s * 60 * k);
        }
        let far = t0 + one_s * 1_000_000;
        assert!(
            chains.collect_due_retransmits(far).is_empty(),
            "both exhausted"
        );

        // Peer's contiguous tip is t0 (it has the first message, is stalled missing the second). Re-arm should revive ONLY the newer message (eagle_time > tip), not the already-delivered one.
        let rearmed = chains.rearm_pending_after(t0, far);
        assert_eq!(rearmed, 1);

        // Now the revived message is due again immediately; the t0 one stays retired.
        let due = chains.collect_due_retransmits(far);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].0, t0 + 10 * one_s);

        // Re-arming past the newest tip revives nothing.
        assert_eq!(chains.rearm_pending_after(t0 + 10 * one_s, far), 0);
    }

    /// RE-SERVES RIDE THE LANE AT OLD STAMPS (Brittany 2026-11-12, 01:37-01:39): a row re-served after a fresh one sits LATER on the lane with an EARLIER stamp, so the peer's tip says nothing about it.
    /// Only the pending carrying the tip's own stamp, and what was sent before it, is proven placed; the re-serve waits for its own ACK, and stall recovery resends it although its stamp is below the tip.
    #[test]
    fn the_peer_tip_clears_by_send_position_never_by_stamp() {
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut sender = FriendshipChains::from_clutch(&[[1u8; 32], [2u8; 32]], &eggs);
        let one_s = vsf::OSCILLATIONS_PER_SECOND as i64;
        let fresh = 1_000_000_000i64;
        let old = fresh - 3_600 * one_s;
        sender.prepare_send(b"fresh".to_vec(), b"fresh".to_vec(), fresh, vec![]).unwrap();
        sender.prepare_send(b"old".to_vec(), b"old".to_vec(), old, vec![]).unwrap();
        let stamps = |c: &FriendshipChains| c.pending_messages.iter().map(|m| m.eagle_time).collect::<Vec<i64>>();
        assert_eq!(sender.clear_pending_up_to(fresh + one_s), 0, "a tip naming no frame of ours proves no frame placed");
        assert_eq!(stamps(&sender), vec![fresh, old]);
        assert_eq!(sender.clear_pending_up_to(fresh), 1, "the tip's own frame is placed");
        assert_eq!(stamps(&sender), vec![old], "the re-serve sent after it is not, though its stamp is older");
        for k in 1..20 {
            sender.collect_due_retransmits(fresh + one_s * 60 * k);
        }
        let far = fresh + one_s * 1_000_000;
        assert!(sender.collect_due_retransmits(far).is_empty(), "exhausted");
        assert_eq!(sender.rearm_pending_after(fresh, far), 1, "stall recovery resends the unplaced re-serve below the tip");
        assert_eq!(sender.collect_due_retransmits(far).len(), 1);
        for k in 1..20 {
            sender.collect_due_retransmits(far + one_s * 60 * k);
        }
        let farther = far + one_s * 1_000_000;
        assert!(sender.collect_due_retransmits(farther).is_empty(), "exhausted again");
        assert_eq!(sender.rearm_pending_after(old, farther), 0, "its own stamp as the tip proves it placed");
    }

    /// The implied-ACK rule runs by send position and only from an ACK whose hash names the very frame we sent: a re-served row's storage re-ACK (the hash of the frame the peer placed long ago) delivers that row alone (Brittany 2026-11-12).
    #[test]
    fn an_ack_implies_earlier_sends_only_when_it_names_this_frame() {
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut sender = FriendshipChains::from_clutch(&[[1u8; 32], [2u8; 32]], &eggs);
        let one_s = vsf::OSCILLATIONS_PER_SECOND as i64;
        let fresh = 1_000_000_000i64;
        let old = fresh - 3_600 * one_s;
        let (_, _, _, ph_fresh, _) = sender.prepare_send(b"fresh".to_vec(), b"fresh".to_vec(), fresh, vec![]).unwrap();
        sender.prepare_send(b"old".to_vec(), b"old".to_vec(), old, vec![]).unwrap();
        sender.prepare_send(b"next".to_vec(), b"next".to_vec(), fresh + one_s, vec![]).unwrap();
        let stamps = |c: &FriendshipChains| c.pending_messages.iter().map(|m| m.eagle_time).collect::<Vec<i64>>();
        assert!(sender.process_ack(fresh, &ph_fresh));
        assert_eq!(stamps(&sender), vec![old, fresh + one_s], "the re-serve sent after the fresh row is not implied by its ACK, whatever its stamp");
        assert!(sender.process_ack(fresh + one_s, &[0xEE; 32]));
        assert_eq!(stamps(&sender), vec![old], "a storage re-ACK delivers its own row and implies nothing sent before it");
        let (_, _, _, ph_last, _) = sender.prepare_send(b"last".to_vec(), b"last".to_vec(), fresh + 2 * one_s, vec![]).unwrap();
        assert!(sender.process_ack(fresh + 2 * one_s, &ph_last));
        assert!(sender.pending_messages.is_empty(), "an ACK naming the frame placed delivers every frame sent before it");
    }

    /// The anchor-wedge detector: peer-at-anchor is HEALTHY while our oldest pending still links there (a first burst the retransmit can deliver), and a WEDGE only once the oldest exhausted pending builds mid-chain — the peer needs a frame we no longer hold, so no retransmit can ever be accepted (the 2026-08-09 field wedge: receiver lost the lane state, sender days deep, 2,913 retransmit lines overnight).
    #[test]
    fn wedge_detector_fires_only_on_unlinkable_exhausted_pendings() {
        let alice = [1u8; 32];
        let bob = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut sender = FriendshipChains::from_clutch(&[alice, bob], &eggs);
        let one_s = vsf::OSCILLATIONS_PER_SECOND as i64;
        let t0 = 1_000_000i64;

        // Two sends, no ACKs yet.
        let (_ct1, _prev1, _hp1, ph1, _lane) = sender
            .prepare_send(b"one".to_vec(), b"one".to_vec(), t0, vec![])
            .unwrap();
        let (_ct2, _prev2, _hp2, _ph2, _lane) = sender
            .prepare_send(b"two".to_vec(), b"two".to_vec(), t0 + one_s, vec![])
            .unwrap();

        // Fresh + un-exhausted: never a wedge, at any tip.
        assert!(!sender.our_lane_wedged_at_peer_anchor(0));

        // Exhaust the whole ladder. A LIVE peer still advertising the anchor after the full retry ladder ran without one ACK is a dead lane — even for an anchor-LINKABLE oldest pending (the old "the retransmit can cascade" exemption starved the round-6 field wedge: the peer held the row from the pre-ack_hash era, dedup-skipped every resend without re-ACKing, and the detector insisted the lane was fine forever).
        for k in 1..20 {
            sender.collect_due_retransmits(t0 + one_s * 60 * k);
        }
        assert!(sender.our_lane_wedged_at_peer_anchor(0));

        // ACKing the first message clears it AND implies nothing newer (msg two remains); the peer then losing the lane state back to the anchor with our exhausted second pending is the classic 2026-08-09 wedge — still detected.
        assert!(sender.process_ack(t0, &ph1));
        assert!(sender.our_lane_wedged_at_peer_anchor(0));
        // A nonzero tip is never this wedge (gap-stall vs regression is undecidable by osc alone — head-hash territory).
        assert!(!sender.our_lane_wedged_at_peer_anchor(t0));
    }

    /// Lane rotation heals the wedge END TO END: the dead lane's pendings retire, the fresh lane starts at ITS anchor, and a receiver that never held (or lost) the old lane links + decrypts the re-served content at the ORIGINAL eagle_time — history converges on row identity instead of forking.
    #[test]
    fn rotation_retires_the_dead_lane_and_the_fresh_lane_links_from_its_anchor() {
        use crate::crypto::chain::{
            decrypt_layers, derive_salt, generate_scratch, CURRENT_KEY_INDEX,
        };
        let alice = [1u8; 32];
        let bob = [2u8; 32];
        let eggs: Vec<[u8; 32]> = (0..8).map(|i| [i as u8; 32]).collect();
        let mut sender = FriendshipChains::from_clutch(&[alice, bob], &eggs);
        let mut receiver = FriendshipChains::from_clutch(&[bob, alice], &eggs);
        let one_s = vsf::OSCILLATIONS_PER_SECOND as i64;
        let t0 = 1_000_000i64;

        // Build the wedge: two sends, first ACKed, second exhausted, peer back at the anchor.
        let (_ct, _p, _h, ph1, dead_label) = sender
            .prepare_send(b"one".to_vec(), b"one".to_vec(), t0, vec![])
            .unwrap();
        let (_ct, _p, _h, _ph2, _l) = sender
            .prepare_send(b"two".to_vec(), b"two".to_vec(), t0 + one_s, vec![])
            .unwrap();
        for k in 1..20 {
            sender.collect_due_retransmits(t0 + one_s * 60 * k);
        }
        assert!(sender.process_ack(t0, &ph1));
        assert!(sender.our_lane_wedged_at_peer_anchor(0));

        let (dead, fresh, retired) = sender.rotate_our_lane().unwrap();
        assert_eq!(dead, dead_label);
        assert_ne!(fresh, dead);
        assert_eq!(retired, 1);
        assert!(sender.pending_messages.is_empty());
        assert_eq!(sender.our_label(), Some(&fresh));

        // Re-serve the undelivered content at its ORIGINAL eagle_time on the fresh lane. The first frame's prev is the FRESH lane's anchor.
        let (ct, prev, msg_hp, _ph, lane) = sender
            .prepare_send(b"two".to_vec(), b"two".to_vec(), t0 + one_s, vec![])
            .unwrap();
        assert_eq!(lane, fresh);

        // A receiver with NO memory of any of it materializes the fresh lane from the wire label, links at the anchor, and decrypts.
        receiver.ensure_lane(&lane).unwrap();
        assert!(receiver.verify_chain_link(&lane, &prev).is_ok());
        let chain = receiver.chain(&lane).unwrap().clone();
        let salt = derive_salt(receiver.last_plaintext(&lane), &chain);
        let scratch = generate_scratch(&chain, &salt);
        let et = vsf::EagleTime::from_oscillations(t0 + one_s);
        let plain = decrypt_layers(&ct, &chain, CURRENT_KEY_INDEX, &scratch, &et);
        assert_eq!(
            plain, b"two",
            "re-served frame must decrypt on the fresh lane"
        );
        receiver.advance(&lane, &et, b"two", &[]);
        receiver.update_received_hash(&lane, msg_hp);
        assert_eq!(
            sender.current_key(&lane).unwrap(),
            receiver.current_key(&lane).unwrap(),
            "fresh-lane keys diverged after the re-serve"
        );
    }
}
