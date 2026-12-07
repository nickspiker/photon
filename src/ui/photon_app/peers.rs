//! Peer records — registry converge, self peer-record publish, stalled-address resolve, and the on-disk peer store.

use super::*;

/// Seed-lookup failures already logged this run, by their message (it names the device and the record's epoch).
static SEED_FAILURES_SAID: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Non-friend devices a change of our address goes to directly, nearest by node id: the share of the network this device answers for. While the phonebook holds fewer, that is everyone; past it, the rest learn it from the devices whose share it is.
const PHONEBOOK_PUSH_SHARE: usize = 1 << 5;

/// The friend list last handed to the phonebook store (`give_phonebook_friends`), so the store is told only when it changes.
static PHONEBOOK_FRIENDS_GIVEN: std::sync::Mutex<Vec<[u8; 32]>> = std::sync::Mutex::new(Vec::new());

impl PhotonApp {
    /// Hand the phonebook store the identities it keeps first at its cap: our own and every friend's handle proof (owner, 2026-11-26: "friend priority of course"). Told only when the set changes.
    pub(super) fn give_phonebook_friends(&self) {
        let Some(store) = self.core.peer_store.as_ref() else {
            return;
        };
        let mut friends: Vec<[u8; 32]> = self.core.contacts.iter().map(|c| c.handle_proof).chain(self.our_handle_proof()).collect();
        friends.sort();
        friends.dedup();
        let mut given = PHONEBOOK_FRIENDS_GIVEN.lock().unwrap();
        if *given != friends {
            store.lock().unwrap().set_friends(friends.clone());
            *given = friends;
        }
    }

    /// Put OUR OWN device's peer record into the store, self-signed.
    ///
    /// Nothing did this before, and it is why phonebook gossip has never carried a single record:
    /// FGTW's `serialize_peer_list` emits no signature field, so every record parsed from the server arrives with `signature = [0u8; 64]` — and `PeerStore::merge_peer` opens by rejecting anything that fails `verify()`. The wire, the encode, the serve and the merge were all built; the mesh simply had nothing signed to carry.
    ///
    /// Only this device can produce this record: the signature is by the device key, over `handle_proof ‖ device_pubkey ‖ ip ‖ local_ip ‖ last_seen`. That is what lets a peer trust a record WITHOUT trusting the peer that relayed it — the property the whole gossip mesh needs, and the reason a record can propagate hop to hop instead of only from an authority.
    ///
    /// The published address is the REFLEXIVE one — what peers actually observe on the live UDP data socket — not fgtw.org's `cf-connecting-ip`, which reflects a TLS flow and is only right for cone NATs. That is also why the device can sign it at all: until reflexive discovery existed, a device did not know its own public address and could not commit to one.
    /// Converge our identity's PRIMARY registry onto a freshly-adopted fold (cutover Phase 4): read the stored view, plan the minimal placement-signed writes, put each. A `stale` rejection means a racing sibling landed first — success by other hands, logged and dropped.
    pub(super) fn spawn_registry_converge(&self, handle_proof: [u8; 32], fold: Vec<[u8; 32]>) {
        let Some(signer) = self.device_signer() else {
            return;
        };
        crate::network::http::runtime().spawn(async move {
            let view = match crate::network::fgtw::phonebook_client::fetch_devices(&handle_proof).await {
                Ok((view, _, _)) => view,
                // No registry yet (or an unreadable one): converge from empty — the plan re-mints everything.
                Err(_) => fgtw::phonebook::RegistryView::default(),
            };
            // Sign with what the chain knows we hold — the worker holds a member's eggs to the fleet's floor against its declared bundle.
            let me = fgtw::pq::FleetSigner::keypair(&signer).public.to_bytes();
            let mask = crate::network::fgtw::fleet::declared_mask(&handle_proof, &me);
            let plan = fgtw::phonebook::registry_plan(&signer, mask, &handle_proof, &fold, &view, vsf::eagle_time_oscillations(), None);
            if plan.is_empty() {
                return;
            }
            let total = plan.len();
            let mut stored = 0usize;
            for (rec, eggs) in &plan {
                match crate::network::fgtw::phonebook_client::put_record(rec, eggs).await {
                    Ok(()) => stored += 1,
                    Err(e) => crate::logf!("PHONEBOOK: registry write skipped ({})", e),
                }
            }
            crate::logf!("PHONEBOOK: primary registry converged — {}/{} record(s) written for a {}-device fold", stored, total, fold.len());
        });
    }

