use super::protocol::PeerRecord;
use crate::types::DevicePubkey;


/// In-memory peer storage for FGTW Stores PeerRecords in a sorted Vec (by handle_proof) for O(log n) lookup Multiple devices per handle are supported (consecutive records with same handle_proof)
pub struct PeerStore {
    /// Sorted by handle_proof for binary search
    peers: Vec<PeerRecord>,
    /// The identities we keep first (our own and our friends', by handle proof): every device holds the whole phonebook while it fits, and at the cap a stranger's oldest record goes before any friend's (owner, 2026-11-26: "friend priority of course").
    friends: Vec<[u8; 32]>,
    /// The devices that have answered this one since its network last came up, sorted by key: what the title's node count is (owner 2026-11-29: "however many devices answer").
    /// Held in RAM only and emptied when the network changes; no record is kept or dropped by it.
    heard: Vec<[u8; 32]>,
}

/// How many devices one identity may hold in the store: a fleet of sixteen is far past any real one, and a sender inventing devices under a handle stops here.
const MAX_DEVICES_PER_HANDLE: usize = 1 << 4;
/// How many records the store holds in all.
const MAX_PEERS: usize = 1 << 12;


// NO RECORD IS EVER SKIPPED FOR ITS AGE (owner 2026-12-17: "I never asked for any week timer... the fix is to delete the window").
// Until then a seven-day test from March hid a record from the vault load, the gossip, the digest, the address books and the counts, so a person off the grid for eight days was forgotten at the next start.
// The store's one bound is its size, with friends kept first.

/// Admit a record at OUR clock: its local view is its signed stamp, floored to now — a claim from the future becomes "seen now", ages from here and can win nothing further.
fn floor_to_now(mut peer: PeerRecord) -> PeerRecord {
    peer.local_seen = peer.last_seen.min(crate::network::time_base::now_osc());
    peer
}
impl PeerStore {
    pub fn new() -> Self {
        Self { peers: Vec::new(), friends: Vec::new(), heard: Vec::new() }
    }

    /// Serialise the store for the vault by reusing the GOSSIP MESSAGE codec verbatim — a persisted phonebook is literally a `PhonebookResponse` addressed to ourselves.
    ///
    /// One codec, not two. The 7-value positional peer row carries tensors (the v4/v6 IP octets), and the schema-builder codec cannot round-trip that shape — a hand-rolled second encoder here failed on exactly that, and would have been a second thing to keep in step with the wire forever. `FgtwMessage` already encodes a signed peer list into a complete VSF document and parses it back, so disk and mesh agree by construction rather than by discipline. It also adds no raw-parse site (scripts/lib/vsf-gate.sh).
    ///
    /// Unsigned rows are DROPPED. Everything from FGTW arrives unsigned (`serialize_peer_list` emits no signature field), and `merge_peer` refuses anything failing `verify()` — so an unsigned row can never be gossiped or trusted by a peer, and persisting it would only grow the file.
    pub fn to_vsf_bytes(&self, device_key: &super::Keypair) -> Result<Vec<u8>, String> {
        Self::encode_snapshot(&self.peers, device_key)
    }

    /// A cheap clone of the row set for off-thread encoding. The verify+encode in [`Self::encode_snapshot`] is O(n) curve ops (seconds on a debug mobile build with a few hundred rows), so the UI thread takes this snapshot under a brief lock and hands it to a background writer — it must NEVER hold the store lock across the encode, or every tick's `get_all_peers` harvest blocks behind it.
    pub fn snapshot(&self) -> Vec<PeerRecord> {
        self.peers.clone()
    }

    /// Encode an owned snapshot to vault bytes — the body of [`Self::to_vsf_bytes`] lifted out so a worker thread can run it on a cloned `Vec` with no shared lock held.
    pub fn encode_snapshot(
        peers: &[PeerRecord],
        device_key: &super::Keypair,
    ) -> Result<Vec<u8>, String> {
        use super::protocol::FgtwMessage;
        let signed: Vec<PeerRecord> = peers.iter().filter(|p| p.verify()).cloned().collect();

        // Sign our own snapshot, the same way a gossip responder signs the list it serves.
        let provenance_hash = *blake3::hash(b"PHOTON_PEERSTORE_SNAPSHOT_v1").as_bytes();
        let sig = device_key.sign(&provenance_hash);
        let mut signature = [0u8; 64];
        signature.copy_from_slice(&sig.to_bytes());

        let msg = FgtwMessage::PhonebookResponse {
            timestamp: vsf::eagle_time_oscillations(),
            responder_pubkey: DevicePubkey::from_bytes(*device_key.public.as_bytes()),
            provenance_hash,
            signature,
            peers: signed,
        };
        let bytes = msg.to_vsf_bytes();
        if bytes.is_empty() {
            return Err("phonebook encode produced no bytes".into());
        }
        Ok(bytes)
    }

