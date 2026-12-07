//! THE CORE (docs: memory project_core_view_split; owner 2026-12-07): the half of Photon that is state and protocol, with no pixel in it. It is being carved out of `PhotonApp` a group of fields at a time; the end state is a process that never restarts while the view (window, layout, fonts, decoders) is an arm it respawns.
//! Stage 1 rule: a field moves here when nothing about it is a widget, a pixel, a hit id or a scroll offset. A moved field is read as `self.core.field` (a plain field path, so the borrow checker still splits it from the view's fields; a `Deref` would borrow the whole app); a method moves into `impl Core` once every field it touches is here, and from then the compiler holds the line (a core method cannot name a view field).
//! Moved so far: the phonebook and our own addresses; the vault handle, contacts, conversations, chains and group rosters; the session, keys and signing bundle; the network handles; the send queues; the key-exchange, era, molecule and bond state; the attachment, pigeon and bridge state; history, checkpoints, rosters and persistence; the fleet, alias, space and retention state; updates and peer releases; and the receivers of the workers that serve them.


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
    /// Last always-on LAN-beacon multicast (regression fix 2026-09-02): the demand-driven presence gate would otherwise let a backgrounded device go silent + un-findable on the LAN, staling its address for self-messages. Kept on a modest cadence independent of the presence surface.
    pub(super) last_lan_beacon: Option<Instant>,
    /// Devices answered with a direct beacon since we joined this network (see the LanPeerDiscovered arm): one answer each, cleared when the network changes.
    pub(super) lan_answered: Vec<[u8; 32]>,
    /// Last time `tick()` ran the presence ping sweep on a watched presence surface. `None` until the first sweep, and reset on each surface entry. `presence_due_at` (protocol.rs) turns it into the next refresh, read by both the sweep and `wake_at()`.
    pub(super) last_presence_ping: Option<Instant>,
    /// Last time an already-running device re-folded its OWN fleet chain to catch a device add/remove it may have missed. The hub `fleet` event is the fast path but best-effort (a dropped WebSocket = a missed add), so this periodic re-fold is the reliable doorbell: without it, an existing device never learns a newly-added sibling until relaunch — it wouldn't answer the new device's presence pings (→ shows it offline) and its Fleet list would stay stale. `None` until the first poll.
    pub(super) last_fleet_refold: Option<Instant>,
    /// Last time we pulsed a background resume to re-fetch a stalled contact's address. Address discovery (`contact.ip`) only refreshes on attest echo / roster / search — there is no periodic re-fetch — so a contact whose initial fetch failed (flaky cellular fgtw) is stuck with no address: its CLUTCH offer can't send, name/avatar (which ride the pong) never arrive, and it loops keygen forever. While any contact is blocked this way we pulse a lightweight background resume on a fast cadence; one success learns the address and fire-on-learn punches + the offer sends. `None` until the first pulse. (Stopgap for the peer-gossip fix, TICKETS T0.)
    pub(super) last_stalled_refetch: Option<Instant>,
    /// Consecutive stalled-address refetch cycles that learned nothing — the 15s base interval doubles per streak (capped ~32min). The 2026-09-02 battery log ran the full registry-resolve + multi-address punch cycle every 15s for 3.6 HOURS against a Pending contact that can never resolve (era-split debris) — a huge share of the 50%-in-4h drain. Reset on any learned address (the loop's success edge).
    pub(super) stalled_refetch_streak: u32,
    /// The last stalled-address pulse asked the peers for their phonebooks; the next one, if no gossiped record has cleared this, asks fgtw.org instead (peers first, the seed only when they do not answer).
    pub(super) stalled_gossip_asked: bool,
    /// Last-received-message markers per conversation, for retransmit. Inert in v1 (messaging not yet ported) — an empty shared vec the checker reads and never finds anything in.
    pub(super) sync_records: crate::network::status::SyncRecordsProvider,
    pub(super) clutch_kem_encap_rx: std::sync::mpsc::Receiver<crate::network::ClutchKemEncapResult>,
    pub(super) clutch_ceremony_rx: std::sync::mpsc::Receiver<crate::network::ClutchCeremonyResult>,
    pub(super) clutch_kem_decap_rx: std::sync::mpsc::Receiver<crate::network::ClutchKemDecapResult>,
    /// CLUTCH jobs spawned whose result the UI thread has not taken yet: keygen, KEM encapsulation, KEM decapsulation and the ceremony completion, each counted from its spawn to its drain.
    /// The one thing an update swap waits for (`update_swap_blocked`): a computation that always ends, where the per-contact in-progress flags also mean queued and can stand for hours (2026-11-06: one stale flag held every device on a dev build).
    pub(super) clutch_jobs_in_flight: std::cell::Cell<usize>,
    pub(super) attach_installed_rx: std::sync::mpsc::Receiver<AttachInstalled>,
    pub(super) attach_prepared_rx: std::sync::mpsc::Receiver<AttachPrepared>,
    /// The typed extras of the attachment row about to be minted by send_chain_message (set by attach_send_now, consumed at row creation) — so the row carries its kind + preview before the transmit reads it.
    pub(super) attach_stage: Option<(crate::types::AttachMeta, Vec<u8>, crate::types::AttachRef)>,
    pub(super) presence_rx: std::sync::mpsc::Receiver<()>,
    /// The receiver's own sniff of each original that landed this session (content hash → kind): a headed row whose head is read AFTER its bytes landed still takes the stricter verdict at hydration.
    pub(super) attach_sniffed: crate::linear_map::SortedMap<[u8; 32], crate::types::AttachKind>,
    /// Preview blobs auto-fetched this session (one ask each).
    pub(super) attach_auto_fetched: crate::linear_map::SortedSet<[u8; 32]>,
    pub(super) hist_opened_rx: std::sync::mpsc::Receiver<HistPageOpened>,
    pub(super) chain_sync_opened_rx: std::sync::mpsc::Receiver<ChainSyncOpened>,
    pub(super) braid_rx_rx: std::sync::mpsc::Receiver<BraidRxDecrypted>,
    /// The newest stamp each member device sent on an era we hold, per group — the evidence that a held frame stamped no later, on an era we do not hold, is an old copy (molecules.rs `settle_catching_up`). Runtime only.
    pub(super) molecule_device_era: Vec<(crate::types::molecule::MoleculeId, [u8; 32], i64)>,
    /// Members a pending mint was made for, per group: they hold only the new era, so a row on the old one would reach them unreadable — their routes wait for the cutover (messaging.rs `conversation_transmit`). Runtime only.
    pub(super) molecule_era_joiners: Vec<(crate::types::molecule::MoleculeId, [u8; 32])>,
    /// How often each frame was handed to each member device ((device, frame stamp) → tries): a frame goes at most three times to one device.
    pub(super) molecule_relay_tries: crate::linear_map::LinearMap<([u8; 32], i64), u8>,
    pub(super) braid_tx_rx: std::sync::mpsc::Receiver<BraidTxEncrypted>,
    /// Friendships with a send encrypt in flight: a second dispatch would mint a second frame at the SAME lane position (the commit CAS would void it), so the gate holds the row and the commit edge re-fires it thru resend_held_messages.
    pub(super) send_encrypt_busy: crate::linear_map::SortedSet<[u8; 32]>,
    /// The sealed-I/O worker: kete opens/seals, page builds, blob serves — everything AEAD-shaped queues here instead of spawning a thread per item (see spawn_job_worker).
    pub(super) seal_job_tx: std::sync::mpsc::Sender<Job>,
    /// The attachment worker: blob serves (manifest + every chunk), chunk/manifest/blob stores and blob deletes — bulk work that must never queue ahead of a history page's build or open (Emma 2026-10-21: her walk stalled behind a replication flood on both ends).
    pub(super) attach_job_tx: std::sync::mpsc::Sender<Job>,
    /// Attachment chunks gathered for the attach worker's next drain (see ChunkIntake) — a burst lands under one vault commit instead of one each.
    pub(super) attach_chunk_intake: std::sync::Arc<std::sync::Mutex<ChunkIntake>>,
    /// The braid-crypto worker: memory-hard scratch decrypts + encrypts. ONE worker on purpose — the lockstep already serialized same-lane frames; serializing across lanes trades a few ms of queue latency for zero render-thread contention.
    pub(super) braid_job_tx: std::sync::mpsc::Sender<Job>,
    /// Request ids WE minted for history pages, rid → (the conversation the request was FOR, sent osc, the device whose page answered it). The AUTHORITATIVE page-match: the per-conversation `in_flight` rid alone starved recovery when two contact rows resolved the same peer (field, 2026-08-10 — a duplicated contact meant the page's token resolved to one conversation while the rid lived on the OTHER's record, so every served page dropped "rid unmatched" forever). A page matching ANY rid here was asked for by us, whatever contact the token resolves to today.
    /// An answered entry stays until the sweep, so the twin every page has (PT plus the relay copy) is recognised and dropped silently; drive_history_recovery sweeps answered entries after one in-flight timeout and unanswered ones after eight.
    pub(super) hist_rid_map: crate::linear_map::LinearMap<[u8; 32], (crate::types::ConversationId, i64, Option<[u8; 32]>)>,
    /// Devices whose history answers have not proven they reach us directly: an ask to one expired unanswered, so the next asks want the relay copy too, until a page from it lands direct. RAM only.
    pub(super) hist_relay_wanted: crate::linear_map::SortedSet<[u8; 32]>,
    /// Blind-deposit flip-flop detector, keyed (contact hp, depositor device): (hash of the blob the CURRENT stored deposit replaced, consecutive A-B-A flips). Two photon installs sharing one device key wage an S-war — each twin's deposit replaces the other's forever (field 2026-08-21: 400 deposits from ONE device in an afternoon log, each a ~1.5s durable commit, wall-to-wall vault load). At 3 consecutive flips the commits DECIMATE 8:1 (drop-unacked; pure counter, no timer) — the war's write load collapses, a GENUINE re-key still lands within 8 retries, and a byte-identical (stable) deposit resets the detector. Runtime-only: a restart re-arms detection, which is fine.
    pub(super) blind_flip: crate::linear_map::LinearMap<([u8; 32], [u8; 32]), ([u8; 32], u32)>,
    /// History-serve rate limiting, keyed by conversation_token: (last-served eagle-time, recent request ids). Dedups replayed hist_req frames (the redundant alt-path copy arrives ~always) and caps the serve cadence per conversation.
    pub(super) history_serve: crate::linear_map::LinearMap<[u8; 32], (i64, std::collections::VecDeque<[u8; 32]>)>,
    /// Group-scoped trust source (§2): never-friended members' folded devices, consulted only for frames carrying that group's token. Runtime, re-folded at boot (step 5 wires the fold).
    pub(super) molecule_peers: Vec<crate::types::molecule::MoleculePeer>,
    /// Roster records waiting on a fold we do not hold yet (verify-or-withhold, docs/conversations.md Phase 0): re-merged on every fold landing. RAM only — the folds are fetched the moment a record parks, and the records ride every later snapshot.
    pub(super) molecule_parked: Vec<(crate::types::molecule::MoleculeId, crate::types::molecule::Roster, bool)>,
    /// (chains registry size, contact count) at the last bond check — `ensure_bonds` runs on the edge either moves.
    pub(super) bonds_checked: (usize, usize),
    /// Conversation eras we delivered over a bond and await the ACK of: (bond chains id, the Deliver row's eagle time, the conversation) — a delivery still on its way; its ACK is transport only, never the cutover edge (2026-11-13).
    pub(super) deliveries_in_flight: Vec<(crate::types::FriendshipId, i64, crate::types::FriendshipId)>,
    /// Friends seen answering an era delivery this session (handle proofs): a friend not on it is taken to run a build from before era answers, whose plain bond ACK still cuts us over (bonds.rs `on_bond_ack`, OLD-PEER ERA CUTOVER).
    pub(super) era_answerers: Vec<[u8; 32]>,
    /// Evidence already handed to (or acted on for) the ceremony owner: (chains id, the friend's tag or our own for a garbage report, our era tag) — once per disagreement as we stand.
    pub(super) owner_asks: crate::linear_map::LinearSet<(crate::types::FriendshipId, u32, u32)>,
    /// Era disagreements already acted on: (chains id, the peer's era tag, our bond's era tag or 0) — each heals once, a re-keyed bond tries again.
    pub(super) era_heals: crate::linear_map::LinearSet<(crate::types::FriendshipId, u32, u32)>,
    /// People whose Message tap came before our bond with them completed — their two-member conversation is founded on the completion edge (docs/conversations.md D8).
    pub(super) found_when_bonded: crate::linear_map::LinearSet<[u8; 32]>,
    pub(super) inbox_check_rx: std::sync::mpsc::Receiver<Vec<crate::network::fgtw::FleetInboxEvent>>,
    /// The resume's vault-open worker: (its channel, the remembered session, the boot instant). Some while the open is in flight; the tick polls it and finishes the resume when the vault, the contacts and their conversations' summaries land.
    pub(super) resume_vault_rx: Option<(std::sync::mpsc::Receiver<Result<rows_load::ResumeOpened, crate::storage::StorageError>>, Option<tohu::SessionIdentity>, std::time::Instant)>,
    /// The rows of every conversation, loading after Ready (rows_load.rs): Some until the last conversation lands.
    pub(super) rows_load: Option<rows_load::RowsLoad>,
    /// Attachment fetches in flight, by content hash (see [`FetchAsk`]). A request that gets no answer — the holder dozing, the frame lost — used to leave the row at "fetching" forever; the retry tick moves an ask whose device went quiet to the next device and lets go after a bounded run of fruitless asks (field 2026-09-12: the desktop asked for a wave at 23:55 and nothing ever came back).
    pub(super) attach_fetch_inflight: crate::linear_map::SortedMap<[u8; 32], FetchAsk>,
    /// The last attachment frame (blob, manifest or chunk) heard from each device, stamped as it arrives: a device streaming ANY of our asks is not quiet, so none of its queued asks moves on (it serves them one after another).
    pub(super) attach_heard: crate::linear_map::SortedMap<[u8; 32], std::time::Instant>,
    /// Friend attachment rows just landed: (blob, conversation, the device pushing it) — the fetch tick records each as already asked of that device.
    pub(super) attach_expect_pushes: Vec<([u8; 32], crate::types::ConversationId, [u8; 32])>,
    pub(super) replicate_metered: bool,
    /// Whole-blob serves queued or running, by (requesting device, hash): an ask racing one is answered by it. Each serve job removes its own entry when it ends ([`AttachServing`]), the edge after which a new ask is a real new ask.
    pub(super) attach_serving: std::sync::Arc<std::sync::Mutex<crate::linear_map::SortedSet<([u8; 32], [u8; 32])>>>,
    /// Last peer-store harvest for stalled contacts (once a second while any contact lacks an address, not per vsync).
    pub(super) last_peer_harvest: Option<std::time::Instant>,
    /// The one-shot latch for `root_conversion_tick`: a device moving onto its new root (Android onto Widevine, Linux and Windows onto the papers, docs/lifecycle.md).
    #[cfg(any(target_os = "android", target_os = "linux", target_os = "windows"))]
    pub(super) root_conversion_started: bool,
    /// Pairing v2 shadow beacon: whether the AddDevice-screen scan is currently running (diffed against the machine's Radios each tick, see the tick block).
    pub(super) beacon_scan_active: bool,
    /// Devices heard broadcasting LAN discovery under OUR OWN handle recently: (device pubkey, last heard).
    /// The joiner-beacon answers read it (the Add machine keeps its own nearby marks); entries older than LAN_HEARD_FRESH are pruned at read.
    pub(super) lan_heard: Vec<([u8; 32], std::time::Instant)>,
    /// Where each own-handle LAN beacon came from: (device pubkey, its socket address) — the address a sponsor hands the extended chain and the fan-out to right after binding that device (it is not a contact yet, so no endpoint table holds it).
    pub(super) lan_heard_addr: Vec<([u8; 32], std::net::SocketAddr)>,
    /// Contacts whose membership chain we asked their own devices for (`fleet_req`) and have not heard back on: a second refresh for one of these goes to the seed as well — "fgtw.org only when nobody on the list answers" (Nick 2026-10-26). Cleared by the chain's arrival.
    pub(super) fleet_asked: Vec<[u8; 32]>,
    /// Session-long fleet-event subscription (hub WebSocket): receiver of event kinds ("fstate" / "fleet") filtered to OUR identity. Drained in tick — fstate triggers a roster pull (a friend added on a sibling device appears here in ~a second), fleet triggers a key/membership sync. `None` until the first attest/resume succeeds.
    pub(super) fleet_evt_rx: Option<std::sync::mpsc::Receiver<(&'static str, [u8; 32])>>,
    /// One-heal-at-a-time latch for the removal-rotates flow (braid.md §14.2), shared with the key-sync thread and cleared on its exit. Guards both the duplicate-rotation race and the stale-cache window (a plain key sync running mid-heal would re-cache the pre-rotation key over the fresh one).
    pub(super) fleet_heal_busy: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// A sibling pair just became egged (Phase A) — mint the next fan-out epoch so that sibling finally gets a wrap. Set by the ceremony drain, consumed by the tick (the rotation needs `&self` off the drain's borrows).
    pub(super) fanout_grow_pending: bool,
    /// Reader secrets that just changed and need a fresh scoped slot written for them (the ceremony drain cannot do the blocking upload itself). Drained by the tick.
    pub(super) scoped_regrant_pending: Vec<[u8; 32]>,
    pub(super) fleet_rotated_rx: std::sync::mpsc::Receiver<()>,
    /// Stop flag for the fleet-event subscription task (dropped app / de-attest).
    pub(super) fleet_evt_stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Off-thread identity-succession results: `(contact handle_proof, Some(new_genesis) | None)`. A `Some` means `SuccessorRecord::verify_for_pin` passed against the contact's pinned genesis — the drain migrates the pin to `new_genesis` and clears `identity_superseded`, so the re-founded chain re-folds. A `None` just clears the in-flight guard (no record yet, or it failed verification — the pin stays, the contact stays a stranger). See docs/identity-succession.md.
    pub(super) successor_rx: Option<std::sync::mpsc::Receiver<([u8; 32], Option<[u8; 32]>)>>,
    pub(super) successor_tx: Option<std::sync::mpsc::Sender<([u8; 32], Option<[u8; 32]>)>>,
    /// Contacts with an in-flight successor check, so a superseded fold that re-arrives each refresh spawns at most one network probe at a time (cleared when its result drains). NOT a permanent suppressor: a later refresh re-probes, so a successor record that publishes AFTER the mismatch is still adopted.
    pub(super) successor_inflight: crate::linear_map::SortedSet<[u8; 32]>,
    /// The immediately-prior epoch, held one checkpoint crossing so in-flight k−1 frames still open.
    pub(super) fleet_epoch_prev: Option<(u64, [u8; 32])>,
    /// Group wave signals signed by a device no member fold names yet, held until the fold lands (group_wave::ParkedGroupSignal); RAM only.
    pub(super) group_signals_parked: Vec<group_wave::ParkedGroupSignal>,
    /// Waves this fleet REJECTED (silent dismissal): by wave id (this device's own ring) and by offer stamp (a sibling's reject learned thru the wave row before or after this device's ring started). A re-expressed offer for either never rings. Session-local; a rejected wave is over long before a relaunch.
    pub(super) rejected_waves: crate::linear_map::SortedSet<[u8; 16]>,
    /// Wave ids this device has ENDED (answered, hung up, dropped, missed): an offer for one of them is a late copy, not a ring (field 2026-09-11 23:34, the ghost ring — a relay pipe reconnected and delivered the original dial's offer beats half a minute after the wave had ended; each beat is a distinct nonce and the clocks sat inside the stamp window).
    pub(super) ended_waves: crate::linear_map::SortedSet<[u8; 16]>,
    pub(super) rejected_offers: crate::linear_map::SortedSet<i64>,
    /// Conversation tokens of knocks that arrived from people we had NOT yet added (Jeff's log 2026-10-01: he added first, his knock reached us as a stranger's and was dropped; when we added him later our knock flipped his side but nothing came back, and the ceremony never armed). A token is a few bytes and proves nothing on its own, so remembering it is safe; an add whose token matches one is the mutuality edge in the other order. Session-only, bounded, oldest out.
    pub(super) stranger_knocks: Vec<[u8; 32]>,
    /// The lane each signer device wrote to us on most recently, per conversation: (friendship id, signer device key) → lane label.
    /// Garbage on any OTHER lane from that signer is a straggler on a lane it has rotated away from, never fork evidence (docs/lanes.md: a retired lane is retired, not forked).
    /// In memory only: the first clean frame after launch seeds it, and until then the detector behaves as before.
    pub(super) latest_lane_by_signer: crate::linear_map::SortedMap<([u8; 32], [u8; 32]), [u8; 32]>,
    /// One-shot launch sweep for waves whose keep a crash interrupted (spool.rs recover_orphans).
    pub(super) orphan_waves_swept: bool,
    /// Runtime-only stuck-tip ledger per friendship: (the peer's advertised head for OUR lane, exhaust→re-arm ladders seen at exactly that head). The anchor-wedge detector needs tip 0; a NONZERO head that never moves while our exhausted pendings re-arm and exhaust again is the same dead lane in disguise (the peer holds those rows as forwards it can never re-ACK) — two full ladders at one head trips the rotation.
    pub(super) lane_rearm_cycles: crate::linear_map::LinearMap<crate::types::friendship::FriendshipId, (i64, u8)>,
    /// Runtime-only re-serve cap, keyed per (friendship, peer DEVICE): the record's evidence tuple (tip for OUR lane, peer row_count, peer row_digest) plus ROWS ACTUALLY TRANSMITTED against exactly that testimony (2026-09-01: was bursts ATTEMPTED — the serial-send gate let ~1 row out per burst, so 2 attempted bursts spent the cap having served ~2 rows and a deeper hole parked forever; counting transmitted rows keeps the anti-loop convergence while letting the whole deficit drain). Device-keyed because each peer device pongs its OWN lane view — a fid-keyed slot flip-flopped between two devices' tips and reset the cap every cycle (the hours-long 8-rows-per-pong loop, field 2026-08-21). ANY change in the peer's testimony is the new-evidence edge that re-arms the cap; a peer that holds the rows but counts them differently (deleted/edit/reaction rows) goes quiet after the cap instead of bursting forever.
    /// Rows already RE-SERVED to a friendship this session (fid, eagle_time). One re-serve per row, ever — the field storm of 2026-09-08: the burst cap above re-arms on ANY testimony change, and a live chat changes the peer's (row_count, digest) on every pong, so the same two rows were re-encrypted 29 times in 75 minutes while the peer dedup'd and re-ACKed every copy. A row the peer has re-ACKed is held; a row they genuinely lost after a re-serve rides that re-serve's own retry ladder. The count deficit that keeps firing after this set is exhausted is a counting divergence, not a delivery hole.
    pub(super) lane_reserved_rows: crate::linear_map::LinearSet<(crate::types::friendship::FriendshipId, i64)>,
    pub(super) lane_reserve_bursts: crate::linear_map::LinearMap<
        (crate::types::friendship::FriendshipId, [u8; 32]),
        (i64, u32, [u8; 32], u8),
    >,
    /// Consecutive spineless-hold sweeps (chain has a Checkpoint, custody unreadable, no local spine). Each hold fires a ckpt_req at the siblings; at the third dry sweep the next tick SUPERSEDES the spine — fresh epoch seed pushed at chain_k+1, custody rewritten under the CURRENT fleet key — because a spine nobody alive can read is dead state, not authority (the 2026-08-16 field wedge: the k=1 minter was wiped, the fleet key rotated past its custody seal, and every device held forever while all fleet-plane traffic sat blocked behind the missing spine).
    pub(super) ckpt_spineless_holds: u32,
    /// Total syncable rows at the last row-cadence checkpoint edge. The fleet sweep flags a mint once the total grows past CKPT_ROW_CADENCE — the burn horizon advances with TRAFFIC, not only membership edges. RAM-only: a restart re-seeds on first observation (delays one cadence, never mints spuriously).
    pub(super) ckpt_rows_base: Option<usize>,
    /// A mint/bootstrap thread is in flight — the single-minter re-entry guard.
    pub(super) ckpt_busy: bool,
    /// Outcome channel for the off-thread checkpoint work.
    pub(super) ckpt_rx: Option<std::sync::mpsc::Receiver<CkptOutcome>>,
    /// One vault probe per session — the spine loads once, not per frame.
    pub(super) ckpt_loaded: bool,
    /// Last spawn attempt — bounds bootstrap retries to the sweep cadence, not the frame rate.
    pub(super) ckpt_last_attempt: Option<Instant>,
    /// In-flight fleet-roster pull; its `Ok` result merges into contacts, its `Err` triggers a retry — both drained in `tick`. `Some` = a pull is running, which also debounces re-spawns.
    pub(super) roster_pull_rx: Option<std::sync::mpsc::Receiver<Result<fgtw::fstate::FleetState, String>>>,
    /// In-flight fleet-roster PUSH completion, drained in `tick`. Each push is a whole pull-merge-seal-put round trip, and launch fires many push edges back to back (re-push, weave claims, keepalive stamps, pong adoptions, reconciles) — ungated they ran CONCURRENTLY, racing each other's merge base (the reason live settings must ride along) and each one's fstate event re-pulled every sibling: 19 pushes in the first 21 seconds of a field launch (2026-08-16). `Some` = one push runs; further requests set `roster_push_queued`.
    pub(super) roster_push_rx: Option<std::sync::mpsc::Receiver<()>>,
    /// A push edge fired while one was in flight — the completion drain fires ONE follow-up that snapshots the roster fresh, so every bump that landed meanwhile rides a single push.
    pub(super) roster_push_queued: bool,
    /// Message-table persist worker: conversation snapshots go over this channel to ONE background thread that coalesces (latest snapshot per conversation id wins) and writes. `save_messages` is a full encrypted table rewrite — on the UI thread it was the named 600ms–5.7s stall behind every ChatMessage/MessageAck arm; off it, an ack is a field flip. Each item carries the eagle_times of rows AWAITING THE DURABLE EDGE (self rows born faint); the writer reports their verdict over `persist_done` and coalescing carries a superseded snapshot's rows onto its replacement — the newer snapshot contains them too, so one durable write answers for all.
    pub(super) persist_tx: Option<
        std::sync::mpsc::Sender<(
            crate::types::Conversation,
            std::sync::Arc<crate::storage::FlatStorage>,
            Vec<i64>,
        )>,
    >,
    /// Chains persist worker: the SAME coalescing shape as `persist_tx` but for FriendshipChains, keyed by friendship id. The safe-to-delay saves (ACK pending-removal, chain-sync adopt) ride with no attachments; the two COMMIT-POINT saves ride with their gated signal attached (see ChainsPostDurable) — the writer fires the receive's ACK / the send's transmit only after the durable write lands, so persist-before-signal holds with zero encrypt+IO on the UI thread. Coalescing merges a superseded snapshot's signals into its replacement: the newest snapshot contains every advance the older one did.
    pub(super) chains_persist_tx: Option<
        std::sync::mpsc::Sender<(
            crate::types::friendship::FriendshipChains,
            std::sync::Arc<crate::storage::FlatStorage>,
            Vec<ChainsPostDurable>,
        )>,
    >,
    /// Peer-store (phonebook) persist worker: a cloned row snapshot + keypair + storage + vault addr go to ONE background thread that verifies every row, encodes, and writes. The per-row ed25519 `verify()` over a few-hundred-row store was a measured 0.5–4.4s UI-thread freeze on debug mobile (every persist, and the LAN-flap edge fired it every beacon round). Coalesced newest-wins — one store, so a queued snapshot is always superseded.
    pub(super) peer_persist_tx: Option<
        std::sync::mpsc::Sender<(
            Vec<crate::network::fgtw::PeerRecord>,
            crate::network::fgtw::Keypair,
            std::sync::Arc<crate::storage::FlatStorage>,
            [u8; 32],
        )>,
    >,
    /// Recently observed OWN LAN addresses (from our looped-back discovery beacons) with last-seen times. A multi-homed device loops a beacon back on EVERY interface each round, so `our_lan_ip` used to flip between them every round — and each flip cleared `self_record_published_for`, re-signing + re-publishing + persisting the record on a loop. This set makes the published choice sticky: keep the current address while it's still observed, only switch when it ages out. See `OurLanAddrObserved`.
    pub(super) our_lan_ips: crate::linear_map::LinearMap<std::net::Ipv4Addr, std::time::Instant>,
    /// Monotonic tick counter — the frame-gap fence for `pending_sends` (see `drain_pending_sends`).
    pub(super) tick_serial: u64,
    /// Unique identities the seed knows (including us), off the latest signed announce ack. The Ready-screen count reads this as a floor: the peer STORE only fills by gossip now, so on a fresh session it holds nothing but our own record and would show "0 peers" to a user who can see nine friends in the contact list.
    pub(super) seed_identity_count: u32,
    /// In-flight phonebook resolution: `(handle_proof, device_pubkey, public, every other address, record time)` for devices we could not otherwise address. The handle_proof binds each record to the identity it was resolved FOR, so a friend can adopt a registry-vouched device it has never met. Drained in `tick` into `device_endpoints`, which is what candidate gathering reads. `Some` = a resolve is running, which debounces re-spawns so a stalled seed can't stack requests.
    pub(super) pb_resolve_rx: Option<
        std::sync::mpsc::Receiver<
            Vec<(
                [u8; 32],
                [u8; 32],
                std::net::SocketAddr,
                Vec<std::net::SocketAddr>,
                i64,
            )>,
        >,
    >,
    /// Set on each attest/resume: "do one roster pull as soon as the fleet key is available." The key is written by an ASYNC fan-out sync, so an immediate pull races it and loses — this flag makes tick fire the pull the moment `fleet_key_cached()` goes Some, which is the wake-up catch-up that brings a friend added on a sibling device onto this one.
    pub(super) needs_initial_roster_pull: bool,
    /// The network moved: our public address is owed from a peer's echo; fgtw.org is asked only once nobody here answers. Holds the reflexive address as it stood at the move, so a fresh echo is told from the old one.
    pub(super) reflexive_reseed_wanted: Option<Option<std::net::SocketAddr>>,
    /// Retry budget for the initial roster pull. A fresh device's pairing-recovered key is a PRE-rotation generation (adding a device rotates the fleet key via the fan-out re-key), so the first pull decrypts the current roster with a stale key and fails `aead::Error`. The in-flight `spawn_fleet_key_sync` writes the current key within ~150ms, so on a failed pull we re-arm `needs_initial_roster_pull` and retry — the pull's own ~150ms round-trip naturally spaces attempts, and this budget caps them so a genuinely-undecryptable roster gives up instead of spinning (next fleet event / relaunch re-tries).
    pub(super) roster_pull_retries_left: u8,
    /// A failed roster pull parks HERE with the fleet key it failed under (None = no key was held); the tick re-fires the pull exactly when the cached key CHANGES — the key-adoption edge, never a timer (the old loop burned its whole budget before the key ever landed).
    pub(super) roster_pull_parked_under: Option<Option<[u8; 32]>>,
    /// True once the pull budget above ran dry WITHOUT a successful pull — the B4 convergence hole: with the WebSocket down there is no "next fleet event", so an exhausted device had no roster until relaunch. The 45s fleet-refold edge reads this and re-arms a small budget, making the existing poll the backstop. Cleared on success and on each re-arm.
    pub(super) roster_pull_exhausted: bool,
    /// One-shot signal for the Android sticky session broadcast: 1=send, -1=clear, 2=ensure, -2=clear and end the process (Kill), -3=clear and end the process after a wipe or release (wipe_exit_tick), 0=nothing.
    pub(super) pending_broadcast_signal: i8,
    /// The wipe's last edge: disconnects once the disk half and the contacts backup sweep are both done. Some only between a wipe and the end of the process.
    pub(super) wipe_exit_rx: Option<std::sync::mpsc::Receiver<()>>,
    /// Android sticky-session-broadcast freshness timer. `None` = ensure on the next tick (fresh resume/attest); else the next eagle-time-jittered deadline to re-check. On each firing the poll signal goes to `2` ("ensure": Kotlin READS the sticky and re-posts ONLY if the OS evicted it — Samsung drops stickies aggressively, so this keeps the reinstall-survival capsule alive without churning a re-post every interval). Jittered 30–60 min so a fleet doesn't re-post in lockstep.
    pub(super) next_session_broadcast: Option<Instant>,
    /// The chain head last sent over the mesh for each identity (`chain_news`): the first head seen this run is the baseline, and only a new one goes out.
    pub(super) chain_heads_sent: crate::linear_map::LinearMap<[u8; 32], [u8; 32]>,
    /// Session dedup for the no-contact presence-verdict breadcrumb (cleared wholesale at 64 — a diagnostic, not a ledger).
    pub(super) unknown_verdict_logged: crate::linear_map::SortedSet<[u8; 32]>,
    /// Responders already used to refresh a stale friend fold (StatusUpdate::ForeignResponder): one refresh per unknown device per session, never a storm.
    pub(super) stale_fold_refreshed: crate::linear_map::SortedSet<[u8; 32]>,
    /// Devices we pinged whose pongs a KNOWN other device of the same friend answered, already used to refresh that friend's fold: one refresh per such device until a fold changes (the edge), never one per pong.
    pub(super) cross_answer_refreshed: crate::linear_map::SortedSet<[u8; 32]>,
    /// Friends whose era deadlock this session already healed with a fresh ceremony (era.rs): the stranded-peer re-key runs once per contact, never in a loop.
    pub(super) era_reclutched: crate::linear_map::LinearSet<[u8; 32]>,
    /// One-shot per session: the settings + roster re-push once hp/keypair/fleet-key are ALL available. Saves made before the keys settled bailed silently (see spawn_settings_push), and nothing ever retried — so the fleet slot could sit stale/empty forever (the empty-profile restore, 2026-07-26).
    pub(super) settings_repushed: bool,
    /// Rate limit for the pong-seal reseed triggered by unopenable tails (self-heal for ordering races on a fresh device).
    /// Last periodic fleet-history-sweep kick. The edge-triggered kicks (roster merge, sibling-online) cover the common cases, but edges get missed (presence flaps, app-in-background misses); this jittered ~5 min re-arm is the convergence backstop — cheap because a complete conversation early-stops after ONE page.
    pub(super) last_fleet_sweep: Option<Instant>,
    /// Fleet chain-replication bookkeeping: per-friendship, the `mutated_osc` we last PUSHED to siblings (or last ADOPTED from one — recording the adopted stamp stops the echo). The per-tick `drive_chain_replication` sweep pushes any chain whose live stamp is newer; comparing stamps instead of hooking every mutation site coalesces bursts and covers every path (send, ACK, receive, ceremony completion, reset) for free.
    pub(super) chain_pushed_osc: crate::linear_map::LinearMap<[u8; 32], i64>,
    /// Per group: BLAKE3 of the roster last pushed to our siblings. A roster edge (founding, a join, a rename) moves no lane, so the lane filter alone never carried it.
    pub(super) molecule_roster_pushed: crate::linear_map::LinearMap<[u8; 32], [u8; 32]>,
    /// Friendships a sibling asked us for by era_pull while we hold a different era: the next replication pass pushes each one whole-era (lane-less if no lane moved), so the asker gets an answer it can adopt or refuse.
    pub(super) era_serves: crate::linear_map::LinearSet<[u8; 32]>,
    /// Tokens we fired a `chain_pull` for (Complete-without-chains, siblings exist) — once per session, so the fleet gets ONE ask before any re-key verdict. RAM-only.
    pub(super) chain_pull_sent: crate::linear_map::SortedSet<[u8; 32]>,
    /// Per-token miss answers: sibling device pubkeys that replied `chain_pull_miss`. When every live sibling contact has a device in the set, the fleet truly holds nothing and the re-key runs. RAM-only.
    pub(super) chain_pull_misses: crate::linear_map::LinearMap<[u8; 32], Vec<[u8; 32]>>,
    /// era_pull asks sent this session: token → the era index we held when we asked. A miss verdict for one of these is "no sibling holds a newer era", never a reason to re-key.
    pub(super) era_pull_sent: crate::linear_map::LinearMap<[u8; 32], u64>,
    /// Per-LANE replication bookkeeping: (friendship_id ‖ lane_label) → the lane position we last pushed to siblings. `drive_chain_replication` sends ONLY the lanes whose position advanced past this, as a per-lane checkpoint subset — so a mutation on one lane no longer re-transmits every other lane's 16KB chain (the 85KB whole-blob frame that stalled the render thread every tick).
    pub(super) lane_pushed_pos: crate::linear_map::LinearMap<[u8; 64], u64>,
    /// Live PT transfer progress (peer, done, total, outbound) — throttled push from the status thread; drives the pill progress bar.
    pub(super) attach_progress: Vec<crate::network::pt::TransferProgress>,
    /// Chunked-blob arrival progress keyed by the WHOLE-FILE hash: (chunks held, chunks total) — the pill bar's first source (typed attachments Phase 1; the PT snapshot above stays the fallback for whole-value blobs).
    pub(super) attach_chunk_progress: crate::linear_map::SortedMap<[u8; 32], (u32, u32)>,
    /// OUTBOUND chunked sends this device dispatched: hash → total chunks. The render derives overall send progress from it and the PT snapshot (chunks no longer in flight are done); cleared when the peer's attach_have lands. 2026-09-14 (Nick: "drag/drop for sending pigeons has no indication of progress") — the bar used to show one chunk's transfer at a time, 0→100 % over and over.
    pub(super) attach_send_total: crate::linear_map::LinearMap<[u8; 32], u32>,
    /// Bridge executor channels (host side): commands go to the off-thread dispatcher that routes to one worker+shell per sibling device; FINAL outputs come back here for `drain_bridge_output` to reply with. Lazily created on the first command so a fleet that never bridges spawns nothing. Desktop-unix only (the shell host).
    #[cfg(all(unix, not(target_os = "android")))]
    pub(super) bridge_cmd_tx: Option<std::sync::mpsc::Sender<bridge::BridgeJob>>,
    /// Per-command unsent-DELTA spool (host side) — the worker appends what's new, the UI drain broadcasts what's missing at most 1Hz; the exit folds into the last frame (no separate final channel).
    #[cfg(all(unix, not(target_os = "android")))]
    pub(super) bridge_partials: Option<
        std::sync::Arc<std::sync::Mutex<crate::linear_map::LinearMap<ContactId, bridge::BridgeEmit>>>,
    >,
    /// Last wire-send instant per conversation for streamed PARTIALS — the ONE granted timer (Nick 2026-08-31): at most one partial per second per conversation; the latest-wins slot holds anything faster. Finals never consult it.
    #[cfg(all(unix, not(target_os = "android")))]
    pub(super) bridge_partial_sent: crate::linear_map::LinearMap<ContactId, std::time::Instant>,
    /// Eagle-time of the last bridge PARTIAL sent per conversation — the own-ACK gate: the next partial ships only once this one has left pending_messages (see drain_bridge_output).
    #[cfg(all(unix, not(target_os = "android")))]
    pub(super) bridge_partial_inflight: crate::linear_map::LinearMap<ContactId, i64>,
    /// HOST: each sibling's shell cwd (bridge::BridgeCwdMap) — where a dropped pigeon lands. Created with the executor, read at landing.
    pub(super) bridge_cwds: Option<bridge::BridgeCwdMap>,
    /// HOST: in-flight bridge pigeons, one zero-bitmap spool each (network::pigeon). Fed by the announcement row and pigeon_chunk PT frames; finalize runs on the seal worker and reports back over `pigeon_landed`.
    pub(super) pigeon_rx: crate::network::pigeon::PigeonReceiver,
    pub(super) pigeon_landed_tx: std::sync::mpsc::Sender<(ContactId, Option<crate::network::pigeon::Landed>, String)>,
    pub(super) pigeon_landed_rx: std::sync::mpsc::Receiver<(ContactId, Option<crate::network::pigeon::Landed>, String)>,
    /// BOTH ENDS: how far each bridge pigeon has got, keyed by its whole-file hash — the sender learns it from the host's pigeon_ack frames, the host from its own spool. Draws the bar on the pigeon row; RAM-only like the rows themselves.
    pub(super) pigeon_progress: crate::linear_map::SortedMap<[u8; 32], PigeonProgress>,
    /// CLIENT: pigeons dropped here and still being served (repair asks answered) until the host holds them whole.
    pub(super) pigeon_outbound: crate::linear_map::SortedMap<[u8; 32], PigeonOutbound>,
    pub(super) pigeon_prepared_tx: std::sync::mpsc::Sender<PigeonPrepared>,
    pub(super) pigeon_prepared_rx: std::sync::mpsc::Receiver<PigeonPrepared>,
    /// HOST: this session has resumed the spools a previous run left (once, when the fleet key is in hand).
    pub(super) pigeon_rediscovered: bool,
    /// CLIENT side, any platform: the latest locus the bridge host reported — (device, host name, cwd) — rendered as the strip above the compose box so the operator is never blind to where commands land (field 2026-08-23: a pull meant for photon ran in keys/).
    pub(super) bridge_locus: Option<([u8; 32], String, String)>,
    /// CLIENT side: Stop-press escalation for the in-flight command — (command eagle_time, presses so far); each press walks SIGINT → SIGTERM → SIGKILL, reset when a new command starts.
    pub(super) bridge_int: Option<(i64, u8)>,
    /// The bridge shell's host-side switch (`bridge.shell`, DEVICE-LOCAL, default OFF — security audit UPW-027, Nick 2026-11-03): whether a sibling's commands run on THIS device. Set on this device's own Security page, never synced, so a compromised member can never widen what a host offers (docs/bridge.md Law 3, which the shell was the one verb exempt from).
    pub(super) bridge_shell: bool,
    /// Fleet-page retired inventory (identity never dies): devices the chain shows signed OUT but whose hardware brand this identity still holds — brands survive departure; freeing one takes the owner's member-signed `device_release`. Refreshed synchronously on each Fleet-page entry; rows render "retired — still yours" with a per-row Release pill.
    pub(super) fleet_retired: Vec<[u8; 32]>,
    /// The fleet's signature-scheme facts, read off OUR chain: the floor every member has proved, each member's declared mask, and the chain-locked set. Refreshed off-thread on every own-fold adopt and after every declare; rendered on the Fleet page so the migration from one egg to the basket is visible per device and as a whole.
    pub(super) fleet_schemes: Option<FleetSchemes>,
    pub(super) fleet_schemes_rx: Option<std::sync::mpsc::Receiver<FleetSchemes>>,
    pub(super) fleet_schemes_tx: Option<std::sync::mpsc::Sender<FleetSchemes>>,
    /// An armed UNLOCK awaiting handle confirmation: (device to unlock, armer's handle_proof, display name). Fires in the attest-success path exactly like `pending_lock` — the owner re-proves the handle, then the reversal executes.
    pub(super) pending_unlock: Option<([u8; 32], [u8; 32], String)>,
    /// A lock-out confirmed on the pill but NOT yet executed: (target device pk, the arming identity's handle_proof, display name). The confirm de-attests THIS device and the lock fires only inside the next successful attest — so the lock is gated on KNOWING the handle: a thief holding an unlocked device just logs themselves out (Nick's design, 2026-08-05). Runtime-only, deliberately never persisted — a restart discards the armed lock, so a thief can't park one for the owner's next sign-in to trip.
    pub(super) pending_lock: Option<([u8; 32], [u8; 32], String)>,
    /// Self-update state (docs/updates.md): off-thread check/apply results drain here. tx kept so both channel checks + an apply share ONE receiver.
    pub(super) update_rx: Option<std::sync::mpsc::Receiver<UpdateEvent>>,
    pub(super) update_tx: Option<std::sync::mpsc::Sender<UpdateEvent>>,
    /// Per-channel manifest state, populated by the auto-check on each Updates-page open — drives each button's label (target version, dozenal), colour, and enabled-ness.
    pub(super) update_release: ChannelCheck,
    pub(super) update_dev: ChannelCheck,
    /// The published RELEASE_NOTES.md as last fetched (release check) — what's new in the release the green button offers, which the compiled-in copy can't know.
    pub(super) update_notes: Option<String>,
    /// True once the current Updates-page visit kicked its auto-check (reset on page-enter, like `you_fields_loaded`).
    pub(super) update_checked: bool,
    /// An APPLY (install) is in flight — both buttons freeze.
    pub(super) update_busy: bool,
    /// Desktop: a verified binary swap completed — re-exec into it on the next tick (from the main thread, outside all borrows).
    pub(super) update_reexec: Option<std::path::PathBuf>,
    /// In-flight download progress (bytes done, total; total 0 = unknown length): the Updates page renders the bar from this. `None` = no download running.
    pub(super) update_progress: Option<(u64, u64)>,
    /// Which channel pill started the running download / the last apply: Some(false) = release, Some(true) = dev, None = nothing user-started (an auto-update). The Updates page draws the bar and outcome RIGHT UNDER that pill (Nick 2026-09-10), not at the page bottom.
    pub(super) update_active_dev: Option<bool>,
    /// Next automatic release-channel check, eagle time. 0 = not yet scheduled (the driver arms a short post-launch delay, then ~6–8h jittered). The AUTOMATIC path (docs/updates.md): any build that finds a newer RELEASE installs it thru the stamp window (Android: idle + unmetered, via the installer session); the dev channel is never polled, so a newer dev is never automatic.
    pub(super) next_update_check_osc: i64,
    /// Releases peer to peer (network/peer_release.rs): the newest verified release manifest held and what each peer device holds.
    pub(super) peer_release: crate::network::peer_release::Relay,
    /// A peer's verified manifest offers a newer version: the update check runs with it on the next drive_auto_update, (the signed stamp, our platform's row).
    pub(super) peer_release_due: Option<(i64, crate::network::updates::ManifestRow)>,
    /// A newer version the check found and this build cannot apply itself (Android, dev builds): the STANDING "update available" band on the contact and attest screens, gated on updates.auto at draw. Runtime-only — a restart is a new binary.
    pub(super) update_available: Option<(usize, usize, usize)>,
    /// Devices already sent the boot ANNOUNCE (the unsolicited pong whose sealed tail carries our About — see PingRequest::announce). Runtime-only, so every launch announces once per sibling: the peers' fleet pages read the new build within seconds instead of a ping-backoff cycle later (field 2026-08-31: 71.0 shown for a host running 71.1).
    pub(super) announced_devices: crate::linear_map::SortedSet<[u8; 32]>,
    /// The avatar pin and the name last put in the pong slot this run: the first is the baseline, a different one is a change to announce.
    pub(super) published_pin: Option<[u8; 64]>,
    pub(super) published_name: Option<String>,
    /// The held-swap line is logged once per hold, not every frame.
    pub(super) update_reexec_held_logged: bool,
    /// The Release card's have-set check (holdings.rs): started on arming, answered by siblings, drawn under the pill. RAM only.
    pub(super) holdings_check: Option<holdings::HoldingsCheck>,
    /// The Release warning's counts, (rows, conversations) this device may hold alone; recounted on the edges that set `release_unsynced_dirty` while Release is armed.
    pub(super) release_unsynced: (u64, u64),
    /// SIBLING side: the pulls leavers asked us to take (holdings.rs). RAM only.
    pub(super) holdings_pulls: Vec<holdings::PullJob>,
    /// Copy-then-release pending (device-local `release.when_copied`): this device sends its departure request by itself once nothing is at risk.
    pub(super) release_when_copied: bool,
    /// KEEP A SHARE OF THE DISK FREE (space.rs): the look in flight, one more look owed, below the floor now, the eviction ask in flight, and the recordings evicted here (device-local `space.evicted`).
    pub(super) space_rx: Option<std::sync::mpsc::Receiver<Option<space::SpaceReading>>>,
    /// The alias settle running off the UI thread (photon_app/alias.rs).
    pub(super) alias_rx: Option<std::sync::mpsc::Receiver<Result<crate::network::fgtw::alias::AliasReady, String>>>,
    /// SELF (fgtw::profile::SELF), the person's own name and avatar pin, as the last settle left it in the identity space: field, value, stamp.
    pub(super) self_settled: Vec<(fgtw::profile::Field, Vec<u8>, i64)>,
    /// Our own name or pin changed past what SELF holds and no settle has carried it yet (settings.rs publish_profile_records).
    pub(super) self_owed: bool,
    pub(super) alias_pairs_rx: Option<std::sync::mpsc::Receiver<Vec<([u8; 32], [u8; 32])>>>,
    /// Alias siblings owed every friendship's chains whole on the next replication pass (alias::owe_alias_chains).
    pub(super) alias_chains_owed: Vec<[u8; 32]>,
    /// The alias's device list as last checked, beside its binding: the devices that are this person's Photons (PHOTON.md M3).
    pub(super) alias_list: Option<(Vec<u8>, fgtw::alias_devices::DeviceList)>,
    /// The sign-outs that back the devices the kept list leaves out (fgtw alias_devices::SignOut), kept beside it in the vault and carried to fgtw.org at every publish.
    pub(super) alias_signouts: Vec<fgtw::alias_devices::SignOut>,
    /// A settle owed to fgtw.org after one did not reach it: (tries so far, not before this Eagle time), tried again on the next network edge.
    pub(super) alias_retry: Option<(u32, i64)>,
    /// The devices outside the membership our chain has locked out (fgtw OpKind::LockListed), as the last fold this device saw read them: refused like the fleet-locked set (photon_app/alias.rs).
    pub(super) chain_listed_locked: Vec<[u8; 32]>,
    /// A Lock out of an alias sibling running off the UI thread: the device and what the chain and the list came to.
    pub(super) alias_lock_rx: Option<std::sync::mpsc::Receiver<([u8; 32], Result<crate::network::fgtw::alias::Joined, String>)>>,
    pub(super) alias_sign_out_rx: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
    /// The group whose lockout re-key (a fresh era minted without the locked device) is in flight: the next waits until its era cuts over.
    pub(super) lockout_group_busy: Option<crate::types::molecule::MoleculeId>,
    /// A peer answered since the tick last looked: a network edge for an owed alias settle.
    pub(super) alias_peer_answered: bool,
    /// ferros's network generation as the tick last saw it.
    #[cfg(target_os = "ferros")]
    pub(super) alias_net_generation: u64,
    pub(super) space_recheck: bool,
    pub(super) space_short: bool,
    pub(super) space_sweep: Option<space::SpaceSweep>,
    pub(super) space_evicted: crate::linear_map::SortedSet<[u8; 32]>,
    pub(super) keep_limits: keep::KeepLimits,
    pub(super) keep_rx: Option<std::sync::mpsc::Receiver<Vec<keep::KeepRow>>>,
    pub(super) keep_again: bool,
    /// Fetches aimed at one device first — a pull asks the leaver, who holds the only copy (attach_fetch ranks it ahead of everyone).
    pub(super) attach_fetch_prefer: crate::linear_map::SortedMap<[u8; 32], [u8; 32]>,
    /// Fetches that found nobody to ask (attachments.rs AddrWait): held until an address arrives, said once per edge.
    pub(super) attach_addr_wait: attachments::AddrWait,
    /// (blob, device) pairs where the device said it holds none: not asked for that blob again until the next address edge, so the asks rotate to devices that might have it.
    pub(super) attach_declined: Vec<([u8; 32], [u8; 32])>,
    /// Stop flag of the live port-mapping worker (see `start_portmap`); a LAN move retires it and starts one for the new gateway.
    pub(super) portmap_stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// This node's own LAN address, learned from our OWN looped-back discovery beacon (its source is kernel truth for the interface the beacon left on). The LAN counterpart of `our_reflexive`, and the record's LAN slot prefers it over `get_local_ip` — the routing trick asks which interface reaches the INTERNET, which on a phone routing internet over cellular names the CLAT/CGNAT interface while the Wi-Fi holds the real LAN address (the published record then carried no LAN entry and the peer parked on relay, 2026-08-11).
    pub(super) our_lan_ip: Option<std::net::Ipv4Addr>,
    /// The last OWN fold the primary registry was converged onto — the fold-change edge detector (same fold again = no converge spawn; the plan would be empty anyway, this just saves the round trip).
    pub(super) registry_converged_fold: Vec<[u8; 32]>,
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
            last_lan_beacon: None,
            lan_answered: Vec::new(),
            last_presence_ping: None,
            last_fleet_refold: None,
            last_stalled_refetch: None,
            stalled_refetch_streak: 0,
            stalled_gossip_asked: false,
            sync_records: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            clutch_kem_encap_rx: std::sync::mpsc::channel().1,
            clutch_ceremony_rx: std::sync::mpsc::channel().1,
            clutch_kem_decap_rx: std::sync::mpsc::channel().1,
            clutch_jobs_in_flight: std::cell::Cell::new(0),
            attach_installed_rx: std::sync::mpsc::channel().1,
            attach_prepared_rx: std::sync::mpsc::channel().1,
            attach_stage: None,
            presence_rx: std::sync::mpsc::channel().1,
            attach_sniffed: crate::linear_map::SortedMap::new(),
            attach_auto_fetched: crate::linear_map::SortedSet::new(),
            hist_opened_rx: std::sync::mpsc::channel().1,
            chain_sync_opened_rx: std::sync::mpsc::channel().1,
            braid_rx_rx: std::sync::mpsc::channel().1,
            molecule_device_era: Vec::new(),
            molecule_era_joiners: Vec::new(),
            molecule_relay_tries: crate::linear_map::LinearMap::new(),
            braid_tx_rx: std::sync::mpsc::channel().1,
            send_encrypt_busy: crate::linear_map::SortedSet::new(),
            seal_job_tx: spawn_job_worker("photon-seal"),
            attach_job_tx: spawn_job_worker("photon-attach"),
            attach_chunk_intake: std::sync::Arc::new(std::sync::Mutex::new(ChunkIntake::default())),
            braid_job_tx: spawn_job_worker("photon-braid"),
            hist_rid_map: crate::linear_map::LinearMap::new(),
            hist_relay_wanted: crate::linear_map::SortedSet::new(),
            blind_flip: crate::linear_map::LinearMap::new(),
            history_serve: crate::linear_map::LinearMap::new(),
            molecule_peers: Vec::new(),
            molecule_parked: Vec::new(),
            bonds_checked: (0, 0),
            deliveries_in_flight: Vec::new(),
            era_answerers: Vec::new(),
            owner_asks: crate::linear_map::LinearSet::new(),
            era_heals: crate::linear_map::LinearSet::new(),
            found_when_bonded: crate::linear_map::LinearSet::new(),
            inbox_check_rx: std::sync::mpsc::channel().1,
            resume_vault_rx: None,
            rows_load: None,
            attach_fetch_inflight: crate::linear_map::SortedMap::new(),
            attach_heard: crate::linear_map::SortedMap::new(),
            attach_expect_pushes: Vec::new(),
            replicate_metered: false,
            attach_serving: std::sync::Arc::new(std::sync::Mutex::new(crate::linear_map::SortedSet::new())),
            last_peer_harvest: None,
            #[cfg(any(target_os = "android", target_os = "linux", target_os = "windows"))]
            root_conversion_started: false,
            beacon_scan_active: false,
            lan_heard: Vec::new(),
            lan_heard_addr: Vec::new(),
            fleet_asked: Vec::new(),
            fleet_evt_rx: None,
            fleet_heal_busy: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            fanout_grow_pending: false,
            scoped_regrant_pending: Vec::new(),
            fleet_rotated_rx: std::sync::mpsc::channel().1,
            fleet_evt_stop: None,
            successor_rx: None,
            successor_tx: None,
            successor_inflight: crate::linear_map::SortedSet::new(),
            fleet_epoch_prev: None,
            group_signals_parked: Vec::new(),
            rejected_waves: crate::linear_map::SortedSet::new(),
            ended_waves: crate::linear_map::SortedSet::new(),
            rejected_offers: crate::linear_map::SortedSet::new(),
            stranger_knocks: Vec::new(),
            latest_lane_by_signer: crate::linear_map::SortedMap::new(),
            orphan_waves_swept: false,
            lane_rearm_cycles: crate::linear_map::LinearMap::new(),
            lane_reserved_rows: crate::linear_map::LinearSet::new(),
            lane_reserve_bursts: crate::linear_map::LinearMap::new(),
            ckpt_spineless_holds: 0,
            ckpt_rows_base: None,
            ckpt_busy: false,
            ckpt_rx: None,
            ckpt_loaded: false,
            ckpt_last_attempt: None,
            roster_pull_rx: None,
            roster_push_rx: None,
            roster_push_queued: false,
            persist_tx: None,
            chains_persist_tx: None,
            peer_persist_tx: None,
            our_lan_ips: crate::linear_map::LinearMap::new(),
            tick_serial: 0,
            seed_identity_count: 0,
            pb_resolve_rx: None,
            needs_initial_roster_pull: false,
            reflexive_reseed_wanted: None,
            roster_pull_retries_left: 0,
            roster_pull_parked_under: None,
            roster_pull_exhausted: false,
            pending_broadcast_signal: 0,
            wipe_exit_rx: None,
            next_session_broadcast: None,
            chain_heads_sent: crate::linear_map::LinearMap::new(),
            unknown_verdict_logged: crate::linear_map::SortedSet::new(),
            stale_fold_refreshed: crate::linear_map::SortedSet::new(),
            cross_answer_refreshed: crate::linear_map::SortedSet::new(),
            era_reclutched: crate::linear_map::LinearSet::new(),
            settings_repushed: false,
            last_fleet_sweep: None,
            chain_pushed_osc: crate::linear_map::LinearMap::new(),
            molecule_roster_pushed: crate::linear_map::LinearMap::new(),
            era_serves: crate::linear_map::LinearSet::new(),
            chain_pull_sent: crate::linear_map::SortedSet::new(),
            chain_pull_misses: crate::linear_map::LinearMap::new(),
            era_pull_sent: crate::linear_map::LinearMap::new(),
            lane_pushed_pos: crate::linear_map::LinearMap::new(),
            attach_progress: Vec::new(),
            attach_chunk_progress: crate::linear_map::SortedMap::new(),
            attach_send_total: crate::linear_map::LinearMap::new(),
            #[cfg(all(unix, not(target_os = "android")))]
            bridge_cmd_tx: None,
            #[cfg(all(unix, not(target_os = "android")))]
            #[cfg(all(unix, not(target_os = "android")))]
            bridge_partials: None,
            #[cfg(all(unix, not(target_os = "android")))]
            bridge_partial_sent: crate::linear_map::LinearMap::new(),
            #[cfg(all(unix, not(target_os = "android")))]
            bridge_partial_inflight: crate::linear_map::LinearMap::new(),
            bridge_cwds: None,
            pigeon_rx: Default::default(),
            pigeon_landed_tx: std::sync::mpsc::channel().0,
            pigeon_landed_rx: std::sync::mpsc::channel().1,
            pigeon_progress: crate::linear_map::SortedMap::new(),
            pigeon_outbound: crate::linear_map::SortedMap::new(),
            pigeon_prepared_tx: std::sync::mpsc::channel().0,
            pigeon_prepared_rx: std::sync::mpsc::channel().1,
            pigeon_rediscovered: false,
            bridge_locus: None,
            bridge_int: None,
            bridge_shell: false,
            fleet_retired: Vec::new(),
            fleet_schemes: None,
            fleet_schemes_rx: None,
            fleet_schemes_tx: None,
            pending_unlock: None,
            pending_lock: None,
            update_rx: None,
            update_tx: None,
            update_release: ChannelCheck::Idle,
            update_dev: ChannelCheck::Idle,
            update_notes: None,
            update_checked: false,
            update_busy: false,
            update_reexec: None,
            update_progress: None,
            update_active_dev: None,
            next_update_check_osc: 0,
            peer_release: Default::default(),
            peer_release_due: None,
            update_available: None,
            announced_devices: crate::linear_map::SortedSet::new(),
            published_pin: None,
            published_name: None,
            update_reexec_held_logged: false,
            holdings_check: None,
            release_unsynced: (0, 0),
            holdings_pulls: Vec::new(),
            release_when_copied: false,
            space_rx: None,
            alias_rx: None,
            self_settled: Vec::new(),
            self_owed: false,
            alias_pairs_rx: None,
            alias_chains_owed: Vec::new(),
            alias_list: None,
            alias_signouts: Vec::new(),
            alias_retry: None,
            chain_listed_locked: Vec::new(),
            alias_lock_rx: None,
            alias_sign_out_rx: None,
            lockout_group_busy: None,
            alias_peer_answered: false,
            #[cfg(target_os = "ferros")]
            alias_net_generation: 0,
            space_recheck: false,
            space_short: false,
            space_sweep: None,
            space_evicted: crate::linear_map::SortedSet::new(),
            keep_limits: keep::KeepLimits::default(),
            keep_rx: None,
            keep_again: false,
            attach_fetch_prefer: crate::linear_map::SortedMap::new(),
            attach_addr_wait: attachments::AddrWait::default(),
            attach_declined: Vec::new(),
            portmap_stop: None,
            our_lan_ip: None,
            registry_converged_fold: Vec::new(),
        }
    }
}