    pub(super) fn publish_self_peer_record(&mut self) {
        let (Some(store), Some(kp), Some(addr), Some(hp)) = (
            self.core.peer_store.as_ref(),
            self.core.device_keypair.as_ref(),
            self.core.our_reflexive,
            self.our_handle_proof(),
        ) else {
            return; // pre-attest, or no reflexive echo yet — nothing honest to publish
        };

        // Never SIGN an unreachable address. A relay-injected pong reports the RELAY_ADDR sentinel, and adopting it produced a first-ever published record advertising 0.0.0.0:0 to the whole mesh -- a signed claim that we cannot be reached, which gossip would then dutifully propagate. `record()` now refuses the sentinel at the source; this is the belt-and-braces at the signing point, because a bad record here is the one thing that spreads.
        if crate::network::traverse::gather::is_bogus_addr(&addr) {
            return;
        }

        // LAN slot: the beacon-observed address FIRST (kernel truth for the interface the beacon left on), the routing-trick detection only as the fallback — the trick names the internet-routing interface, which on a phone routing over cellular is the CLAT/CGNAT one while the Wi-Fi holds the real LAN address (a record without its LAN entry left the peer probing an unreachable-without-hairpin WAN, 2026-08-11).
        let local_ip = self
            .core
            .our_lan_ip
            .or_else(crate::network::udp::get_local_ip)
            .map(std::net::IpAddr::V4);
        let mut rec = crate::network::fgtw::PeerRecord {
            handle_proof: hp,
            device_pubkey: crate::types::DevicePubkey::from_bytes(*kp.public.as_bytes()),
            ip: addr,
            local_ip,
            // The port we listen on at local_ip, stated so a peer on our LAN aims at it rather than at the NAT's public mapping (2026-10-15).
            local_port: self.core.handle_query.as_ref().map_or(0, |hq| hq.port()),
            last_seen: crate::network::time_base::now_osc(), // the corrected clock — see PeerRecord::new
            signature: [0u8; 64],
            local_seen: crate::network::time_base::now_osc(),
        };
        rec.sign(&kp.secret);
        debug_assert!(rec.verify(), "a record we just signed must verify");

        store.lock().unwrap().add_peer(rec);
        self.core.self_record_published_for = Some(addr);
        // Our address changed: each alias sibling, which cannot ask fgtw.org where we went, gets our book with the new record in it.
        self.addr_book_push(None, "our address changed");
        // And every fleet sibling gets the record itself, over whatever path reaches it, the relay included: their phonebook gossip needs a path between us, so a sibling we reach only thru the relay kept our old record (2026-11-26: the MacBook held the desktop's dead IPv6 all day while the desktop's new record sat unsent).
        if let Some((_, frame)) = self.own_record_frame() {
            crate::logf!("PHONEBOOK: our new record to every sibling, by any path that reaches it");
            self.dispatch_frame_to_siblings(frame);
        }
        // Same edge, second registry: a fresh reflexive publish is also the moment to re-check the primary registry against the last-adopted fold (empty plan when in sync — one cheap GET).
        if !self.core.registry_converged_fold.is_empty() {
            if let Some(our_hp) = self.our_handle_proof() {
                self.spawn_registry_converge(our_hp, self.core.registry_converged_fold.clone());
            }
        }
        crate::logf!(
            "PHONEBOOK: published our own signed record at {} — gossip can now carry it",
            addr
        );

        // ALSO publish to the seed's registry. Gossip alone cannot bootstrap: carrying a record needs a validated path, a path needs a punch, and a punch needs an address we could only have learned from a peer we cannot yet reach. The seed breaks that circle — it is the one place reachable without already knowing anyone. Fire-and-forget off-thread: this is a discovery-path nicety, and a seed that is down must never stall the UI or the local store (which is already updated above and persists regardless).
        let Some(signer) = self.device_signer() else {
            return;
        };
        let local = local_ip; // the same beacon-first LAN value the signed record carries — the seed must never publish a WORSE address than gossip does
        let local_port = self.core.handle_query.as_ref().map_or(0, |hq| hq.port());
        let reflexive_other = self.core.our_reflexive_other;
        crate::network::http::runtime().spawn(async move {
            let me = fgtw::pq::FleetSigner::keypair(&signer).public.to_bytes();
            let mask = crate::network::fgtw::fleet::declared_mask(&hp, &me);
            match crate::network::fgtw::phonebook_client::publish_address(&signer, mask, &hp, addr, local, local_port)
                .await
            {
                Ok(()) => crate::logf!("PHONEBOOK: address record published to the seed registry"),
                Err(e) => crate::logf!(
                    "PHONEBOOK: seed publish failed ({}) — gossip still carries it",
                    e
                ),
            }
            // EVERY address we have, as one signed set beside the record above (docs/addresses.md stages 2 and 3): the public address peers saw, the beacon-proven LAN address, and every interface's own — two or four v6 on a v6 network, which the single record has no room for.
            let entries = own_address_set(addr, reflexive_other, local, local_port);
            match crate::network::fgtw::phonebook_client::publish_address_set(&signer, mask, &hp, &entries).await {
                Ok(()) => crate::logf!("PHONEBOOK: address set published to the seed registry ({} address(es))", entries.len()),
                Err(e) => crate::logf!("PHONEBOOK: address set publish failed ({})", e),
            }
        });
    }