    /// Read a persisted phonebook back. Each row must still self-verify — a vault a disk error touched cannot inject a peer, and a row that no longer verifies is not a peer.
    pub fn from_vsf_bytes(bytes: &[u8]) -> Result<Self, String> {
        use super::protocol::FgtwMessage;
        let peers = match FgtwMessage::from_vsf_bytes(bytes)? {
            FgtwMessage::PhonebookResponse { peers, .. } => peers,
            _ => return Err("persisted phonebook is not a peer list".into()),
        };
        let mut store = PeerStore::new();
        for rec in peers {
            // Same gate as the mesh.
            if rec.verify() {
                store.add_peer(rec);
            }
        }
        Ok(store)
    }

    /// Index of the FIRST record with this handle_proof (or the sorted insertion point when absent). On a hit, binary search lands at an ARBITRARY member of the equal run — an identity with several devices IS such a run — and both dedup scans walk forward only, so any device stored before the landing point was invisible and re-inserted as a duplicate. That was THE phonebook growth disease (field 2026-08-26: +88 rows per 30s persist, 3,504 rows for a ~30-device network, ~55MB/day of vault churn feeding the fence wedges). Rewind to the run's start so the forward scan covers every device.
    fn find_position(&self, handle_proof: &[u8; 32]) -> usize {
        match self
            .peers
            .binary_search_by(|p| p.handle_proof.cmp(handle_proof))
        {
            Ok(mut i) => {
                while i > 0 && self.peers[i - 1].handle_proof == *handle_proof {
                    i -= 1;
                }
                i
            }
            Err(i) => i,
        }
    }

    /// Add or update a peer record If device already exists for this handle, update it Otherwise insert at sorted position
    pub fn add_peer(&mut self, peer: PeerRecord) {
        let peer = floor_to_now(peer);
        // Refuse a record whose address is unspecified, at EVERY ingest (gossip, fetch, load): the signing-point guard only protects records made by current builds, and a record signed before it existed — or by a retired device that will never republish — otherwise circulates its 0.0.0.0 claim forever.
        if crate::network::traverse::gather::is_bogus_addr(&peer.ip) {
            return;
        }
        // Find where this handle_proof starts
        let pos = self.find_position(&peer.handle_proof);

        // Check if this device already exists (scan consecutive matching handle_proofs)
        let mut i = pos;
        while i < self.peers.len() && self.peers[i].handle_proof == peer.handle_proof {
            if self.peers[i].device_pubkey.as_bytes() == peer.device_pubkey.as_bytes() {
                // Update existing device
                self.peers[i] = peer;
                return;
            }
            i += 1;
        }

        // Insert new device at sorted position
        self.peers.insert(pos, peer);

        // Debug: verify sort order is maintained
        debug_assert!(
            self.peers
                .windows(2)
                .all(|w| w[0].handle_proof <= w[1].handle_proof),
            "PeerStore sort order violated after insert"
        );
    }

    /// Merge a peer record learned from GOSSIP (a phonebook exchange with another peer), keeping the record with the newer `last_seen` (Eagle-time oscillations). Unlike [`add_peer`], which is the FGTW-authoritative path and blindly overwrites, gossip can deliver an OLDER copy of a device (the peer we asked hadn't heard from that device as recently as we have), and that must not clobber our fresher record — otherwise gossiping with a stale peer would rot the phonebook.
    /// Returns `true` if the store actually changed (newer record adopted, or a brand-new device inserted), so the caller can persist + log only on real updates.
    ///
    /// This is the convergence rule of the peers-are-FGTW mesh: every device's freshest-known address wins, so asking everyone and merging by Eagle-time pulls the whole network toward agreement.
    pub fn merge_peer(&mut self, peer: PeerRecord) -> bool {
        self.merge_peer_bound(peer, None)
    }

