//! `advance_protocol` — the surface-free network pump: presence sweeps, channel drains, and CLUTCH + chain advancement, driven by `tick` on desktop and headlessly by the Android foreground service.

use super::*;

/// While a presence surface stays visible, a slow refresh keeps the rings honest (the entry edge pings at once).
const PRESENCE_VISIBLE_REFRESH: std::time::Duration = std::time::Duration::from_secs(30);
/// The own-chain re-fold's cadence while a Settings page is open (see advance_protocol).
const FLEET_REFOLD_INTERVAL: std::time::Duration = std::time::Duration::from_secs(45);

impl PhotonApp {
    /// THE ONE GATE for each protocol cadence (Nick's MacBook 2026-10-20: 112 wakes a second all night on an idle Conversation).
    /// `wake_at` and `advance_protocol` both read these, so the wake can never schedule work the pump will not do.
    /// A wake arm with its own copy of the gate drifted: the re-fold went demand-driven (Settings only) while its arm still fired on Ready and Conversation, so its deadline sat in the past forever and fluor's one-frame floor turned it into a 60 Hz loop.
    /// Which presence surface the human is watching: 0 = Ready/contacts, 1 = an open conversation, 2 = the Fleet page, None = none.
    pub(super) fn watched_presence_surface(&self) -> Option<u8> {
        let watching = crate::platform::app_watching();
        match self.state {
            AppState::Ready => watching.then_some(0u8),
            AppState::Conversation => watching.then_some(1),
            AppState::Settings(SettingsPage::Fleet) => watching.then_some(2),
            _ => None,
        }
    }

    /// When the presence refresh next runs, or None while no presence surface is watched.
    pub(super) fn presence_due_at(&self, now: Instant) -> Option<Instant> {
        self.watched_presence_surface()?;
        Some(self.core.last_presence_ping.map_or(now, |last| last + PRESENCE_VISIBLE_REFRESH))
    }

}

impl super::app_core::Core {
    /// When the LAN beacon goes out: now, while it is owed (once per session, once after each network change) and the device can send it; None otherwise.
    pub(super) fn lan_beacon_due_at(&self, now: Instant) -> Option<Instant> {
        // No `online` gate: that flag means fgtw.org answered, and a LAN beacon is exactly what must work without it.
        let armed = self.last_lan_beacon.is_none()
            && self.our_handle_proof().is_some()
            && self.handle_query.is_some()
            && self.status_checker.is_some();
        armed.then_some(now)
    }
}

impl PhotonApp {

    /// When the own-chain re-fold next runs, or None while it will not (off the Settings pages, nobody watching, no handle yet).
    pub(super) fn fleet_refold_due_at(&self, now: Instant) -> Option<Instant> {
        let armed = matches!(self.state, AppState::Settings(_))
            && crate::platform::app_watching()
            && self.core.our_handle_proof().is_some();
        armed.then(|| self.core.last_fleet_refold.map_or(now, |last| last + FLEET_REFOLD_INTERVAL))
    }

    /// THE HEADLESS TICK (field 2026-10-13, Brittany: "never closed Photon" yet offline for days): what a screenless app needs each beat — finish the session resume (the vault opens on a worker and its completion was polled only by the draw tick, so an app with no screen never finished attesting) and pump the protocol. The Android service drives this whether or not a screen exists.
    pub fn headless_tick(&mut self, now: Instant) -> bool {
        self.drain_core_events();
        let resumed = self.poll_resume_vault();
        // The stored rows land a conversation at a time AFTER Ready (rows_load.rs); until they do, receive/ACK frames, persists and the held-row flush all park. Only the draw tick drained them, so a headless pump never delivered or acknowledged anything on a resumed session.
        let landed = self.drain_rows_landed();
        self.core.advance_headless_serial();
        // The same edges and channels the draw tick runs (`core_edges`, `drain_core_channels`): a screenless Photon is still a whole Photon.
        crate::network::traverse::set_our_public(&[self.core.our_reflexive, self.core.our_reflexive_other]);
        self.core.give_phonebook_friends();
        self.core.core_edges(now);
        let drained = self.drain_core_channels();
        let advanced = self.advance_protocol(now) || resumed || landed || drained;
        // Whatever this left unrendered, the next draw tick owes a frame for (see `scene_owed`).
        if self.core.scene_dirty {
            self.scene_owed = true;
        }
        advanced
    }

}

impl super::app_core::Core {
    /// A headless beat is a tick for the deferred-send fence: with no frame to wait for, a queued send must still drain (Brittany 2026-10-25: a backgrounded phone held a group wrap and a roster post for seven minutes, until the screen came back, because only the draw tick advanced the serial).
    pub fn advance_headless_serial(&mut self) {
        self.tick_serial += 1; // u64 per beat — centuries at any rate
    }
}

impl PhotonApp {