    /// Ask the seed registry for the addresses of devices we cannot otherwise reach.
    ///
    /// This is what re-enters the discovery cycle. Every other address source needs an address already: a pong needs somewhere to send a ping, gossip needs a validated path, and a path needs a punch at an address we do not have. The seed is reachable without knowing anyone, so on a cold start it is the only way in — but it is asked LAST, after the gossip request to every peer we can already reach, because a peer's answer is fresher and costs the seed nothing.
    ///
    /// Results land in `device_endpoints`, which is what `gather_peer_candidates` reads to build punch candidates. They are NOT written to the contact-level `ip` slot: a resolved address is a claim we have not yet round-tripped, and the punch is what promotes it to a real path.
    /// PUSH REROUTE (Nick 2026-09-11: "if we know our network address changed, we doorbell cloudflare and the phonebook gets updated so we should be able to make this a push reroute"). The seed publish above is a pull for everyone else; this is the push for the few who are wrong RIGHT NOW: the device we are in a wave with, and any contact holding a validated direct path to our old address. It rides the relay, the one channel a moved device can still reach, and carries the same self-signed record gossip carries — so the receiver's existing merge verifies the signature and adopts only a strictly newer record. Traffic: one small frame per device that actually cares, not a fan-out to the roster.
    pub(super) fn push_address_change(&mut self) {
        if self.core.our_reflexive.is_none() {
            return; // the address-change edge without an address: nothing new to say yet
        }
        // The wave's peer first, at once over the relay: its media is aimed at where we no longer are.
        if let Some(dev) = self.core.active_wave.as_ref().and_then(|c| c.peer_device) {
            self.push_address_record_to(vec![dev]);
        }
        let Some((addr, frame)) = self.own_record_frame() else {
            return;
        };
        let Some(checker) = self.core.status_checker.as_ref() else {
            return;
        };
        let dispatch = checker.history_dispatch();
        let unspecified = std::net::SocketAddr::from(([0, 0, 0, 0], 0));
        let our_lan = crate::network::udp::get_local_ip();
        // EVERY DEVICE IN THE PHONEBOOK (owner, 2026-11-26: "see my address change and immediately update EVERY SINGLE DEVICE in my phonebook"), friends first: every device of every friend (our siblings get it from the publish), direct where a path is proven and the relay beside it until that path is trusted, the relay alone where we hold no address.
        let mut told: Vec<[u8; 32]> = Vec::new();
        for c in self.core.contacts.iter().filter(|c| !c.is_sibling && !c.locked_out) {
            let relays = super::relay_unless_direct_trusted(c, our_lan);
            for dev in c.device_endpoints.iter().map(|e| e.pubkey).chain(c.device_key()) {
                if told.contains(&dev) {
                    continue;
                }
                told.push(dev);
                let (peer_addr, alt_addr, relay_to) = match c.race_addrs_for(&dev) {
                    Some((p, a)) => (p, a, if relays.is_empty() { Vec::new() } else { vec![dev] }),
                    None => (unspecified, None, vec![dev]),
                };
                crate::log_err!(dispatch.send(crate::network::status::HistorySendRequest { peer_addr, alt_addr, recipient_pubkey: dev, relay_to, vsf_bytes: frame.clone(), tag: None }), "our new record to a friend's device");
            }
        }
        let friends = told.len();
        // Then everyone else the phonebook holds, nearest to us first by node id (BLAKE3 of the device key, XOR distance), direct only: the share of the network this device answers for (docs/phonebook-web.md "The web"), which while the network is small is all of it; the relay is spent on friends alone.
        // Bytes, not text: the node id hashes the 32-byte device key (raised in text-hash-gate.sh, 2026-11-28).
        let Some(mine) = self.core.device_keypair.as_ref().map(|k| *blake3::hash(k.public.as_bytes()).as_bytes()) else {
            return;
        };
        let own_hp = self.our_handle_proof();
        let mut rest: Vec<([u8; 32], crate::network::fgtw::PeerRecord)> = self
            .core
            .peer_store
            .as_ref()
            .map(|s| s.lock().unwrap().get_all_peers())
            .unwrap_or_default()
            .into_iter()
            .filter(|r| Some(r.handle_proof) != own_hp && !told.contains(r.device_pubkey.as_bytes()) && !self.core.contacts.iter().any(|c| c.handle_proof == r.handle_proof))
            .filter(|r| !crate::network::traverse::gather::is_bogus_addr(&r.ip))
            .map(|r| {
                // Bytes, not text: a device key.
                let id = blake3::hash(r.device_pubkey.as_bytes());
                let mut d = [0u8; 32];
                for (k, b) in d.iter_mut().enumerate() {
                    *b = id.as_bytes()[k] ^ mine[k];
                }
                (d, r)
            })
            .collect();
        rest.sort_by(|a, b| a.0.cmp(&b.0));
        rest.truncate(PHONEBOOK_PUSH_SHARE);
        for (_, r) in &rest {
            self.send_frame_direct(frame.clone(), *r.device_pubkey.as_bytes(), r.ip, None);
        }
        crate::logf!("PHONEBOOK: our new address {} to {} friend device(s) and {} more in the phonebook", addr, friends, rest.len());
    }

    /// Push our signed record to exactly these devices over the relay. With no reflexive learned yet the record carries our LAN address — one-sided is enough to open a wave: the side holding a public address for the other sends, its packets open its own NAT, and the other engine follows the first authenticated packet (field 2026-09-11 20:47, the first WAN wave to carry media both ways).
    /// A friend's device told us where it moved and it was news: pass its own signed record on to our siblings, once (docs/phonebook-web.md "Changes travel to the people who care").
    /// Our siblings track the same friends and may not reach that friend right now; the record verifies by its owner's signature wherever it lands, and a record a sibling passes to us goes no further.
    pub(super) fn pass_address_on(&self, rec: crate::network::fgtw::PeerRecord) {
        let Some(kp) = self.core.device_keypair.as_ref() else { return };
        if !self.core.contacts.iter().any(|c| c.handle_proof == rec.handle_proof && !c.is_sibling) {
            return;
        }
        let device: [u8; 32] = *rec.device_pubkey.as_bytes();
        let provenance = *blake3::hash(&device).as_bytes();
        let mut sig_bytes = [0u8; 64];
        sig_bytes.copy_from_slice(&kp.sign(&provenance).to_bytes());
        let who = crate::fp(&rec.handle_proof);
        let msg = crate::network::fgtw::protocol::FgtwMessage::PhonebookResponse {
            timestamp: vsf::eagle_time_oscillations(),
            responder_pubkey: crate::types::DevicePubkey::from_bytes(*kp.public.as_bytes()),
            provenance_hash: provenance,
            signature: sig_bytes,
            peers: vec![rec],
        };
        let bytes = msg.to_vsf_bytes();
        if bytes.is_empty() {
            return;
        }
        crate::logf!("PHONEBOOK: {}'s new address passed on to our siblings", who);
        self.dispatch_frame_to_siblings(bytes);
        // An alias sibling gets it in our address book too, sealed for it alone and checked there against the folds it holds.
        self.addr_book_push(None, "a friend's address changed");
    }

    /// Is anyone answering us without fgtw.org: a device beaconed on this network (cleared at a network change), or a device of ours or a friend's answers our pings? fgtw.org is asked only when this is false (the owner 2026-11-18: the bootstrap is the last rung).
    pub(super) fn mesh_heard(&self) -> bool {
        !self.core.lan_answered.is_empty() || self.core.contacts.iter().any(|c| c.is_online && self.has_remote(c))
    }

    /// Reachable, for the orb's ring and the gates that used to read `online` alone (owner 2026-11-29, "half the shit won't work if the bootstrap goes down"): fgtw.org answered OR any peer is heard, since a network of peers with the seed down is a network.
    pub(super) fn network_reachable(&self) -> bool {
        self.online || self.mesh_heard()
    }

    /// The edge that opens the last rung: nobody is heard (mesh_heard) and every contact we hold an address for has had its presence verdict, so the silence is a finding and not a start that has not asked yet.
    pub(super) fn mesh_silent(&self) -> bool {
        !self.mesh_heard() && self.core.contacts.iter().filter(|c| self.has_remote(c)).all(|c| c.presence_probed || c.race_addrs().is_none())
    }