    /// Merge a gossiped record, optionally gated on a KNOWN fleet for its `handle_proof`.
    ///
    /// The self-signature proves the holder of a device key CLAIMS an address under some `handle_proof`. It does not prove the device belongs to that identity's fleet — nothing in the record binds the two, so a stranger's device can mint a validly-signed row for any `handle_proof` it scraped off the open phonebook. On the FGTW path the SERVER closes this (`handle_announce` refuses a device the fleet chain doesn't fold as a member); the mesh has no server, and that is the load-bearing gap in Phase A of docs/peers-are-fgtw.md.
    ///
    /// `known_fleet` is the caller's ground truth — the folded member set for that identity, which photon already holds for every contact. When supplied, a device outside it is refused: gossip about someone you know is checked against their chain.
    ///
    /// `None` means the caller has no chain for this identity, which is the normal case for the OPEN phonebook — enumerating strangers is the point. Those rows are accepted as unverified DIRECTORY data: routable, never trusted. They cannot escalate, because reaching a device still requires passing the contact gate (ping/pong and every CLUTCH handler drop non-contacts) and completing CLUTCH, which needs the handle out-of-band.
    ///
    /// The durable fix is the phonebook's primary registry (`fgtw::phonebook`), where a current member's signed placement binds device to identity without any chain fetch. Until that is deployed, this is the strongest check available from local state.
    pub fn merge_peer_bound(&mut self, peer: PeerRecord, known_fleet: Option<&[[u8; 32]]>) -> bool {
        // Gossip records are only trusted if they self-verify — a relay can carry a device's entry but can't forge or redirect it.
        // An unsigned / forged record is dropped here, so nothing untrusted ever enters the store via the mesh. (The FGTW-authoritative path uses add_peer, not this.)
        if !peer.verify() {
            return false;
        }
        // The same address sanity as add_peer: a record naming an address nobody can be reached at is noise, however well it is signed (security audit NET-06).
        if crate::network::traverse::gather::is_bogus_addr(&peer.ip) {
            return false;
        }
        // Where we DO hold the identity's chain, a device it doesn't fold as a member is refused — the binding the record itself cannot carry.
        if let Some(fleet) = known_fleet {
            if !fleet.iter().any(|m| m == peer.device_pubkey.as_bytes()) {
                return false;
            }
        }
        let peer = floor_to_now(peer); // gossip is the other door — the same floor as add_peer
        // THE STORE IS BOUNDED (security audit NET-06): a self-signed record costs its author nothing, so a sender could grow this sorted list without end. A handle keeps its newest MAX_DEVICES_PER_HANDLE devices, the store its newest MAX_PEERS records; the oldest-seen gives way, and a record older than what it would evict is simply not taken.
        let held = self.peers.iter().filter(|p| p.handle_proof == peer.handle_proof).count();
        let new_device = !self.peers.iter().any(|p| p.handle_proof == peer.handle_proof && p.device_pubkey.as_bytes() == peer.device_pubkey.as_bytes());
        if new_device && held >= MAX_DEVICES_PER_HANDLE {
            let Some(oldest) = self.peers.iter().enumerate().filter(|(_, p)| p.handle_proof == peer.handle_proof).min_by_key(|(_, p)| p.local_seen).map(|(i, _)| i) else {
                return false;
            };
            if self.peers[oldest].local_seen >= peer.local_seen {
                return false;
            }
            self.peers.remove(oldest);
        }
        if new_device && self.peers.len() >= MAX_PEERS {
            // Friends first: the oldest stranger's record makes room, and a friend's record always takes a stranger's place, however old; a stranger never takes a friend's, and among friends alone the newer record wins.
            let incoming_friend = self.friends.contains(&peer.handle_proof);
            let oldest_of = |friend: bool| self.peers.iter().enumerate().filter(|(_, p)| self.friends.contains(&p.handle_proof) == friend).min_by_key(|(_, p)| p.local_seen).map(|(i, _)| i);
            let victim = match (oldest_of(false), incoming_friend) {
                (Some(s), true) => Some(s),
                (Some(s), false) => (self.peers[s].local_seen < peer.local_seen).then_some(s),
                (None, true) => oldest_of(true).filter(|&f| self.peers[f].local_seen < peer.local_seen),
                (None, false) => None,
            };
            let Some(oldest) = victim else {
                return false;
            };
            self.peers.remove(oldest);
        }
        let pos = self.find_position(&peer.handle_proof);

        let mut i = pos;
        while i < self.peers.len() && self.peers[i].handle_proof == peer.handle_proof {
            if self.peers[i].device_pubkey.as_bytes() == peer.device_pubkey.as_bytes() {
                // Same device already known — adopt the incoming copy ONLY if it's strictly newer.
                if peer.local_seen > self.peers[i].local_seen {
                    self.peers[i] = peer;
                    return true;
                }
                return false;
            }
            i += 1;
        }

        // Device we'd never heard of — insert it (gossip discovered a new device for this handle).
        self.peers.insert(pos, peer);
        debug_assert!(
            self.peers
                .windows(2)
                .all(|w| w[0].handle_proof <= w[1].handle_proof),
            "PeerStore sort order violated after merge"
        );
        true
    }

