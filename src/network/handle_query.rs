// Handle query protocol for checking handle attestation status
//
// Network layer for querying the FGTW (Fractal Gradient Trust Web) to check if a handle has been attested (claimed) or is available.
//
// This is a unified implementation that works on all platforms (Linux, macOS, Windows, Android).

use crate::network::fgtw::Keypair;
use crate::network::fgtw::{bootstrap::load_bootstrap_peers, PeerRecord, PeerStore};
use crate::types::{Handle, HandleText};
use crate::ui::state::{FoundPeer, SearchResult};
use crate::platform::net::StdUdpSocket as UdpSocket;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

// Desktop-only imports
#[cfg(not(target_os = "android"))]
use crate::ui::PhotonEvent;
// Desktop-only: the WakeSender-carrying constructors/workers are all cfg(not(android)) — the UI-wake proxy has no Android counterpart (the JNI service tick drives instead).
#[cfg(not(target_os = "android"))]
use fluor::host::WakeSender;

/// What the attest is doing right now, for the launch screen's status line (Nick 2026-11-09: "the toast doesn't even tell you what the fuck is going on"): the query worker sets it at each step, the screen reads it while it shows Attesting.
pub static ATTEST_STAGE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The steps [`ATTEST_STAGE`] names, in the order an attest walks them.
pub mod attest_stage {
    /// The ~1 s memory-hard handle proof.
    pub const PROVING: u8 = 0;
    /// This device's own vault chain, read for membership.
    pub const CHECKING: u8 = 1;
    /// fgtw.org, asked only when this device's vault cannot vouch for it.
    pub const ASKING_SEED: u8 = 2;
    /// The session's vault opening.
    pub const OPENING: u8 = 3;
    /// Contacts, chains and conversations loading from the vault.
    pub const LOADING: u8 = 4;
}

/// The UI's waker on the desktop (Android's Choreographer ticks regardless): the attest screen holds still while the proof runs, so each stage change wakes it to draw the new stage.
#[cfg(not(target_os = "android"))]
static ATTEST_WAKER: std::sync::Mutex<Option<Arc<dyn WakeSender<PhotonEvent>>>> = std::sync::Mutex::new(None);

fn set_attest_stage(stage: u8) {
    ATTEST_STAGE.store(stage, std::sync::atomic::Ordering::Relaxed);
    #[cfg(not(target_os = "android"))]
    if let Some(w) = ATTEST_WAKER.lock().ok().and_then(|g| g.clone()) {
        // WHY: a refused wake means the event loop has closed; nothing is waiting to draw.
        let _ = w.send(PhotonEvent::NetworkUpdate);
    }
}

/// The handle proof, timed: the one figure that says what an attest costs on this hardware.
fn timed_handle_proof(handle: &str) -> [u8; 32] {
    let t = std::time::Instant::now();
    let proof = Handle::username_to_handle_proof(handle);
    crate::logf!("ATTEST: the handle proof took {} ms", t.elapsed().as_millis());
    proof
}

/// Data loaded during attestation (all blocking work done in background)
#[derive(Debug, Clone)]
pub struct AttestationData {
    pub handle_proof: [u8; 32],
    pub identity_seed: [u8; 32],
    pub contacts: Vec<crate::types::Contact>,
    /// One conversation per loaded contact row, keyed by participant set — messages, unread and the history cursor live here, never on the contact.
    pub conversations: Vec<crate::types::Conversation>,
    pub friendships: Vec<(
        crate::types::friendship::FriendshipId,
        crate::types::friendship::FriendshipChains,
    )>,
    /// Group rosters (docs/molecules.md §5), loaded thru the group index; the groups' chains and conversations ride the two vectors above under FriendshipId(molecule_id).
    pub groups: Vec<(crate::types::molecule::MoleculeId, crate::types::molecule::Roster, crate::storage::molecule::MoleculeLocal)>,
    /// Parked offers (docs/molecules.md §10.1 Offered), loaded thru the offer index.
    pub bond_offers: Vec<crate::storage::molecule::BondOffer>,
    /// The booted ledger (storage::booted) — loaded here, before the cloud merge consults it, so every contact-minting path holds it from the session's first tick.
    pub booted: Vec<crate::storage::booted::Booted>,
    pub avatar_pixels: Option<Vec<u8>>, // Local avatar if exists
    pub peers: Vec<PeerRecord>,
    /// The address FGTW OBSERVED this announce arriving from, straight off the signed `announce_ok` ack.
    ///
    /// This is the bootstrap that breaks a circular dependency: `publish_self_peer_record` needs `our_reflexive` before it can sign a record, `our_reflexive` was only ever learned from a peer-echoed pong, and a pong needs a reachable path -- which needs an address a peer could learn, which needs a published record. Nothing could go first, so no device ever published one and gossip carried nothing.
    ///
    /// The seed's view is a TLS-flow observation, so it is only exactly right for a cone NAT -- but it is SIGNED by FGTW and it is strictly better than `None`. A peer-echoed reflection from the live UDP socket still wins the moment one arrives (see the `ReflexiveLearned` arm), so this is a starting guess that gets corrected, never an authority.
    pub observed_addr: Option<std::net::SocketAddr>,
    /// Unique identities the seed knows, INCLUDING us — off the signed announce ack. Feeds the Ready-screen peer count while the local store has nothing gossiped into it yet.
    pub seed_identity_count: u32,
    /// True if FlatStorage detected a damaged ring during open this session (missing, permission-denied, corrupt, or HMAC-bad). UI renders a persistent degraded banner when true. Sticky for the session — only clears on next process restart after both rings open cleanly.
    pub vault_degraded: bool,
}

/// A request to the attestation worker.
/// First attest carries the typed handle (the one moment the string exists — the worker derives the roots, persists them, and drops it); resume carries the cached session roots, so it touches neither the string nor the ~1s proof recompute.
pub enum QueryRequest {
    FirstAttest(String),
    /// First-attest SEMANTICS (persist the roots on FGTW confirmation) with roots derived by the caller — the JOIN flow already paid the ~1s proof when it keyed the pairing slots, so re-deriving from the string here would be a second full proof delay on the fresh device.
    FirstAttestWithRoots(tohu::SessionIdentity),
    Resume(tohu::SessionIdentity),
    /// Classify a typed handle WITHOUT announcing: derive the roots (the ~1s proof, paid once), fetch + fold the fleet chain, and report which of the three attest branches applies. The UI gates the permanence warning on the [`ProbeOutcome::Fresh`] result, so "forever" is only ever shown for a genuinely unclaimed handle.
    Probe(String),
}

/// How long a new device's look-up listens for a device of the handle on this link: a Photon device answers a `fleet_req` in a LAN round trip and ferros's identity service at once, so two seconds hears every one of them with room for a busy phone.
const LAN_LOOK: Duration = Duration::from_secs(1 << 1);

/// How a typed handle classifies against the network, for the attest three-way branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// No chain exists — a genuine fresh claim. Show the permanence interstitial.
    Fresh,
    /// A chain exists and THIS device folds as a current member — just resume (announce passes the gate).
    Member,
    /// A chain exists, its genesis is identity-bound to THIS handle (so it's ours), but this device isn't enrolled — route to add-this-device (JOIN).
    JoinOurs,
    /// A chain exists whose genesis is NOT bound to this handle's identity — someone else founded it (squatter / different person). Can't claim.
    Taken,
    /// The device-binding marker names a DIFFERENT identity than the typed handle (docs/lifecycle.md D2). Decided here, AFTER the proof, by design: the v1 marker verifies only against the memory-hard proof, so a wrong-handle guess costs the full ~1s hardening instead of a microsecond pid derive (the 2026-08-23 offline-oracle fix). Offline-complete — no fetch happens.
    DeviceBusy,
}

/// Result of a handle query
#[derive(Debug, Clone)]
pub enum QueryResult {
    /// Successfully attested/registered, with all data pre-loaded in background This includes contacts, friendships, avatar - everything needed to flip to Ready state
    Success(Box<AttestationData>),
    AlreadyAttested(PeerRecord), // Handle is claimed by another device
    /// Result of a [`QueryRequest::Probe`]: the branch decision plus the derived roots (so the follow-up attest/join reuses the proof instead of recomputing it).
    Probe {
        outcome: ProbeOutcome,
        session: tohu::SessionIdentity,
    },
    Error(String), // Error during attestation
    /// The worker refused the announce because this device is fleet-locked (treat-as-stolen). A terminal brick: the device drops to a locked screen and cannot reach contacts, and — because the worker is the authority — this verdict survives a local wipe. Cleared only by the fleet owner unlocking the device.
    Locked,
}

/// Unified handle query system for all platforms
///
/// Provides:
/// - Handle attestation (query/attest)
/// - Connectivity monitoring
/// - Handle search
pub struct HandleQuery {
    // Attestation channels
    query_sender: Sender<QueryRequest>,
    query_receiver: Receiver<QueryResult>,

    // Connectivity channel
    online_receiver: Receiver<bool>,