    /// Our own record, signed now: where peers see us (the reflexive address), else our LAN address, which is one-sided but enough to open a path from the side holding it. None with nothing honest to say.
    pub(super) fn own_peer_record(&self) -> Option<crate::network::fgtw::PeerRecord> {
        let (kp, hp) = (self.core.device_keypair.as_ref()?, self.our_handle_proof()?);
        let local_ip = self.core.our_lan_ip.or_else(crate::network::udp::get_local_ip).map(std::net::IpAddr::V4);
        let lan_sock = local_ip.zip(self.core.handle_query.as_ref().map(|hq| hq.port())).map(|(ip, port)| std::net::SocketAddr::new(ip, port));
        let addr = self.core.our_reflexive.or(lan_sock)?;
        if crate::network::traverse::gather::is_bogus_addr(&addr) {
            return None;
        }
        let mut rec = crate::network::fgtw::PeerRecord {
            handle_proof: hp,
            device_pubkey: crate::types::DevicePubkey::from_bytes(*kp.public.as_bytes()),
            ip: addr,
            local_ip,
            // The port we listen on at local_ip, stated so a peer on our LAN aims at it rather than at the NAT's public mapping (2026-10-15).
            local_port: self.core.handle_query.as_ref().map_or(0, |hq| hq.port()),
            last_seen: crate::network::time_base::now_osc(), // the corrected clock — see PeerRecord::new
            signature: [0u8; 64],
            local_seen: crate::network::time_base::now_osc(),
        };
        rec.sign(&kp.secret);
        Some(rec)
    }

    /// Our own record, signed now, as the phonebook answer a peer adopts addresses from: (the address it leads with, the frame). None with nothing honest to say.
    fn own_record_frame(&self) -> Option<(std::net::SocketAddr, Vec<u8>)> {
        let kp = self.core.device_keypair.as_ref()?;
        let rec = self.own_peer_record()?;
        let addr = rec.ip;
        let provenance = *blake3::hash(&rec.device_pubkey.as_bytes()[..]).as_bytes();
        let sig = kp.sign(&provenance);
        let mut sig_bytes = [0u8; 64];
        sig_bytes.copy_from_slice(&sig.to_bytes());
        let msg = crate::network::fgtw::protocol::FgtwMessage::PhonebookResponse {
            timestamp: vsf::eagle_time_oscillations(),
            responder_pubkey: crate::types::DevicePubkey::from_bytes(*kp.public.as_bytes()),
            provenance_hash: provenance,
            signature: sig_bytes,
            peers: vec![rec],
        };
        let bytes = msg.to_vsf_bytes();
        (!bytes.is_empty()).then_some((addr, bytes))
    }

    pub(super) fn push_address_record_to(&mut self, targets: Vec<[u8; 32]>) {
        let Some(kp) = self.core.device_keypair.as_ref() else {
            return;
        };
        if targets.is_empty() {
            return;
        }
        let Some((addr, bytes)) = self.own_record_frame() else {
            return; // nothing honest to say at all
        };
        crate::logf!("PHONEBOOK: pushing our new address {} to {} device(s) over the relay", addr, targets.len());
        let secret = kp.clone();
        crate::network::http::runtime().spawn(async move {
            for dev in targets {
                if let Err(e) = crate::network::fgtw::relay::send_via_relay(&secret, &dev, &bytes).await {
                    crate::logf!("PHONEBOOK: address push to {} failed: {}", crate::fp(&dev), e);
                }
            }
        });
    }