    /// Every device held for a handle proof (binary search + scan), WHATEVER ITS AGE (owner 2026-12-07): a lookup that skipped a record unseen for seven days made a person who was off the grid for two weeks unaddressed on every friend's device, with their last address still held and often still right.
    pub fn get_devices_for_handle(&self, handle_proof: &[u8; 32]) -> Vec<PeerRecord> {
        let pos = self.find_position(handle_proof);
        self.peers[pos..].iter().take_while(|p| p.handle_proof == *handle_proof).cloned().collect()
    }

    /// Get all peer records (all handles, all devices), whatever their age.
    pub fn get_all_peers(&self) -> Vec<PeerRecord> {
        self.peers.clone()
    }

    /// Get total count of active peer records
    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }

    /// Get count of unique handles
    pub fn handle_count(&self) -> usize {
        let mut count = 0;
        let mut prev_handle: Option<[u8; 32]> = None;

        for p in &self.peers {
            if prev_handle.map_or(true, |h| h != p.handle_proof) {
                count += 1;
                prev_handle = Some(p.handle_proof);
            }
        }
        count
    }

    /// Distinct fresh identities EXCLUDING `own` — the peers-as-PEOPLE count for the title bar. Our own fleet siblings ride this same store (that's how they get addresses for direct routing), but we are not our own peer: without the exclusion, a 2-device fleet reads "1 peer" to itself.
    pub fn handle_count_excluding(&self, own: &[u8; 32]) -> usize {
        let mut count = 0;
        let mut prev_handle: Option<[u8; 32]> = None;

        for p in &self.peers {
            if p.handle_proof != *own {
                if prev_handle.map_or(true, |h| h != p.handle_proof) {
                    count += 1;
                    prev_handle = Some(p.handle_proof);
                }
            }
        }
        count
    }

    /// Every device held other than `own_device`, whatever its age; the title's count is `heard_count_excluding` (Nick 2026-11-29: "it need not say 7 peers, it need say 16 nodes, or however many devices answer"): every device the phonebook has heard from within its freshness window, our own siblings included, this device not.
    pub fn device_count_excluding(&self, own_device: &[u8; 32]) -> usize {
        self.peers.iter().filter(|p| p.device_pubkey.as_bytes() != own_device).count()
    }

    /// A device answered us (`answering`), or was found not to: it joins or leaves the set the node count reads.
    pub fn note_heard(&mut self, device: &[u8; 32], answering: bool) {
        match (self.heard.binary_search(device), answering) {
            (Err(at), true) => self.heard.insert(at, *device),
            (Ok(at), false) => {
                self.heard.remove(at);
            }
            _ => {}
        }
    }

    /// The network changed under us: nobody has answered on the new one yet.
    pub fn forget_heard(&mut self) {
        self.heard.clear();
    }

    /// How many devices other than `own_device` have answered since the network last came up.
    pub fn heard_count_excluding(&self, own_device: Option<&[u8; 32]>) -> usize {
        self.heard.iter().filter(|d| Some(*d) != own_device).count()
    }

    /// Update last_seen for a specific device
    pub fn update_peer_seen(&mut self, handle_proof: &[u8; 32], device_pubkey: &DevicePubkey) {
        let pos = self.find_position(handle_proof);
        let mut i = pos;
        while i < self.peers.len() && self.peers[i].handle_proof == *handle_proof {
            if self.peers[i].device_pubkey.as_bytes() == device_pubkey.as_bytes() {
                // OUR sighting raises our local view; the signed `last_seen` stays as the device signed it (overwriting it broke the record's signature for everyone we gossiped it to).
                self.peers[i].local_seen = crate::network::time_base::now_osc();
                return;
            }
            i += 1;
        }
    }

    /// The identities kept first at the cap (our own and our friends' handle proofs), as the app holds them now.
    pub fn set_friends(&mut self, friends: Vec<[u8; 32]>) {
        self.friends = friends;
    }

    /// The whole book in one hash: BLAKE3 over every fresh record's device key and signed stamp, ordered by device key, so two devices holding the same records agree on it whatever order they learned them in.
    /// Pongs carry it; a friend whose hash differs holds something we do not, or lacks something we hold, and the two swap books (every device keeps the whole phonebook while it fits, owner 2026-11-26).
    pub fn digest(&self) -> [u8; 32] {
        let mut rows: Vec<([u8; 32], i64)> = self.peers.iter().map(|p| (*p.device_pubkey.as_bytes(), p.last_seen)).collect();
        rows.sort();
        let mut h = blake3::Hasher::new_derive_key("photon phonebook digest v0");
        for (dev, stamp) in rows {
            h.update(&dev);
            h.update(&stamp.to_le_bytes());
        }
        *h.finalize().as_bytes()
    }

    // NO RECORD IS EVER DROPPED FOR ITS AGE (owner 2026-12-07: "do not ever delete someone's bitcoins"): a device silent for weeks is still that person's device, and a newer signed record is the only thing that replaces one.
}