    // Search channels
    search_sender: Sender<String>,
    search_receiver: Receiver<SearchResult>,

    // Shared state
    transport: Arc<Mutex<Option<Arc<Mutex<PeerStore>>>>>,
    last_handle_proof: Arc<Mutex<Option<[u8; 32]>>>,
    // Written into the attest/search worker threads via clones; the field itself is the shared holder, never read directly (the clones carry it). Kept as the owning slot.
    #[allow(dead_code)]
    last_identity_seed: Arc<Mutex<Option<[u8; 32]>>>,

    // UDP socket for P2P and StatusChecker (bound to PHOTON_PORT 4383)
    socket: Arc<Mutex<Arc<UdpSocket>>>,
    port: Arc<Mutex<u16>>,
}

/// Bind UDP socket - tries ports in order: 4383 → 3546 → ephemeral Returns (socket, port) - must have both UDP and TCP free on chosen port
fn bind_photon_socket() -> (UdpSocket, u16) {
    let ports_to_try = [crate::PHOTON_PORT, crate::PHOTON_PORT_FALLBACK];

    for port in ports_to_try {
        // Try to bind UDP first
        match UdpSocket::bind(format!("[::]:{}", port)) {
            Ok(udp) => {
                // Enable broadcast receive (needed for LAN discovery)
                if let Err(e) = udp.set_broadcast(true) {
                    crate::logf!("Network: Failed to enable broadcast: {}", e);
                }
                prefer_stable_source(&udp);
                // ferros has no TCP yet: the UDP port is the port.
                #[cfg(target_os = "ferros")]
                {
                    // A kist with no udp right yet (ferros asks at use) gets its socket made and down: the port is named, nothing is open, and the network comes up when the right does.
                    if crate::platform::ferros_net::udp_right_missing() {
                        crate::logf!("Network: no udp right yet: port {} is named and the network is down until the right is given on Photon's card", port);
                    } else {
                        crate::logf!("Network: Bound to port {} (UDP)", port);
                    }
                    return (udp, port);
                }
                // Check TCP is also free
                #[cfg(not(target_os = "ferros"))]
                match std::net::TcpListener::bind(format!("[::]:{}", port)) {
                    Ok(_tcp) => {
                        // Both free! TCP listener dropped, status.rs will create its own
                        crate::logf!("Network: Bound to port {} (UDP+TCP)", port);
                        return (udp, port);
                    }
                    Err(e) => {
                        crate::logf!("Network: Port {} TCP busy: {}", port, e);
                    }
                }
            }
            Err(e) => {
                crate::logf!("Network: port {} UDP did not bind: {}", port, e);
            }
        }
    }

    // Fall back to ephemeral if all fixed ports failed
    crate::log("Network: neither fixed port bound: falling back to an ephemeral one");
    let udp = UdpSocket::bind("[::]:0").expect("Failed to bind UDP socket");
    // Enable broadcast receive for LAN discovery
    crate::log_err!(udp.set_broadcast(true), "Network: enable broadcast receive");
    let port = udp
        .local_addr()
        .expect("Failed to get socket address")
        .port();
    (udp, port)
}

impl HandleQuery {
    /// Create a new handle query system
    ///
    /// # Arguments
    /// * `device_keypair` - The device's Ed25519 keypair for FGTW authentication * `event_proxy` - Desktop only: EventLoopProxy for waking the UI on connectivity changes
    #[cfg(not(target_os = "android"))]
    pub fn new(device_keypair: Keypair, event_proxy: Arc<dyn WakeSender<PhotonEvent>>) -> Self {
        // The attest screen holds still during the handle proof; its stage changes wake the UI thru this.
        if let Ok(mut g) = ATTEST_WAKER.lock() {
            *g = Some(event_proxy.clone());
        }
        Self::new_internal(device_keypair, Some(event_proxy))
    }

    /// Create a new handle query system (Android version - no EventLoopProxy)
    #[cfg(target_os = "android")]
    pub fn new(device_keypair: Keypair) -> Self {
        Self::new_internal(device_keypair)
    }

    #[cfg(not(target_os = "android"))]
    fn new_internal(
        device_keypair: Keypair,
        event_proxy: Option<Arc<dyn WakeSender<PhotonEvent>>>,
    ) -> Self {
        // Create all channels
        let (query_tx, query_rx_worker) = channel::<QueryRequest>();
        let (query_tx_result, query_rx) = channel::<QueryResult>();
        let (online_tx, online_rx) = channel::<bool>();
        let (search_tx, search_rx_worker) = channel::<String>();
        let (search_tx_result, search_rx) = channel::<SearchResult>();
        // Shared state
        let transport = Arc::new(Mutex::new(None::<Arc<Mutex<PeerStore>>>));
        let last_handle_proof = Arc::new(Mutex::new(None::<[u8; 32]>));
        let last_identity_seed = Arc::new(Mutex::new(None::<[u8; 32]>));

        // Bind UDP socket - tries 4383 → 3546 → ephemeral
        let (initial_socket, initial_port) = bind_photon_socket();
        crate::logf!("Network: Using port {} for all traffic", initial_port);
        let socket = Arc::new(Mutex::new(Arc::new(initial_socket)));
        let port = Arc::new(Mutex::new(initial_port));

        // Clone for workers
        let transport_query = transport.clone();
        let transport_search = transport.clone();
        let handle_proof_store = last_handle_proof.clone();
        let identity_seed_store = last_identity_seed.clone();
        let keypair_query = device_keypair.clone();
        let socket_query = socket.clone();
        let port_query = port.clone();

        // Spawn connectivity monitoring thread
        Self::spawn_connectivity_worker(online_tx, event_proxy);

        // Spawn attestation worker
        Self::spawn_query_worker(
            query_rx_worker,
            query_tx_result,
            transport_query,
            handle_proof_store,
            identity_seed_store,
            keypair_query,
            socket_query,
            port_query,
        );

        // Spawn search worker
        Self::spawn_search_worker(search_rx_worker, search_tx_result, transport_search);

        Self {
            query_sender: query_tx,
            query_receiver: query_rx,
            online_receiver: online_rx,
            search_sender: search_tx,
            search_receiver: search_rx,
            transport,
            last_handle_proof,
            last_identity_seed,
            socket,
            port,
        }
    }

    #[cfg(target_os = "android")]
    fn new_internal(device_keypair: Keypair) -> Self {
        // Create all channels
        let (query_tx, query_rx_worker) = channel::<QueryRequest>();
        let (query_tx_result, query_rx) = channel::<QueryResult>();
        let (online_tx, online_rx) = channel::<bool>();
        let (search_tx, search_rx_worker) = channel::<String>();
        let (search_tx_result, search_rx) = channel::<SearchResult>();
        // Shared state
        let transport = Arc::new(Mutex::new(None::<Arc<Mutex<PeerStore>>>));
        let last_handle_proof = Arc::new(Mutex::new(None::<[u8; 32]>));
        let last_identity_seed = Arc::new(Mutex::new(None::<[u8; 32]>));

        // Bind UDP socket - tries 4383 → 3546 → ephemeral
        let (initial_socket, initial_port) = bind_photon_socket();
        crate::logf!("Network: Using port {} for all traffic", initial_port);
        let socket = Arc::new(Mutex::new(Arc::new(initial_socket)));
        let port = Arc::new(Mutex::new(initial_port));

        // Clone for workers
        let transport_query = transport.clone();
        let transport_search = transport.clone();
        let handle_proof_store = last_handle_proof.clone();
        let identity_seed_store = last_identity_seed.clone();
        let keypair_query = device_keypair.clone();
        let socket_query = socket.clone();
        let port_query = port.clone();

        // Spawn connectivity monitoring thread (simplified for Android)
        Self::spawn_connectivity_worker_android(online_tx);

        // Spawn attestation worker
        Self::spawn_query_worker(
            query_rx_worker,
            query_tx_result,
            transport_query,
            handle_proof_store,
            identity_seed_store,
            keypair_query,
            socket_query,
            port_query,
        );

        // Spawn search worker
        Self::spawn_search_worker(search_rx_worker, search_tx_result, transport_search);

        Self {
            query_sender: query_tx,
            query_receiver: query_rx,
            online_receiver: online_rx,
            search_sender: search_tx,
            search_receiver: search_rx,
            transport,
            last_handle_proof,
            last_identity_seed,
            socket,
            port,
        }
    }

    /// Spawn connectivity monitoring thread (desktop - with if-watch)
    /// ferros: the LAN is the network; there is no fgtw.org to ask whether we are online, so online it is.
    #[cfg(target_os = "ferros")]
    fn spawn_connectivity_worker(online_tx: Sender<bool>, _event_proxy: Option<Arc<dyn WakeSender<PhotonEvent>>>) {
        crate::log_err!(online_tx.send(true), "Connectivity: online flag to the network client");
    }