    pub(super) fn resolve_stalled_addresses_from_seed(&mut self) {
        if self.core.pb_resolve_rx.is_some() {
            return; // one in flight — a slow seed must not stack requests
        }
        // Per stalled contact: every device we know for it, fold included — `relay_device_list` alone missed the folded-but-never-contacted case (a device in the membership fold that never pinged us has no endpoint row, so it was never resolved and never punched).
        // "Stalled" = no USABLE address — a relay-only contact's ip slot holds the RELAY SENTINEL (0.0.0.0), and treating that as "has an address" locked the contact out of the one lookup that could upgrade it: never resolved → never learns the registry's WAN → punches only a foreign LAN → stuck on relay-tier forever, while a same-LAN device shows direct (field, 2026-08-16: friend amber from the desktop, green from the mac sitting on her LAN).
        // ROTATING walk, not a fixed-prefix walk: the budget bounds one pulse, but "the next pulse takes the rest" was a lie — every pulse restarted at contact zero, so a handful of permanently-offline contacts at the head ate the whole budget forever and everyone behind them was NEVER resolved (field, 2026-08-16: 'resolved 3 endpoint(s)' — the same 3 — every 15s all session, while the friend past the cutoff sat relay-tier with a perfect registry record nobody fetched). The cursor advances past what a pulse consumed, so every stalled contact gets its turn.
        let mut wanted: Vec<([u8; 32], Vec<[u8; 32]>)> = Vec::new();
        let mut budget = 16usize;
        let n = self.core.contacts.len();
        if n == 0 {
            return;
        }
        let start = self.core.pb_resolve_cursor % n;
        let mut consumed = 0usize;
        for step in 0..n {
            let c = &self.core.contacts[(start + step) % n];
            // Stalled = no VALIDATED path right now. Every softer predicate lost to the field: "has an address" starved the friend whose slot held a flapping cross-subnet LAN address, and "direct-dead for N cycles" never armed because each flap's validation reset the counter before N (round-7, 2026-08-17). A validated path is the one state that genuinely needs nothing; everyone else gets fresh registry candidates — more candidates are strictly better (best_pair ranks them; a v6 host outranks a flaky foreign LAN), and the rotating cursor already bounds seed load.
            if c.validated_path.is_some() {
                continue;
            }
            if budget == 0 {
                break; // bounded per pulse — a large roster must not turn one stalled tick into a burst at the seed; the cursor hands the rest to the next pulse
            }
            let mut devs: Vec<[u8; 32]> = Vec::new();
            for dev in c
                .relay_device_list()
                .into_iter()
                .chain(c.fleet_members.iter().copied())
            {
                if !devs.contains(&dev) && budget > 0 {
                    devs.push(dev);
                    budget -= 1;
                }
            }
            if !devs.is_empty() {
                wanted.push((c.handle_proof, devs));
            }
            consumed = step + 1;
        }
        self.core.pb_resolve_cursor = (start + consumed) % n;
        if wanted.is_empty() {
            return;
        }

        let (tx, rx) = std::sync::mpsc::channel();
        self.core.pb_resolve_rx = Some(rx);
        crate::network::http::runtime().spawn(async move {
            let mut found = Vec::new();
            for (hp, devs) in wanted {
                // Registry-first: one pb_devices round trip answers the whole identity — count, chain-vouched pointers, and every published address. Absent until the contact's own fleet converges post-cutover, so the per-device path below stays as the fallback.
                let mut covered: Vec<[u8; 32]> = Vec::new();
                if let Ok((_view, addresses, sets)) =
                    crate::network::fgtw::phonebook_client::fetch_devices(&hp).await
                {
                    let now = vsf::eagle_time_oscillations();
                    for rec in addresses {
                        let dev = rec.device_pubkey();
                        // Every address the device's set names rides beside the record's own (stage 3, docs/addresses.md); a device that published no set yet gives just its LAN.
                        let mut more: Vec<std::net::SocketAddr> = crate::network::fgtw::phonebook_client::record_local_addr(&rec).into_iter().collect();
                        let set = sets.iter().find(|s| s.device == dev);
                        for a in set.into_iter().flat_map(|s| s.addrs.iter()) {
                            if !more.contains(&a.addr) {
                                more.push(a.addr);
                            }
                        }
                        // The record's public address leads; a record with none leaves the device to its set, below.
                        let Some(pubaddr) = crate::network::fgtw::phonebook_client::record_socket_addr(&rec) else {
                            if set.is_none() {
                                covered.push(dev); // a pointed device with no usable address is still ANSWERED — the registry spoke for it; asking again per-device would just repeat the same record
                            }
                            continue;
                        };
                        more.retain(|a| *a != pubaddr);
                        found.push((hp, dev, pubaddr, more, rec.epoch().min(now)));
                        covered.push(dev);
                    }
                    // A device that published a set but no single record: its freshest reflexive leads, else its freshest address.
                    for s in sets.iter() {
                        if covered.contains(&s.device) {
                            continue;
                        }
                        let Some(lead) = s.addrs.iter().find(|a| a.kind == fgtw::phonebook::AddrKind::Reflexive).or(s.addrs.first()) else {
                            continue;
                        };
                        let more = s.addrs.iter().map(|a| a.addr).filter(|a| *a != lead.addr).collect();
                        found.push((hp, s.device, lead.addr, more, s.published.min(now)));
                        covered.push(s.device);
                    }
                }
                for dev in devs.into_iter().filter(|d| !covered.contains(d)) {
                    match crate::network::fgtw::phonebook_client::resolve_device_address(&dev).await
                    {
                        Ok(rec) => {
                            if let Some(pubaddr) =
                                crate::network::fgtw::phonebook_client::record_socket_addr(&rec)
                            {
                                let lan =
                                    crate::network::fgtw::phonebook_client::record_local_addr(&rec);
                                found.push((hp, dev, pubaddr, lan.into_iter().collect(), rec.epoch().min(vsf::eagle_time_oscillations())));
                            }
                        }
                        // Absence is the normal case for a device that has not published yet; only a genuine rejection is worth a line.
                        Err(crate::network::fgtw::phonebook_client::PhonebookError::NotFound) => {}
                        // A record that fails verification fails the same way on every ask until its device publishes again (the epoch names the record): said once per record, not every pass (2026-11-01: 245 identical lines in half an hour for five dead records).
                        Err(e) => {
                            let line = e.to_string();
                            let mut said = SEED_FAILURES_SAID.lock().unwrap();
                            if !said.contains(&line) {
                                crate::logf!("PHONEBOOK: seed lookup failed ({}) — said once per record", line);
                                said.push(line);
                            }
                        }
                    }
                }
            }
            crate::log_err!(tx.send(found), "hand phonebook lookups to the UI");
        });
    }

