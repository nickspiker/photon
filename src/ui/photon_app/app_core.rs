//! THE CORE (docs: memory project_core_view_split; owner 2026-12-07): the half of Photon that is state and protocol, with no pixel in it. It is being carved out of `PhotonApp` a group of fields at a time; the end state is a process that never restarts while the view (window, layout, fonts, decoders) is an arm it respawns.
//! Stage 1 rule: a field moves here when nothing about it is a widget, a pixel, a hit id or a scroll offset. A moved field is read as `self.core.field` (a plain field path, so the borrow checker still splits it from the view's fields; a `Deref` would borrow the whole app); a method moves into `impl Core` once every field it touches is here, and from then the compiler holds the line (a core method cannot name a view field).
//! Moved so far: the phonebook and our own addresses; the vault handle, contacts, conversations, chains and group rosters; the session, keys and signing bundle; the network handles; the send queues; the key-exchange, era, molecule and bond state; the attachment, pigeon and bridge state; history, checkpoints, rosters and persistence; the fleet, alias, space and retention state; updates and peer releases; and the receivers of the workers that serve them.


use super::*;

/// One thing the core says to the view.
pub(crate) enum CoreEvent {
    /// Words for the toast line, already in the person's language. A later toast replaces an earlier one.
    Toast(String),
    /// The fleet settings were just loaded from the vault: the view takes them into its widgets and the values it caches, and the profile is published.
    SettingsLoaded,
}