    #[cfg(not(any(target_os = "android", target_os = "ferros")))]
    fn spawn_connectivity_worker(
        online_tx: Sender<bool>,
        event_proxy: Option<Arc<dyn WakeSender<PhotonEvent>>>,
    ) {
        thread::spawn(move || {
            use std::sync::mpsc::channel as std_channel;

            let client = reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .ok();

            // Channel for network change notifications
            let (net_change_tx, net_change_rx) = std_channel::<()>();
            // The relay pipe going up or down is the other edge fgtw.org's reachability changes on (wfd::set_relay_reachable fires this).
            crate::network::wfd::set_reachability_waker(net_change_tx.clone());

            // Spawn async network watcher
            {
                let net_change_tx_clone = net_change_tx.clone();
                let mover_wake = event_proxy.clone();
                thread::spawn(move || {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build();

                    if let Ok(rt) = rt {
                        rt.block_on(async {
                            use futures::StreamExt;
                            use if_watch::tokio::IfWatcher;

                            // This machine's IPv4 interface addresses: when they change it has moved to another network, the edge a laptop's LAN beacon goes again on (2026-11-26: Nick's MacBook came home and said nothing, so the desktop beside it never learned it was there; only Android ever raised this edge).
                            let v4_now = || {
                                let mut s: Vec<std::net::IpAddr> = crate::network::udp::own_interface_addrs().into_iter().map(|a| a.ip).filter(|ip| ip.is_ipv4()).collect();
                                s.sort();
                                s
                            };
                            let mut v4_seen = v4_now();
                            if let Ok(mut watcher) = IfWatcher::new() {
                                loop {
                                    if watcher.next().await.is_none() {
                                        break;
                                    }
                                    let v4 = v4_now();
                                    if v4 != v4_seen {
                                        crate::logf!("NET: this machine's IPv4 addresses changed ({} → {}) — a network move", v4_seen.len(), v4.len());
                                        v4_seen = v4;
                                        crate::network::traverse::note_network_moved();
                                        if let Some(p) = mover_wake.as_ref() {
                                            crate::log_err!(p.send(PhotonEvent::NetworkUpdate), "NET: wake the UI for the network move");
                                        }
                                    }
                                    if !crate::log_err!(net_change_tx_clone.send(()), "Connectivity: network-change wake") {
                                        break;
                                    }
                                }
                            }
                        });
                    }
                });
            }

            let mut prev_online = false;
            let mut first_check = true;

            let check_connectivity = |client: &Option<reqwest::blocking::Client>| -> bool {
                client
                    .as_ref()
                    .and_then(|c| c.get(crate::network::http::SEED_STATUS).send().ok())
                    .map(|r| r.status().is_success())
                    .unwrap_or(false)
            };

            loop {
                let online = check_connectivity(&client);

                if first_check || online != prev_online {
                    crate::logf!(
                        "Connectivity: FGTW {} (GET /status)",
                        if online { "ONLINE" } else { "offline" }
                    );
                    crate::network::fgtw::fleet::set_seed_up(online);
                    // Our own connectivity edge: every express relay park taken while we were the one offline is lifted.
                    if online {
                        crate::wave::express_unpark_all();
                    }
                    crate::log_err!(online_tx.send(online), "Connectivity: online flag to the network client");
                    if let Some(ref proxy) = event_proxy {
                        crate::log_err!(proxy.send(PhotonEvent::ConnectivityChanged(online)), "Connectivity: wake the UI");
                    }
                    prev_online = online;
                    first_check = false;
                }

                // EDGES, NOT A POLL (Nick 2026-11-07, "no timer unless proof"): the next check waits for an interface change or the relay pipe going up or down — a GET to fgtw.org every 30 s said nothing those edges do not.
                if net_change_rx.recv().is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(500)); // Stabilization delay
            }
        });
    }

    /// Spawn connectivity monitoring thread (Android - simple polling)
    #[cfg(target_os = "android")]
    fn spawn_connectivity_worker_android(online_tx: Sender<bool>) {
        thread::spawn(move || {
            // The check runs on edges: the system's network change and the relay pipe going up or down (wfd::wake_connectivity_check / set_relay_reachable).
            let (wake_tx, wake_rx) = channel::<()>();
            crate::network::wfd::set_reachability_waker(wake_tx);
            let client = match reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
            {
                Ok(c) => Some(c),
                Err(e) => {
                    crate::logf!("Network: Failed to create HTTP client: {}", e);
                    None
                }
            };

            let mut prev_online = false;
            let mut first_check = true;

            loop {
                let online = match &client {
                    Some(c) => match c.get(crate::network::http::SEED_STATUS).send() {
                        Ok(r) => {
                            let success = r.status().is_success();
                            if first_check {
                                crate::logf!(
                                    "Network: FGTW status check: {} ({})",
                                    r.status(),
                                    if success { "online" } else { "offline" }
                                );
                            }
                            success
                        }
                        Err(e) => {
                            if first_check || prev_online {
                                crate::logf!("Network: FGTW status check failed: {}", e);
                            }
                            false
                        }
                    },
                    None => false,
                };

                if first_check || online != prev_online {
                    crate::network::fgtw::fleet::set_seed_up(online);
                    // Our own connectivity edge: every express relay park taken while we were the one offline is lifted.
                    if online {
                        crate::wave::express_unpark_all();
                    }
                    crate::log_err!(online_tx.send(online), "Connectivity: online flag to the network client");
                    prev_online = online;
                    first_check = false;
                }

                // EDGES, NOT A POLL (Nick 2026-11-07): the next check waits for a network change or the relay pipe's flip.
                if wake_rx.recv().is_err() {
                    break;
                }
            }
        });
    }

    /// Spawn attestation query worker
    fn spawn_query_worker(
        rx: Receiver<QueryRequest>,
        tx: Sender<QueryResult>,
        transport: Arc<Mutex<Option<Arc<Mutex<PeerStore>>>>>,
        handle_proof_store: Arc<Mutex<Option<[u8; 32]>>>,
        identity_seed_store: Arc<Mutex<Option<[u8; 32]>>>,
        keypair: Keypair,
        _socket: Arc<Mutex<Arc<UdpSocket>>>,
        port: Arc<Mutex<u16>>,
    ) {
        thread::spawn(move || {
            crate::log("Network: Query worker initialized");

            while let Ok(req) = rx.recv() {
                // Probe: classify the handle against the network and report the branch — no announce. Computes the roots (the ~1s proof) once; the UI hands them back on the chosen follow-up so the proof is never paid twice.
                if let QueryRequest::Probe(handle) = &req {
                    let identity_seed = crate::storage::contacts::derive_identity_seed(handle);
                    set_attest_stage(attest_stage::PROVING);
                    // The vault key root is the same memory-hard stretch over a different input, and the attest needs both: it runs beside the proof on a core of its own, so the two cost one wait, not two.
                    // Its result stays in storage's cache for the attest that follows; a refused handle's is forgotten below.
                    let root_warm = thread::spawn(move || {
                        crate::storage::vault_key_root(&identity_seed);
                    });
                    let handle_proof = timed_handle_proof(handle); // ~1s
                    crate::log_err!(root_warm.join().map_err(|_| "the worker panicked"), "the vault key root beside the proof");
                    let session = tohu::SessionIdentity {
                        identity_seed,
                        vault_seed: identity_seed,
                        handle_proof,
                    };
                    // ONE IDENTITY PER DEVICE (docs/lifecycle.md D2), gated HERE — after the proof, before the network. The old gate sat in submit_handle and compared the CHEAP party id, which made the marker a fast offline handle oracle (2026-08-23 ticket); the owner's right handle pays nothing extra because the proof above was already needed to resume.
                    if crate::storage::device_binding::busy_for(
                        &handle_proof,
                        &crate::crypto::clutch::identity_party_id(&identity_seed),
                    ) {
                        crate::log("attest: DEVICE BUSY — this device is bound to another identity; refused post-proof");
                        crate::storage::forget_vault_key_root();
                        crate::log_err!(tx.send(QueryResult::Probe {
                            outcome: ProbeOutcome::DeviceBusy,
                            session,
                        }), "attest: probe result to the UI");
                        continue;
                    }
                    // THE ATTEST VERDICT is fgtw's one pure function (fgtw::attest), so Photon and ferros's bare-metal client decide identically from the same evidence. Photon hands it the seed's answer alone for now — no held or peer chains — which is exactly the decision this probe made by hand before.
                    // THE VAULT'S CHAIN FIRST (2026-11-02): what this device holds is folded before anyone asks the seed, so a seed that cannot be reached is a mirror that is down, not a gate on the attest.
                    set_attest_stage(attest_stage::CHECKING);
                    crate::network::fgtw::fleet::hold_vault_chain(&identity_seed, &handle_proof, keypair.secret.as_bytes());
                    let me = keypair.public.to_bytes();
                    // THE DEVICE'S OWN WORD FIRST (Nick 2026-11-09: "No reliance on fgtw.org whatsoever"): a vault chain that lists this device is Member, so fgtw.org is never asked and an offline phone attests as fast as an online one.
                    if crate::network::fgtw::fleet::held_lists(&handle_proof, &me) {
                        crate::log("Network: probe → Member (this device's own vault chain lists it; fgtw.org not asked)");
                        crate::log_err!(tx.send(QueryResult::Probe { outcome: ProbeOutcome::Member, session }), "attest: probe result to the UI");
                        continue;
                    }
                    // A desktop running as its retired machine key whose papers key is the member (root_conversion::move_onto_member_papers): the vault moves onto the papers and the image starts again there, the session kept so it resumes without the handle; no verdict goes to the screen, which the restart replaces.
                    #[cfg(any(target_os = "linux", target_os = "windows"))]
                    {
                        let moved = |chain: &crate::network::fgtw::fleet::MembershipBlob| {
                            if !crate::ui::photon_app::root_conversion::move_onto_member_papers(chain, &identity_seed) {
                                return false;
                            }
                            crate::log_err!(tohu::set_session(&session), "keeping the session across the move onto the papers");
                            true
                        };
                        if crate::network::fgtw::fleet::held_chain(&handle_proof).is_some_and(|c| moved(&c)) {
                            continue;
                        }
                    }
                    // THE LINK FIRST (owner 2026-11-29: "Joins should work without the internet and on LAN as well"): every device on this link is asked for this handle's fleet while fgtw.org is, and a device of it that answers is the look-up's answer when fgtw.org has no chain to give (offline, or a fleet it never heard of).
                    // A question that rings nobody: a device of the fleet answers with its beacon and shows nothing (LanFleetAsked); the person's yes still gates everything the join sends.
                    let lan_since = std::time::Instant::now();
                    if let Ok(frame) = crate::network::fgtw::protocol::build_fleet_req_vsf(&handle_proof, &me, keypair.secret.as_bytes()) {
                        crate::network::status::lan_fleet_ask(&frame);
                    }
                    set_attest_stage(attest_stage::ASKING_SEED);
                    let fetched = crate::network::fgtw::fleet::fetch(&handle_proof);
                    // No chain from fgtw.org: the link decides, its window run out even when fgtw.org said "no fleet", so a fleet that lives only on this link is joined, never shadowed by a second genesis.
                    if !matches!(fetched, Ok(Some(_))) {
                        if let Some(dev) = crate::network::status::lan_fleet_heard(&handle_proof, &me, lan_since, lan_since + LAN_LOOK) {
                            crate::logf!("Network: probe \u{2192} JoinOurs (device {} of this handle answered on this link; fgtw.org {})", crate::fp(&dev), if fetched.is_err() { "unreachable" } else { "has no chain" });
                            crate::log_err!(tx.send(QueryResult::Probe { outcome: ProbeOutcome::JoinOurs, session }), "attest: probe result to the UI");
                            continue;
                        }
                    }
                    let seed = match &fetched {
                        Ok(None) => fgtw::attest::SeedAnswer::NotFound,
                        Ok(Some(blob)) => fgtw::attest::SeedAnswer::Chain(blob),
                        Err(_) => fgtw::attest::SeedAnswer::Unreachable,
                    };
                    #[allow(unused_mut)]
                    let mut outcome = match fgtw::attest::attest_verdict(&handle_proof, &me, None, &[], seed) {
                        fgtw::attest::AttestVerdict::Fresh => ProbeOutcome::Fresh,
                        fgtw::attest::AttestVerdict::Member => ProbeOutcome::Member,
                        // The chain sits at the slot we queried → ours to attest/join (actual enrolment still needs a sponsor).
                        fgtw::attest::AttestVerdict::JoinOurs => ProbeOutcome::JoinOurs,
                        // Genesis handle_proof ≠ the slot we fetched by — a relay served a chain from a different slot (anomaly), not a normal "someone else holds this handle".
                        fgtw::attest::AttestVerdict::WrongFleet => ProbeOutcome::Taken,
                        // An unfoldable chain is indeterminate (corrupt / partial / KV read-lag): surface an error and let the next cycle retry, never brand the handle taken.
                        fgtw::attest::AttestVerdict::Unverifiable(fold_err) => {
                            crate::logf!("Network: probe fold failed (indeterminate, not taken): {}", format!("{:?}", fold_err));
                            crate::log_err!(tx.send(QueryResult::Error(format!("chain unverifiable: {fold_err:?}"))), "attest: probe error to the UI");
                            continue;
                        }
                        // Network unreachable — can't classify, and claiming needs the network anyway. The fleet client's message is already short and plain (e.g. "No connection to FGTW"), surfaced verbatim.
                        fgtw::attest::AttestVerdict::Unreachable => {
                            let e = fetched.err().unwrap_or_default();
                            crate::logf!("Network: probe fetch failed: {}", e);
                            crate::log_err!(tx.send(QueryResult::Error(e)), "attest: probe error to the UI");
                            continue;
                        }
                    };
                    // The same desktop move from fgtw.org's copy of the chain, when this device held none.
                    #[cfg(any(target_os = "linux", target_os = "windows"))]
                    if outcome == ProbeOutcome::JoinOurs {
                        if let Ok(Some(blob)) = &fetched {
                            if crate::ui::photon_app::root_conversion::move_onto_member_papers(blob, &identity_seed) {
                                crate::log_err!(tohu::set_session(&session), "keeping the session across the move onto the papers");
                                continue;
                            }
                        }
                    }
                    // A reinstalled phone whose fleet member is its own legacy key: the old key sponsors this one, and the attest proceeds as a member (fleet.rs self_sponsor_from_legacy_root).
                    #[cfg(target_os = "android")]
                    if outcome == ProbeOutcome::JoinOurs {
                        if let Ok(Some(blob)) = &fetched {
                            if crate::network::fgtw::fleet::self_sponsor_from_legacy_root(&handle_proof, &identity_seed, blob, &keypair) {
                                outcome = ProbeOutcome::Member;
                            }
                        }
                    }
                    crate::logf!("Network: probe → {}", format!("{:?}", outcome));
                    crate::log_err!(tx.send(QueryResult::Probe { outcome, session }), "attest: probe result to the UI");
                    continue;
                }

                // Resolve the session roots.
                // First attest is the one moment the handle string exists: derive the three roots (the ~1s spaghettify happens here, once), persist them so a later resume skips both the string and the recompute, then let the string drop.
                // Resume hands the cached roots straight in — no string, no proof recompute.
                let (identity_seed, vault_seed, handle_proof, persist_session) = match req {
                    QueryRequest::FirstAttest(handle) => {
                        let identity_seed = crate::storage::contacts::derive_identity_seed(&handle);
                        set_attest_stage(attest_stage::PROVING);
                        let handle_proof = timed_handle_proof(&handle); // ~1s
                        // The capsule's vault_seed slot carries the VAULT KEY ROOT (storage::vault_key_root, 2026-12-01): the stretch runs here once, a resume reads the slot.
                        let vault_seed = crate::storage::vault_key_root(&identity_seed);
                        // Defer persistence until FGTW confirms ownership (below) — a rejected attest must NOT leave session roots that would auto-resume into the same rejection next launch.
                        (identity_seed, vault_seed, handle_proof, true)
                    }
                    QueryRequest::FirstAttestWithRoots(s) => {
                        // Caller-derived roots (the JOIN flow), first-attest persistence semantics; the root computed from them when the flow handed the seed in the slot.
                        (s.identity_seed, crate::storage::session_key_root(&s), s.handle_proof, true)
                    }
                    QueryRequest::Resume(s) => {
                        let root = crate::storage::session_key_root(&s);
                        // A capsule from before the root was kept there is rewritten with it, so the next launch skips the stretch (storage::session_key_root says until when this runs).
                        if root != s.vault_seed {
                            match tohu::set_session(&tohu::SessionIdentity { identity_seed: s.identity_seed, vault_seed: root, handle_proof: s.handle_proof }) {
                                Ok(()) => crate::log("Network: the session capsule now carries the vault key root"),
                                Err(e) => crate::logf!("Network: the session capsule could not take the vault key root ({}); computed again next launch", e),
                            }
                        }
                        (s.identity_seed, root, s.handle_proof, false)
                    }
                    // Handled above with an early `continue` — never reaches here.
                    QueryRequest::Probe(_) => {
                        unreachable!("Probe is intercepted before roots resolution")
                    }
                };
                // The vault's chain into the held set before the seed is asked (a resume after a reboot has not loaded it yet): membership can then be proven with no network at all.
                set_attest_stage(attest_stage::CHECKING);
                crate::network::fgtw::fleet::hold_vault_chain(&identity_seed, &handle_proof, keypair.secret.as_bytes());
                crate::log("Network: Querying handle...");

                // Get current port for FGTW query (always PHOTON_PORT now)
                let current_port = *port.lock().unwrap();

                // Wait for transport
                let transport_arc = loop {
                    let guard = transport.lock().unwrap();
                    if let Some(t) = &*guard {
                        break t.clone();
                    }
                    drop(guard);
                    thread::sleep(Duration::from_millis(100));
                };

                // A device its own vault vouches for opens without fgtw.org (Nick 2026-11-09: "No reliance on fgtw.org whatsoever"): the announce, and the worker's lockout refusal it carries, run after the session is open (announce_after_open).
                let local_member = crate::network::fgtw::fleet::held_lists(&handle_proof, &keypair.public.to_bytes());
                if !local_member {
                    set_attest_stage(attest_stage::ASKING_SEED);
                }
                let result = if local_member {
                    crate::log("Network: this device's own vault chain lists it — opening now, fgtw.org after");
                    crate::network::fgtw::bootstrap::BootstrapResult { peers: Vec::new(), error: None, observed_addr: None, identity_count: 0 }
                } else {
                    crate::network::http::runtime().block_on(load_bootstrap_peers(&keypair, handle_proof, current_port, &identity_seed))
                };

                // Add peers to store (skip our own device)
                let our_pubkey = keypair.public.as_bytes();
                let other_peers: Vec<_> = result
                    .peers
                    .iter()
                    .filter(|p| &p.device_pubkey.key != our_pubkey)
                    .cloned()
                    .collect();
                if !other_peers.is_empty() {
                    let peer_store = transport_arc.clone();
                    let mut store = peer_store.lock().unwrap();
                    for peer in &other_peers {
                        store.add_peer(peer.clone());
                    }
                    crate::logf!("Network: Added {} peer(s) to store", other_peers.len());
                }

                // Check result
                // What a local member hands to the work after the session opens: the contacts for the backup and the fleet key that seals it.
                let mut after_open: Option<(Vec<crate::types::Contact>, Option<[u8; 32]>)> = None;
                let query_result = if let Some(error) = result.error {
                    crate::logf!("Network: ERROR - {}", error);
                    // The worker refused the announce because this device is fleet-locked — a terminal brick, not a retryable error (reason_error tags it with a stable `device_locked` prefix).
                    if error.starts_with("device_locked") {
                        QueryResult::Locked
                    } else {
                        QueryResult::Error(error)
                    }
                } else {
                    // Reaching here means the announce did NOT error, and the announce is membership-gated: `ensure_member` already proved this device folds into the fleet chain (bootstrap.rs load_bootstrap_peers_inner). Announce success ⇒ ours.
                    //
                    // The old "taken" verdict was inferred from the UNVERIFIED announce peer echo (a non-empty list not echoing our record), which is a false positive: the echo is not a fold-verified chain, and a device can be a proven member while absent from a given peer-list snapshot (KV lag, list paging, add ordering). A false "taken" then made the consumer clear the session. That inference is deleted.
                    //
                    // "Taken" now comes ONLY from a fold-verified chain naming a DIFFERENT identity, computed exactly like the probe: fetch → fold. Since ensure_member just proved membership, this normally confirms ours; a fold/parse/transport error is INDETERMINATE → QueryResult::Error, NEVER taken, never clear the session.
                    // A resume asks again at the next announce; a first attest surfaces the error on the launch screen for a manual re-submit (there is no auto-retry loop for FirstAttest).
                    let me = keypair.public.to_bytes();
                    // The vault's own chain already proved this device a member at this slot; the seed's copy is asked only when it did not.
                    let verdict = if local_member { Ok(true) } else { match crate::network::fgtw::fleet::fetch(&handle_proof) {
                        // No chain despite a successful membership-gated announce: treat as ours (indeterminate the other way — we were just admitted). Proceed to load.
                        Ok(None) => Ok(true),
                        Ok(Some(blob)) => match blob.fold() {
                            Ok(members) => {
                                if members.contains(&me) {
                                    Ok(true) // fold-proven member — ours
                                } else if blob.genesis_handle_proof() == Some(handle_proof) {
                                    Ok(true) // chain sits at our handle_proof slot, this device not yet enrolled — still ours to attest (identity is handle-derived, so slot match is the honest signal, not ownership; see docs/fleet-identity-remediation.md)
                                } else {
                                    Ok(false) // genesis handle_proof ≠ our slot — a relay served a chain from a different slot (anomaly)
                                }
                            }
                            // An EMPTY chain (zero ops) is "no one holds this handle", not corruption — same as Ok(None): we were just admitted, ours.
                            Err(crate::network::fgtw::fleet::FoldError::Empty) => Ok(true),
                            Err(fold_err) => {
                                // Dev-log the raw body so a Cloudflare KV read-lag serving a pre-wipe chain is visible (gated to the development feature).
                                #[cfg(feature = "development")]
                                crate::logf!(
                                    "Network: attest verdict fold failed (indeterminate): {}",
                                    format!("{:?}", fold_err)
                                );
                                Err(format!("chain unverifiable: {fold_err:?}"))
                            }
                        },
                        Err(e) => Err(e),
                    } };

                    let is_ours = match verdict {
                        Ok(ours) => ours,
                        Err(e) => {
                            // Indeterminate — never taken, never clear the session; retry next cycle.
                            crate::logf!(
                                "Network: attest verdict indeterminate (keeping session): {}",
                                e
                            );
                            crate::log_err!(tx.send(QueryResult::Error(e)), "attest: verdict error to the UI");
                            continue;
                        }
                    };

                    if is_ours {
                        *handle_proof_store.lock().unwrap() = Some(handle_proof);
                        *identity_seed_store.lock().unwrap() = Some(identity_seed);
                        crate::log("Network: Handle registered to this device");

                        // Ownership confirmed — now it is safe to remember the session roots for resume.
                        // A persist failure must be LOUD: it was silently swallowed here while Android's tohu dirs were unwired, so attest "succeeded" with no session anywhere — avatar picker dead, broadcast empty, every restart back on the attest screen.
                        if persist_session {
                            if let Err(e) = tohu::set_session(&tohu::SessionIdentity {
                                identity_seed,
                                vault_seed,
                                handle_proof,
                            }) {
                                crate::logf!("Network: session persist FAILED (resume will not survive restart): {}", e);
                            }
                        }

                        // === Load all data in background (proof → network → disk → cloud) ===
                        let device_secret_bytes = *keypair.secret.as_bytes();

                        // Initialize FlatStorage for this session. A bare `return` here would silently strand the UI on the Attesting spinner because the result channel never gets a verdict — the worker has already proven FGTW says the handle is ours, but with no local vault we can't reach Ready. Surface the failure as a QueryResult::Error so the Launch screen flips to its error state and the user sees what happened. open_session_vault, NEVER a bare constructor: on a resume the UI thread already holds this vault's engine and is writing to it (CLUTCH chains, avatars, presence state). A second independent engine here is two in-RAM states racing one file — the exact corruption that bricks a live vault ("seal verification failed" on every open after the stale engine's commit).
                        set_attest_stage(attest_stage::OPENING);
                        let storage = match crate::storage::open_session_vault(
                            identity_seed,
                            vault_seed,
                            device_secret_bytes,
                        ) {
                            Ok(s) => s,
                            Err(e) => {
                                let msg = format!("storage init failed: {}", e);
                                crate::logf!("Network: {}", msg);
                                crate::log_err!(tx.send(QueryResult::Error(msg)), "attest: storage error to the UI");
                                return;
                            }
                        };
                        let vault_degraded = storage.degraded();

                        // Load contacts from disk
                        set_attest_stage(attest_stage::LOADING);
                        crate::log("Network: Loading contacts from disk...");
                        let mut contacts = crate::storage::contacts::load_all_contacts(&storage);

                        // Load per-contact ceremony state (conversations load after the cloud merge, so cloud-only contacts get theirs too)
                        for contact in &mut contacts {
                            // Load CLUTCH state if ceremony incomplete
                            if contact.clutch_state != crate::types::ClutchState::Complete {
                                if let Ok(Some(state)) = crate::storage::contacts::load_clutch_slots(
                                    &contact.handle_hash,
                                    &storage,
                                ) {
                                    contact.clutch_slots = state.slots;
                                    contact.offer_provenances = state.offer_provenances;
                                    contact.ceremony_id = state.ceremony_id;
                                }
                                if let Ok(Some(keypairs)) =
                                    crate::storage::contacts::load_clutch_keypairs(
                                        &contact.handle_hash,
                                        &storage,
                                    )
                                {
                                    contact.clutch_our_keypairs = Some(keypairs);
                                    if contact.clutch_slots.is_empty() {
                                        contact.init_clutch_slots(identity_seed);
                                    }
                                    // Store local offer in local slot if not already present
                                    if let Some(ref kp) = contact.clutch_our_keypairs {
                                        use crate::crypto::clutch::ClutchOfferPayload;
                                        let our_offer = ClutchOfferPayload::from_keypairs(kp);
                                        if let Some(local_slot) =
                                            contact.get_slot_mut(&identity_seed)
                                        {
                                            if local_slot.offer.is_none() {
                                                local_slot.offer = Some(our_offer);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        crate::logf!("Network: Loaded {} contacts", contacts.len());

                        // Load friendship chains from disk (by friendship_id stored in each contact)
                        crate::log("Network: Loading friendship chains...");
                        let friendship_ids: Vec<crate::types::FriendshipId> =
                            contacts.iter().filter_map(|c| c.friendship_id).collect();
                        let mut friendships = crate::storage::friendship::load_all_friendships(
                            &friendship_ids,
                            &storage,
                        );
                        // BONDS (docs/conversations.md §7): every friend's bond loads beside its conversation's chains, by the id both parties derive.
                        friendships.extend(crate::storage::friendship::load_bonds(&contacts, &crate::crypto::clutch::identity_party_id(&identity_seed), &storage));
                        crate::logf!("Network: Loaded {} friendships", friendships.len());

                        // Load local avatar
                        let avatar_pixels =
                            crate::avatar::load_avatar_from_seed(&identity_seed, &storage)
                                .map(|(_, p)| p);

                        // Cloud contact BACKUP (download + merge). Addressed and sealed under the FLEET key, so one blob serves every device — that is what makes it a restore path rather than a per-device cache. Live cross-device contact state travels on the roster (a CRDT with a clock and tombstones); this is the cold copy.
                        // No fleet key yet (pre-join, or the fan-out hasn't landed) → SKIP the whole exchange. Falling back to a device-bound derivation would write a blob only this device could ever read, which is the v0 bug.
                        let mut fleet_key: Option<[u8; 32]> = storage
                            .read_addr(&crate::storage::vault_key("fleet_key", &identity_seed))
                            .ok()
                            .flatten()
                            .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok());
                        // No local key = a wiped (or fresh-on-this-machine) vault. Recover from the FAN-OUT with the ira keypair + identity seed — no live sibling, no ceremony, no side channel (docs/fleet-key.md): the ira re-derives from the machine oracle, so a wiped device opens its own wrap by construction. This is what makes contacts/avatar restore work with every other device off.
                        if fleet_key.is_none() {
                            if let Ok(Some(k)) = crate::network::fgtw::fleet::recover_fleet_key_held(
                                &handle_proof,
                                &keypair,
                                &identity_seed,
                            ) {
                                crate::log("RECOVERY: fleet key recovered from the fan-out (ira wrap — no sibling needed)");
                                crate::log_err!(crate::network::fgtw::alias::replace_fleet_key(&storage, &identity_seed, &k), "RECOVERY: recovered fleet key write");
                                fleet_key = Some(k);
                            }
                        }

                        // What the cloud already holds, kept so the upload below can tell a real change from a no-op. The blob's BYTES can't answer that — encrypt_bytes draws a fresh random nonce per wave, so re-encrypting identical contacts yields different ciphertext every time. Compare the decoded CONTENT instead.
                        let mut cloud_had: Option<Vec<crate::storage::cloud::CloudContact>> = None;
                        // The booted ledger: the cloud backup is a plain list with no tombstones, so a contact we booted must be refused here or the merge re-adds it on every device that attests.
                        let booted = crate::storage::booted::load_booted(&storage).unwrap_or_else(|e| {
                            crate::logf!("BOOT: booted ledger unreadable — starting empty: {}", e);
                            Vec::new()
                        });
                        if fleet_key.is_none() {
                            crate::log(
                                "Cloud: no fleet key yet — skipping the contacts backup this round",
                            );
                        }
                        // A local member does not wait on the backup: its vault is the authority, and the backup is refreshed after the session opens (after_open).
                        if let Some(Ok(Some(cloud_contacts))) = fleet_key.filter(|_| !local_member).map(|fk| {
                            crate::log("Network: Syncing with cloud...");
                            crate::storage::cloud::load_contacts_from_cloud(&identity_seed, &fk)
                        }) {
                            cloud_had = Some(cloud_contacts.clone());
                            // Merge cloud contacts we don't have locally
                            for cc in cloud_contacts {
                                let exists =
                                    contacts.iter().any(|c| c.handle_proof == cc.handle_proof);
                                if !exists && booted.iter().any(|b| b.handle_proof == cc.handle_proof) {
                                    crate::logf!("BOOT: cloud backup still lists booted contact {} — not restored", crate::fp(&cc.handle_proof));
                                    continue;
                                }
                                if !exists {
                                    let mut contact = cc.to_contact();
                                    // A cloud-restored stub is the LEAST authoritative copy there is: stamp it older than any roster entry, so a boot or edit recorded in the roster always outranks it. from_pin stamps "now", which let a stale backup re-publish a booted contact fleet-wide.
                                    contact.roster_updated = 0;
                                    // Load CLUTCH state for cloud contact too
                                    if contact.clutch_state != crate::types::ClutchState::Complete {
                                        if let Ok(Some(state)) =
                                            crate::storage::contacts::load_clutch_slots(
                                                &contact.handle_hash,
                                                &storage,
                                            )
                                        {
                                            contact.clutch_slots = state.slots;
                                            contact.offer_provenances = state.offer_provenances;
                                            contact.ceremony_id = state.ceremony_id;
                                        }
                                    }
                                    // Save to local storage
                                    crate::log_err!(crate::storage::contacts::save_contact(&contact, &storage), "Cloud: restored contact save");
                                    contacts.push(contact);
                                }
                            }
                        }

                        // Upload ONLY when our local set actually differs from what the cloud already holds.
                        // The old condition was `!contacts.is_empty()`, which is true on essentially every attest — so every single attest re-uploaded a byte-identical set. Observed 2026-07-29: downloaded 1945 bytes / 9 contacts, then re-uploaded 1945 bytes / 9 contacts ONE MILLISECOND later, and that no-op write blocked attestation for 7.3s on a 202 KB/s uplink. It is invisible on fibre and brutal on hotel wifi.
                        // Compare decoded content, not ciphertext (random nonce per encrypt — see above). Order-independent: the merge above appends cloud-only rows, so a set that matches can still be permuted.
                        let ours: Vec<crate::storage::cloud::CloudContact> = contacts
                            .iter()
                            .map(crate::storage::cloud::CloudContact::from)
                            .collect();
                        let unchanged = cloud_had.as_ref().is_some_and(|had| {
                            had.len() == ours.len()
                                && ours.iter().all(|o| had.iter().any(|h| h == o))
                        });
                        if let Some(fk) = fleet_key.filter(|_| !local_member) {
                            if !contacts.is_empty() && !unchanged {
                                crate::log_err!(crate::storage::cloud::sync_contacts_to_cloud(
                                    &contacts,
                                    &identity_seed,
                                    &fk,
                                    &keypair,
                                    &handle_proof,
                                ), "Cloud: contacts backup upload");
                            } else if unchanged {
                                crate::logf!(
                                    "Cloud: {} contacts unchanged — skipping upload",
                                    ours.len()
                                );
                            }
                        }
                        if local_member {
                            after_open = Some((contacts.clone(), fleet_key));
                        }
                        // Conversations, one per contact row: messages plus the durable bits (unread, history cursor), keyed by the participant set so every device derives the same table.
                        let our_pid = crate::crypto::clutch::identity_party_id(&identity_seed);
                        let mut conversations: Vec<crate::types::Conversation> = Vec::new();
                        // A RESUME reads no rows here: the UI already went to Ready on its own summaries and its rows worker is reading every stored row (rows_load.rs), so a second full read would only double the vault work and be discarded. A conversation only this load knows (a contact the cloud merge added) comes over with its durable state and rows_pending, and the UI hands it to the rows worker. A first attest, whose screen waits on this load, reads the rows here as before.
                        let rows_now = persist_session;
                        for contact in &contacts {
                            let mut conv = contact.conversation(&our_pid);
                            if conversations.iter().any(|v| v.id() == conv.id()) {
                                continue;
                            }
                            crate::storage::contacts::load_conversation_state(
                                &mut conv,
                                &contact.handle_hash,
                                &storage,
                            );
                            if !rows_now {
                                conv.rows_pending = true;
                            } else if let Err(e) =
                                crate::storage::contacts::load_messages(&mut conv, &storage)
                            {
                                crate::logf!(
                                    "Network: Failed to load messages for {}: {}",
                                    crate::fp(&contact.handle_proof).as_str(),
                                    e
                                );
                            }
                            conversations.push(conv);
                            // The bond's hidden conversation: its control rows, for re-ACK durability.
                            if let Some(b) = contact.bond_id(&our_pid) {
                                let mut bc = crate::types::Conversation::new_bond(b, [our_pid, contact.handle_hash]);
                                if !rows_now {
                                    bc.rows_pending = true;
                                } else if let Err(e) = crate::storage::contacts::load_messages(&mut bc, &storage) {
                                    crate::logf!("Network: failed to load bond rows for {}: {}", crate::fp(&contact.handle_proof).as_str(), e);
                                }
                                conversations.push(bc);
                            }
                        }
                        // GROUPS (docs/molecules.md §5): enumerate thru the index — chains and conversations ride the same vectors the UI already adopts, rosters ride beside.
                        let mut groups: Vec<(crate::types::molecule::MoleculeId, crate::types::molecule::Roster, crate::storage::molecule::MoleculeLocal)> = Vec::new();
                        for (gid, roster, chains, conv) in crate::storage::molecule::load_all_molecules(&storage, rows_now) {
                            if let Some(c) = chains {
                                friendships.push((*c.id(), c));
                            }
                            if !conversations.iter().any(|v| v.id() == conv.id()) {
                                conversations.push(conv);
                            }
                            let local = crate::storage::molecule::load_molecule_local(&gid, &storage).unwrap_or_default();
                            groups.push((gid, roster, local));
                        }
                        // OLD-SELF IMPORT — MIGRATION-EXPIRES: 2027-02-01 (Nick 2026-10-27: "that import of old will be english only and version out in 12 versions, no reason to keep old non atoms around in the code"); grep the tag to find every piece.
                        // The old self conversation, when it holds a photon and is no atom yet: the UI founds it in place as one (found_self_atom).
                        // A resume's UI already read it (adopt_old_self_conversation in finish_resume_load).
                        if rows_now {
                            let mut legacy = crate::types::Conversation::new([our_pid]);
                            if !groups.iter().any(|(g, _, _)| g.0 == *legacy.id().as_bytes()) && !conversations.iter().any(|v| v.id() == legacy.id()) {
                                crate::storage::contacts::load_conversation_state(&mut legacy, &our_pid, &storage);
                                if crate::storage::contacts::load_messages(&mut legacy, &storage).is_ok() && legacy.messages.iter().any(|m| !m.is_control()) {
                                    conversations.push(legacy);
                                }
                            }
                        }
                        let bond_offers = crate::storage::molecule::load_all_offers(&storage);
                        crate::log("Network: Background loading complete");

                        QueryResult::Success(Box::new(AttestationData {
                            handle_proof,
                            identity_seed,
                            contacts,
                            conversations,
                            friendships,
                            groups,
                            bond_offers,
                            booted,
                            avatar_pixels,
                            peers: result.peers,
                            observed_addr: result.observed_addr,
                            seed_identity_count: result.identity_count,
                            vault_degraded,
                        }))
                    } else {
                        // Reached only via a FOLD-VERIFIED chain whose genesis identity is NOT ours (see verdict above) — a genuine chain-proven takeover. Dev-log the raw fetch body (hex) so a Cloudflare KV read-lag serving a pre-wipe chain is catchable from the trace.
                        crate::log("Network: Handle is CLAIMED by another device (fold-verified different identity)");
                        #[cfg(feature = "development")]
                        {
                            // Dump the chain's identity binding so a Cloudflare KV read-lag serving a pre-wipe chain is catchable: a stale chain shows the OLD genesis identity and op set even tho the handle was wiped.
                            if let Ok(Some(blob)) =
                                crate::network::fgtw::fleet::fetch(&handle_proof)
                            {
                                let genesis_ident = blob
                                    .ops
                                    .first()
                                    .map(|op| hex::encode(op.identity_pubkey))
                                    .unwrap_or_else(|| "<no ops>".to_string());
                                crate::logf!("Development: attest-taken chain = {} op(s), genesis identity_pubkey = {}", blob.ops.len(), genesis_ident);
                            }
                        }
                        // The `AlreadyAttested` payload is a peer record for the consumer's display.
                        // If the (unverified) peer echo carried one, pass it; if not, the takeover is still chain-proven but we have no concrete peer to show — surface as a (retryable) error rather than fabricate a record or panic on an empty list.
                        match result.peers.first() {
                            Some(peer) => QueryResult::AlreadyAttested(peer.clone()),
                            None => {
                                crate::log(
                                    "Network: chain-proven takeover but no peer record echoed — treating as retryable",
                                );
                                QueryResult::Error(
                                    "handle claimed by another identity (no peer record)"
                                        .to_string(),
                                )
                            }
                        }
                    }
                };

                crate::log_err!(tx.send(query_result), "attest: query result to the UI");

                // The session is open; now fgtw.org, off the attest's path. The announce first: it registers this device's address, hands back peers, and carries the worker's lockout refusal, which ends the session the moment it lands.
                // Then the contacts backup, refreshed only when it differs, after the announce so the worker knows the device (the upload raced it before and was refused "not a registered peer", 2026-11-09).
                if let Some((contacts, fleet_key)) = after_open {
                    let (kp, tx_after, peer_store) = (keypair.clone(), tx.clone(), transport_arc.clone());
                    let spawned = thread::Builder::new().name("attest-after-open".into()).spawn(move || {
                        let result = crate::network::http::runtime().block_on(load_bootstrap_peers(&kp, handle_proof, current_port, &identity_seed));
                        match result.error {
                            Some(e) if e.starts_with("device_locked") => {
                                crate::log("Network: fgtw.org refused this device as fleet-locked — the session ends");
                                crate::log_err!(tx_after.send(QueryResult::Locked), "attest: after-open lockout to the UI");
                                return;
                            }
                            Some(e) => crate::logf!("Network: the after-open announce did not land ({}); the session stays open and peers come from the mesh", e),
                            None => {
                                // Where the seed saw us is the one address a device with no direct peer and no mapped port can learn (2026-12-24, Joshua: every launch resumed from the held session, this answer was logged and dropped, no record of his was ever signed, and nobody could punch toward him, so everything rode the relay).
                                // The tick takes it only when no public address is held, the same as the port mapper's.
                                if let Some(seen) = result.observed_addr {
                                    crate::network::traverse::post_reflexive_seed(seen);
                                }
                                let ours = kp.public.as_bytes();
                                let others: Vec<_> = result.peers.iter().filter(|p| &p.device_pubkey.key != ours).cloned().collect();
                                if !others.is_empty() {
                                    let mut store = peer_store.lock().unwrap();
                                    for peer in &others {
                                        store.add_peer(peer.clone());
                                    }
                                }
                                crate::logf!("Network: announced after open — {} peer(s) from fgtw.org", others.len());
                            }
                        }
                        let Some(fk) = fleet_key else {
                            return;
                        };
                        let ours: Vec<crate::storage::cloud::CloudContact> = contacts.iter().map(crate::storage::cloud::CloudContact::from).collect();
                        let unchanged = matches!(crate::storage::cloud::load_contacts_from_cloud(&identity_seed, &fk), Ok(Some(ref had)) if had.len() == ours.len() && ours.iter().all(|o| had.iter().any(|h| h == o)));
                        if unchanged {
                            crate::logf!("Cloud: {} contacts unchanged — skipping upload", ours.len());
                        } else if !contacts.is_empty() {
                            crate::log_err!(crate::storage::cloud::sync_contacts_to_cloud(&contacts, &identity_seed, &fk, &kp, &handle_proof), "Cloud: contacts backup upload (after open)");
                        }
                    });
                    if let Err(e) = spawned {
                        crate::logf!("Network: the after-open announce could not start ({}); the next attest announces", e);
                    }
                }
            }
        });
    }

    /// Spawn search worker
    fn spawn_search_worker(
        rx: Receiver<String>,
        tx: Sender<SearchResult>,
        transport: Arc<Mutex<Option<Arc<Mutex<PeerStore>>>>>,
    ) {
        thread::spawn(move || {
            crate::log("Network: Search worker initialized");

            while let Ok(handle) = rx.recv() {
                crate::log("Network: Searching for a handle...");

                let handle_proof = Handle::username_to_handle_proof(&handle);

                // Wait for transport
                let transport_arc = loop {
                    let guard = transport.lock().unwrap();
                    if let Some(t) = &*guard {
                        break t.clone();
                    }
                    drop(guard);
                    thread::sleep(Duration::from_millis(100));
                };

                let result = Self::search_with_refresh(&handle, handle_proof, &transport_arc);

                crate::log_err!(tx.send(result), "Network: search result to the UI");
            }
        });
    }

    /// Find a handle: existence and identity from its membership chain (an attested handle has a fleet; garbage does not), addresses from the phonebook.
    /// PEERS FIRST (Nick 2026-11-09: "Peers first, fgtw.org never, unless peers don't answer"): the chain this device already holds answers without a byte on the wire, and the peer store (the gossiped phonebook every sibling and contact keeps) supplies the address.
    /// fgtw.org is asked for the chain only when nothing here holds it: a first claim is first-come and self-signed, so a peer's copy of a chain we have never pinned proves nothing, and the registry's slot is the one record of who claimed the handle first.
    fn search_with_refresh(
        handle: &str,
        handle_proof: [u8; 32],
        peer_store: &Arc<Mutex<PeerStore>>,
    ) -> SearchResult {
        // The signed fold is the AUTHORITY for which device becomes this contact's public_identity, so the chain comes FIRST and the store never chooses the identity device.
        // The old order let the local peer store answer before the chain, so a self-signed-but-non-member gossip row (a device that signed under a SCRAPED handle_proof — which a thief who knows the handle can compute) could seed public_identity.
        let (members, held) = match Self::held_members(&handle_proof) {
            Some(members) => {
                crate::logf!("Network: search answered by the chain this device holds ({} live member(s)); fgtw.org not asked", members.len());
                (members, true)
            }
            None => match crate::network::fgtw::fleet::current_members_full(&handle_proof) {
                Ok((members, _tip, _generation, existed)) => {
                    if !existed {
                        return SearchResult::NotFound;
                    }
                    (members, false)
                }
                Err(e) => {
                    // Chain fetch failed — fall back to the store ONLY if it holds a record, but that record is unverified against the chain, so it's a last-resort routing hint, not an identity claim.
                    // NEVER log the handle string: it derives the identity seed (the honeypot doctrine).
                    crate::logf!("Network: chain fetch failed ({}) — trying local store as an unverified fallback", e);
                    // Nothing held either: the answer is that nobody could be asked, never "not found" (Tara 2026-12-17: a failed connection read as a handle that does not exist).
                    return Self::lookup_in_store(handle, handle_proof, peer_store)
                        .unwrap_or_else(|| SearchResult::Error(e.to_string()));
                }
            },
        };
        if members.is_empty() {
            return SearchResult::NotFound;
        }

        // The address: a fold member's record in the peer store first, the phonebook the mesh gossips.
        let stored = peer_store
            .lock()
            .unwrap()
            .get_devices_for_handle(&handle_proof)
            .into_iter()
            .find(|r| members.contains(r.device_pubkey.as_bytes()));
        if let Some(rec) = stored {
            return SearchResult::Found(FoundPeer {
                handle: HandleText::new(handle),
                handle_proof,
                device_pubkey: rec.device_pubkey.clone(),
                ip: rec.ip,
                local_ip: rec.local_ip,
                lan_port: rec.lan_port(),
            });
        }

        // Found but unaddressed is STILL found: the contact adds as Pending under the relay sentinel, and the discovery pulse resolves it, peers first.
        // A chain fgtw.org just answered means nothing here knew this person, so the registry is asked for an address in the same breath; a held chain leaves it to the pulse.
        let mut ip = crate::network::status::RELAY_ADDR;
        let mut local_ip = None;
        let mut device = members[0];
        for dev in members.iter().filter(|_| !held) {
            let resolved = crate::network::http::runtime()
                .block_on(crate::network::fgtw::phonebook_client::resolve_device_address(dev));
            if let Ok(rec) = resolved {
                if let Some(addr) = crate::network::fgtw::phonebook_client::record_socket_addr(&rec)
                {
                    ip = addr;
                    local_ip = crate::network::fgtw::phonebook_client::record_local_addr(&rec)
                        .map(|s| s.ip());
                    device = *dev;
                    break;
                }
            }
        }
        SearchResult::Found(FoundPeer {
            handle: HandleText::new(handle),
            handle_proof,
            device_pubkey: crate::types::DevicePubkey::from_bytes(device),
            ip,
            local_ip,
            lan_port: crate::PHOTON_PORT, // this path has no record to state one
        })
    }

    /// The live members of the chain this device holds for `handle_proof` (folded, the locked out removed), or None when no chain is held for it or the one held claims a different slot.
    fn held_members(handle_proof: &[u8; 32]) -> Option<Vec<[u8; 32]>> {
        let chain = crate::network::fgtw::fleet::held_chain(handle_proof)?;
        if chain.genesis_handle_proof() != Some(*handle_proof) {
            return None;
        }
        let locked = chain.locked_out().ok()?;
        let members: Vec<[u8; 32]> = chain.fold().ok()?.into_iter().filter(|m| !locked.contains(m)).collect();
        Some(members)
    }

    fn lookup_in_store(
        handle: &str,
        handle_proof: [u8; 32],
        peer_store: &Arc<Mutex<PeerStore>>,
    ) -> Option<SearchResult> {
        let store = peer_store.lock().unwrap();
        let peers = store.get_devices_for_handle(&handle_proof);
        peers.first().map(|peer| {
            SearchResult::Found(FoundPeer {
                handle: HandleText::new(handle),
                handle_proof,
                device_pubkey: peer.device_pubkey.clone(),
                ip: peer.ip,
                local_ip: peer.local_ip,
                lan_port: peer.lan_port(),
            })
        })
    }

    // ===== Public API =====

    /// First attest from a typed handle (non-blocking).
    /// The worker derives + persists the session roots, so subsequent launches use [`query_resume`](Self::query_resume) instead.
    pub fn query(&self, handle: String) {
        crate::log_err!(self.query_sender.send(QueryRequest::FirstAttest(handle)), "Network: attest request to the query worker");
    }

    /// Classify a typed handle without announcing (non-blocking) — drives the attest three-way branch. Returns [`QueryResult::Probe`].
    pub fn probe(&self, handle: String) {
        crate::log_err!(self.query_sender.send(QueryRequest::Probe(handle)), "Network: probe request to the query worker");
    }

    /// First attest with caller-derived roots (non-blocking) — the JOIN flow derives them once up front; this skips the string and the second ~1s proof while keeping first-attest persistence (roots remembered on FGTW confirmation).
    pub fn query_first_attest_with_roots(&self, session: tohu::SessionIdentity) {
        crate::log_err!(self.query_sender.send(QueryRequest::FirstAttestWithRoots(session)), "Network: attest-with-roots request to the query worker");
    }

    /// Resume attestation from the cached session roots (non-blocking) — no handle string, no ~1s proof recompute.
    pub fn query_resume(&self, session: tohu::SessionIdentity) {
        crate::log_err!(self.query_sender.send(QueryRequest::Resume(session)), "Network: resume request to the query worker");
    }

    /// Check if an attestation response is ready (non-blocking)
    pub fn try_recv(&self) -> Option<QueryResult> {
        self.query_receiver.try_recv().ok()
    }

    /// Check if FGTW connectivity status is available (non-blocking)
    pub fn try_recv_online(&self) -> Option<bool> {
        self.online_receiver.try_recv().ok()
    }

    /// Start a handle search (non-blocking)
    pub fn search(&self, handle: String) {
        crate::log_err!(self.search_sender.send(handle), "Network: search request to the search worker");
    }

    /// Check if a search result is ready (non-blocking)
    pub fn try_recv_search(&self) -> Option<SearchResult> {
        self.search_receiver.try_recv().ok()
    }

    /// Cache handle_proof after successful attestation (used for in-session handle searches).
    pub fn set_handle_proof(&self, handle_proof: [u8; 32]) {
        *self.last_handle_proof.lock().unwrap() = Some(handle_proof);
    }

    /// Get stored handle_proof (for computing handle searches)
    pub fn get_handle_proof(&self) -> Option<[u8; 32]> {
        *self.last_handle_proof.lock().unwrap()
    }

    /// Set the FGTW transport (must be called after creating transport)
    pub fn set_transport(&self, t: Arc<Mutex<PeerStore>>) {
        let mut guard = self.transport.lock().unwrap();
        *guard = Some(t);
    }

    /// Get the transport (for peer lookup)
    pub fn get_transport(&self) -> Option<Arc<Mutex<PeerStore>>> {
        self.transport.lock().unwrap().clone()
    }

    /// Get the UDP port we're listening on
    pub fn port(&self) -> u16 {
        *self.port.lock().unwrap()
    }

    /// Get a clone of the UDP socket (for StatusChecker)
    pub fn socket(&self) -> Arc<UdpSocket> {
        self.socket.lock().unwrap().clone()
    }
}

/// Send from our stable IPv6 address, not a temporary (privacy) one: what a peer sees a packet come from becomes our published reflexive address, and a temporary one is gone within the day, which left siblings holding a dead record (2026-11-26).
/// Linux: IPV6_ADDR_PREFERENCES with IPV6_PREFER_SRC_PUBLIC; macOS: IPV6_PREFER_TEMPADDR off (63 in the BSD in6.h, which libc does not name). Windows chooses the source system-wide.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn prefer_stable_source(udp: &UdpSocket) {
    use std::os::fd::AsRawFd;
    let v: libc::c_int = libc::IPV6_PREFER_SRC_PUBLIC;
    // SAFETY: a plain setsockopt on a socket this process owns, with the integer option value the API defines.
    let r = unsafe { libc::setsockopt(udp.as_raw_fd(), libc::IPPROTO_IPV6, libc::IPV6_ADDR_PREFERENCES, &v as *const _ as *const libc::c_void, std::mem::size_of::<libc::c_int>() as libc::socklen_t) };
    if r != 0 {
        crate::logf!("Network: stable IPv6 source preference refused: {}", std::io::Error::last_os_error());
    }
}

#[cfg(target_os = "macos")]
fn prefer_stable_source(udp: &UdpSocket) {
    use std::os::fd::AsRawFd;
    const IPV6_PREFER_TEMPADDR: libc::c_int = 63;
    let v: libc::c_int = 0;
    // SAFETY: as on Linux.
    let r = unsafe { libc::setsockopt(udp.as_raw_fd(), libc::IPPROTO_IPV6, IPV6_PREFER_TEMPADDR, &v as *const _ as *const libc::c_void, std::mem::size_of::<libc::c_int>() as libc::socklen_t) };
    if r != 0 {
        crate::logf!("Network: stable IPv6 source preference refused: {}", std::io::Error::last_os_error());
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
fn prefer_stable_source(_udp: &UdpSocket) {}