    /// Apply resolved seed addresses to the per-device endpoints, and ping so the punch fires at once.
    pub(super) fn drain_pb_resolve(&mut self) -> bool {
        let Some(rx) = self.core.pb_resolve_rx.as_ref() else {
            return false;
        };
        let found = match rx.try_recv() {
            Ok(f) => f,
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.core.pb_resolve_rx = None;
                return false;
            }
        };
        self.core.pb_resolve_rx = None;
        if found.is_empty() {
            return false;
        }
        let mut learned = 0usize;
        // Fleet-locked pubkeys: a LOCKED device's registry record must never be adopted — the pre-wipe home desktop is still powered on and announcing, and its record was re-adopted onto the sibling row 562 times in one 3.6h battery log (2026-09-02), feeding relay sends + active-device rotation flapping toward a corpse the fleet already refused.
        let locked: Vec<[u8; 32]> = self
            .core
            .contacts
            .iter()
            .filter(|c| c.is_sibling && c.locked_out)
            .filter_map(|c| c.device_key())
            .collect();
        for (hp, dev, pubaddr, more, seen) in found {
            learned += adopt_endpoint_into(&mut self.core.contacts, &locked, hp, dev, pubaddr, &more, seen, false);
        }
        if learned > 0 {
            crate::logf!(
                "PHONEBOOK: resolved {} device endpoint(s) from the seed registry — punching",
                learned
            );
            self.ping_contacts();
            self.attach_address_edge("the seed registry resolved an address");
            self.addr_book_push(None, "the seed registry resolved an address");
            return true;
        }
        false
    }

    /// Mark the phonebook dirty; the tick's debounce gate does the actual write at most once per `PEER_PERSIST_DEBOUNCE`. Both edges that used to call `persist_peer_store` directly (the own-address publish, the gossip-growth harvest) route thru here — the store is a cache, so coalescing a burst of merges into one delayed write loses nothing a re-exchange won't restore, and it stops the every-beacon write storm.
    pub(super) fn request_peer_persist(&mut self) {
        self.core.peer_persist_dirty = true;
    }

    /// Write the phonebook to the vault so it survives a restart — OFF the UI thread.
    ///
    /// Fires on the own-address edge (the reflexive publish site) and on the observed-growth edge in the stalled-contact harvest — gossip merges land on the checker thread, so a UI tick observes and persists them. Both now go thru `request_peer_persist` + the debounce gate, which calls this.
    ///
    /// The UI thread only takes a cheap snapshot (clone the row Vec under a brief lock) and hands it to one background writer; the O(n) per-row `verify()` + encode + vault write all run on the worker. Holding the store lock across that encode would block every tick's `get_all_peers` harvest for the encode's whole duration — seconds on a debug mobile build — so the lock is released before the snapshot leaves this function.
    ///
    /// Only self-signed rows persist (see `encode_snapshot`) — an unsigned FGTW row can never be gossiped or trusted by a peer, so carrying it across a restart would just grow the file.
    pub(super) fn persist_peer_store(&mut self) {
        let (Some(store), Some(storage), Some(session)) = (
            self.core.peer_store.as_ref(),
            self.core.storage.as_ref().cloned(),
            self.core.session.as_ref(),
        ) else {
            return;
        };
        let Some(kp) = self.core.device_keypair.as_ref() else {
            return;
        };
        // Cheap: clone the row Vec (tens of KB memcpy), release the lock. The expensive verify/encode happens on the worker.
        let snapshot = store.lock().unwrap().snapshot();
        let kp = kp.clone();
        let addr = crate::storage::vault_key("peers", &session.identity_seed);

        type PeerPersistItem = (
            Vec<crate::network::fgtw::PeerRecord>,
            crate::network::fgtw::Keypair,
            std::sync::Arc<crate::storage::FlatStorage>,
            [u8; 32],
        );
        let tx = self.core.peer_persist_tx.get_or_insert_with(|| {
            let (tx, rx) = std::sync::mpsc::channel::<PeerPersistItem>();
            std::thread::spawn(move || {
                while let Ok(first) = rx.recv() {
                    // Coalesce the burst: one store, so the newest snapshot supersedes every queued one — drain and keep only the last.
                    let mut latest = first;
                    while let Ok(next) = rx.try_recv() {
                        latest = next;
                    }
                    let (peers, kp, st, addr) = latest;
                    let bytes = match crate::network::fgtw::PeerStore::encode_snapshot(&peers, &kp) {
                        Ok(b) => b,
                        Err(e) => {
                            crate::logf!("PHONEBOOK: encode failed, not persisting: {}", e);
                            continue;
                        }
                    };
                    // Row count beside the byte size: the 2026-08-25 field capture grew EXACTLY +19,072 bytes per 30s persist for hours (1.5MB blob, the vault-churn disease behind the fence wedge) and the byte count alone can't say whether rows multiply or rows fatten.
                    match st.write_addr(&addr, &bytes) {
                        Ok(()) => crate::logf!("PHONEBOOK: persisted ({} rows, {} bytes)", peers.len(), bytes.len()),
                        Err(e) => crate::logf!("PHONEBOOK: persist failed: {}", e),
                    }
                }
            });
            tx
        });
        crate::log_err!(tx.send((snapshot, kp, storage, addr)), "queue a phonebook persist on its writer");
    }

    /// Load the persisted phonebook into the live store, merging rather than replacing — a record learned this session (fresher `last_seen`) must win over a stale one off disk, which is what `add_peer`'s per-device upsert already does.
    pub(super) fn load_peer_store(&mut self) {
        let (Some(store), Some(storage), Some(session)) = (
            self.core.peer_store.as_ref(),
            self.core.storage.as_ref(),
            self.core.session.as_ref(),
        ) else {
            return;
        };
        let addr = crate::storage::vault_key("peers", &session.identity_seed);
        let Ok(Some(bytes)) = storage.read_addr(&addr) else {
            return; // first run, or nothing persisted yet
        };
        match crate::network::fgtw::PeerStore::from_vsf_bytes(&bytes) {
            Ok(loaded) => {
                let mut live = store.lock().unwrap();
                let mut n = 0usize;
                for rec in loaded.get_all_peers() {
                    live.add_peer(rec);
                    n += 1;
                }
                crate::logf!("PHONEBOOK: loaded {} signed record(s) from the vault", n);
            }
            // A vault a disk error touched must not inject peers — the verified read refused it.
            Err(e) => crate::logf!(
                "PHONEBOOK: persisted phonebook unreadable, starting fresh: {}",
                e
            ),
        }
    }
}

/// Every address this device can be reached at, as the set it publishes (docs/addresses.md stage 2): `reflexive` (where peers saw us) and the other family's `reflexive_other`, the beacon-proven `lan` address, then each interface's own address at our listening `port`, v4 before v6.
/// Interface addresses go only when the port is known (0 = no listener yet): an address without the port we listen on is not somewhere a peer can reach us.
/// At most `ADDRESS_SET_MAX`, the most useful first — every reader refuses a larger set.
fn own_address_set(reflexive: std::net::SocketAddr, reflexive_other: Option<std::net::SocketAddr>, lan: Option<std::net::IpAddr>, port: u16) -> Vec<fgtw::phonebook::SetAddr> {
    use fgtw::phonebook::{AddrKind, SetAddr};
    let now = vsf::eagle_time_oscillations();
    let canon = |a: std::net::SocketAddr| std::net::SocketAddr::new(a.ip().to_canonical(), a.port());
    let mut out = vec![SetAddr { addr: canon(reflexive), kind: AddrKind::Reflexive, seen: now }];
    let mut push = |addr: std::net::SocketAddr, kind: AddrKind| {
        let addr = canon(addr);
        if !out.iter().any(|e| e.addr == addr) && !crate::network::traverse::gather::is_bogus_addr(&addr) {
            out.push(SetAddr { addr, kind, seen: now });
        }
    };
    // The other family's public address (a dual-stack device's v4 mapping beside its v6, or the reverse).
    if let Some(o) = reflexive_other {
        push(o, AddrKind::Reflexive);
    }
    if port != 0 {
        if let Some(ip) = lan {
            push(std::net::SocketAddr::new(ip, port), AddrKind::Interface);
        }
        let mut own = crate::network::udp::own_interface_addrs();
        own.sort_by_key(|a| a.ip.is_ipv6());
        // A temporary or deprecated IPv6 is never published: it goes away within the day and leaves the record pointing nowhere (udp::OwnAddr::temporary).
        for a in own.into_iter().filter(|a| !a.temporary) {
            push(std::net::SocketAddr::new(a.ip, port), if a.wifi_direct { AddrKind::WifiDirect } else { AddrKind::Interface });
        }
    }
    // WHY: a set over the cap is refused by every reader, so the device would publish nothing at all.
    // PROOF: entries are pushed most useful first (reflexive, beacon LAN, v4, v6), so what the cut drops is the tail of a long v6 list.
    out.truncate(fgtw::phonebook::ADDRESS_SET_MAX);
    out
}

