//! THE CORE (docs: memory project_core_view_split; owner 2026-12-07): the half of Photon that is state and protocol, with no pixel in it. It is being carved out of `PhotonApp` a group of fields at a time; the end state is a process that never restarts while the view (window, layout, fonts, decoders) is an arm it respawns.
//! Stage 1 rule: a field moves here when nothing about it is a widget, a pixel, a hit id or a scroll offset. A moved field is read as `self.core.field` (a plain field path, so the borrow checker still splits it from the view's fields; a `Deref` would borrow the whole app); a method moves into `impl Core` once every field it touches is here, and from then the compiler holds the line (a core method cannot name a view field).
//! Moved so far: the phonebook and our own addresses; the vault handle, contacts, conversations, chains and group rosters; the session, keys and signing bundle; the network handles; the send queues; the fleet settings, epoch and alias pairs; bond and era offers.


use super::*;

pub struct Core {
    /// Shared peer store (self-signed routing records), cloned from HandleQuery's. Populated by fgtw fetches AND by phonebook-gossip responses (see status.rs); the app harvests learned addresses from it for stalled contacts whose own fgtw fetch keeps failing. `None` until init.
    pub(super) peer_store: Option<std::sync::Arc<std::sync::Mutex<crate::network::fgtw::PeerStore>>>,
    /// The phonebook has unpersisted changes. Set by `request_peer_persist`, cleared by the tick's debounce gate (`PEER_PERSIST_DEBOUNCE`) which fires the off-thread write. Coalesces a burst of gossip merges / address re-publishes into at most one write per interval — the store is a cache, so a delayed write loses nothing a re-exchange won't restore.
    pub(super) peer_persist_dirty: bool,
    /// When the phonebook was last flushed to the worker — the debounce clock for `peer_persist_dirty`.
    pub(super) last_peer_persist: Option<std::time::Instant>,
    /// This node's own reflexive (public) address, learned via peer-echoed reflection (see [`crate::network::traverse::reflexive`]). `None` until the first signed pong / `ReflectResponse` echo. Fed forward to candidate gathering and the FGTW announce so our published address is the one seen on the live UDP data socket — not fgtw.org's TLS-flow `cf-connecting-ip`, which is only right for cone NATs.
    pub(super) our_reflexive: Option<std::net::SocketAddr>,
    /// The last PUBLIC reflexive of the other family than `our_reflexive` (docs/addresses.md stage 2): a dual-stack device is reachable at a v4 mapping and a v6 address at once, and the one slot kept whichever echo came last. Published in the address set beside it; cleared with it on a network change.
    pub(super) our_reflexive_other: Option<std::net::SocketAddr>,
    /// The address we last published a signed self-record for. Differs from `our_reflexive` exactly when the record peers hold for us is stale — on first learn, on a network change, or when the first echo beat attestation and there was no `handle_proof` to sign against yet.
    pub(super) self_record_published_for: Option<std::net::SocketAddr>,
    /// Whether the persisted phonebook has been merged into the live store this session. One-shot: also stops an unreadable vault entry being retried every tick.
    pub(super) peer_store_loaded: bool,
    /// Store size at the last vault persist — gossip merges land on the checker thread, so the tick that OBSERVES growth writes the store down. Before this, only our own address change persisted: a session that merged rows but never moved address lost them at exit.
    pub(super) peer_store_persisted_len: usize,
    /// Encrypted local storage — initialized after attestation success with the device secret + handle. Held behind an `Arc` so it can be handed to the avatar background-download/sync threads (a plain `&FlatStorage` borrow can't cross `thread::spawn`); the inner `Mutex<Vault>` makes `Arc<FlatStorage>` `Send + Sync`.
    pub(super) storage: Option<std::sync::Arc<crate::storage::FlatStorage>>,
    /// Contact list. Populated from `AttestationData.contacts` on attestation success and grown by `submit_add_friend` → `HandleQuery::search` results. Persisted to FlatStorage on add.
    /// RULE 0 — WHY every lookup in this crate is `self.core.contacts.get(ci)`, stated once here instead of at each of ~80 sites: a contact INDEX is captured at one edge and used at a later one (a queued job, a deferred send, a hit id, a worker's reply), and a removal in between shrinks this vec.
    /// PROOF: `.get` answers None past the end where `[ci]` would panic. The limit it cannot cover: after a removal a stale `ci` can name a DIFFERENT contact — stable contact ids instead of indices are the real fix (docs/rule0-audit-2026-09-25.md).
    pub(super) contacts: Vec<crate::types::Contact>,
    /// Conversations, keyed by their participant-set id. A contact row and its DM conversation are 1:1 today, so entries materialize lazily the first time something touches a conversation; nothing assumes the count matches `contacts`, which is what leaves room for zero-contact (notes-to-self) and many-contact (group) sets without changing shape.
    pub(super) conversations: Vec<crate::types::Conversation>,
    /// Completed friendship chains, keyed by friendship id — populated when a CLUTCH ceremony completes (the per-conversation rolling key material lives here). Persisted via `save_friendship_chains`; loaded on attest/resume. GROUP chains (docs/molecules.md) live here too under FriendshipId(molecule_id) — the token scan and era routing treat them identically; only trust and attribution branch.
    pub(super) friendship_chains: Vec<(
        crate::types::friendship::FriendshipId,
        crate::types::friendship::FriendshipChains,
    )>,
    /// Group rosters, keyed by group id (docs/molecules.md §4): the membership truth every group-frame gate and standing set reads. Persisted via `save_roster`; loaded on attest/resume thru the group index.
    /// RULE 0: indexed by `gi` the way `contacts` is by `ci` — every `.get(gi)` is the same deferred-index guard, proven once on `contacts` above (and carries the same stale-index limit).
    pub(super) molecule_rosters: Vec<(crate::types::molecule::MoleculeId, crate::types::molecule::Roster)>,
    /// This DEVICE's local state per group (D12: mute, phase) — beside the roster, never inside it. Persisted at vault_key("molecule-local", gid).
    pub(super) molecule_locals: Vec<(crate::types::molecule::MoleculeId, crate::storage::molecule::MoleculeLocal)>,
    /// The device's session identity (register-shaped roots), set on `QueryResult::Success`. `None` while the user is still on Launch. Replaces the handle string — Photon never holds the plaintext handle past first attest; an optional "show my handle" label would re-prompt rather than store it.
    pub(super) session: Option<tohu::SessionIdentity>,
    /// What the messenger holds of the person (crypto::photon_keys, ferros docs/PHOTON.md step 4): handed in by ferros's std/photon before the first frame; None on the desktop and Android until this device speaks the alias, and every accessor below then reads the session.
    pub(super) photon_keys: Option<crate::crypto::photon_keys::PhotonKeys>,
    /// The private identity secret S — RAM-ONLY, never persisted (crypto::blind::PrivateS). Reconstituted from a friend's OTP-blinded deposit (blind_get→blind_srv) or generated fresh at first weave-seal AFTER every reachable woven friend answers found=0 (probe-before-generate: a []n-reset device must RECOVER its S, never mint a second one). Zeroized on []u/de-attest and on drop.
    pub(super) private_s: crate::crypto::blind::PrivateS,
    /// Device keypair injected externally (Android: from `NetworkContext` via `set_device_keypair` before `init`). When `Some`, `init` uses it directly; when `None`, `init` derives a fresh keypair from `get_machine_fingerprint` (desktop path). Android MUST set this before `init` runs — leaving it `None` on Android would silently downgrade to a zeroed placeholder keypair, which would be a critical key-derivation failure.
    pub(super) device_keypair: Option<crate::network::fgtw::Keypair>,
    /// This device's full signing bundle — Ed25519 plus the Falcon and SPHINCS+ keys derived from the same machine fingerprint — when that fingerprint was available to Rust at init. `None` on Android, where the fingerprint lives Java-side and only the Ed25519 keypair is injected; such a device signs single-egg and cannot lift the fleet floor until the fingerprint reaches the native side.
    pub(super) signing_bundle: Option<crate::network::fgtw::fleet::SigningBundle>,
    /// Per-contact presence + CLUTCH ceremony driver. Shares HandleQuery's UDP socket; pings contacts, receives pongs (→ `is_online`), and runs the slot-based CLUTCH offer/KEM/complete exchange. `None` until init. Ported from the retired `app.rs` — the fluor migration left this whole subsystem behind, so contacts showed offline and CLUTCH never started.
    pub(super) status_checker: Option<crate::network::status::StatusChecker>,
    /// HandleQuery client — owns the UDP socket, device keypair, and FGTW peer store. Submission calls `handle_query.query(handle)`; `tick()` polls `try_recv()` for results. `None` until init.
    pub(super) handle_query: Option<HandleQuery>,
    /// Outgoing rows whose WIRE half is deferred, in ANY conversation (docs/conversations.md Phase 2). The pending-grey bubble is inserted synchronously in `send_chain_message`; chain_transmit (weave selection, braid advance, chains persist, PT dispatch) runs from this queue AFTER the frame presents — running it inline meant the bubble, tho inserted first, couldn't render until the whole wire half finished (the "message goes into the void" report).
    pub(super) pending_sends: Vec<PendingSend>,
    /// Group-side rows waiting for the fan-out send (step 4 drains them onto our lane inside the group).
    pub(super) pending_molecule_posts: Vec<molecules::MoleculePost>,
    /// The linked-settings cache (per-device maps + link-to-global; docs/global-vault.md). Lazily loaded from the vault once storage + device key exist; merged from every fstate pull; every local set persists + pushes.
    pub(super) fleet_settings: Option<crate::storage::fleet_settings::FleetSettings>,
    /// The fleet epoch spine (docs/braid.md §14.4): (k, epoch_k), vault-cached; advances only on checkpoint edges.
    pub(super) fleet_epoch: Option<(u64, [u8; 32])>,
    /// Each alias sibling's pair secret (fanout_pairs), read by a worker: what frames to it seal under (alias::alias_seal_key).
    pub(super) alias_pairs: Vec<([u8; 32], [u8; 32])>,
    /// Parked offers (§10.1 Offered): a friend's snapshot awaiting our Join. Persisted; no secret rides here.
    pub(super) bond_offers: Vec<crate::storage::molecule::BondOffer>,
    /// Eras we offered as our PENDING and await an answer for: the peer's accept (or its first frame on the era) is the minter's cutover edge, its refusal drops the pending (bonds.rs `on_era_answer`). RAM only: a restart forgets the offer and the next mint or heal offers afresh.
    pub(super) era_offers: Vec<bonds::EraOffer>,
}

impl Core {
    pub(super) fn new() -> Self {
        Self {
            peer_store: None,
            peer_persist_dirty: false,
            last_peer_persist: None,
            our_reflexive: None,
            our_reflexive_other: None,
            self_record_published_for: None,
            peer_store_loaded: false,
            peer_store_persisted_len: 0,
            storage: None,
            contacts: Vec::new(),
            conversations: Vec::new(),
            friendship_chains: Vec::new(),
            molecule_rosters: Vec::new(),
            molecule_locals: Vec::new(),
            session: None,
            photon_keys: None,
            private_s: crate::crypto::blind::PrivateS::None,
            device_keypair: None,
            signing_bundle: None,
            status_checker: None,
            handle_query: None,
            pending_sends: Vec::new(),
            pending_molecule_posts: Vec::new(),
            fleet_settings: None,
            fleet_epoch: None,
            alias_pairs: Vec::new(),
            bond_offers: Vec::new(),
            era_offers: Vec::new(),
        }
    }
}