    /// The surface-free half of `tick`: presence pinging, draining every network/background channel, and advancing the CLUTCH ceremony + message chains. Returns `true` if anything changed (the caller turns that into a redraw request). Split out of `tick` so the Android foreground service can drive it headlessly while backgrounded — the paused Activity's Choreographer has stopped calling `tick`, but `PhotonApp` is alive and its inbound CLUTCH/chat still needs to advance so ceremonies complete and messages get ACKed without the screen being on. See docs/background-tick.md. MUST touch no `Context`/surface state — everything here is pure `self`.
    pub fn advance_protocol(&mut self, now: Instant) -> bool {
        let mut needs_redraw = false;

        // Log any tick phase that blocks the UI thread > 50ms so a stall shows up in the trace rather than being guessed at. Hoisted to the top of the tick so the phonebook-harvest/persist block below is covered too (the persist freeze lived in exactly the uninstrumented gap before this).
        macro_rules! timed {
            ($label:literal, $body:expr) => {{
                let __t = Instant::now();
                let __r = $body;
                let __el = __t.elapsed();
                let __ms = __el.as_millis();
                if __ms > 50 {
                    crate::logf!("PERF: {} took {}ms (UI thread)", $label, __ms);
                }
                self.tick_prof_add($label, __el.as_secs_f32() * 1000.0);
                __r
            }};
        }

        // A wipe or release ends the process once its contacts backup sweep is done; draw and headless ticks alike carry that edge.
        self.core.wipe_exit_tick();

        // TICK PROFILE regions (2026-09-10): the untimed stretches of this function, named for the 30 s report.
        let __r = Instant::now();
        // DEMAND-DRIVEN presence (Nick 2026-09-02: "zero reason I need the status of my fleet OR friends until I open my fleet page OR my contacts screen; on a chat, ping THEM"): pings + the beacon that rides the full sweep fire only while the human is LOOKING at a presence surface — the contacts screen or the Fleet page (full sweep) or an open conversation (that one contact). Everything else arrives on edges: inbound acks/pongs/messages update state passively, the announce-on-online edge keeps our own mapping findable, retransmit ladders stay work-driven, and Android's FCM/doorbell is the background wake path. Screen ENTRY is an edge (immediate ping); while the surface stays visible a slow 30s refresh keeps the rings honest. Backgrounded = silent.
        {
            let surface = self.watched_presence_surface();
            if surface != self.presence_surface {
                self.presence_surface = surface;
                if surface.is_some() {
                    self.core.last_presence_ping = None; // entry edge → ping now
                }
            }
            if let Some(kind) = surface {
                if self.presence_due_at(now).is_some_and(|at| now >= at) {
                    self.core.last_presence_ping = Some(now);
                    if kind == 1 {
                        self.ping_active_contact();
                    } else {
                        self.ping_contacts();
                    }
                }
            }
            // ALWAYS-ON LAN BEACON (regression fix 2026-09-02): the demand-driven gate above stopped a BACKGROUNDED device from announcing at all — so a fleet sibling on any non-presence screen went un-findable on the LAN, its address staled, and a self-message to it sprayed dead endpoints thru PT's retransmit ladder (~10s). The LAN multicast is ONE cheap subnet packet (not the unicast ping fan-out, not the WAN punch/relay machinery — those stay demand-driven and off in the background); keeping it on a modest cadence is what makes same-room delivery instant. Fires regardless of foreground while online.
            // EDGES, NOT A CADENCE (Nick 2026-11-07): the beacon goes once per session and once after each network change (both clear `last_lan_beacon`); every device that hears it answers once, straight back (the LanPeerDiscovered arm). It used to repeat every 20-30 s on every screen — 1,458 multicasts in six idle hours.
            if self.core.lan_beacon_due_at(now).is_some_and(|at| now >= at) {
                // The person's handle proof, the session's or (ferros) PhotonKeys': a ferros Photon beacons too, so its siblings on the LAN learn where it is (PHOTON.md M3).
                if let (Some(hp), Some(hq), Some(checker)) = (
                    self.core.our_handle_proof(),
                    self.core.handle_query.as_ref(),
                    self.core.status_checker.as_ref(),
                ) {
                    self.core.last_lan_beacon = Some(now);
                    checker.send_lan_broadcast(hp, hq.port());
                }
            }
        }

        self.tick_prof_add("proto: presence", __r.elapsed().as_secs_f32() * 1000.0);
        let __r = Instant::now();
        // Periodic OWN-chain re-fold — the reliable doorbell for fleet membership changes (docs/pairing-v2.md). The hub `fleet` event is the instant path but best-effort; this catches a device add/remove that arrived while our WebSocket was down. Reconciling siblings re-seeds the answerable-pubkey set, so a newly-added device starts getting pong answers (stops showing offline) and appears in the Fleet list without a relaunch. 45s: brisk enough that a just-added device goes live within a sweep, slow enough to be a negligible one-fetch background poll.
        // Demand-driven (2026-09-02): the refold poll runs only while a Settings page is open (the Fleet list is what it feeds); the hub `fleet` event remains the instant background path, and app-start does one refold via last_fleet_refold starting None.
        if self.fleet_refold_due_at(now).is_some_and(|at| now >= at) {
            if let Some(our_hp) = self.core.our_handle_proof() {
                self.core.last_fleet_refold = Some(now);
                self.core.refold_own_chain(our_hp);
                // Roster-pull backstop (B4): an exhausted pull used to wait on "the next fleet event", which never comes with the WebSocket down — no roster until relaunch. This edge re-arms a small budget at the refold cadence; success clears the flag, failure re-exhausts and the next sweep tries again.
                if self.core.roster_pull_exhausted && self.core.roster_pull_rx.is_none() {
                    self.core.roster_pull_exhausted = false;
                    self.core.needs_initial_roster_pull = true;
                    self.core.roster_pull_retries_left = 2;
                    crate::log(
                        "FLEET: refold edge re-arming the exhausted roster pull (2 attempts)",
                    );
                }
            }
        }

        // The checkpoint spine driver rides the same fleet sweep cadence: lazy vault load, outcome drain, and the bootstrap/rotation mint edges.
        if matches!(
            self.state,
            AppState::Ready | AppState::Conversation | AppState::ConversationPanel(_) | AppState::Settings(_) | AppState::AddDevice
        ) {
            self.core.ckpt_tick();
        }

        // Stalled-address re-fetch — the deadlock breaker for flaky-fgtw address discovery.
        // A contact whose address fetch failed sits with `ip = None`: its CLUTCH offer can't send (send needs an address), name/avatar never arrive (they ride the pong, which needs a reachable path), and the ceremony loops keygen forever. There is no periodic address re-fetch otherwise, so while any non-self contact is Pending-CLUTCH with no address, pulse a lightweight background resume (gossip + registry resolve below). A single success learns the address, fire-on-learn punches, the offer sends, and the pong then carries name/avatar. Self-limiting: stops the moment the address lands. (Stopgap for the peer-gossip fix, TICKETS T0.)
        const STALLED_ADDR_REFETCH: std::time::Duration = std::time::Duration::from_secs(15);
        // EXPONENTIAL BACKOFF on the refetch (battery, 2026-09-02): a Pending contact that never resolves (era-split debris) ran this full registry+punch cycle every 15s for hours. 15s→30s→…→~32min; any LEARNED address resets the streak (the success edge), as does an address-bearing gossip merge re-entering thru the same harvest.
        // Every signed-in screen: the conversation panel was missing (it shipped after this gate), so a group post or a deferred send queued while it was open sat until the panel closed (Brittany 2026-10-25: an 18 s wrap stall that split a new molecule).
        if matches!(
            self.state,
            AppState::Ready | AppState::Conversation | AppState::ConversationPanel(_) | AppState::Settings(_) | AppState::AddDevice
        ) {
            // THE PULSE RUNS FOR THE RELAY-ONLY TOO (field 2026-09-17, Jon's Mac ↔ Nick's phone — "are we just missing a punch?"): this registry resolve + punch is the ONLY path that turns a published address into a validated one, and it was gated on a PENDING contact with no address at all — so a Complete friend reachable only over the relay was never resolved and never punched from this side. Nick's phone punched Jon only because some other Pending contact happened to keep his pulse alive; Jon's Mac had none and fired zero punches all day. An online contact with no validated path is stalled by the same definition the resolver uses, so it keeps the pulse alive under the same backoff.
            let blocked = self.core.contacts.iter().any(|c| {
                self.core.has_remote(c)
                    && ((c.ip.is_none() && c.clutch_state == crate::types::ClutchState::Pending)
                        || (c.is_online && c.validated_path.is_none() && c.clutch_state == crate::types::ClutchState::Complete))
            });
            let interval = STALLED_ADDR_REFETCH * (1u32 << self.core.stalled_refetch_streak.min(7));
            let due = self
                .core
                .last_stalled_refetch
                .is_none_or(|last| now.duration_since(last) >= interval);
            // Harvest every tick while blocked: a record for a stalled contact may have landed in the shared peer store — from our own fgtw fetch OR from a phonebook-gossip response.
            // Adopt it as the contact's address so the offer can send; fire-on-learn does the rest.
            // The harvest clones the whole peer store; once a second is plenty for an address that arrives by gossip (it ran every vsync, 2 ms a tick on an idle phone).
            let harvest_due = self.core.last_peer_harvest.is_none_or(|t| now.duration_since(t) >= std::time::Duration::from_secs(1));
            timed!("phonebook-harvest", if blocked && harvest_due {
                self.core.last_peer_harvest = Some(now);
                let recs = self
                    .core
                    .peer_store
                    .as_ref()
                    .map(|s| s.lock().unwrap().get_all_peers())
                    .unwrap_or_default();
                if !recs.is_empty() {
                    // CHANGE, not just absence (Nick 2026-10-01, the Theresa flap): the old harvest adopted only for contacts with NO address, so a friend whose home IP moved kept a STALE one forever — her pushed record sat in the store while every punch fired at the old address, and the only healer was HER side's coordinated punch. The one reconciler now applies any store record that DIFFERS from the endpoint rows, for every contact still hunting a path (a validated path stands until its own keepalive verdict); merge_peer's signed newest-wins makes "differs" mean "fresher".
                    let locked: Vec<[u8; 32]> = self
                        .core
                        .contacts
                        .iter()
                        .filter(|c| c.is_sibling && c.locked_out)
                        .filter_map(|c| c.device_key())
                        .collect();
                    let mut learned = 0usize;
                    for rec in &recs {
                        learned += super::peers::adopt_endpoint_into(
                            &mut self.core.contacts,
                            &locked,
                            rec.handle_proof,
                            *rec.device_pubkey.as_bytes(),
                            rec.ip,
                            rec.lan_addr().as_slice(),
                            rec.local_seen,
                            true,
                        );
                    }
                    if learned > 0 {
                        self.core.stalled_refetch_streak = 0;
                        self.core.stalled_gossip_asked = false;
                        self.ping_contacts();
                        self.core.attach_address_edge("a phonebook record was adopted");
                    }
                }
                // Persist on the growth edge, observed here where the store is already in hand. Marks dirty; the tick's debounce gate does the off-thread write, coalescing a burst of gossip merges into one.
                if recs.len() != self.core.peer_store_persisted_len {
                    self.core.peer_store_persisted_len = recs.len();
                    self.core.request_peer_persist();
                }
            });
            // Every 15s while blocked (backing off): a round of phonebook gossip to the peers, and fgtw.org only after a round that taught nothing. This used to also fire `query_resume`, which replays the ENTIRE attest (contacts load, cloud sync, roster pull, fleet key sync — 749 full replays in one logged session, and the roster-pull storm rode it via needs_initial_roster_pull). The resume's only job here was the announce echo that learned addresses, and the per-record registry resolve below does that properly now.
            if blocked && due {
                self.core.last_stalled_refetch = Some(now);
                self.core.stalled_refetch_streak += 1; // u32, one per stalled-refetch cycle
                // PEERS FIRST, fgtw.org ONLY WHEN THEY DO NOT ANSWER (Nick 2026-11-09: "Peers first, fgtw.org never, unless peers don't answer").
                // Every sibling and contact holds a phonebook, so the pulse asks them, at every address we hold for them: a proven path, else the best candidate, since a sibling on the LAN or a friend with an open mapping answers there too.
                // fgtw.org is asked on the NEXT pulse only if this round taught nothing: the harvest above resets the streak and clears `stalled_gossip_asked` the moment a gossiped record lands, so a round that answered never reaches the seed.
                // With no address held for anyone (a cold first start), there is no peer to ask, and the seed is the one party reachable without knowing anyone.
                let mut targets: Vec<std::net::SocketAddr> = Vec::new();
                for c in self.core.contacts.iter().filter(|c| self.core.has_remote(c)) {
                    let Some((addr, alt)) = c.race_addrs() else { continue };
                    for a in std::iter::once(addr).chain(alt) {
                        if !targets.contains(&a) {
                            targets.push(a);
                        }
                    }
                }
                if !targets.is_empty() && !self.core.stalled_gossip_asked {
                    self.core.stalled_gossip_asked = true;
                    crate::logf!("FGTW: a contact has no proven path — asking {} peer address(es) for their phonebooks; fgtw.org only if they teach nothing", targets.len());
                    if let Some(checker) = self.core.status_checker.as_ref() {
                        for addr in targets {
                            checker.send_phonebook_request(addr);
                        }
                    }
                } else {
                    self.core.stalled_gossip_asked = false;
                    // THE BOOTSTRAP IS THE LAST RUNG (the owner 2026-11-18: "If I don't see anyone on the LAN with a broadcast and my WAN is not hitting anything, then we should probably use the bootstrap, otherwise? FGTW baby!!!"): while a LAN beacon was heard on this network or any device of ours or a friend's answers, the mesh is asked (siblings' address books, then the friends' and peers' phonebooks above) and fgtw.org is not; nor before every contact we can ping has had its verdict (mesh_silent).
                    if self.core.mesh_heard() {
                        crate::log("FGTW: a contact has no proven path, but peers answer here (a LAN beacon or a device online) — their phonebooks are asked again next pulse; fgtw.org stays the last rung");
                    } else if !self.core.mesh_silent() {
                        crate::log("FGTW: a contact has no proven path and nobody has answered yet, but not every contact has had its verdict — fgtw.org waits for that");
                    } else {
                        if targets.is_empty() {
                            crate::log("FGTW: a contact has no proven path, no LAN beacon was heard and no peer answers — asking fgtw.org");
                        } else {
                            crate::log("FGTW: no LAN beacon was heard and no peer answers — asking fgtw.org");
                        }
                        self.core.resolve_stalled_addresses_from_seed();
                    }
                }
            }
            // Apply whatever the seed answered (a resolve spawned on an earlier tick).
            if self.drain_pb_resolve() {
                { needs_redraw = true; self.core.note_redraw(); }
            }
            // Deferred wire half of sends whose bubbles rendered last frame.
            if self.core.drain_pending_sends() {
                { needs_redraw = true; self.core.note_redraw(); }
            }
            // GROUP posts (docs/molecules.md step 4): chat rows and control rows, same frame fence, fanned to every standing member.
            if self.core.drain_molecule_posts() {
                { needs_redraw = true; self.core.note_redraw(); }
            }
        }

        self.tick_prof_add("proto: refold+spine+refetch", __r.elapsed().as_secs_f32() * 1000.0);
        let __r = Instant::now();
        // Drain per-contact presence + CLUTCH ceremony updates (pongs → is_online/ip; offers/KEM/complete → ceremony progress), plus the three background-job result channels (keygen / KEM-encap / ceremony-expand). The `timed!` macro (hoisted to the top of this fn) logs any arm blocking the UI thread > 50ms.
        if timed!("check_status_updates", self.check_status_updates()) {
            { needs_redraw = true; self.core.note_redraw(); }
        }
        self.tick_prof_add("proto: status (timed)", __r.elapsed().as_secs_f32() * 1000.0);
        let __r = Instant::now();
        // Ring colours are DERIVED state — recompute and diff every tick, repaint on any change (see painted_ring_tiers).
        {
            let tiers: Vec<u32> = self
                .core
                .contacts
                .iter()
                .map(|c| self.core.row_ring_tier(c))
                .collect();
            if tiers != self.painted_ring_tiers {
                self.painted_ring_tiers = tiers;
                match self.ready_ring_damage() {
                    // The contacts list shows presence by the rows' rings alone: each ring that changed is drawn again in its own box, the rest of the frame left as it is (a ring is local: a whole frame for it drew everything else again unchanged).
                    // Kept as state, as the dirty flag is (below), so a headless tick's change still reaches the next visible frame.
                    Some(rects) => {
                        for r in rects {
                            if !self.ring_damage.contains(&r) {
                                self.ring_damage.push(r);
                                self.core.note_redraw();
                            }
                        }
                    }
                    None => {
                        { needs_redraw = true; self.core.note_redraw(); }
                        // Marked here, not via the return: the Android service tick runs this headless and drops the bool — but it still updated painted_ring_tiers above, so on resume the diff read "already painted" and the ring stayed stale until a click (field, 2026-08-08). The dirty flag is state; it survives to the first visible frame.
                        self.core.mark_dirty();
                    }
                }
            }
        }
        self.tick_prof_add("proto: ring tiers", __r.elapsed().as_secs_f32() * 1000.0);
        let __r = Instant::now();
        if timed!("check_clutch_keygens", self.core.check_clutch_keygens()) {
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // Serialized keygen queue: once the in-flight keygen (if any) has completed and cleared its flag above, start the next Pending-keyless contact's keygen. One McEliece at a time keeps the UI responsive on a multi-contact launch instead of spawning them all at once.
        timed!(
            "spawn_next_pending_keygen",
            self.spawn_next_pending_keygen()
        );
        if timed!("check_clutch_kem_encaps", self.core.check_clutch_kem_encaps()) {
            { needs_redraw = true; self.core.note_redraw(); }
        }
        if timed!("check_clutch_kem_decaps", self.core.check_clutch_kem_decaps()) {
            { needs_redraw = true; self.core.note_redraw(); }
        }
        if timed!("check_clutch_ceremonies", self.check_clutch_ceremonies()) {
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // Deferred own-avatar recovery: the pin arrives with the fleet settings, after the session restore that wanted it.
        // Our siblings first (once per fleet avatar stamp, when one that can answer is online); fgtw.org only once nobody answers here and every contact has had its verdict (mesh_silent; the owner 2026-11-18: the bootstrap is the last rung). On ferros the siblings are the only way.
        if let Some(seed) = self.core.self_avatar_recover_pending {
            if self.device_avatar_pixels.is_some() {
                self.core.self_avatar_recover_pending = None;
            } else {
                self.want_own_avatar_from_siblings();
                if self.core.mesh_silent() && self.core.spawn_self_avatar_recover(seed) {
                    self.core.self_avatar_recover_pending = None;
                }
            }
        }

        // Freshly re-minted reader secrets need a slot at their new address (see the mint edge). Off-thread: each grant is a blocking upload.
        if !self.core.scoped_regrant_pending.is_empty() {
            let secrets = std::mem::take(&mut self.core.scoped_regrant_pending);
            if let (Some(kp), Some(hp), Some(our_pid), Some(storage)) = (
                self.core.device_keypair.clone(),
                self.core.our_handle_proof(),
                self.core.own_party_id(),
                self.core.storage.as_ref().map(Arc::clone),
            ) {
                std::thread::spawn(move || {
                    // A grant serves OUR published blob, so the purpose carries OUR pid (the publisher).
                    let purpose = crate::ui::avatar_scoped::avatar_purpose(&our_pid);
                    for kek in secrets {
                        crate::ui::avatar_scoped::grant_reader(&kek, &purpose, &kp, &hp, &storage);
                    }
                });
            }
        }

        self.tick_prof_add("proto: clutch drains (timed)", __r.elapsed().as_secs_f32() * 1000.0);
        let __r = Instant::now();
        // A sibling pair just became egged — a consent edge worth a GROW so its wrap exists without waiting for the sponsor's confirm path (docs/fleet-key.md: growth never mints). Edge-driven off the ceremony drain, never polled.
        if std::mem::take(&mut self.core.fanout_grow_pending) {
            crate::log("FANOUT: newly egged sibling — growing so it gets a wrap");
            self.core.spawn_fleet_key_grow();
            // The same edge is the first a new sibling can open a chain push: the whole push at its fold went out before its pair existed and was marked sent (Emma's 3a, 2026-11-24: her desktop pushed its group to the 3a 13 s before their ceremony, and the group never reached it). Every chain, group rosters with them, goes again now.
            crate::log("CHAIN-SYNC: a sibling's pair just completed — every chain goes to it again");
            self.core.lane_pushed_pos.clear();
            self.core.chain_pushed_osc.clear();
            self.core.molecule_roster_pushed.clear();
        }

        // Drain handle_query results. `try_recv` is non-blocking; we collect into local Vecs so the immutable borrow on `handle_query` ends before the `&mut self` handlers run. Three channels feed in: attestation results, connectivity changes, handle searches.
        let mut drained: Vec<QueryResult> = Vec::new();
        let mut drained_searches: Vec<crate::ui::state::SearchResult> = Vec::new();
        // The connectivity flag moved (asked for after the drain: the handle query is borrowed while it runs).
        let mut online_moved = false;
        if let Some(hq) = self.core.handle_query.as_ref() {
            while let Some(result) = hq.try_recv() {
                drained.push(result);
            }
            while let Some(online) = hq.try_recv_online() {
                // The worker says so on its first look and on each change; the screen moves only on a change of the flag it draws from.
                if online == self.online {
                    continue;
                }
                // The ring follows network_reachable (this flag OR a peer heard), compared in the tick, so a peer-only network reads as online too.
                self.online = online;
                online_moved = true;
            }
            while let Some(search) = hq.try_recv_search() {
                drained_searches.push(search);
            }
        }
        if online_moved {
            { needs_redraw = true; self.core.note_redraw(); }
        }
        for result in drained {
            timed!("on_query_result", self.on_query_result(result));
            { needs_redraw = true; self.core.note_redraw(); }
        }
        for search in drained_searches {
            self.on_search_result(search);
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // The fleet machines' jobs (fgtw::flow): signed frames and approve publishes for Depart; signed frames, the registry read, the bind and the grow for Add; back from their threads.
        let flow_done: Vec<FlowDone> = self.core.flow_rx.try_iter().collect();
        for done in flow_done {
            match done {
                FlowDone::Built { id, result } => self.depart_step(fgtw::flow::Event::Built { id, result: result.as_deref().map_err(|e| e.as_str()) }),
                FlowDone::Approved { leaver, result } => self.depart_step(fgtw::flow::Event::Approved { leaver, result: result.as_ref().map_err(|e| e.as_str()) }),
                FlowDone::AddBuilt { id, result } => self.add_step(fgtw::flow::Event::Built { id, result: result.as_deref().map_err(|e| e.as_str()) }),
                FlowDone::AddListed(Ok(reqs)) => {
                    // Photon has no per-request "owned by another fleet" check; the registry list itself is member-gated.
                    self.add_step(fgtw::flow::Event::Listed { reqs: &reqs, owned_elsewhere: &[] });
                }
                FlowDone::AddListed(Err(e)) => self.add_step(fgtw::flow::Event::ListFailed { reason: &e }),
                FlowDone::AddBound { device, result } => self.add_step(fgtw::flow::Event::Bound { device, result: result.as_ref().map(|_| ()).map_err(|e| e.as_str()) }),
                FlowDone::AddGrown { device, result } => self.add_step(fgtw::flow::Event::Grown { device, result: result.as_deref().map_err(|e| e.as_str()) }),
            }
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // Ideas page: acks and statuses from the gripe threads (ideas.rs).
        if self.drain_gripe_events() {
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // The Octopus page: the word typed into the Diagnostics note opens it, and its one request's answer lands here.
        if self.octopus_unlock_check() | self.drain_octopus() {
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // Diagnostics log-submit results (off-thread FGTW upload).
        let log_submit_updates: Vec<Result<(), String>> = self
            .log_submit_rx
            .as_ref()
            .map(|rx| rx.try_iter().collect())
            .unwrap_or_default();
        for update in log_submit_updates {
            self.log_submit_inflight = false;
            match update {
                Ok(()) => {
                    self.core.say(tr(Msg::LogSent).into_owned());
                    // Clear the note once it's been submitted so the next submit starts blank. MUST be the widget's clear() — wiping `chars` directly leaves cursor/widths stale, and the next cursor paint slices widths[..cursor] out of range → panic → abort (this was the "submit a log → app dies" crash).
                    if let Some(tb) = self.settings_note_textbox.as_mut() {
                        tb.clear();
                    }
                    crate::log("DIAG: log submitted to FGTW");
                    // Clear on success, so the next submit carries only what happened SINCE. Submitting and then clearing by hand was the ritual this replaces, and forgetting it re-sends everything already on the server — duplicate lines that make the next log harder to read, not easier. The copy that matters is on FGTW; the local file's only remaining job is to accumulate what comes next.
                    crate::clear_log();
                    // Baseline AFTER the clear so the pill greys until something genuinely new lands.
                    self.log_submitted_len = Some(crate::log_size_bytes());
                }
                Err(e) => {
                    self.core.say(tr(Msg::SendFailed(&e)).into_owned());
                    crate::logf!("DIAG: log submit failed: {}", e);
                }
            }
            { needs_redraw = true; self.core.note_redraw(); }
        }

        self.tick_prof_add("proto: drains", __r.elapsed().as_secs_f32() * 1000.0);
        let __r = Instant::now();
        // The auto-update checkbox is the first linked-settings consumer: a user toggle writes updates.auto (born linked, so the whole fleet follows; unlink comes with the per-setting link affordance). Poll-then-set keeps the borrow simple.
        let autoupdate_toggle = self
            .settings_autoupdate_check
            .as_mut()
            .map(|cb| (cb.take_toggle(), cb.is_checked()));
        if let Some((true, checked)) = autoupdate_toggle {
            if self.core.settings_set("updates.auto", vsf::VsfType::u0(checked)) {
                crate::logf!("SETTINGS: updates.auto = {} (linked write)", checked);
            }
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // Vibrate/ring toggles (Notifications): fleet-wide linked writes. Enforcement is the alert paths' side (ring gate in ring_alert; vibration rides Kotlin — follow-up).
        // Poll all three first (each take_toggle borrows self mutably), then write — settings_set needs &mut self too.
        let vib_msg = self
            .settings_vibrate_msg_check
            .as_mut()
            .map(|c| (c.take_toggle(), c.is_checked()));
        let ring_wave = self
            .settings_ring_wave_check
            .as_mut()
            .map(|c| (c.take_toggle(), c.is_checked()));
        let vib_wave = self
            .settings_vibrate_wave_check
            .as_mut()
            .map(|c| (c.take_toggle(), c.is_checked()));
        // The new-message chime was drawn but never saved or read (Nick 2026-10-25, the stub sweep): it joins the same linked write.
        let chime = self.settings_chime_check.as_mut().map(|c| (c.take_toggle(), c.is_checked()));
        for (toggle, key) in [
            (chime, "notify.chime"),
            (vib_msg, "notify.vibrate_msg"),
            (ring_wave, "notify.ring_wave"),
            (vib_wave, "notify.vibrate_wave"),
        ] {
            if let Some((true, checked)) = toggle {
                if self.core.settings_set(key, vsf::VsfType::u0(checked)) {
                    crate::logf!("SETTINGS: {} = {} (linked write)", key, checked);
                }
                self.sync_notify_prefs();
                { needs_redraw = true; self.core.note_redraw(); }
            }
        }


        // Show edit history: LINKED write (a view preference follows the person across their fleet); the live flag flips immediately so the open strip re-renders this frame.
        let history_toggle = self
            .settings_history_check
            .as_mut()
            .map(|cb| (cb.take_toggle(), cb.is_checked()));
        if let Some((true, checked)) = history_toggle {
            self.chat_history = checked;
            if self.core.settings_set("chat.history", vsf::VsfType::u0(checked)) {
                crate::logf!("SETTINGS: chat.history = {} (linked write)", checked);
            }
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // Hard-logs toggle: arm THIS device for 24h (the value stored is the arm time; the sink self-expires) — device-local via unlink, mirroring the display.zoom pattern. Arming flips the sink NOW (a flush edge).
        // Hold every wave on this device: device-local (unlinked) bool, default ON; the merge path reads `wave_hold` live.
        let wave_hold_toggle = self
            .settings_wave_hold_check
            .as_mut()
            .map(|cb| (cb.take_toggle(), cb.is_checked()));
        if let Some((true, checked)) = wave_hold_toggle {
            self.wave_hold = checked;
            let now = vsf::eagle_time_oscillations();
            if self.core.ensure_fleet_settings() {
                let fs = self.core.fleet_settings.as_mut().unwrap();
                if fs.linked("waves.hold") {
                    fs.set_link("waves.hold", false, now);
                }
                if fs.set("waves.hold", vsf::VsfType::u0(checked), now) {
                    crate::logf!("SETTINGS: waves.hold = {} (device-local)", checked);
                    self.core.persist_and_push_settings();
                }
            }
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // The ideas ticker: device-local, default OFF (ideas.rs).
        let ticker_toggle = self.settings_ideas_ticker_check.as_mut().map(|cb| (cb.take_toggle(), cb.is_checked()));
        if let Some((true, checked)) = ticker_toggle {
            self.set_ideas_ticker(checked);
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // The phone's voice processing: device-local (unlinked) bool, default OFF; the switch flips now and applies at the next stream open (the next wave).
        let voice_dsp_toggle = self
            .settings_voice_dsp_check
            .as_mut()
            .map(|cb| (cb.take_toggle(), cb.is_checked()));
        if let Some((true, checked)) = voice_dsp_toggle {
            crate::platform::audio::VOICE_DSP.store(checked, std::sync::atomic::Ordering::Relaxed);
            let now = vsf::eagle_time_oscillations();
            if self.core.ensure_fleet_settings() {
                let fs = self.core.fleet_settings.as_mut().unwrap();
                if fs.linked("waves.voice_dsp") {
                    fs.set_link("waves.voice_dsp", false, now);
                }
                if fs.set("waves.voice_dsp", vsf::VsfType::u0(checked), now) {
                    crate::logf!("SETTINGS: waves.voice_dsp = {} (device-local)", checked);
                    self.core.persist_and_push_settings();
                }
            }
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // Save beam video: a beam key like the page's others (this device, or the fleet when it follows), default OFF; applies from the next wave.
        let beam_save_toggle = self
            .settings_beam_save_check
            .as_mut()
            .map(|cb| (cb.take_toggle(), cb.is_checked()));
        if let Some((true, checked)) = beam_save_toggle {
            self.write_beam("beam.save_video", vsf::VsfType::u0(checked));
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // A wave is a call to Android: device-local (unlinked) bool, default ON; flips now, applies at the next wave start.
        let in_call_toggle = self
            .settings_in_call_check
            .as_mut()
            .map(|cb| (cb.take_toggle(), cb.is_checked()));
        if let Some((true, checked)) = in_call_toggle {
            crate::platform::audio::IN_CALL_MODE.store(checked, std::sync::atomic::Ordering::Relaxed);
            let now = vsf::eagle_time_oscillations();
            if self.core.ensure_fleet_settings() {
                let fs = self.core.fleet_settings.as_mut().unwrap();
                if fs.linked("waves.in_call") {
                    fs.set_link("waves.in_call", false, now);
                }
                if fs.set("waves.in_call", vsf::VsfType::u0(checked), now) {
                    crate::logf!("SETTINGS: waves.in_call = {} (device-local)", checked);
                    self.core.persist_and_push_settings();
                }
            }
            { needs_redraw = true; self.core.note_redraw(); }
        }
        let hardlogs_toggle = self
            .settings_hardlogs_check
            .as_mut()
            .map(|cb| (cb.take_toggle(), cb.is_checked()));
        if let Some((true, checked)) = hardlogs_toggle {
            let now = vsf::eagle_time_oscillations();
            crate::set_hard_logs(checked.then_some(now));
            if self.core.ensure_fleet_settings() {
                let fs = self.core.fleet_settings.as_mut().unwrap();
                if fs.linked("logs.hard") {
                    fs.set_link("logs.hard", false, now);
                }
                // Armed = the arm TIME (a timestamp is an e); disarmed = an honest u0(false).
                let val = if checked {
                    vsf::VsfType::e(vsf::types::EtType::e6(now))
                } else {
                    vsf::VsfType::u0(false)
                };
                if fs.set("logs.hard", val, now) {
                    crate::logf!(
                        "SETTINGS: logs.hard {} (device-local, 24h self-expiry)",
                        if checked { "armed" } else { "disarmed" }
                    );
                    self.core.persist_and_push_settings();
                }
            }
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // You-page default-share toggles: checked = the field auto-shares with NEW contacts (the always-shared display name has no box). Poll-then-set keeps the borrow simple; the key syncs fleet-wide like the value it gates.
        let share_writes: Vec<(String, bool)> = self
            .you_fields
            .iter_mut()
            .filter_map(|pf| {
                let cb = pf.share_cb.as_mut()?;
                cb.take_toggle()
                    .then(|| (pf.field_id.clone(), cb.is_checked()))
            })
            .collect();
        for (fid, checked) in share_writes {
            crate::logf!("SETTINGS: card field {} is {} to a contact newly met", fid, if checked { "handed" } else { "not handed" });
            self.core.set_card(vec![crate::network::fgtw::card::Change::Default { label: fid, on: checked }]);
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // Desktop resident-mode toggle: the OS autostart artifact IS the stored setting (platform::autostart — nothing in the vault to desync), and the live flag follows it immediately, so unchecking makes the very next close a real quit. A write failure reverts the box and says why.
        #[cfg(not(target_os = "android"))]
        {
            let bg_toggle = self
                .settings_background_check
                .as_mut()
                .map(|cb| (cb.take_toggle(), cb.is_checked()));
            if let Some((true, checked)) = bg_toggle {
                let result = if checked {
                    crate::platform::autostart::enable()
                } else {
                    crate::platform::autostart::disable()
                };
                match result {
                    Ok(()) => {
                        // The veto marker is the durable half of the choice — background is default-ON, so "off" must survive restarts (the artifact alone would just re-enroll next launch).
                        crate::platform::autostart::set_background_desired(checked);
                        self.resident_mode = checked;
                        crate::logf!(
                            "RESIDENT: background mode {} (login item {})",
                            if checked { "ON" } else { "OFF" },
                            if checked { "written" } else { "removed" }
                        );
                        if checked && !self.tray_spawned {
                            if let Some(proxy) = self.core.event_proxy.clone() {
                                crate::platform::tray::spawn(proxy);
                                self.tray_spawned = true;
                            }
                        }
                    }
                    Err(e) => {
                        crate::logf!("RESIDENT: login-item change failed: {}", e);
                        if let Some(cb) = self.settings_background_check.as_mut() {
                            cb.set_checked(!checked);
                        }
                        self.core.say(tr(Msg::CouldntChangeLoginItem(&e)).into_owned());
                    }
                }
                { needs_redraw = true; self.core.note_redraw(); }
            }
        }

        // Bulletproof-bridge toggle: the lifeline unit/agent artifact IS the setting (platform::lifeline) — write/remove it, revert the box and say why on failure.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let ll_toggle = self
                .settings_lifeline_check
                .as_mut()
                .map(|cb| (cb.take_toggle(), cb.is_checked()));
            if let Some((true, checked)) = ll_toggle {
                let result = if checked {
                    crate::platform::lifeline::enable()
                } else {
                    crate::platform::lifeline::disable()
                };
                match result {
                    Ok(()) => {
                        crate::logf!(
                            "LIFELINE: bulletproof bridge {} (unit/agent {})",
                            if checked { "ON" } else { "OFF" },
                            if checked { "written" } else { "removed" }
                        );
                    }
                    Err(e) => {
                        crate::logf!("LIFELINE: enrolment change failed: {}", e);
                        if let Some(cb) = self.settings_lifeline_check.as_mut() {
                            cb.set_checked(!checked);
                        }
                        self.core.say(tr(Msg::LifelineChangeFailed(&e)).into_owned());
                    }
                }
                { needs_redraw = true; self.core.note_redraw(); }
            }
        }

        // Release's mismatch line clears the moment the handle is typed again: Remove told once more puts the machine back to a plain TypeHandle (event-shown, interaction-cleared, no timers).
        if self.settings_removeshred_armed
            && matches!(self.depart.as_ref().map(|m| m.removal()), Some(fgtw::flow::depart::Removal::TypeHandle { wrong: true }))
            && self.release_confirm_tb.as_ref().is_some_and(|tb| !tb.chars.is_empty())
        {
            self.depart_step(fgtw::flow::Event::User(fgtw::flow::UserOp::Remove));
            { needs_redraw = true; self.core.note_redraw(); }
        }
        // The shred's mismatch line clears the same way.
        if self.security_wrong && self.release_confirm_tb.as_ref().is_some_and(|tb| !tb.chars.is_empty()) {
            self.security_wrong = false;
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // Clear the "handle didn't match" line as soon as the operator edits the confirm box again — event-shown, interaction-cleared, no timers.
        if self.unattended_confirm_failed {
            let has_text = self
                .unattended_confirm_tb
                .as_ref()
                .map(|tb| !tb.chars.is_empty())
                .unwrap_or(false);
            if has_text {
                self.unattended_confirm_failed = false;
                { needs_redraw = true; self.core.note_redraw(); }
            }
        }

        // Unattended (auto-attest-on-reboot) toggle: a flip does NOT act — it opens the handle-confirmation modal (arming AND disarming this device-becomes-you switch must re-prove the operator, not just whoever reached the unlocked screen). The visual box is reverted immediately; the modal's verified confirm is what actually writes state.
        let unattended_toggle = self
            .settings_unattended_check
            .as_mut()
            .map(|cb| (cb.take_toggle(), cb.is_checked()));
        if let Some((true, checked)) = unattended_toggle {
            // Revert the box to the true current state; the modal owns the real change.
            if let Some(cb) = self.settings_unattended_check.as_mut() {
                cb.set_checked(super::app_core::Core::unattended_enabled());
            }
            self.unattended_confirm = Some(checked); // target_on = where the flip wanted to go
            self.confirm_switch = super::GatedSwitch::Unattended;
            self.unattended_confirm_failed = false;
            if let Some(tb) = self.unattended_confirm_tb.as_mut() {
                tb.clear();
                let id = tb.hit_id();
                self.change_focus(Some(id));
            }
            { needs_redraw = true; self.core.note_redraw(); }
        }

        self.tick_prof_add("proto: toggles", __r.elapsed().as_secs_f32() * 1000.0);
        let __r = Instant::now();
        // AddDevice flow: every edit hands the words typed so far to the Add machine, whose live matcher (fgtw::sponsor::match_words, docs/pairing-v2.md) flags a typo at the exact word it happens and adds on a full 23-word match.
        if matches!(self.state, AppState::AddDevice) {
            let text: String = self
                .textbox
                .as_ref()
                .map(|tb| tb.chars.iter().collect())
                .unwrap_or_default();
            if text != self.add_device_wordcheck_text {
                self.add_device_wordcheck_text = text.clone();
                self.add_step(fgtw::flow::Event::Words { text: &text });
                { needs_redraw = true; self.core.note_redraw(); }
            }
        }

        // New-device JOIN flow: words display + matched flag + membership results.
        let join_updates: Vec<JoinUpdate> = self
            .add_join_rx
            .as_ref()
            .map(|rx| rx.try_iter().collect())
            .unwrap_or_default();
        for update in join_updates {
            match update {
                JoinUpdate::Selected { by, name } => {
                    crate::logf!("JOIN: selected by {}; green, the keys follow the Add there", name);
                    self.join_selected_by = Some(name);
                    self.join_step(fgtw::flow::Event::Picked { by });
                }
                JoinUpdate::Minted(r) => match r {
                    Ok((req, frame)) => {
                        let t = req.t;
                        self.join_req = Some(req);
                        self.join_step(fgtw::flow::Event::Minted { t, result: Ok(&frame) });
                    }
                    Err(e) => self.join_step(fgtw::flow::Event::Minted { t: 0, result: Err(&e) }),
                },
                JoinUpdate::Posted(r) => self.join_step(fgtw::flow::Event::Posted { result: r.as_ref().map(|_| ()).map_err(|e| e.as_str()) }),
                JoinUpdate::FarDirect(devices) => {
                    for (dev, addr, alt) in devices {
                        if let Some(frame) = self.join_far_frame.clone() {
                            self.core.send_frame_direct(frame, dev, addr, alt);
                        }
                    }
                }
                JoinUpdate::FarHanded(reached) => self.join_step(fgtw::flow::Event::FarHanded { reached }),
                JoinUpdate::Joined(fleet_key, session) => {
                    // In the fleet: the machine stops the radios and withdraws a registry copy.
                    self.join_step(fgtw::flow::Event::InFleet);
                    if fleet_key.is_none() {
                        // JOINER SELECTED (docs/lifecycle.md): bound into the chain but the sponsor's human hasn't confirmed — THIS screen going green IS what they're being asked to verify. Flood green, say "Selected!", and HOLD; sign-in fires when the confirm rotation releases the fleet key. The poller re-emits Joined(Some(key)) thru a fresh channel, so the Some-branch below is the single sign-in path.
                        crate::log(
                            "JOIN: bound — GREEN (Selected!), holding for the sponsor's confirm",
                        );
                        self.add_join_words = None;
                        self.add_join_status.clear();
                        self.joiner_selected = true;
                        self.core.mark_dirty();
                        let (tx, rx) = std::sync::mpsc::channel();
                        self.add_join_rx = Some(rx);
                        let hp = session.handle_proof;
                        let kp = self.core.device_keypair.clone();
                        let wake = self.core.event_proxy.clone();
                        let fanout_slot = self.add_join_fanout.clone();
                        std::thread::spawn(move || {
                            let Some(kp) = kp else { return };
                            // ~15 min of 2s polls — the sponsor is a human mid-tap, not a batch job; past this the ceremony is abandoned and a relaunch re-joins cleanly.
                            for _ in 0..(15 * 30) {
                                std::thread::sleep(std::time::Duration::from_secs(2));
                                // The sponsor's grow handed to us over the mesh opens first; the seed's fan-out is the fallback.
                                let pushed = fanout_slot.lock().ok().and_then(|mut s| s.take()).and_then(|blob| {
                                    match crate::network::fgtw::fleet::fanout_open_blob(&hp, &blob, &kp, &session.identity_seed) {
                                        Ok(Some((_, k))) => Some(k),
                                        Ok(None) => {
                                            crate::log("JOIN: a fan-out arrived over the mesh with no wrap for us yet");
                                            None
                                        }
                                        Err(e) => {
                                            crate::logf!("JOIN: a fan-out arrived over the mesh and was refused — {}", e);
                                            None
                                        }
                                    }
                                });
                                let seed = || crate::network::fgtw::fleet::recover_fleet_key(&hp, &kp, &session.identity_seed).ok().flatten();
                                if let Some(k) = pushed.or_else(seed) {
                                    if tx.send(JoinUpdate::Joined(Some(k), session)).is_err() {
                                        return; // screen left — nobody waiting
                                    }
                                    if let Some(w) = wake.as_ref() {
                                        wake_ui(w);
                                    }
                                    return;
                                }
                            }
                        });
                        { needs_redraw = true; self.core.note_redraw(); }
                        continue;
                    }
                    // The confirm landed — leave the green hold and run the normal attest (it now passes the fleet gate). Stash the fleet key to persist once attest sets the vault up.
                    self.joiner_selected = false;
                    self.end_join_flow();
                    self.add_join_rx = None;
                    self.launch_add_mode = false;
                    self.add_join_words = None;
                    self.add_join_status.clear();
                    self.core.pending_fleet_key = fleet_key;
                    self.add_join_handle = None;
                    // Attest with the roots the join thread already derived — no handle re-entry, no second ~1s proof, and no route thru submit_handle's permanence interstitial (this claims nothing new; the fleet exists and we were just bound into it).
                    if let Some(hq) = self.core.handle_query.as_ref() {
                        hq.query_first_attest_with_roots(session);
                        self.enter(LaunchState::Attesting);
                        self.change_focus(None);
                    }
                }
                JoinUpdate::Failed(e) => {
                    // The join is dead: backed out thru its machine (the request withdrawn, the radios off) and its screen taken down with it, back to handle entry with the error visible; a handle typed again asks the question again.
                    self.end_join_flow();
                    self.add_join_status = tr(Msg::JoinFailed(&e)).into_owned();
                }
            }
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // THE SEED IS THE LAST RUNG for what our own devices hold (owner 2026-11-29): a live sibling pushes its fleet state to a device that comes online (fstate_push) and hands our avatar over on its ask, so fgtw.org's copies are read only when no sibling can: none in the fleet, or none heard once every contact has had its verdict (mesh_silent).
        let no_sibling_can = !self.core.contacts.iter().any(|c| c.is_sibling && !c.locked_out) || self.core.mesh_silent();
        // Deferred initial roster pull: once the (async-synced) fleet key lands and no sibling can push the state. One-shot per attest/resume.
        if self.core.needs_initial_roster_pull && self.core.roster_pull_rx.is_none() && self.core.fleet_key_cached().is_some() && no_sibling_can {
            self.core.needs_initial_roster_pull = false;
            crate::log("FLEET: initial roster pull from fgtw.org (no sibling here to push the state)");
            self.core.spawn_roster_pull();
        }
        // Our own avatar's seed sync (newest wins between the slot and ours, and ours published): the same gate.
        if self.core.needs_avatar_sync && no_sibling_can {
            self.core.needs_avatar_sync = false;
            self.core.spawn_avatar_sync();
        }
        // The network moved: a peer's echo names our public address first; fgtw.org only once nobody here answers.
        if let Some(at_move) = self.core.reflexive_reseed_wanted {
            if self.core.our_reflexive.is_some() && self.core.our_reflexive != at_move {
                self.core.reflexive_reseed_wanted = None;
            } else if self.core.mesh_silent() {
                self.core.reflexive_reseed_wanted = None;
                crate::log("TRAVERSE: nobody here echoed our address after the move — asking fgtw.org");
                self.core.reseed_reflexive_from_fgtw();
            }
        }

        // Removal-heal follow-up, winner only (braid.md §14.2): our heal thread won a rotation, so revoke the one fleet-held bearer credential OUTSIDE the fstate slot — the avatar pin. Losers adopted the winner's key off-thread and have nothing to do here.
        // Where the fan-out stands, as each key sync saw it: what a member's lockout re-key waits for (era.rs).
        let seen: Vec<super::era::FanoutSeen> = self.core.fanout_seen_rx.try_iter().collect();
        for s in seen {
            self.adopt_fanout_seen(s);
        }
        if self.core.fleet_rotated_rx.try_iter().count() > 0 {
            // A fan-out this device minted or grew goes to every sibling over the mesh now, fgtw.org's mirror or not.
            self.core.fanout_push_to_siblings();
            self.rotate_avatar_pin();
            // A won rotation is the PCS boundary — fold the fresh fleet key into the epoch spine NOW, not up to a full row-cadence later.
            self.core.ckpt_mint_due = true;
        }

        // Fleet roster pull result: merge into the contact list (re-CLUTCH happens via the serialized keygen kick inside merge_roster_entries). Fleet-event push: a sibling device changed the shared roster (fstate) or the membership chain (fleet) — pull the change NOW instead of at our next attest. This is what makes a friend added on one device appear on the rest of the fleet in about a second.
        let fleet_evts: Vec<(&'static str, [u8; 32])> = self
            .core
            .fleet_evt_rx
            .as_ref()
            .map(|rx| rx.try_iter().collect())
            .unwrap_or_default();
        if !fleet_evts.is_empty() {
            let our_hp = self.core.our_handle_proof();
            let mut refresh_contacts: Vec<[u8; 32]> = Vec::new();
            for (kind, evt_hp) in &fleet_evts {
                if *kind == "request" {
                    // fgtw.org's binding requests for our fleet changed: a hint for the Add machine, which reads again only where the person already looked farther.
                    if our_hp == Some(*evt_hp) {
                        self.add_step(fgtw::flow::Event::ListMayHaveChanged);
                    }
                    continue;
                }
                if *kind == "alias" {
                    // Our alias's device list changed at fgtw.org (a Photon of ours joined, PHOTON.md M3): the settle fetches it, checks it against our chain and keeps it, so a new Photon is a sibling within a second, not at the next launch.
                    if our_hp == Some(*evt_hp) {
                        crate::log("ALIAS: the hub says our device list changed");
                        self.core.spawn_alias_settle("the device list changed");
                    }
                    continue;
                }
                if *kind == "idea" {
                    // A public idea landed or its status moved (docs/ideas.md): fetch the list when the ticker is on or the Ideas page is open — nobody else needs it.
                    if self.ideas_ticker || self.state == AppState::Settings(SettingsPage::Ideas) {
                        self.refresh_public_gripes();
                    }
                    continue;
                }
                if *kind == "release" {
                    // Release notice off the hub — the advisory "go look" a deploy fires: make the next drive_auto_update poll due NOW instead of the jittered 6-8h cadence. Trust is unchanged — the poll fetches the SIGNED manifest thru the stamp window, so the worst a forged notice does is cause a poll. (`1` = due-in-the-past but nonzero, so the ==0 first-launch ramp doesn't swallow it.)
                    crate::log("UPDATE: release notice from the hub — manifest poll due now");
                    self.core.next_update_check_osc = 1;
                    continue;
                }
                if Some(*evt_hp) == our_hp {
                    // OUR fleet: shared-state or membership change — pull it now.
                    match *kind {
                        // The "fstate" notice is no longer a read: a sibling's change reaches us as its own fstate_push, and the slot that notice reports on is only the backup now (Nick 2026-11-07).
                        "friendship" if self.core.roster_pull_rx.is_none() => {
                            self.core.spawn_roster_pull()
                        }
                        "fleet" => {
                            self.core.spawn_fleet_key_sync();
                            // Membership changed: re-fold our own chain so sibling contacts reconcile (fleet weave) — this is how existing members learn about a freshly-added device within ~a second.
                            if !refresh_contacts.contains(evt_hp) {
                                refresh_contacts.push(*evt_hp);
                            }
                        }
                        _ => {}
                    }
                } else if *kind == "fleet"
                    && self.core.contacts.iter().any(|c| c.handle_proof == *evt_hp)
                    && !refresh_contacts.contains(evt_hp)
                {
                    // A CONTACT's fleet chain extended (they added/removed a device) — re-fold so we honour their current device set.
                    refresh_contacts.push(*evt_hp);
                }
            }
            if !refresh_contacts.is_empty() {
                self.core.spawn_contact_fleet_refresh(refresh_contacts);
            }
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // Scheme facts off our own chain (spawn_scheme_refresh): latest wins.
        if let Some(facts) = self.core.fleet_schemes_rx.as_ref().and_then(|rx| rx.try_iter().last()) {
            // The chain's locks on devices outside the membership ride the same read: a lock another device of ours recorded reaches this one here.
            self.adopt_listed_locked(facts.listed_locked.clone());
            let changed = self.core.fleet_schemes.as_ref().map_or(true, |c| c.floor != facts.floor || c.declared != facts.declared || c.locked != facts.locked || c.kinds != facts.kinds);
            if changed {
                crate::logf!(
                    "FLEET: schemes — floor {}, {}/{} declared the basket, {} chain-locked",
                    super::scheme_words(facts.floor),
                    facts.full_count(),
                    facts.members,
                    facts.locked.len()
                );
                self.core.fleet_schemes = Some(facts);
                self.core.mark_dirty();
            }
        }

        // Contact-fleet refresh results: fold-and-honour a friend's current device set, and ARM the fold-respecting trust rule. OUR OWN hp routes to sibling reconcile FIRST and never into any contact's fleet_members — the self-contact and every sibling contact carry our hp, and folding our own fleet into one of them would make it swallow sibling pongs/paths via first-match `knows_device` routing.
        let member_updates: Vec<([u8; 32], Vec<[u8; 32]>, i64, [u8; 32], bool, bool)> = self
            .core
            .contact_members_rx
            .as_ref()
            .map(|rx| rx.try_iter().collect())
            .unwrap_or_default();
        if !member_updates.is_empty() {
            let our_hp = self.core.our_handle_proof();
            let our_device = self.core.device_keypair.as_ref().map(|kp| *kp.public.as_bytes());
            let siblings = sibling_presence_snapshot(&self.core.contacts);
            let mut changed = false;
            let mut to_persist: Vec<usize> = Vec::new();
            let mut successor_checks: Vec<([u8; 32], [u8; 32])> = Vec::new();
            for (hp, mut members, tip_ts, genesis, existed, adopt) in member_updates {
                // The all-zero key is the wire's "no key", never a device (Nick's MacBook 2026-10-20: a phantom sibling 00000000 took pings, history pushes and an offline verdict every 90 s, rotating the active device away from a live desktop).
                let before = members.len();
                members.retain(|d| *d != [0u8; 32]);
                if members.len() != before {
                    crate::logf!("FLEET: {}'s fold named the zero key — dropped", crate::fp(&hp));
                }
                // Tripwire re-arm edge: a result (or the -1 fetch-error sentinel) for this hp ends its pursuit — if the adopted tip still trails the friend's claim, the NEXT stale-claim pong re-fires, naturally paced by ping cadence. No wall clock anywhere.
                self.core.fleet_tip_pursuit.remove(&hp);
                if tip_ts < 0 {
                    continue; // fetch-error sentinel: pursuit cleared above, nothing to adopt
                }
                // A new head for this identity goes out over the mesh now (chain_news), before anything else reads it.
                if adopt {
                    self.core.chain_news(hp);
                }
                if Some(hp) == our_hp {
                    // The fold-freshness tripwire's SENDER half: publish our own chain-tip eagle time to the RX worker, which stamps it into every sealed pong tail (ftip). Every chain-changing path funnels thru this drain, so one line covers attest, device add/remove, roster merge, and the 45s refold. fetch_max inside — a stale R2 self-read can't regress the claim.
                    crate::network::status::set_own_fleet_tip(tip_ts);
                    // The held copy of our chain is current: keep it in the vault for the next launch (docs/peers-are-fgtw.md).
                    self.core.fleet_chain_store();
                    self.reconcile_fleet_siblings(&members);
                    self.core.recompute_fleet_retired();
                    // Our records in our groups that a departed device of ours signed go out again under a current one (a friend refuses the old signer).
                    self.core.resign_departed_own_records();
                    // The chain moved: re-read what it says about schemes (a Declare, a Lock, a join) for the Fleet page.
                    self.core.spawn_scheme_refresh(&hp);
                    // Cutover: OUR fold is the primary registry's truth — converge on the fold-change edge (any member may; writes are idempotent and epoch-guarded, so racing siblings settle).
                    // A device of ours left (an approved departure, fgtw::security UNBIND's rotate step): the fleet key turns over now, on this edge, whichever surviving member sees it first (the worker's epoch guard settles racing siblings), never waiting on fgtw.org's hub notice. The mint wraps the fold after the Remove, so the leaver opens nothing sealed from here on.
                    let ours = self.core.device_keypair.as_ref().map(|kp| *kp.public.as_bytes());
                    let left: Vec<[u8; 32]> = self.core.registry_converged_fold.iter().filter(|m| !members.contains(m)).copied().collect();
                    if !left.is_empty() && ours.is_some_and(|me| members.contains(&me)) {
                        crate::logf!("FLEET: {} device(s) left our fleet ({}); turning the fleet key over", left.len(), left.iter().map(|d| crate::fp(d)).collect::<Vec<_>>().join(", "));
                        self.core.spawn_fleet_key_sync_owing(true);
                    }
                    if self.core.registry_converged_fold != members {
                        // The first fold of a session is the edge our chain loaded: only now can a sibling be told a fleet member from an alias one (alias::alias_only_sibling), so the alias siblings' pair secrets are read again.
                        if self.core.registry_converged_fold.is_empty() && self.core.photon_keys.is_some() {
                            self.core.refresh_alias_pairs();
                        }
                        self.core.registry_converged_fold = members.clone();
                        self.core.spawn_registry_converge(hp, members.clone());
                    }
                    // The fold is stored: the computed ceremony owner follows it (era.rs).
                    self.core.recompute_ceremony_owners("fold adopt");
                    { needs_redraw = true; self.core.note_redraw(); }
                    continue;
                }
                let Some((idx, c)) = self
                    .core
                    .contacts
                    .iter_mut()
                    .enumerate()
                    .find(|(_, c)| c.handle_proof == hp)
                else {
                    // GROUP PEER (docs/molecules.md §2 / step 5): no contact row, but a standing member of a group we hold carries this proof — fold it into the group-scoped trust source. Same monotonic tip gate as a contact; a vanished chain drops the peer's devices (verify-or-withhold).
                    // Standing members of a held group, and the members of records still parked on this very fold or of an offer waiting for its Join (docs/conversations.md Phase 0).
                    let party = self.core.molecule_party_for_proof(&hp);
                    if let Some(party) = party {
                        if !existed {
                            if let Some(p) = self.core.molecule_peers.iter_mut().find(|p| p.party == party) {
                                if !p.devices.is_empty() {
                                    crate::logf!("MOLECULE: peer {}'s chain is GONE — withholding its devices", crate::fp(&hp));
                                    p.devices.clear();
                                    self.core.reseed_molecule_pubkeys();
                                }
                            }
                            continue;
                        }
                        match self.core.molecule_peers.iter_mut().find(|p| p.party == party) {
                            Some(p) if tip_ts < p.fold_ts => {}
                            Some(p) => {
                                let changed_fold = p.devices != members;
                                p.devices = members.clone();
                                p.fold_ts = tip_ts;
                                if changed_fold {
                                    crate::logf!("MOLECULE: peer {} folded — {} device(s)", crate::fp(&hp), members.len());
                                    self.core.reseed_molecule_pubkeys();
                                    // Group wave signals from those devices that waited for this fold are taken now (group_wave.rs).
                                    self.replay_parked_group_signals();
                                }
                            }
                            None => {
                                crate::logf!("MOLECULE: peer {} folded for the first time — {} device(s)", crate::fp(&hp), members.len());
                                self.core.molecule_peers.push(crate::types::molecule::MoleculePeer { party, handle_proof: hp, devices: members.clone(), fold_ts: tip_ts });
                                self.core.reseed_molecule_pubkeys();
                                self.replay_parked_group_signals();
                            }
                        }
                    }
                    continue;
                };
                // IDENTITY ENDED (docs/lifecycle.md D3): the chain VANISHED for a contact we had folded — the owner's last departure purged it. Freeze everything (verify-or-withhold: never destroy local state on a not_found; a lying worker must not fake a death) and render the contact as ended. A reappearing chain routes thru the genesis-pin check below: same genesis clears the flag (worker blip), different genesis = a successor.
                if !existed {
                    if c.fleet_folded_once && !c.identity_ended {
                        crate::logf!("FLEET: {}'s chain is GONE — identity ended by its owner; freezing the contact", crate::fp(&hp));
                        c.identity_ended = true;
                        changed = true;
                        to_persist.push(idx);
                    }
                    continue;
                }
                // GENESIS PIN (docs/lifecycle.md — free must not mean inheritable): first adopted fold pins the generation id; any later fold whose genesis differs is a SUCCESSOR holding a re-claimed name — the same party id derives from the same handle string, so WITHOUT this pin the impostor would inherit the friendship. Refuse the fold, mark superseded, render a stranger. Never overwrite the pin.
                if c.pinned_genesis != [0u8; 32] && c.pinned_genesis != genesis {
                    if !c.identity_superseded {
                        crate::logf!("FLEET: {}'s chain has a DIFFERENT genesis — the name was re-claimed by someone else; refusing the fold, rendering a stranger", crate::fp(&hp));
                        c.identity_superseded = true;
                        changed = true;
                        to_persist.push(idx);
                    }
                    // A different genesis is EITHER an impostor OR a legitimate re-found by the same owner. Probe the succession slot off-thread: only a record with a continuity egg from a PREDECESSOR member verifies against our pin, so an impostor can't force the migration. Collected here, spawned after the loop (can't borrow self while holding `c`); the in-flight guard is applied there so a persisting mismatch probes at most once at a time but re-probes on a later refresh (record may publish late).
                    successor_checks.push((hp, c.pinned_genesis));
                    continue;
                }
                if c.identity_ended {
                    // Same genesis came back — the not_found was a blip, not a death.
                    crate::logf!(
                        "FLEET: {}'s chain is back (same genesis) — un-ending",
                        crate::fp(&hp)
                    );
                    c.identity_ended = false;
                    changed = true;
                }
                // Adoption gate FIRST, before any mutation: a fold lands only when its chain EXTENDS the one this device holds (or the held-chain rule picked it on a fork), never because its tip stamp is newer (security audit FGTW-03: one member stamping the tip far ahead made every later honest op read as stale, including the Remove of that member). An R2 read serving a stale pre-removal chain is a prefix of the held one and does not land. A first fold always lands.
                if c.fleet_folded_once && !adopt {
                    crate::logf!(
                        "FLEET: ignoring a fold for {} that does not extend the chain we hold (tip {}, adopted {})",
                        crate::fp(&hp),
                        tip_ts,
                        c.fleet_members_ts
                    );
                    continue;
                }
                let shrank =
                    c.fleet_folded_once && c.fleet_members.iter().any(|m| !members.contains(m));
                let grew = members.iter().any(|m| !c.fleet_members.contains(m));
                let set_changed = c.fleet_members != members;
                let arming = !c.fleet_folded_once;
                // The members' declared bundles, off the chain this fold came from (it was held before its fold was sent here): kept in the contact so the frame check has them at the next launch.
                let bundles: Vec<fgtw::pq::KeyBundle> = members.iter().filter_map(crate::network::fgtw::fleet::device_bundle).collect();
                if set_changed || arming || tip_ts != c.fleet_members_ts || bundles != c.fleet_bundles {
                    c.fleet_members = members;
                    c.fleet_bundles = bundles;
                    c.fleet_members_ts = tip_ts;
                    c.fleet_folded_once = true; // armed ONLY here, on an adopted fold — never on Err/stale
                    if c.pinned_genesis == [0u8; 32] {
                        c.pinned_genesis = genesis; // first-met pin: the generation this friendship belongs to
                    }
                    changed = changed || set_changed || arming;
                    to_persist.push(idx);
                    // A fold that GREW is the moment a friend's new device becomes answerable — logged, because its absence left a 3.5-hour stale fold unreadable in the field (Emma's new device, 2026-10-21).
                    if grew {
                        crate::logf!("FLEET: {}'s fleet folded — grew to {} device(s)", crate::fp(&hp), c.fleet_members.len());
                    }
                    if shrank {
                        crate::logf!("FLEET: device revoked from {}'s fleet — dropping it from the answerable set", crate::fp(&hp));
                        // Cutover: a departed device also loses its endpoint rows — keeping them would keep pinging and relaying to hardware the identity disowned (the fold is the truth; the registry pop-swaps it out on the owner's side).
                        let fold = c.fleet_members.clone();
                        c.device_endpoints.retain(|ep| fold.contains(&ep.pubkey));
                    }
                    // Fold-race self-heal: a peer's NEW device can drive the ceremony before we folded it — its CLUTCH SPEC was rejected as "not in contacts", and it gives up before our fold lands. Now that the fold makes that sibling answerable, re-arm our offer so the ceremony re-fires to it (prompting its KEM, which the PT gate now accepts). Only for an unfinished ceremony that grew a member — never disturb a Complete one.
                    if grew && c.clutch_state != crate::types::ClutchState::Complete {
                        // §4.2: only the ceremony owner re-arms — a parked sibling re-arming here would revive its competing round.
                        if ceremony_parked_by(c, our_device, &siblings) {
                            crate::logf!("CLUTCH: {} fleet grew but ceremony is parked — owner re-arms, not us", crate::fp(&hp));
                        } else {
                            c.clutch_offer_sent = false;
                            crate::logf!("CLUTCH: {} fleet grew mid-ceremony — re-arming offer to reach the folded device", crate::fp(&hp));
                        }
                    }
                }
            }
            if changed {
                // A fold moved: a device still answered for by a sibling device after this is news again, so its refresh edge re-arms.
                self.core.cross_answer_refreshed.clear();
                self.core.reseed_contact_pubkeys(); // rebuild answerable set BEFORE persist: an in-flight pong this tick already sees the revoked device gone
                { needs_redraw = true; self.core.note_redraw(); }
            }
            // Persist the adopted folded set + arm flag + tip ts so a restart resumes fold-respecting trust immediately (no bootstrap regression, no trust-nobody window).
            if !to_persist.is_empty() {
                if let Some(storage) = self.core.storage.as_ref().cloned() {
                    to_persist.sort_unstable();
                    to_persist.dedup();
                    for idx in to_persist {
                        if let Err(e) =
                            crate::storage::contacts::save_contact(&self.core.contacts[idx], &storage)
                        {
                            crate::logf!("FLEET: persist folded set failed: {}", e);
                        }
                    }
                }
            }
            // Succession probes for the mismatching folds — one network thread per contact, deduped by the in-flight guard (cleared when its result drains below).
            for (hp, pinned_genesis) in successor_checks {
                if !self.core.successor_inflight.contains(&hp) {
                    self.core.spawn_successor_check(hp, pinned_genesis);
                }
            }
            // A fold landed: roster records parked on a fold we did not hold get their verdict again (verify-or-withhold, docs/conversations.md Phase 0).
            if !self.core.molecule_parked.is_empty() {
                self.core.remerge_parked_records();
                { needs_redraw = true; self.core.note_redraw(); }
            }
        }

        // Drain succession probe results: a verified successor migrates the pin to the new genesis and un-supersedes the contact (its re-founded chain then re-folds on the next refresh); a `None` just clears the in-flight guard. Verification already happened off-thread against the pin, so a delivered `Some` is trustworthy here.
        let successor_results: Vec<([u8; 32], Option<[u8; 32]>)> = self
            .core
            .successor_rx
            .as_ref()
            .map(|rx| rx.try_iter().collect())
            .unwrap_or_default();
        for (hp, outcome) in successor_results {
            self.core.successor_inflight.remove(&hp);
            let Some(new_genesis) = outcome else { continue };
            let Some(idx) = self.core.contacts.iter().position(|c| c.handle_proof == hp) else {
                continue;
            };
            crate::logf!(
                "SUCCESSION: {} re-founded and verified against the pin — migrating the genesis pin, un-superseding",
                crate::fp(&hp)
            );
            self.core.contacts[idx].pinned_genesis = new_genesis;
            self.core.contacts[idx].identity_superseded = false;
            if let Some(storage) = self.core.storage.as_ref().cloned() {
                if let Err(e) = crate::storage::contacts::save_contact(&self.core.contacts[idx], &storage)
                {
                    crate::logf!("SUCCESSION: persist migrated pin failed: {}", e);
                }
            }
            // Re-fold the new chain now that its genesis is the pinned one — the fold that arrives adopts the re-founded member set.
            self.core.spawn_contact_fleet_refresh(vec![hp]);
            { needs_redraw = true; self.core.note_redraw(); }
        }

        // Roster-push completion edge: release the in-flight slot; if any push edge fired mid-flight, run the ONE coalesced follow-up now (it re-snapshots the roster, so it carries everything that landed meanwhile).
        if matches!(
            self.core.roster_push_rx.as_ref().map(|rx| rx.try_recv()),
            Some(Ok(())) | Some(Err(std::sync::mpsc::TryRecvError::Disconnected))
        ) {
            self.core.roster_push_rx = None;
            if std::mem::take(&mut self.core.roster_push_queued) {
                self.core.spawn_roster_push();
            }
        }

        // The key-adoption edge: a parked pull re-fires the moment the cached fleet key differs from the one it failed under. No timer — adoption is the only event that can change the outcome (the 45s refold edge remains the transport-failure backstop).
        if let Some(failed_under) = self.core.roster_pull_parked_under {
            let current = self.core.fleet_key_ram.lock().ok().and_then(|g| *g);
            if current != failed_under {
                self.core.roster_pull_parked_under = None;
                self.core.needs_initial_roster_pull = true;
                crate::log("FLEET: fleet key landed — re-firing the parked roster pull");
            }
        }

        match self.core.roster_pull_rx.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(Ok(state))) => {
                self.core.roster_pull_rx = None;
                self.core.roster_pull_retries_left = 0;
                self.core.roster_pull_exhausted = false;
                self.core.roster_pull_parked_under = None;
                // The slot read (recovery, or this device's first state): the same merge a sibling's push takes.
                self.adopt_fleet_state(state, None);
                { needs_redraw = true; self.core.note_redraw(); }
            }
            Some(Ok(Err(ref _e))) => {
                // Pull failed to fetch/decrypt. On a fresh join this is the pairing key still being a pre-rotation generation; the in-flight fan-out key sync writes the current key within ~150ms, so re-arm and retry until the budget runs out (the pull's own round-trip spaces the attempts).
                self.core.roster_pull_rx = None;
                // THE AEAD BREAKER runs BEFORE any parking (moved 2026-08-21 — it used to live behind retry exhaustion, and the park-on-key-edge retry FROZE the attempts so exhaustion never came: the one device holding a full roster sat parked forever while the whole fleet waited on the re-seal only it could perform). An undecryptable slot is a deadlock, not patience running out: the bytes are sealed under a superseded key, so no re-read helps — a push re-seals from local state.
                // The clobber guard stands unchanged: an aead failure cannot say WHICH side is stale, and a freshly wiped device is the STALE party holding a near-empty roster (macbook field incident, 2026-08-16) — so the breaker fires only when we hold FRIEND rows (non-sibling, non-self) worth sealing; a friendless device parks below and waits for a key edge.
                let mut broke = false;
                if _e.contains("aead") || _e.contains("decrypt") {
                    let our_proof = self.core.session.as_ref().map(|s| s.handle_proof);
                    let have_friend_state = self
                        .core
                        .contacts
                        .iter()
                        .any(|c| !c.is_sibling && Some(c.handle_proof) != our_proof);
                    if have_friend_state {
                        crate::log("FLEET: the slot cannot be decrypted under the current key — syncing the key from the fan-out, and pushing to re-seal only if ours is the live key");
                        // The push re-seals only when the fan-out publishes our key (merge_into_slot); when it publishes another, the sync adopts that one.
                        self.core.spawn_fleet_key_sync();
                        self.core.spawn_roster_push();
                        // Re-pull AFTER our re-seal lands so the merged slot round-trips (the push also fires the worker's fstate event, which re-pulls every sibling).
                        self.core.needs_initial_roster_pull = true;
                        broke = true;
                    }
                }
                if !broke {
                    if self.core.roster_pull_retries_left > 0 {
                        self.core.roster_pull_retries_left -= 1;
                        // Park on the key we failed under; the tick's adoption-edge check re-fires when a DIFFERENT key lands. Re-arming immediately burned the whole budget before any key could arrive.
                        self.core.roster_pull_parked_under =
                            Some(self.core.fleet_key_ram.lock().ok().and_then(|g| *g));
                        crate::logf!("FLEET: roster pull failed — parked until a fresh fleet key lands ({} attempt(s) left)", self.core.roster_pull_retries_left);
                    } else {
                        self.core.roster_pull_exhausted = true;
                        crate::log("FLEET: roster pull retries exhausted — the 45s refold edge re-arms it (fleet events help sooner when the socket is up)");
                    }
                }
            }
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                self.core.roster_pull_rx = None; // thread died without sending; drop the dead channel
            }
            _ => {} // still pending, or no pull in flight
        }

        // Every needs_redraw in this function is content (protocol state — presence, roster, ceremony; the blinkey-narrow discipline lives in tick, not here), so convert it to scene_dirty HERE rather than trusting the caller: the Android service tick calls this headless and drops the return, and any content change it applied must still paint on the first visible frame.
        self.tick_prof_add("proto: flows", __r.elapsed().as_secs_f32() * 1000.0);
        let __r = Instant::now();
        self.core.scene_dirty |= needs_redraw;
        needs_redraw
    }

    /// Refresh constructor-labeled widgets after a language switch — per-frame set_label sites re-translate on the next paint by themselves; only labels frozen at construction need this.
    pub(super) fn relabel_for_language(&mut self) {
        if let Some(dd) = self.settings_theme_dropdown.as_mut() {
            dd.set_options(vec![tr(Msg::DarkChrome).into_owned(), tr(Msg::LightChrome).into_owned()]);
        }
        if let Some(cb) = self.settings_custodian_check.as_mut() {
            cb.set_label(tr(Msg::CustodianCheckbox));
        }
        if let Some(cb) = self.settings_chime_check.as_mut() {
            cb.set_label(tr(Msg::ChimeNewMessage));
        }
        if let Some(cb) = self.settings_wave_hold_check.as_mut() {
            cb.set_label(tr(Msg::HoldWavesOnDevice));
        }
        if let Some(cb) = self.settings_ideas_ticker_check.as_mut() {
            cb.set_label(tr(Msg::IdeasTicker));
        }
        if let Some(cb) = self.settings_voice_dsp_check.as_mut() {
            cb.set_label(tr(Msg::VoiceDsp));
        }
        if let Some(cb) = self.settings_in_call_check.as_mut() {
            cb.set_label(tr(Msg::InCallMode));
        }
        if let Some(cb) = self.settings_beam_save_check.as_mut() {
            cb.set_label(tr(Msg::BeamSaveVideo));
        }
        if let Some(cb) = self.settings_vibrate_msg_check.as_mut() {
            cb.set_label(tr(Msg::VibrateNewMessage));
        }
        if let Some(cb) = self.settings_ring_wave_check.as_mut() {
            cb.set_label(tr(Msg::RingIncomingWave));
        }
        if let Some(cb) = self.settings_vibrate_wave_check.as_mut() {
            cb.set_label(tr(Msg::VibrateIncomingWave));
        }
        if let Some(cb) = self.settings_presence_check.as_mut() {
            cb.set_label(tr(Msg::PresenceCheckbox));
        }
        if let Some(cb) = self.settings_autoupdate_check.as_mut() {
            cb.set_label(tr(Msg::AutoUpdateInstall));
        }
        if let Some(cb) = self.settings_hardlogs_check.as_mut() {
            cb.set_label(tr(Msg::HardLogs));
        }
        if let Some(cb) = self.settings_background_check.as_mut() {
            cb.set_label(tr(Msg::LoadOnStartup));
        }
        if let Some(cb) = self.settings_unattended_check.as_mut() {
            cb.set_label(tr(Msg::UnattendedCheckbox));
        }
        // You-page field labels are baked into the ProfileField structs at build time (field 2026-09-03: "the you page still says maori after I switched back to english") — re-derive them in place. Standard ids relabel thru the catalog; expandable instances (email2, addr3, …) split into base + arabic-suffix count and recompose with fmt_num; custom fields keep the human's verbatim bytes.
        for pf in self.you_fields.iter_mut() {
            if pf.tier == "custom" {
                continue;
            }
            if let Some(label) = profile_field_label(&pf.field_id) {
                pf.label = label.into_owned();
                continue;
            }
            let base = pf.field_id.trim_end_matches(|c: char| c.is_ascii_digit());
            if base.len() < pf.field_id.len() {
                if let (Some(base_label), Ok(n)) = (profile_field_label(base), pf.field_id[base.len()..].parse::<u32>()) {
                    pf.label = format!("{base_label} {}", crate::fmt_num(n));
                }
            }
        }
    }
}

impl super::app_core::Core {
    /// THE CORE'S EDGES THAT NEED NO SCREEN (stage 0 of the core/view split, 2026-12-07). Until now these ran only in the draw tick, so a Photon with no window (the lifeline, an Android phone in the background) never pushed a mutated chain to its siblings, never seeded the roster, never loaded or published its phonebook record, and never ran the fleet history sweep.
    /// Every one is its own edge or a one-shot flag, so running them from both ticks costs a few compares.
    pub(super) fn core_edges(&mut self, now: Instant) {
        // Fleet chain replication push: any friendship chain that mutated since its last push ships to the siblings. Constant-time no-op when nothing changed.
        self.drive_chain_replication();
        // The bridge on this computer asking for a signed hello (bridge.rs).
        #[cfg(all(unix, not(any(target_os = "android", target_os = "ferros"))))]
        self.answer_bridge_signs();
        // A program on this computer asking this Photon to work a sibling (fleet_bridge.rs), and whatever its workers finished since the last tick.
        #[cfg(all(unix, not(any(target_os = "android", target_os = "ferros"))))]
        self.answer_fleet_bridge_doors();
        self.drain_fleet_bridge();
        // The root helper on this computer asking for the grants of the rows now running (bridge.rs).
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        self.answer_bridge_roots();

        // SETTINGS ARE LOCAL-FIRST. A launch pushes NOTHING: settings live in this device's vault, and the fleet slot is consulted only when the vault has no value for a key. They travel outward exactly when the user adjusts one (`save_*_setting` → `persist_and_push_settings`) — never on a timer, never "just to be safe".
        // The old unconditional re-push here treated every launch as an edit. That is what made a launch able to damage the fleet: the push is pull-merge-push, so a pull that failed for ANY reason (network blip, AEAD failure across a key rotation, a roster tag the reader didn't know) rebased the whole slot on empty and the push overwrote everyone's settings with this device's view. Observed on the PRST2→PRST3 bump — "state pulled — 8 roster entries, 0 global settings, 0 device maps". A device that never edits anything must never be able to do that.
        // The ROSTER still re-pushes: it is a CRDT of contacts this device genuinely holds, its merge is union-by-handle_proof with per-entry LWW, and a fleet formed before roster-sync existed needs a seed. Settings have no such need — a value nobody changed is not news.
        if !self.settings_repushed
            && self.session.is_some()
            && self.fleet_key_cached().is_some()
            && self.our_handle_proof().is_some()
            && self.device_keypair.is_some()
        {
            self.settings_repushed = true;
            crate::log(
                "FLEET: session roster re-push — keys settled (settings stay local until edited)",
            );
            self.spawn_roster_push();
        }

        // Load the persisted phonebook once the vault and session are both up. One-shot per session; the flag also stops a failed read retrying every tick.
        if !self.peer_store_loaded
            && self.storage.is_some()
            && self.session.is_some()
            && self.peer_store.is_some()
        {
            self.peer_store_loaded = true;
            self.load_peer_store();
        }

        // Keep our own signed record current. Cheap no-op once published for the current address; re-fires when the address moves or when attestation finally supplies the handle_proof an earlier reflexive echo had to wait for. Timed because this edge USED to trigger the multi-second phonebook freeze (via the every-beacon persist) — if any residue survives the off-thread move, it surfaces as a PERF line here rather than a silent gap.
        {
            let t_phase = std::time::Instant::now();
            if self.our_reflexive.is_some() && self.our_reflexive != self.self_record_published_for
            {
                self.publish_self_peer_record();
                // …and tell the few peers who are wrong RIGHT NOW, over the relay, instead of waiting for them to ask.
                self.push_address_change();
                // Our own row changed, so the persisted copy is stale. Mark it dirty — the debounce gate below writes it off-thread, coalescing with any gossip-growth edge. The phonebook is a cache, so a gossiped row we lose to a crash arrives again on the next exchange.
                self.request_peer_persist();
            }

            // Debounced phonebook flush: at most one off-thread write per interval, coalescing the own-address and gossip-growth edges. The write itself (verify + encode + vault IO) runs on the peer-persist worker — this only gates how often it's kicked, sparing flash wear and CPU on a store that grows a row at a time.
            if self.peer_persist_dirty {
                const PEER_PERSIST_DEBOUNCE: std::time::Duration =
                    std::time::Duration::from_secs(30);
                let due = self
                    .last_peer_persist
                    .is_none_or(|t| t.elapsed() >= PEER_PERSIST_DEBOUNCE);
                if due {
                    self.peer_persist_dirty = false;
                    self.last_peer_persist = Some(now);
                    self.persist_peer_store();
                }
            }
            let ms = t_phase.elapsed().as_millis();
            if ms > 50 {
                crate::logf!(
                    "PERF: phonebook publish+persist edge took {}ms (UI thread)",
                    ms
                );
            }
        }

        // The fleet-history sweep: re-arm history recovery for every conversation so devices converge even when an edge-triggered kick (a roster merge, a sibling online) was missed.
        // EDGES, NOT A CADENCE (Nick 2026-11-07, "no timer unless proof"): the sweep runs once per session and again after the network changes under us (a moved reflexive on the desktop, ConnectivityManager on Android, each clearing `last_fleet_sweep`); every other kick is its own edge (a sibling online, a roster merge, a gap). The ~5-minute repeat cost 1,142 history requests in six idle hours.
        if self.signed_in() {
            let due = self.last_fleet_sweep.is_none();
            if due {
                self.last_fleet_sweep = Some(now);
                self.kick_fleet_history_sweep("periodic backstop");
                self.reserve_fleet_forwards();
            }
        }
    }
}

impl PhotonApp {

    /// THE CORE'S OWN CHANNELS, drained with or without a screen (stage 0 of the core/view split): what a sibling asked us to hold, the alias and its pairs, the identity space, retention, the bonds every friend is owed, a kept wave's row, and route reports. Returns whether anything a screen shows changed (the scene is already marked where it did).
    pub(super) fn drain_core_channels(&mut self) -> bool {
        let mut shown = false;
        // A program on this computer asking to read or send (docs/headless-cli.md): answered here so a Photon with a window and one without answer alike.
        self.serve_headless_commands();
        if self.drain_holdings() {
            self.core.mark_dirty();
            shown = true;
        }
        #[cfg(target_os = "ferros")]
        self.alias_net_tick();
        if std::mem::take(&mut self.core.alias_peer_answered) {
            self.core.alias_retry_edge("a peer answered");
        }
        if self.drain_alias() {
            self.core.mark_dirty();
            shown = true;
        }
        self.drain_alias_pairs();
        if self.drain_alias_removal() {
            self.core.mark_dirty();
            shown = true;
        }
        // The fleet key moved (a mint, a sync, a recovery): settle again while the key it replaced is kept, so the person key is sealed under the new one (network/fgtw/alias.rs). Taken only when a settle can start.
        if self.core.alias_rx.is_none() && crate::network::fgtw::alias::FLEET_KEY_MOVED.swap(false, std::sync::atomic::Ordering::AcqRel) {
            self.core.spawn_alias_settle("the fleet key moved");
        }
        self.core.drain_space();
        self.core.drain_keep();
        // Every friend holds a bond beside its conversation (docs/conversations.md §7): split the missing ones on the edge the registry moved.
        self.core.ensure_bonds();
        if self.core.drain_wave_keep() {
            shown = true;
        }
        self.core.drain_route_reports();
        shown
    }
}