/// Adopt one phonebook record's addresses onto every contact row the device belongs to — THE one reconciler (Nick 2026-10-01: "maintain that phonebook and an extended version of it… on record changes, re-punch and all the things"). The phonebook (signed, newest-wins) is the source of truth; the per-device endpoint rows are the extended book the punch reads. Change-edge only: an identical record is a no-op. `skip_validated` leaves a contact with a PROVEN path alone (the harvest's case — a validated path stands until its own keepalive verdict; the seed drain adopts regardless, it answered an explicit ask).
/// Returns how many endpoints changed; on the pinned device it also refreshes `contact.ip` and re-arms the punch counter, so the next presence cycle probes the fresh address instead of riding the stale one to the backoff ceiling.
/// ONE ADDRESS, ONE DEVICE (2026-10-15, Jon's two devices both carried 174.45.252.101:49189): a public ip:port is a single NAT mapping, so it belongs to one device of a contact at a time. `seen` is when this record was current; the newer claim keeps the address, an older device's copy is cleared, and a record OLDER than the claim already held is not adopted — so a punch never aims at one device using another's port.
/// `more` is every other address the record or set names for the device (its LAN, its other v6 addresses…), noted beside the public one.
#[allow(clippy::too_many_arguments)]
pub(super) fn adopt_endpoint_into(contacts: &mut [crate::types::Contact], locked: &[[u8; 32]], hp: [u8; 32], dev: [u8; 32], pubaddr: std::net::SocketAddr, more: &[std::net::SocketAddr], seen: i64, skip_validated: bool) -> usize {
    if crate::network::traverse::gather::is_bogus_addr(&pubaddr) || locked.contains(&dev) {
        return 0;
    }
    let mut learned = 0usize;
    for contact in contacts.iter_mut() {
        let ours = if contact.is_sibling {
            contact.relay_device_list().contains(&dev)
        } else {
            contact.handle_proof == hp
        };
        if !ours || (skip_validated && contact.validated_path.is_some()) {
            continue;
        }
        // Another device of this contact already holds this mapping on a NEWER record: this claim is the stale one.
        if contact.device_endpoints.iter().any(|e| e.pubkey != dev && e.has(pubaddr) && e.public_seen > seen) {
            continue;
        }
        // An older claim by another device yields: the mapping is this device's now.
        for e in contact.device_endpoints.iter_mut().filter(|e| e.pubkey != dev && e.has(pubaddr)) {
            e.forget(pubaddr);
            crate::logf!("PHONEBOOK: {} belongs to dev {} (newer record) — cleared from dev {}", pubaddr, crate::fp(&dev), crate::fp(&e.pubkey));
        }
        let ep = contact.endpoint_mut(&dev);
        // An older record than the one the device's addresses came from says where it was, not where it is: it adds nothing, so a stale record loaded after a fresh one cannot bring a left-behind address back.
        if seen < ep.public_seen {
            continue;
        }
        // A newer record replaces what older records said: the addresses they named and it no longer does are dropped (2026-11-26: the MacBook kept its old home address beside its new one, and Nick's desktop kept sending there).
        // Only record-sourced ones: an address the device was heard or beaconed at is proven here, and a sibling's hint ages on its own.
        let mut retired = 0usize;
        if seen > ep.public_seen {
            let canon = |a: std::net::SocketAddr| std::net::SocketAddr::new(a.ip().to_canonical(), a.port());
            let named: Vec<std::net::SocketAddr> = more.iter().copied().chain(std::iter::once(pubaddr)).map(canon).collect();
            let before = ep.addrs.len();
            ep.addrs.retain(|a| a.how != crate::types::contact::AddrSource::Record || named.contains(&a.addr));
            retired = before - ep.addrs.len();
        }
        ep.public_seen = seen;
        let mut changed = !ep.has(pubaddr) || retired > 0;
        // Least preferred first, so the public address the record leads with ends freshest.
        for a in more.iter().rev().filter(|a| !crate::network::traverse::gather::is_bogus_addr(a)) {
            changed |= !ep.has(*a);
            ep.note(*a, crate::types::contact::AddrSource::Record);
        }
        ep.note(pubaddr, crate::types::contact::AddrSource::Record);
        if !changed {
            continue;
        }
        // The pinned device's record also refreshes the contact's primary address and re-arms the punch (the M2 "pending relay" parking released by the very record that heals it).
        if contact.device_key() == Some(dev) {
            contact.ip = Some(pubaddr);
            contact.punch_unvalidated_cycles = 0;
        }
        crate::logf!(
            "PHONEBOOK: adopted {} → contact {}{} (dev {}, {} more address(es), {} retired from older records)",
            pubaddr,
            crate::fp(&contact.handle_proof),
            if contact.is_sibling { " (sib row)" } else { "" },
            crate::fp(&dev),
            more.len(),
            retired
        );
        learned += 1;
    }
    learned
}

#[cfg(test)]
mod adopt_tests {
    use super::adopt_endpoint_into;
    use crate::types::{Contact, DevicePubkey, HandleText};

