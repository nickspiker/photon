//! THE CORE (docs: memory project_core_view_split; owner 2026-12-07): the half of Photon that is state and protocol, with no pixel in it. It is being carved out of `PhotonApp` a group of fields at a time; the end state is a process that never restarts while the view (window, layout, fonts, decoders) is an arm it respawns.
//! Stage 1 rule: a field moves here when nothing about it is a widget, a pixel, a hit id or a scroll offset. A moved field is read as `self.core.field` (a plain field path, so the borrow checker still splits it from the view's fields; a `Deref` would borrow the whole app); a method moves into `impl Core` once every field it touches is here, and from then the compiler holds the line (a core method cannot name a view field).
//! Moved so far: the phonebook and our own addresses.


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
        }
    }
}