pub struct Core {
    /// EVENTS OUT (stage 2 of the core/view split): what the core has to tell the person, in order, until the app drains it (`drain_core_events`). The core never writes the screen.
    pub(super) events: Vec<CoreEvent>,
    /// Where the attest is. Written only by the app's enter and attested_now today, since every attest step still runs in the app; when the first of them becomes a core method it writes the phase and says so with an event, and the app shows it at its drain.
    pub(super) phase: Phase,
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
    /// Last time friends' phonebooks were asked for a group member's address (`ask_peers_for_member_addresses`), so a send that finds a member unreachable asks at once but not on every retransmit pass.
    pub(super) member_book_asked_at: Option<Instant>,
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
    /// A Markdown file just attached, held for its sender's answer (tuhinga.rs): the conversation, the name and the bytes.
    pub(super) tuhinga_ask: Option<(crate::types::ConversationId, String, Vec<u8>)>,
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
    /// The sibling whose pushed state is being merged this moment: its frame is proof it is up, whatever an older presence verdict says (era.rs, the ceremony owner).
    pub(super) state_from: Option<[u8; 32]>,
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
    /// The remote shell's own switch (`bridge.shell_verbs`, DEVICE-LOCAL, default off; owner 2026-12-30, fgtw BRIDGE.md section 8): whether a sibling's shell commands run here, apart from the other verbs remote control covers.
    /// A shell hands the sibling this user account, which no receiver can hold to the command line rules by reading the command, so it is offered only by its own handle-gated switch.
    pub(super) remote_shell: bool,
    /// The fleet's bridge as this device carries it: the sessions it hosts and the ones it operates (fleet_bridge.rs).
    pub(super) fleet_bridge: super::fleet_bridge::FleetBridge,
    /// Root for remote commands, the host's switch (`bridge.root`, DEVICE-LOCAL, default off; owner 2026-12-17): whether the root helper is told the grants of the rows now running.
    pub(super) bridge_root: bool,
    /// HOST side: the signed root grant each dispatched command row arrived with, by (sibling, the row's eagle_time), held until that row's final frame.
    pub(super) root_grants: Vec<(ContactId, i64, Vec<u8>)>,
    /// OPERATOR side: command rows whose root grant is being signed off this thread; each lands in `drain_root_signed` and is sent then.
    pub(super) root_signed: Vec<std::sync::mpsc::Receiver<super::RootSigned>>,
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
    /// The person's number base and language as the identity space holds them (fgtw::prefs), as last read off the UI thread or chosen here; each None until the space holds one.
    /// The card's facts as the identity space last read here holds them (card.rs): the You page's fields, the defaults for new contacts, and what each contact is handed. None until a space read has landed.
    pub(super) space_card: Option<crate::network::fgtw::card::CardView>,
    /// Our own carried document as held: its content digest and stamp, as our pongs claim it. None until the first build or a copy from elsewhere lands.
    pub(super) own_card: Option<([u8; 32], i64)>,
    /// A build of our carried document runs off the UI thread; the next owed one waits for it.
    pub(super) card_building: bool,
    /// The last build ended without a document: a sibling's claim owes no further build until another edge does (card.rs card_claimed).
    pub(super) card_failed: bool,
    /// The asks and hand-overs of carried documents started this run, one per device and document (card.rs card_once).
    pub(super) card_asked: crate::linear_map::SortedSet<[u8; 32]>,
    pub(super) space_prefs: crate::network::fgtw::alias::Prefs,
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
    /// Background CLUTCH keypair-generation results (the 8 ephemeral keypairs per ceremony). Drained in `tick` → stores keypairs on the contact + flips it to a ready-to-offer state.
    pub(super) clutch_keygen_tx: std::sync::mpsc::Sender<crate::network::ClutchKeygenResult>,
    pub(super) clutch_keygen_rx: std::sync::mpsc::Receiver<crate::network::ClutchKeygenResult>,
    /// Background KEM-encapsulation results (responder's reply to an offer). Drained in `tick` → sends the KEM response.
    pub(super) clutch_kem_encap_tx: std::sync::mpsc::Sender<crate::network::ClutchKemEncapResult>,
    /// Background ceremony-completion results (avalanche-expand → friendship chains + eggs proof). Drained in `tick` → sends complete, marks the contact CLUTCH-complete.
    pub(super) clutch_ceremony_tx: std::sync::mpsc::Sender<crate::network::ClutchCeremonyResult>,
    /// KEM-decap job channel — the fourth CLUTCH job stage (2026-08-15): opening a peer's KEM response is 8 PQ decapsulations and ran inline in three drain arms, the last non-UI work on the UI thread.
    pub(super) clutch_kem_decap_tx: std::sync::mpsc::Sender<crate::network::ClutchKemDecapResult>,
    /// Peer-avatar background downloads (fetched from FGTW by handle, off the UI thread). The result carries the decoded VSF-RGB pixels (or None if the peer has no avatar / fetch failed); the drain in `check_status_updates` colour-converts and installs them on the matching contact.
    pub(super) avatar_dl_tx: std::sync::mpsc::Sender<crate::ui::avatar::AvatarDownloadResult>,
    pub(super) avatar_dl_rx: std::sync::mpsc::Receiver<crate::ui::avatar::AvatarDownloadResult>,
    /// Attachment blobs verified + stored OFF the UI thread: the receive arm hands (sealed, key, hash, seed) to a worker that AEAD-opens the whole blob, checks its content hash, and writes it to blob storage — all heavy on the render thread inline (an arbitrary-size file). The worker posts back here on success; the drain sends the attach_have confirm (needs the keypair + checker) and clears the compose wrap.
    pub(super) attach_installed_tx: std::sync::mpsc::Sender<AttachInstalled>,
    /// Picked files prepared off-thread (sniff + dims + micro preview) — the drain sends them.
    pub(super) attach_prepared_tx: std::sync::mpsc::Sender<AttachPrepared>,
    /// Presence probes landed (viewer.rs drain_presence_probes) — the wrap re-measures and the screen repaints.
    pub(super) presence_tx: std::sync::mpsc::Sender<()>,
    /// History pages opened off-thread (see HistPageOpened) — the drain merges; merging is the cheap half since the (timestamp, content-hash) index landed.
    pub(super) hist_opened_tx: std::sync::mpsc::Sender<HistPageOpened>,
    /// Sibling chain_sync blobs opened off-thread (see ChainSyncOpened) — the drain adopts.
    pub(super) chain_sync_opened_tx: std::sync::mpsc::Sender<ChainSyncOpened>,
    /// Chat-frame braid decrypts finished off-thread (see BraidRxDecrypted) — the drain commits.
    pub(super) braid_rx_tx: std::sync::mpsc::Sender<BraidRxDecrypted>,
    /// GROUP frames from a signer the roster did not name yet, per group, replayed thru `chat_replay_queue` when that roster's standing set moves (molecules.rs `hold_molecule_frame`).
    pub(super) molecule_held_frames: Vec<(crate::types::molecule::MoleculeId, crate::network::status::StatusUpdate)>,
    /// Send braid encrypts finished off-thread (see BraidTxEncrypted) — the drain commits.
    pub(super) braid_tx_tx: std::sync::mpsc::Sender<BraidTxEncrypted>,
    /// Handles we've already kicked an avatar download for this session, so we don't re-spawn a fetch every time a conversation is reopened or the contact list re-renders.
    pub(super) avatar_dl_started: crate::linear_map::SortedSet<[u8; 32]>,
    /// Handles whose held copy alone was read this session (`spawn_avatar_download_with` for a contact with no device key yet): the whole fetch still runs once a device is known.
    pub(super) avatar_local_started: crate::linear_map::SortedSet<[u8; 32]>,
    /// The fleets a resume owes a refold (every contact's, and ours on a session), held for the tick after the one that put the list on the screen: asking each contact's devices signs a frame apiece, a fifth of a second for two dozen people, and the list is drawn before it (the owner, 2026-12-27).
    pub(super) fleet_refresh_owed: Vec<[u8; 32]>,
    /// Mutual peers we've sent a direct P2P AvatarRequest to, mapped to the eagle-time we sent it. The per-tick sweep asks each mutual peer once, then — if no AvatarResponse has installed an avatar within `AVATAR_P2P_FALLBACK_OSC` — falls back to FGTW. So a friend's avatar comes from the friend first, and FGTW only covers the case where the friend is offline or avatar-less.
    pub(super) avatar_req_pending: crate::linear_map::LinearMap<[u8; 32], i64>,
    /// Friends whose picture we asked our siblings for this session (want_avatar_from_siblings): once each.
    pub(super) avatar_want_sent: crate::linear_map::SortedSet<[u8; 32]>,
    /// The highest era index ever seen for each conversation (adverts, deliveries, answers): a newly minted era goes past every one of them (bonds.rs `era_index_floor`). RAM only, refilled by the next advert.
    pub(super) era_index_seen: crate::linear_map::LinearMap<crate::types::FriendshipId, u64>,
    /// (chains id, era tag) of frames dropped for an era we do not hold that already went to the era-mismatch heal: one heal per new unknown tag, never one per frame.
    pub(super) era_unknown_frames: crate::linear_map::LinearSet<(crate::types::FriendshipId, u32)>,
    /// Who minted each conversation's pending era — two members minting the same index converge on the LOWER party's.
    pub(super) pending_minter: crate::linear_map::LinearMap<crate::types::FriendshipId, [u8; 32]>,
    /// Groups whose next mint waits for the pending era to cut over (a leave or cadence edge that landed mid-mint): minted in `after_molecule_cutover`.
    pub(super) molecule_mint_after_cutover: crate::linear_map::LinearSet<crate::types::molecule::MoleculeId>,
    /// nunc-time clock sanity check: result channel + drain. The worker (one-shot, off-thread) posts the consensus-vs-system offset here; `drain_clock_check` reads it and updates `clock_off`.
    pub(super) clock_check_tx: std::sync::mpsc::Sender<crate::network::ClockCheckResult>,
    pub(super) clock_check_rx: std::sync::mpsc::Receiver<crate::network::ClockCheckResult>,
    /// `Some(offset_osc)` when the last consensus said the system clock is off by more than the threshold (true − system, OSCILLATIONS; positive = system behind). Drives the amber "clock off" banner. Tracks the LATEST verdict, not sticky — a corrected clock clears it on the next clean check.
    pub(super) clock_off: Option<i64>,
    /// The latest nunc consensus verdict in OSCILLATIONS, kept even when the clock is fine: (offset = true − system, confidence half-width). The update stamp window's forward-fail tiebreak reads this — the "honest clock" consulted exactly when a manifest claims time travel (docs/updates.md staged clock) — and the About page renders it. `None` until the first successful consensus.
    pub(super) clock_consensus: Option<(i64, i64)>,
    /// When the last nunc verdict was requested — the hourly discipline cadence (see the tick in status.rs). `None` = never asked, so the first online tick asks.
    pub(super) clock_last_check: Option<std::time::Instant>,
    /// Fleet-inbox drain: a one-shot off-thread pull of this identity's pending worker-observed events (bind-attempt alerts, docs/fleet-inbox.md). `drain_fleet_inbox` reads the result and surfaces a notice. Kicked once per attest/resume.
    pub(super) inbox_check_tx: std::sync::mpsc::Sender<Vec<crate::network::fgtw::FleetInboxEvent>>,
    /// Blob asks already answered, by the hash of the signed frame: the direct and relay copies of one ask carry the same bytes, so the second copy is dropped however late it lands. Capped by count, never aged.
    pub(super) attach_asks_seen: std::collections::VecDeque<[u8; 32]>,
    /// Last keygen pickup scan (spawn_next_pending_keygen runs at 4 Hz, not per vsync).
    pub(super) last_keygen_pickup: Option<std::time::Instant>,
    /// Our identity party id, memoized per seed: it is an ed25519 public-key derivation, and the tick asked for it once per contact per vsync (thirty-odd scalar multiplications a frame on an idle phone, 2026-09-10 profile).
    pub(super) identity_pid_cache: std::cell::Cell<Option<([u8; 32], [u8; 32])>>,
    /// Unknown device keys that announced a signed transfer at us (StatusUpdate::StrangerFrame), each acted on once per session: the stale-fold edge that re-asks the seed for the contacts in `fleet_asked`. Bounded at 64, oldest out.
    pub(super) stranger_seen: Vec<[u8; 32]>,
    /// The fingerprint of the fleet key we held when a sibling's state last failed to open, and whether fgtw.org was asked under it: the first failure asks that sibling for its fan-out, the next under the same key asks fgtw.org (the last rung), and after that nothing more until our key moves.
    pub(super) fleet_key_sync_for: Option<([u8; 32], bool)>,
    /// Own-avatar recovery deferred until the fleet settings carry the avatar pin (the pin is what addresses and decrypts the published copy). Cleared once the recovery actually spawns.
    pub(super) self_avatar_recover_pending: Option<[u8; 32]>,
    /// Heal thread → tick: a removal rotation WE won landed; the drain runs the winner-only UI-thread follow-up (avatar bearer-pin rotate). Losers adopt the winner's key off-thread and send nothing.
    pub(super) fleet_rotated_tx: std::sync::mpsc::Sender<()>,
    /// The fan-out as each key sync saw it (era.rs FanoutSeen): what resolves the fan-out revision a member's lockout re-key waits for.
    pub(super) fanout_seen_tx: std::sync::mpsc::Sender<era::FanoutSeen>,
    pub(super) fanout_seen_rx: std::sync::mpsc::Receiver<era::FanoutSeen>,
    /// Fleet key received during a JOIN, held until attest sets the vault up so it can be persisted (the new device has no storage during the join thread).
    pub(super) pending_fleet_key: Option<[u8; 32]>,
    /// A rotation (or other epoch-worthy edge) happened — the next sweep mints a checkpoint.
    /// Fleet-wide ACTIVE-CLEARER claim (notification design 2026-07-23): the newest (conversation_token, device, osc) claim known — ours or a sibling's, LWW by osc so a new device's claim displaces the old holder without coordination. `None` = nobody claims a screen. A live claim by ANOTHER sibling on a conversation suppresses our ding for its messages (that device is watching); voided when the holder's presence drops (the existing 3-strike offline verdict — crash/sleep coverage without timers).
    pub(super) fleet_focus_claim: Option<([u8; 32], [u8; 32], i64)>,
    /// Live photons that arrived ahead of their chain and wait in the gap buffer, by (conversation, eagle time): if the history walk delivers one, it rings as live (conversation.rs) instead of landing silent as recovered history.
    pub(super) live_gap_rows: Vec<(crate::types::ConversationId, i64)>,
    /// Count of durable writes queued-but-not-landed across the message + chains writers, with a condvar for the quit drain. The 2026-09-02 vanish: deliberate quit exits the process while a snapshot sits in the writer queue — the typed row dies with it (never-written, not written-then-lost). Every enqueue increments; the writer decrements per consumed item AFTER its write completes and notifies; `drain_durable_writers` blocks the quit edge until zero. Pure edges, no timers — a wedged vault holds the quit honestly rather than silently eating rows.
    pub(super) durable_pending: std::sync::Arc<(std::sync::Mutex<usize>, std::sync::Condvar)>,
    /// RAM copy of the vault's fleet key, shared with every key-writer thread. `fleet_key_cached` used to read the vault on EVERY call — and it runs once per inbound history page on the UI thread, where each read stalls behind the async writers' kete commits during a backfill storm (88-559ms status passes = the laggy window drag, field 2026-08-13). Writers refresh this beside each key write; the UI never touches the vault for a key it already holds.
    pub(super) fleet_key_ram: std::sync::Arc<std::sync::Mutex<Option<[u8; 32]>>>,
    /// Fold-freshness tripwire pursuit: hp → the claimed tip we are currently refetching against. EDGES, not timers: inserted at spawn, cleared by the fold drain's result (or fetch-error sentinel); while standing, only a strictly newer claim re-fires. Cardinality ≤ roster size (keys come only from matched contacts).
    pub(super) fleet_tip_pursuit: crate::linear_map::LinearMap<[u8; 32], i64>,
    /// Last era each peer DEVICE advertised per friendship (index, tag) — the change edge for the stale-era observation (era ratchet stage 2). Runtime only.
    pub(super) peer_era_seen: crate::linear_map::LinearMap<(crate::types::friendship::FriendshipId, [u8; 32]), (u64, u32)>,
    /// The era each peer LAST advertised for a friendship (token → (index, tag)): the fleet's era_pull answer is classified against this, not a blanket "ahead".
    pub(super) era_peer_seen: crate::linear_map::LinearMap<[u8; 32], (u64, u32)>,
    /// Blob pushes confirmed landed (attach_have), this session.
    pub(super) attach_confirmed: crate::linear_map::SortedSet<[u8; 32]>,
    /// The release_tell frame for the manifest held, built once per manifest (stamp, frame).
    pub(super) peer_release_frame: Option<(i64, Vec<u8>)>,
    /// Hashes of manifests a peer handed us that are being verified off this thread: the same bytes from a second peer are not verified twice.
    pub(super) peer_release_verifying: Vec<[u8; 32]>,
    /// Contacts' devices owed one announce pong for a profile change (avatar or name), consumed by the ping loop (docs/phonebook-web.md "Changes travel to the people who care").
    pub(super) profile_announce: crate::linear_map::SortedSet<[u8; 32]>,
    /// The Depart machine's jobs (signing a frame, the approve publish) answer here from their threads.
    pub(super) flow_tx: std::sync::mpsc::Sender<FlowDone>,
    pub(super) flow_rx: std::sync::mpsc::Receiver<FlowDone>,
    /// Each live sibling device's last anti-entropy testimony per conversation, (row_count, row_digest) off its pong's sync records: what the Release warning compares our rows against (holdings::rows_only_here). Runtime only.
    pub(super) sibling_rows_seen: crate::linear_map::LinearMap<(crate::types::friendship::FriendshipId, [u8; 32]), (u32, [u8; 32])>,
    /// SIBLING side: answers a presence worker finished, waiting for the UI thread to seal, sign and send.
    pub(super) holdings_serve_tx: std::sync::mpsc::Sender<holdings::HoldingsServe>,
    pub(super) holdings_serve_rx: std::sync::mpsc::Receiver<holdings::HoldingsServe>,
    /// The friendship whose lockout re-key is in flight (era.rs lockout_rekey_step): the next waits while that friend is online.
    pub(super) lockout_rekey_busy: Option<crate::types::ContactId>,
    /// Friendships whose lockout re-key could not be proposed while their friend was online: passed over until that friend's next online edge, so one that cannot go never holds the rest.
    pub(super) lockout_rekey_skip: Vec<crate::types::ContactId>,
    /// Devices the transport gave up reaching since the last address edge (a relay that said offline): no fetch asks them until a device comes online or a path proves out (`attach_address_edge`). Such an ask proves nothing about the file, so it never counts toward letting a fetch go (the owner's MacBook, 2026-11-24: eight asks at offline devices in two seconds, and the fetch was dropped).
    pub(super) attach_unreachable: Vec<[u8; 32]>,
    /// Fleet wave-presence chip: a wave is running on ANOTHER of our devices — `(wave_id, that device's pubkey if the row named it, the friend's handle hash)`. Lit by our fleet's replicated offer/answer rows, cleared by the terminal rows (hangup/decline/busy — the tombstones). Purely informational v1; join/switch reads this state later.
    pub(super) fleet_wave_elsewhere: Option<([u8; 16], Option<[u8; 32]>, [u8; 32])>,
    /// The open beam video spool's ticket for the wave in progress (saved only when the user saves beam video, wave/spool.rs) — its keep or its discard decides the file.
    pub(super) beam_ticket: Option<crate::wave::spool::BeamTicket>,
    /// Keep-transcode results (worker → UI): a finished N-channel recording posts here for the `wave.audio` row mint. Lazily created on first keep (see `wave_keep_sender`).
    pub(super) wave_keep_rx: Option<std::sync::mpsc::Receiver<wave_ui::WaveKeepResult>>,
    pub(super) wave_keep_tx: Option<std::sync::mpsc::Sender<wave_ui::WaveKeepResult>>,
    /// THE RE-WRAP PASS (attachments.rs `rewrap_gate`, v146): the wrapper hbs of v122–145 rows already handed to it this session, and its job in flight — the replication sweep waits on that job, so a wrapper rebuilt here from a raw copy is never fetched from the fleet.
    pub(super) rewrap_seen: crate::linear_map::SortedSet<[u8; 32]>,
    pub(super) rewrap_rx: Option<std::sync::mpsc::Receiver<()>>,
    /// A wave just started with no reachable address for this device: the next tick pushes our record to it and sweeps presence (set from the engine-start path, which holds only &self).
    pub(super) wave_needs_addresses: std::cell::Cell<Option<[u8; 32]>>,
    /// The one live wave (docs/waves.md) — None = no wave. Singular by design (v1); a second inbound offer gets an automatic Busy.
    pub(super) active_wave: Option<crate::wave::ActiveWave>,
    /// The one live GROUP wave (docs/group-waves.md) — a device is in one wave at a time, a molecule's or a pair's.
    pub(super) group_wave: Option<group_wave::GroupWave>,
    /// Group waves running in our groups that this device is not in, one per group: what joining one needs (group_wave::LiveGroupWave).
    pub(super) live_group_waves: Vec<group_wave::LiveGroupWave>,
    /// Pubkeys the status checker will answer pings from — kept in lockstep with `self.core.contacts` (seeded on resume-load, appended on add). Shared `Arc<Mutex<..>>` with the checker thread.
    pub(super) contact_pubkeys: crate::network::status::ContactPubkeys,
    /// Pairwise pong-seal keys (peer DEVICE pubkey → key), shared with the checker thread: it seals each outgoing pong's sensitive tail (sync rows + name + avatar pin) to the pinging device and opens inbound tails with the responder's entry. Derived HERE on the UI thread — friend keys from the static identity DH, sibling keys from the shared identity seed + the sorted device pair — so the identity seed itself never enters the RX worker (secret-memory hygiene). Kept in lockstep with `contact_pubkeys`: the same reseed walk refills both.
    pub(super) pong_seal_keys: crate::network::status::PongSealKeys,
    /// GROUP frames as their authors signed them, per group (molecules.rs `store_group_frame`): what a member hands on to another member who missed them while the author is away.
    pub(super) molecule_frames: Vec<molecules::GroupFrame>,
    /// Fleet-first keygen gate edge state — true while the gate is actively holding friend keygens (logs the hold and the release ONCE each, not per tick).
    pub(super) keygen_fleet_gate_holding: bool,
    /// The person's people as the identity service handed them (ferros, FACETS.md "People"): each a contact by handle proof, pinned identity key, genesis and the name the person gave them. Empty elsewhere.
    pub(super) people: Vec<fgtw::people::Person>,
    /// Watches the wall clock against the monotonic clock; a gross unexplained jump (NTP step, long sleep, or an adversary moving the clock after boot) triggers a fresh consensus re-check.
    pub(super) clock_jump: crate::network::ClockJumpDetector,
    /// The booted ledger (manage.rs, storage::booted): every contact this identity booted, re-emitted as a roster tombstone on every push and consulted before any path mints a contact. Loaded with the contacts at attest. Linear search: a handful of entries.
    pub(super) booted: Vec<crate::storage::booted::Booted>,
    /// What the keygen pickup last said holds each armed heavy weave (conversation.rs), so the reason is logged when it changes and never at every scan. In memory only; a handful of entries, linear search.
    pub(super) weave_held_said: Vec<([u8; 32], &'static str)>,
    /// Express frames opened recently, by nonce — the replay guard's memory (bounded; oldest dropped in blocks). See wave_ui::drain_express_signals.
    pub(super) express_seen: Vec<[u8; 24]>,
    /// THE FLEET HOLDS EVERYTHING (Nick 2026-10-07): the replication sweep's edges — rows arrived (the total row count moved), presence probes landed, the network went unmetered — each sets this, and one sweep runs per edge. `replicate_rows_seen` / `replicate_metered` are the remembered sides of the first and last edge.
    pub(super) replicate_dirty: bool,
    pub(super) replicate_rows_seen: usize,
    /// `true` while an add-friend FGTW search is in flight (between `submit_add_friend` firing `hq.search` and `on_search_result` landing). Drives the rotating-hourglass-over-the-plus-button cue.
    pub(super) add_in_flight: bool,
    /// Rotating start index for the seed-registry resolve walk — the per-pulse device budget used to restart at contact zero every pulse, so head-of-list offline contacts starved everyone behind them of resolution forever.
    pub(super) pb_resolve_cursor: usize,
    pub(super) ckpt_mint_due: bool,
    /// Conversation-state persist worker: the 13-byte unread + history-cursor record, coalesced newest-per-address. The payload is tiny but the vault write is still an encrypt + file IO stall — and a history walk fired one per merged page on the render thread.
    pub(super) conv_state_persist_tx: Option<
        std::sync::mpsc::Sender<(
            [u8; 32],
            [u8; 13],
            std::sync::Arc<crate::storage::FlatStorage>,
        )>,
    >,
    /// Our own avatar's fgtw.org sync is owed since the attest: run once nobody here can hand it to us (no live sibling), the seed being the last rung (owner 2026-11-29).
    pub(super) needs_avatar_sync: bool,
    /// wave_ids THIS device dialed this session — the license for the stray-answer loud-kill (wave_ui Answer arm): a device that never dialed must never hang up the friend. RAM-only on purpose; a few entries per session, never pruned.
    pub(super) dialed_wave_ids: crate::linear_map::SortedSet<[u8; 16]>,
    pub(super) release_unsynced_dirty: bool,
    pub(super) space_launch_checked: bool,
    /// Gap-refill replays minted by commit_braid_rx: buffered frames whose predecessor just committed, re-entering the arm's full gates ahead of new channel items (FIFO — a refilled N+1 processes before anything newer).
    pub(super) chat_replay_queue: std::collections::VecDeque<crate::network::status::StatusUpdate>,
    /// True when the dual-ring vault flagged a damaged ring on open this session. Drives the persistent amber banner on the Ready screen. Sticky for the session.
    pub(super) vault_degraded: bool,
    /// The amber banner was raised by the writer latch (not by a heal-at-open or a dead open) — only that kind may clear itself when a later persist succeeds.
    pub(super) vault_degraded_latched: bool,
    /// The severity above degraded (split 2026-09-03): values were pruned/lost, or no vault opened at all. Drives the RED banner — degraded says "distrust", this says "something is gone". Sticky for the session.
    pub(super) vault_data_lost: bool,
    /// Fleet ATTENTION holder (2026-08-18): the device with the human's newest input, (device_pubkey, osc), LWW by osc with device-byte tie-break, Lamport-bumped at the sender so local input supersedes any clock skew. `None` = bootstrap/single-device — every gate defaults to legacy behavior. Frames flow only on the transition edge (a NON-holder receives qualifying input), so the fleet is silent while the human stays put. Both ding-suppression gates require holding attention: a parked-but-focused screen must not silently discharge alert duty while the human is demonstrably at another device. RAM-only; dies with the session. Mutate ONLY thru set_fleet_attention (it mirrors the desktop banner-gate atomic).
    pub(super) fleet_attention: Option<([u8; 32], i64)>,
    pub(super) event_proxy: Option<Arc<dyn WakeSender<PhotonEvent>>>,
    /// The message writer's durable verdicts riding back to the UI thread — drained each status pass (drain_persist_done): success flips the named rows bright + releases their sibling push; failure toasts and leaves them faint. The (tx, rx) pair lives for the whole app so a respawned writer keeps the same return path.
    pub(super) persist_done: (std::sync::mpsc::Sender<MessagesDurableVerdict>, std::sync::mpsc::Receiver<MessagesDurableVerdict>),
    /// Off-thread contact-fleet refresh results: (contact handle_proof, current member pubkeys folded from their chain, chain-tip eagle time). Drained in tick into the matching contact's `fleet_members`, gated on the tip being fresher than the last adopted one, then `reseed_contact_pubkeys`. Lets a friend's NEW device be honoured — and a REMOVED device revoked — without waiting for our next launch.
    pub(super) contact_members_rx: Option<std::sync::mpsc::Receiver<([u8; 32], Vec<[u8; 32]>, i64, [u8; 32], bool, bool)>>,
    /// Sender half of the contact-fleet-refresh channel, kept alive so successive refreshes reuse one channel (the receiver is drained in tick). The tuple: handle proof, members, tip stamp (display and the tripwire only), genesis, existed, and whether the read ADOPTS against the held chain (FGTW-03).
    pub(super) contact_members_tx: Option<std::sync::mpsc::Sender<([u8; 32], Vec<[u8; 32]>, i64, [u8; 32], bool, bool)>>,
    /// The bell string this session last published to the worker (Android: `fcm:<project>:<token>`), so the ping-cycle publish is a no-op until the token rotates. `None` = nothing published yet. Read+written only on Android (the doorbell publish is `#[cfg(target_os = "android")]`); the field exists on every platform to keep the struct shape uniform.
    #[allow(dead_code)]
    pub(super) published_bell: Option<String>,
    /// Android keep hold: +1 = a keep transcode started (hold a partial wake lock), −1 = it finished (release), 0 = nothing; polled by Kotlin each frame like the session broadcast.
    pub(super) pending_keep_hold: i8,
    pub(super) group_faces_dirty: bool,
    /// True when anything OTHER than self-damage-tracking widget state changed since the last render — screen content is immediate-mode (contact rows, bubbles, banners, toasts all re-rasterize as a function of app state), so any state change that could move content claims the full viewport in `damage_rect`. What stays narrow: pure widget frames (blinkey flips, drag-select growth) where the widgets' own `damage_rect`s are the whole story. Set by every event except `CursorMoved` (hover lives in the host overlay pass; drag-select is textbox-tracked), by every content-flavoured `needs_redraw` in `tick`, and cleared at the end of `render`. Starts true so the first frame paints everything.
    pub(super) scene_dirty: bool,
    /// REDRAW-STORM forensics (2026-09-10, Nick's phone at 100% CPU on Ready with nothing moving): the source lines that asked for a redraw since the last report (`RedrawAsk`: file and line), and the tick/dirty counters behind the once-per-five-seconds report in `tick`.
    pub(super) redraw_why: Vec<RedrawAsk>,
    pub(super) frame_why: Vec<RedrawAsk>,
    /// The OPEN conversation, by its participant-set id — never an index. An id stays valid across every roster mutation; the index it replaces needed a shift-fixup on tombstone removal and defensive `ci < len` filters at every read, and one missed fixup silently rendered someone else's conversation.
    pub(super) active_conversation: Option<crate::types::ConversationId>,
}

impl Core {
    pub(super) fn new() -> Self {
        let (holdings_tx, holdings_rx) = std::sync::mpsc::channel();
        let (flow_tx, flow_rx) = std::sync::mpsc::channel();
        let (fanout_seen_tx, fanout_seen_rx) = std::sync::mpsc::channel();
        // The fleet key's RAM copy sits inside this Arc for the life of the process, so its address never moves: pinned out of swap once, here (CSTV-08).
        let fleet_key_ram = std::sync::Arc::new(std::sync::Mutex::new(None));
        crate::crypto::pin_in_ram("the fleet key", &*fleet_key_ram);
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
            member_book_asked_at: None,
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
            state_from: None,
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
            remote_shell: false,
            fleet_bridge: Default::default(),
            bridge_root: false,
            root_grants: Vec::new(),
            root_signed: Vec::new(),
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
            space_prefs: Default::default(),
            space_card: None,
            own_card: None,
            card_building: false,
            card_failed: false,
            card_asked: crate::linear_map::SortedSet::new(),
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
            clutch_keygen_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            clutch_keygen_rx: std::sync::mpsc::channel().1,
            clutch_kem_encap_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            clutch_ceremony_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            clutch_kem_decap_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            avatar_dl_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            avatar_dl_rx: std::sync::mpsc::channel().1,
            attach_installed_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            tuhinga_ask: None,
            attach_prepared_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            presence_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            hist_opened_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            chain_sync_opened_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            braid_rx_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            molecule_held_frames: Vec::new(),
            braid_tx_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            avatar_dl_started: crate::linear_map::SortedSet::new(),
            avatar_local_started: crate::linear_map::SortedSet::new(),
            fleet_refresh_owed: Vec::new(),
            avatar_req_pending: crate::linear_map::LinearMap::new(),
            avatar_want_sent: crate::linear_map::SortedSet::new(),
            era_index_seen: crate::linear_map::LinearMap::new(),
            era_unknown_frames: crate::linear_map::LinearSet::new(),
            pending_minter: crate::linear_map::LinearMap::new(),
            molecule_mint_after_cutover: crate::linear_map::LinearSet::new(),
            clock_check_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            clock_check_rx: std::sync::mpsc::channel().1,
            clock_off: None,
            clock_consensus: None,
            clock_last_check: None,
            inbox_check_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            attach_asks_seen: std::collections::VecDeque::new(),
            last_keygen_pickup: None,
            identity_pid_cache: std::cell::Cell::new(None),
            stranger_seen: Vec::new(),
            fleet_key_sync_for: None,
            self_avatar_recover_pending: None,
            fleet_rotated_tx: {
                let (tx, _) = std::sync::mpsc::channel();
                tx
            },
            fanout_seen_tx,
            fanout_seen_rx,
            pending_fleet_key: None,
            fleet_focus_claim: None,
            live_gap_rows: Vec::new(),
            durable_pending: std::sync::Arc::new((
                std::sync::Mutex::new(0),
                std::sync::Condvar::new(),
            )),
            fleet_key_ram,
            fleet_tip_pursuit: crate::linear_map::LinearMap::new(),
            peer_era_seen: crate::linear_map::LinearMap::new(),
            era_peer_seen: crate::linear_map::LinearMap::new(),
            attach_confirmed: crate::linear_map::SortedSet::new(),
            peer_release_frame: None,
            peer_release_verifying: Vec::new(),
            profile_announce: crate::linear_map::SortedSet::new(),
            flow_tx,
            flow_rx,
            sibling_rows_seen: crate::linear_map::LinearMap::new(),
            holdings_serve_tx: holdings_tx,
            holdings_serve_rx: holdings_rx,
            lockout_rekey_busy: None,
            lockout_rekey_skip: Vec::new(),
            attach_unreachable: Vec::new(),
            fleet_wave_elsewhere: None,
            beam_ticket: None,
            wave_keep_rx: None,
            wave_keep_tx: None,
            rewrap_seen: crate::linear_map::SortedSet::new(),
            rewrap_rx: None,
            wave_needs_addresses: std::cell::Cell::new(None),
            active_wave: None,
            group_wave: None,
            live_group_waves: Vec::new(),
            contact_pubkeys: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            pong_seal_keys: std::sync::Arc::new(std::sync::Mutex::new(
                crate::linear_map::SortedMap::new(),
            )),
            molecule_frames: Vec::new(),
            keygen_fleet_gate_holding: false,
            people: Vec::new(),
            clock_jump: crate::network::ClockJumpDetector::new(3600),
            booted: Vec::new(),
            weave_held_said: Vec::new(),
            express_seen: Vec::new(),
            replicate_dirty: true,
            replicate_rows_seen: 0,
            add_in_flight: false,
            pb_resolve_cursor: 0,
            ckpt_mint_due: false,
            conv_state_persist_tx: None,
            needs_avatar_sync: false,
            dialed_wave_ids: Default::default(),
            release_unsynced_dirty: false,
            space_launch_checked: false,
            chat_replay_queue: std::collections::VecDeque::new(),
            vault_degraded: false,
            vault_degraded_latched: false,
            vault_data_lost: false,
            fleet_attention: None,
            event_proxy: None,
            persist_done: std::sync::mpsc::channel(),
            contact_members_rx: None,
            contact_members_tx: None,
            published_bell: None,
            pending_keep_hold: 0,
            group_faces_dirty: true,
            scene_dirty: true,
            events: Vec::new(),
            phase: Phase::Launch(LaunchState::Fresh),
            redraw_why: Vec::new(),
            frame_why: Vec::new(),
            active_conversation: None,
        }
    }
}


impl Core {
    /// Say a line to the person (the toast). Queued; the app shows it at its next drain.
    pub(crate) fn say(&mut self, words: String) {
        self.events.push(CoreEvent::Toast(words));
    }
}

impl Core {
    /// COMMAND IN (stage 2 of the core/view split): the view says which conversation the person has open, on the edge where that changes; `None` = none, which is also what a screenless Photon always has.
    /// The core reads it to decide what is unread and what rings; it never decides it.
    pub(crate) fn look_at(&mut self, conversation: Option<crate::types::ConversationId>) {
        self.active_conversation = conversation;
    }
}

/// WHERE THE ATTEST IS (stage 2 of the core/view split): the core's own phase, apart from which screen the view draws. The view shows the launch screen's face from it; the core never names a screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Not attested: the step the attest is at (the handle field, the permanence interstitial, attesting, an error, locked, waiting for keys, the vault opening).
    Launch(LaunchState),
    /// Attested: a session is open and the vault with it.
    Attested,
}