    /// A CHANGED record re-aims the endpoint, the pinned device's primary address and the punch counter; the identical record is a no-op; a validated path is left alone under `skip_validated`; a locked device adopts nowhere (Nick 2026-10-01, the stale-address flap).
    #[test]
    fn a_changed_record_re_aims_a_stale_contact() {
        let dev = [7u8; 32];
        let hp = [0x22; 32];
        let mut c = Contact::new(HandleText::new("friend"), hp, DevicePubkey::from_bytes(dev));
        let old: std::net::SocketAddr = "71.36.49.132:4383".parse().unwrap();
        let new: std::net::SocketAddr = "65.131.199.121:4383".parse().unwrap();
        c.ip = Some(old);
        c.endpoint_mut(&dev).note(old, crate::types::contact::AddrSource::Record);
        c.punch_unvalidated_cycles = 9;
        let mut contacts = vec![c];
        assert_eq!(adopt_endpoint_into(&mut contacts, &[], hp, dev, new, &[], 1, true), 1, "the differing record adopts");
        assert_eq!(contacts[0].ip, Some(new), "the pinned device refreshes the primary address");
        assert_eq!(contacts[0].punch_unvalidated_cycles, 0, "the punch re-arms");
        assert_eq!(adopt_endpoint_into(&mut contacts, &[], hp, dev, new, &[], 1, true), 0, "an identical record is a no-op");
        contacts[0].validated_path = Some((new, std::time::Instant::now()));
        let other: std::net::SocketAddr = "10.0.0.9:4383".parse().unwrap();
        assert_eq!(adopt_endpoint_into(&mut contacts, &[], hp, dev, other, &[], 1, true), 0, "a proven path stands");
        contacts[0].validated_path = None;
        assert_eq!(adopt_endpoint_into(&mut contacts, &[dev], hp, dev, other, &[], 1, true), 0, "a locked device adopts nowhere");
    }

    /// ONE ADDRESS, ONE DEVICE (2026-10-15, Jon): two devices of one contact claiming the same public ip:port — the newer record keeps it and the older device's copy is cleared; an older record than the claim held is not adopted.
    #[test]
    fn a_shared_public_address_goes_to_the_newer_claim() {
        let (a, b) = ([7u8; 32], [8u8; 32]);
        let hp = [0x22; 32];
        let mut c = Contact::new(HandleText::new("friend"), hp, DevicePubkey::from_bytes(a));
        c.endpoint_mut(&b);
        let mut contacts = vec![c];
        let mapping: std::net::SocketAddr = "174.45.252.101:49189".parse().unwrap();
        assert_eq!(adopt_endpoint_into(&mut contacts, &[], hp, a, mapping, &[], 100, false), 1);
        assert_eq!(adopt_endpoint_into(&mut contacts, &[], hp, b, mapping, &[], 200, false), 1, "the newer claim adopts");
        let public_of = |cs: &[Contact], d: [u8; 32]| cs[0].device_endpoints.iter().find(|e| e.pubkey == d).and_then(|e| e.public());
        assert_eq!(public_of(&contacts, a), None, "the older claim is cleared");
        assert_eq!(public_of(&contacts, b), Some(mapping));
        assert_eq!(adopt_endpoint_into(&mut contacts, &[], hp, a, mapping, &[], 150, false), 0, "an older record than the held claim is not adopted");
        assert_eq!(public_of(&contacts, b), Some(mapping));
    }

    /// EVERY ADDRESS A SET NAMES (Nick 2026-11-01: "I could have two ipv6 addy's per device, or four"): the public one leads and every other lands on the same device's endpoint; a set that adds an address is a change, the same set again is not.
    #[test]
    fn every_address_of_a_set_lands_on_the_device() {
        let dev = [7u8; 32];
        let hp = [0x22; 32];
        let mut contacts = vec![Contact::new(HandleText::new("friend"), hp, DevicePubkey::from_bytes(dev))];
        let public: std::net::SocketAddr = "203.0.113.9:51234".parse().unwrap();
        let more: Vec<std::net::SocketAddr> = ["192.168.1.23:4383", "[2001:db8::1]:4383", "[2001:db8::2]:4383", "[2001:db8::3]:4383", "[2001:db8::4]:4383"].iter().map(|s| s.parse().unwrap()).collect();
        assert_eq!(adopt_endpoint_into(&mut contacts, &[], hp, dev, public, &more[..2], 1, false), 1);
        assert_eq!(adopt_endpoint_into(&mut contacts, &[], hp, dev, public, &more, 2, false), 1, "two more v6 addresses are a change");
        assert_eq!(adopt_endpoint_into(&mut contacts, &[], hp, dev, public, &more, 3, false), 0, "the same set again is not");
        let ep = contacts[0].device_endpoints.iter().find(|e| e.pubkey == dev).unwrap();
        assert_eq!(ep.addrs[0].addr, public, "the public address leads");
        for a in more.iter().chain([&public]) {
            assert!(ep.has(*a), "{} is on the device", a);
        }
    }

    /// A newer record retires the addresses an older one named and it does not, and an older record arriving after it adds nothing back (2026-11-26: the MacBook's old home address kept beside its new one).
    #[test]
    fn a_newer_record_retires_what_an_older_one_said() {
        let dev = [7u8; 32];
        let hp = [0x22; 32];
        let home: std::net::SocketAddr = "97.46.103.153:4383".parse().unwrap();
        let away: std::net::SocketAddr = "73.11.128.186:4383".parse().unwrap();
        let heard: std::net::SocketAddr = "[2001:db8::7]:4383".parse().unwrap();
        let mut contacts = vec![Contact::new(HandleText::new("friend"), hp, DevicePubkey::from_bytes(dev))];
        contacts[0].endpoint_mut(&dev).note(heard, crate::types::contact::AddrSource::Heard);
        assert_eq!(adopt_endpoint_into(&mut contacts, &[], hp, dev, home, &[], 100, false), 1);
        assert_eq!(adopt_endpoint_into(&mut contacts, &[], hp, dev, away, &[], 200, false), 1, "the newer record adopts");
        let ep = contacts[0].device_endpoints.iter().find(|e| e.pubkey == dev).unwrap();
        assert!(!ep.has(home), "the older record's address is retired");
        assert!(ep.has(away));
        assert!(ep.has(heard), "an address the device was heard at stays");
        assert_eq!(adopt_endpoint_into(&mut contacts, &[], hp, dev, home, &[], 150, false), 0, "an older record adds nothing");
        let ep = contacts[0].device_endpoints.iter().find(|e| e.pubkey == dev).unwrap();
        assert!(!ep.has(home), "and brings nothing back");
    }
}