impl Default for PeerStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::DevicePubkey;
    use std::net::SocketAddr;

    // A properly SELF-SIGNED record: the device key is derived from `device`, its verifying key IS the device_pubkey, and we sign after setting last_seen so the signature covers it. merge_peer rejects anything that doesn't verify, so test records must be signed like the real ones.
    fn rec(handle: u8, device: u8, last_seen: i64) -> PeerRecord {
        use ed25519_dalek::SigningKey;
        let addr: SocketAddr = "127.0.0.1:4383".parse().unwrap();
        let sk = SigningKey::from_bytes(&[device; 32]);
        let pubkey = DevicePubkey::from_bytes(sk.verifying_key().to_bytes());
        let mut r = PeerRecord::new([handle; 32], pubkey, addr);
        r.last_seen = last_seen;
        r.sign(&sk);
        r
    }

    /// THE growth disease (field 2026-08-26, +88 rows/30s, 3,504 rows for ~30 devices): with three devices under ONE handle_proof, binary search lands mid-run and the forward-only scan missed the run's earlier devices — every re-observation of device 0 inserted a fresh duplicate, forever. Re-adding and re-merging every device any number of times must leave the count at exactly three.
    #[test]
    fn readding_devices_of_a_multi_device_identity_never_grows_the_store() {
        // rec()'s loopback address is refused by add_peer's bogus-addr gate — re-sign each record onto a routable test address.
        let rec = |handle: u8, device: u8, last_seen: i64| {
            use ed25519_dalek::SigningKey;
            let sk = SigningKey::from_bytes(&[device; 32]);
            let pubkey = DevicePubkey::from_bytes(sk.verifying_key().to_bytes());
            let mut r = PeerRecord::new([handle; 32], pubkey, "203.0.113.50:4383".parse().unwrap());
            r.last_seen = last_seen;
            r.sign(&sk);
            r
        };
        let now = crate::network::time_base::now_osc();
        let mut store = PeerStore::new();
        for d in 1..=3u8 {
            store.add_peer(rec(9, d, now));
        }
        assert_eq!(store.get_all_peers().len(), 3);
        for round in 0..5i64 {
            for d in 1..=3u8 {
                store.add_peer(rec(9, d, now + 200 + round));
                store.merge_peer(rec(9, d, now + 300 + round));
            }
        }
        assert_eq!(
            store.get_all_peers().len(),
            3,
            "re-observed devices must UPDATE their row, never insert a duplicate"
        );
        // And a store poisoned by the old bug heals itself on the load path (from_vsf_bytes → add_peer): duplicates collapse to one row per device.
        let mut poisoned = PeerStore::new();
        for _ in 0..4 {
            for d in 1..=3u8 {
                poisoned.peers.push(rec(9, d, now));
            }
        }
        poisoned.peers.sort_by(|a, b| a.handle_proof.cmp(&b.handle_proof));
        let mut healed = PeerStore::new();
        for r in poisoned.get_all_peers() {
            healed.add_peer(r);
        }
        assert_eq!(healed.get_all_peers().len(), 3, "the load path dedups a poisoned store");
    }

    #[test]
    fn peer_record_self_signs_and_verifies() {
        use ed25519_dalek::SigningKey;
        let addr: SocketAddr = "203.0.113.7:4383".parse().unwrap();
        // device_pubkey MUST be the verifying half of the signing key (a device signs only its own).
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let device = DevicePubkey::from_bytes(sk.verifying_key().to_bytes());

        let mut r = PeerRecord::new([1u8; 32], device, addr);
        assert!(!r.verify(), "unsigned record must not verify");
        r.sign(&sk);
        assert!(
            r.verify(),
            "self-signed record verifies against its own device_pubkey"
        );

        // Tampering with any signed field breaks the signature (the whole point — a relay can't redirect the address).
        let mut tampered = r.clone();
        tampered.ip = "198.51.100.9:4383".parse().unwrap();
        assert!(
            !tampered.verify(),
            "address tamper invalidates the signature"
        );

        let mut tampered2 = r.clone();
        tampered2.last_seen += 1;
        assert!(
            !tampered2.verify(),
            "last_seen tamper invalidates the signature"
        );

        // A record signed by a DIFFERENT key but claiming our device_pubkey fails (forgery guard).
        let attacker = SigningKey::from_bytes(&[9u8; 32]);
        let mut forged = PeerRecord::new([1u8; 32], r.device_pubkey.clone(), addr);
        forged.sign(&attacker); // attacker signs, but device_pubkey is the victim's
        assert!(
            !forged.verify(),
            "signature by a non-matching key must not verify"
        );
    }

    /// A record dated in the future is FLOORED to our clock (Nick 2026-09-25): admitted, but it ages from the moment it reached us and can win nothing past it — while its signed stamp travels on untouched and still verifies. An honest record that arrives after it wins the merge.
    #[test]
    fn future_dated_records_are_floored_to_our_clock() {
        use ed25519_dalek::SigningKey;
        let sk = SigningKey::from_bytes(&[1; 32]);
        let signed = |last_seen: i64| {
            let mut r = PeerRecord::new([1; 32], DevicePubkey::from_bytes(sk.verifying_key().to_bytes()), "203.0.113.50:4383".parse().unwrap());
            r.last_seen = last_seen;
            r.sign(&sk);
            r
        };
        let hour = 3600 * crate::OSC_PER_SEC;
        let mut store = PeerStore::new();
        store.add_peer(signed(crate::network::time_base::now_osc() + hour));
        let admitted = store.get_all_peers()[0].clone();
        assert!(admitted.local_seen <= crate::network::time_base::now_osc(), "floored to our clock, not an hour ahead");
        assert!(admitted.verify(), "the signed record is untouched — it still verifies for everyone we gossip it to");

        // An honest record arriving after it wins the newest-wins merge — the lie bought nothing past its own arrival.
        std::thread::sleep(std::time::Duration::from_millis(2));
        assert!(store.merge_peer(signed(crate::network::time_base::now_osc())), "the later honest copy replaces the floored liar");
        assert!(store.get_all_peers()[0].last_seen < admitted.last_seen);
    }

    #[test]
    fn merge_peer_keeps_newer_by_eagle_time() {
        let mut store = PeerStore::new();

        // First sighting of handle 1 / device 1 at t=100.
        assert!(store.merge_peer(rec(1, 1, 100)));
        assert_eq!(store.peers.len(), 1);

        // A NEWER copy of the same device (t=200) wins and is adopted.
        assert!(store.merge_peer(rec(1, 1, 200)));
        assert_eq!(store.peers[0].last_seen, 200);
        assert_eq!(store.peers.len(), 1, "same device, not duplicated");

        // An OLDER copy (t=150 < 200) is rejected — gossip with a stale peer must not rot the store.
        assert!(!store.merge_peer(rec(1, 1, 150)));
        assert_eq!(store.peers[0].last_seen, 200);

        // An EQUAL copy (t=200) is also a no-op (strictly-newer only).
        assert!(!store.merge_peer(rec(1, 1, 200)));

        // A different DEVICE for the same handle inserts (multi-device support).
        assert!(store.merge_peer(rec(1, 2, 50)));
        assert_eq!(store.peers.len(), 2);

        // A different HANDLE inserts and stays sorted.
        assert!(store.merge_peer(rec(0, 9, 10)));
        assert_eq!(store.peers.len(), 3);
        assert!(store
            .peers
            .windows(2)
            .all(|w| w[0].handle_proof <= w[1].handle_proof));
    }

    /// `rec` with a CURRENT last_seen. Both `peer_count` and `get_all_peers` filter on the 7-day expiry window, so a synthetic `last_seen` of 100 is eagle-time ~1969 and reads as decades stale — invisible to every reader even tho it is stored.
    fn fresh(handle: u8, device: u8, offset: i64) -> PeerRecord {
        rec(handle, device, vsf::eagle_time_oscillations() + offset)
    }

    /// The gate that closes the Phase A binding gap where we HAVE ground truth. A self-signature proves a device claims an address under some handle_proof; it does not prove the device is in that identity's fleet. On the FGTW path the server refuses a non-member; the mesh has no server, so a stranger can mint a valid row for any scraped handle_proof.
    #[test]
    fn merge_gated_on_a_known_fleet_refuses_a_non_member() {
        let mut store = PeerStore::new();
        let r = fresh(1, 1, 0);
        let member = *r.device_pubkey.as_bytes();

        // The device IS in the fleet we know → accepted.
        assert!(
            store.merge_peer_bound(r.clone(), Some(&[member])),
            "a folded member merges"
        );

        // A different device claiming the SAME handle_proof, correctly self-signed, but absent from the fleet → refused. This is the impersonation the record itself cannot rule out.
        let intruder = fresh(1, 99, 1);
        assert!(
            intruder.verify(),
            "the intruder's own signature is genuinely valid"
        );
        assert!(
            !store.merge_peer_bound(intruder, Some(&[member])),
            "a validly-signed non-member must not enter the store"
        );
    }

    /// `None` is the OPEN-phonebook case: we hold no chain for this identity, which is normal when enumerating strangers. Those rows are directory data — routable, never trusted — and cannot escalate, because reaching a device still requires the contact gate and CLUTCH.
    #[test]
    fn merge_without_a_known_fleet_accepts_as_directory_data() {
        let mut store = PeerStore::new();
        assert!(
            store.merge_peer_bound(fresh(7, 7, 0), None),
            "unknown identity → directory data"
        );
        // get_all_peers, not peer_count: the latter filters on the 7-day expiry window, and these fixtures carry a synthetic last_seen. The assertion here is "is it stored".
        assert_eq!(store.get_all_peers().len(), 1);
    }

    /// Persistence uses the SAME codec as the gossip wire, so a row off disk is byte-identical to one off the mesh. Unsigned rows are dropped on the way out: they can never be gossiped (merge rejects them) so persisting them would only grow the file.
    #[test]
    fn persisted_phonebook_round_trips_signed_rows_only() {
        let mut store = PeerStore::new();
        store.merge_peer(fresh(1, 1, 0));
        store.merge_peer(fresh(2, 2, 1));
        let mut unsigned = fresh(3, 3, 2);
        unsigned.signature = [0u8; 64];
        store.add_peer(unsigned); // authoritative path takes it; persistence must not
        assert_eq!(store.get_all_peers().len(), 3);

        let kp = super::super::Keypair::from_seed(&[9u8; 32]);
        let bytes = store.to_vsf_bytes(&kp).expect("encode");
        assert!(
            bytes.starts_with(b"R\xc3\x85<"),
            "a complete VSF file, not a bare section"
        );

        let back = PeerStore::from_vsf_bytes(&bytes).expect("decode");
        assert_eq!(
            back.get_all_peers().len(),
            2,
            "the unsigned row must not persist"
        );
        for r in back.get_all_peers() {
            assert!(r.verify(), "every persisted row self-verifies");
        }
    }

    /// A vault a disk error touched must not inject peers — the verified read refuses it rather than silently returning a short list.
    #[test]
    fn corrupt_persisted_phonebook_is_refused() {
        let mut store = PeerStore::new();
        store.merge_peer(fresh(1, 1, 0));
        let kp = super::super::Keypair::from_seed(&[9u8; 32]);
        let mut bytes = store.to_vsf_bytes(&kp).expect("encode");
        let n = bytes.len();
        bytes[n / 2] ^= 0xFF;
        assert!(
            PeerStore::from_vsf_bytes(&bytes).is_err(),
            "tampered vault entry must not load"
        );
        assert!(PeerStore::from_vsf_bytes(b"garbage").is_err());
    }

    #[test]
    fn handle_count_excluding_subtracts_self_and_dedups_devices() {
        let now = crate::network::time_base::now_osc();
        let mut store = PeerStore::new();
        // Our own fleet: two sibling devices under OUR handle (handle 1).
        store.add_peer(rec(1, 1, now));
        store.add_peer(rec(1, 2, now));
        // A friend with two devices (handle 2) and a single-device friend (handle 3).
        store.add_peer(rec(2, 3, now));
        store.add_peer(rec(2, 4, now));
        store.add_peer(rec(3, 5, now));
        // Peers are PEOPLE: multi-device friends dedup to one, and we are not our own peer.
        assert_eq!(store.handle_count(), 3, "three identities in the store");
        assert_eq!(
            store.handle_count_excluding(&[1u8; 32]),
            2,
            "excluding ours leaves the two friends"
        );
        // Excluding a handle that isn't in the store changes nothing.
        assert_eq!(store.handle_count_excluding(&[9u8; 32]), 3);
        // A friend unseen for a year is still a person in the book: nothing ages out (owner 2026-12-17).
        let mut old = PeerStore::new();
        old.add_peer(rec(1, 1, now));
        old.add_peer(rec(2, 3, now - (1 << 25) * crate::OSC_PER_SEC));
        assert_eq!(old.handle_count_excluding(&[1u8; 32]), 1, "the old friend is counted");
        assert_eq!(old.get_all_peers().len(), 2, "and is handed on, loaded and digested like any record");
        // The node count is who answered, and it empties when the network changes.
        old.note_heard(&[7; 32], true);
        old.note_heard(&[7; 32], true);
        old.note_heard(&[8; 32], true);
        assert_eq!(old.heard_count_excluding(Some(&[8; 32])), 1);
        old.note_heard(&[7; 32], false);
        assert_eq!(old.heard_count_excluding(None), 1);
        old.forget_heard();
        assert_eq!(old.heard_count_excluding(None), 0);
    }
    /// A signed record on a routable test address, its device key from `seed`.
    fn routable(handle: [u8; 32], seed: u8, last_seen: i64) -> PeerRecord {
        use ed25519_dalek::SigningKey;
        let sk = SigningKey::from_bytes(&[seed; 32]);
        let mut r = PeerRecord::new(handle, DevicePubkey::from_bytes(sk.verifying_key().to_bytes()), "203.0.113.50:4383".parse().unwrap());
        r.last_seen = last_seen;
        r.sign(&sk);
        r
    }

    /// A store at its cap: `strangers` records under distinct stranger handles and the rest under distinct friends' handles (each friend handle starts 0xF0), each `stamp` old, laid in sorted as merge keeps them (the eviction reads only handle and stamp).
    fn full_store(strangers: usize, stamp: i64) -> PeerStore {
        let template = routable([0; 32], 9, stamp);
        let mut store = PeerStore::new();
        let mut friends = Vec::new();
        for i in 0..MAX_PEERS {
            let mut r = template.clone();
            r.local_seen = stamp;
            r.handle_proof = [0; 32];
            r.handle_proof[1..3].copy_from_slice(&(i as u16).to_be_bytes());
            if i >= strangers {
                r.handle_proof[0] = 0xF0;
                friends.push(r.handle_proof);
            }
            store.peers.push(r);
        }
        friends.push([0xF1; 32]);
        store.set_friends(friends);
        store.peers.sort_by(|a, b| a.handle_proof.cmp(&b.handle_proof));
        store
    }

    /// At the cap, friends first (owner, 2026-11-26): a friend's record takes a stranger's place however old it is, a stranger's never takes a friend's, and a stranger's replaces an older stranger's.
    #[test]
    fn at_the_cap_friends_come_first() {
        // An hour back: the time-base tests move the process clock by up to ten minutes while this one runs, and a stamp the merge floors to an earlier now would lose its order against the stored ones.
        let now = crate::network::time_base::now_osc() - crate::OSC_PER_SEC * 3600;
        let friend = [0xF1; 32];
        let mut store = full_store(MAX_PEERS / 2, now - 1000);
        assert!(store.merge_peer(routable(friend, 1, now - 5000)), "an older friend record still takes a stranger's place");
        assert_eq!(store.peers.iter().filter(|p| store.friends.contains(&p.handle_proof)).count(), MAX_PEERS / 2 + 1);
        assert!(store.merge_peer(routable([0xEE; 32], 2, now)), "a newer stranger record replaces an older stranger's");
        let mut all_friends = full_store(0, now - 1000);
        assert!(!all_friends.merge_peer(routable([0xEE; 32], 3, now)), "a stranger never takes a friend's place");
        assert_eq!(all_friends.peers.len(), MAX_PEERS);
    }

    /// The digest is the book, not the order it was learned in, and moves when any record's stamp does.
    #[test]
    fn the_digest_is_the_book_whatever_its_order() {
        let now = crate::network::time_base::now_osc();
        let (a, b) = (routable([1; 32], 11, now - 10), routable([2; 32], 12, now - 20));
        let mut one = PeerStore::new();
        one.merge_peer(a.clone());
        one.merge_peer(b.clone());
        let mut two = PeerStore::new();
        two.merge_peer(b);
        two.merge_peer(a);
        assert_eq!(one.digest(), two.digest());
        two.merge_peer(routable([1; 32], 11, now - 5));
        assert_ne!(one.digest(), two.digest(), "a newer record of one device changes the book");
    }
}
