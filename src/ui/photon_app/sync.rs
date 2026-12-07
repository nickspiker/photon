//! Steady-state sync drivers — presence pings, CLUTCH/message retransmits, chain replication to siblings, history recovery, blind ops, and S generation.

use super::*;

impl PhotonApp {
    /// Boot a person — THE first roster-tombstone writer (the receive side has honoured tombstones since the roster CRDT shipped; nothing ever minted one until now). Ostracism, not erasure: WE drop the contact + chains locally and push a sticky tombstone so every device of OUR fleet drops it too — the other side is never signalled and keeps its own records (device-sovereignty doctrine). A tombstone outranks any concurrent re-add by LWW stamp, and re-adding later mints a fresh entry with a newer stamp, so boot→re-add works.
    /// Reached from a Person page in any conversation (docs/conversations.md Phase 1); the caller decides where the screen goes next. Returns whether anyone was booted.
    pub(super) fn boot_contact(&mut self, ci: usize) -> bool {
        if self.core.contacts.get(ci).is_none_or(|c| c.is_sibling) {
            return false; // device removal is chain consent (self-departure), never a contact boot
        }
        // The booted ledger FIRST: this device remembers the boot, re-emits it on every roster push, and refuses every path that could mint the contact again (manage.rs). The one-shot push below is only the fast path.
        let boot_at = vsf::eagle_time_oscillations();
        {
            let c = &self.core.contacts[ci];
            let (hp, pid) = (c.handle_proof, c.handle_hash);
            self.note_booted(hp, pid, boot_at);
        }
        // Sticky tombstone into the fleet roster slot — off-thread, same shape as every roster push. push_roster pull-merges, so the tombstone joins the slot without clobbering concurrent sibling writes.
        if let (Some(hp), Some(kp), Some(fleet_key)) = (
            self.our_handle_proof(),
            self.core.device_keypair.clone(),
            self.fleet_key_cached(),
        ) {
            let c = &self.core.contacts[ci];
            let entry = crate::network::fgtw::fleet::RosterEntry {
                handle_proof: c.handle_proof,
                handle_hash: c.handle_hash,
                // A tombstone carries no identity payload (see the blanked fields below) — the roster keys on handle_hash, so a never-keyed contact tombstones with the wire slot's blank. RosterEntry itself is on the zero-sentinel follow-up list.
                public_identity: c.device_key().unwrap_or([0u8; 32]),
                published_name: String::new(),
                avatar_pin: [0u8; 64],
                added: 0,
                updated: boot_at,
                tombstone: true,
                ceremony_owner: [0u8; 32],
                woven: false,
                // A tombstone carries no identity payload — name, pin and owner are already blanked above for the same reason. Stranger (0) is the least-privileged value, so a tombstone that somehow lost its flag downgrades rather than promotes.
                trust_level: 0,
                // A tombstone records no consent: it is a boot, not a friendship.
                consent: false,
            };
            let live = self
                .core
                .fleet_settings
                .as_ref()
                .map(|fs| (fs.global.clone(), fs.devices.clone()));
            std::thread::spawn(move || {
                match crate::network::fgtw::fleet::push_roster_with_settings(
                    &hp,
                    &kp,
                    &fleet_key,
                    &[entry],
                    live,
                ) {
                    Ok(()) => crate::log("BOOT: roster tombstone pushed — every fleet device drops the contact"),
                    Err(e) => crate::logf!("BOOT: tombstone push failed ({}); local removal stands, the tombstone rides the next roster push", e),
                }
            });
        }
        // Local removal, mirroring the tombstone-receive path, plus chain cleanup.
        let gone = self.core.contacts.remove(ci);
        if let Some(storage) = self.core.storage.as_ref() {
            if let Err(e) = crate::storage::contacts::delete_contact(&gone.handle_hash, storage) {
                crate::logf!("BOOT: contact state delete failed: {}", e);
            }
            if let Some(fid) = gone.friendship_id {
                self.core.friendship_chains.retain(|(id, _)| *id != fid);
                if let Err(e) = crate::storage::friendship::delete_friendship_chains(&fid, storage)
                {
                    crate::logf!("BOOT: chain delete failed: {}", e);
                }
            }
        }
        crate::logf!(
            "BOOT: contact {} removed (ostracism, not erasure — their side keeps its own records)",
            crate::fp(&gone.handle_proof).as_str()
        );
        // Rewrite the contact index too (same as the tombstone-receive path) — or the next launch resurrects the row from the list until the next roster pull re-tombstones it.
        if let Some(storage) = self.core.storage.as_ref() {
            let index: Vec<crate::storage::contacts::ContactIdentity> = self
                .core
                .contacts
                .iter()
                .filter(|c| !c.is_sibling)
                .map(|c| crate::storage::contacts::ContactIdentity {
                    handle_proof: c.handle_proof,
                    party_id: c.handle_hash,
                    avatar_pin: c.avatar_pin,
                })
                .collect();
            if let Err(e) = crate::storage::contacts::save_contact_list(&index, storage) {
                crate::logf!("BOOT: index rewrite failed: {}", e);
            }
        }
        // The cloud contacts backup is a plain list with no tombstones: rewrite it now without the booted contact, so no device restores it from a stale copy (every attest also refuses booted rows via the ledger).
        if let (Some(hp), Some(kp), Some(fleet_key), Some(seed)) = (
            self.our_handle_proof(),
            self.core.device_keypair.clone(),
            self.fleet_key_cached(),
            self.core.session.as_ref().map(|s| s.identity_seed),
        ) {
            let snapshot: Vec<crate::types::Contact> = self.core.contacts.iter().filter(|c| !c.is_sibling).cloned().collect();
            std::thread::spawn(move || {
                match crate::storage::cloud::sync_contacts_to_cloud(&snapshot, &seed, &fleet_key, &kp, &hp) {
                    Ok(()) => crate::log("BOOT: cloud contacts backup rewritten without the booted contact"),
                    Err(e) => crate::logf!("BOOT: cloud backup rewrite failed ({:?}); the next attest's upload corrects it", e),
                }
            });
        }
        self.reseed_contact_pubkeys();
        self.update_sync_records();
        true
    }

    /// Boot the open conversation's contact and leave it — the conversation it was is gone with the friendship (until the pair conversation outlives its bond, docs/conversations.md Phase 3).
    pub(super) fn boot_active_contact(&mut self) {
        if let Some(ci) = self.active_contact() {
            if self.boot_contact(ci) {
                self.set_active_conversation(None);
                self.state = AppState::Ready;
            }
        }
    }

    /// Collapse the ACTIVE contact's presence backoff — called when its conversation opens. Looking at someone is the clearest possible signal that their presence matters now, and it is the escape hatch that makes an hour-long backoff safe to have at all.
    /// The conversation-enter verdict: the open-ping had one second to draw a pong. Unanswered, the header goes offline NOW instead of after the presence sweep's three strikes (a pong landing later flips it straight back thru the ordinary Online arm — the verdict is a fast first word, never the last).
    pub(super) fn presence_probe_tick(&mut self, now: std::time::Instant) -> bool {
        let Some((id, at)) = self.presence_probe else { return false };
        if now < at + std::time::Duration::from_secs(1) {
            return false;
        }
        self.presence_probe = None;
        let Some(contact) = self.ci_of(&id).and_then(|ci| self.core.contacts.get_mut(ci)) else { return false };
        let answered = contact.last_heard.is_some_and(|h| h >= at);
        if answered || !contact.is_online {
            return false;
        }
        // The one-second word is only fair to a path that can answer inside a second: a relayed ping is an HTTPS leg each way (Nick's MacBook 2026-10-21 00:52:57: the open-ping reached Emma's pipe 0.99 s in and the verdict painted a ringing friend offline 20 ms later).
        let direct = contact.validated_path.is_some() && !contact.reached_via_relay;
        // Recent proof outranks one unanswered probe; the sweep's own strikes say so if that changed.
        let recently_heard = contact.last_heard.is_some_and(|h| at.duration_since(h) < VALIDATED_PATH_KEEPALIVE); // `answered` was false, so `h < at`
        if !direct || recently_heard {
            return false;
        }
        contact.is_online = false;
        for ep in contact.device_endpoints.iter_mut() {
            ep.online = false;
        }
        crate::logf!(
            "PRESENCE: {} — no answer one second after opening the conversation, showing offline (the next pong flips it back)",
            crate::fp(&contact.handle_proof)
        );
        self.mark_dirty();
        true
    }

    pub(super) fn reset_contact_ping_backoff(&mut self) {
        let people = self.active_conversation.map(|id| self.people_of(id)).unwrap_or_default();
        for ci in people {
            let c = &mut self.core.contacts[ci];
            c.ping_backoff = 0;
            c.last_pinged = None; // due immediately, so the ring is fresh by the time it renders
        }
    }

    /// Ping all contacts that have IP addresses (call periodically)
    /// Ping everyone NOW, backoff reset: a wave is starting with no reachable address, and the pong that teaches our own public address must not wait for the presence cadence (field 2026-09-11 20:47: 18 s from answer to media, hung up as it connected).
    pub(super) fn force_presence_sweep(&mut self) {
        for c in self.core.contacts.iter_mut() {
            c.last_pinged = None;
            c.ping_backoff = 0;
        }
        self.core.last_presence_ping = None;
        self.ping_contacts();
    }

    pub(super) fn ping_contacts(&mut self) {
        self.ping_contacts_filtered(None)
    }

    /// Ping exactly the OPEN conversation's people, any size (the demand-driven presence model, Nick 2026-09-02: in a chat you care about THAT person; everyone else's state arrives on inbound edges). No LAN beacon ride-along — beacons belong to the full sweep.
    pub(super) fn ping_active_contact(&mut self) {
        let people = self.active_conversation.map(|id| self.people_of(id)).unwrap_or_default();
        for ci in people {
            self.ping_contacts_filtered(Some(ci));
        }
    }

    fn ping_contacts_filtered(&mut self, only: Option<usize>) {
        use crate::network::traverse::session::PATH_TTL;
        use crate::types::contact::PUNCH_UNREACHABLE_THRESHOLD;

        // Cycles a Pending ceremony may sit offer-sent with a validated path up and no peer offer before we re-fire ours (see Contact::clutch_offer_stall_cycles).
        const OFFER_STALL_CYCLES: u8 = 6;

        // Expire stale validated paths (no keepalive ack within TTL → the NAT mapping is likely dead): clear so `race_addrs` falls back to LAN/public and this cycle re-punches. Track the symmetric↔symmetric case: an online contact we keep punching but never validate is direct-unreachable — bump the graceful-failure counter (the hook M2's relay reads) and log the state once at the threshold.
        let mut stalled_offers: Vec<usize> = Vec::new();
        let mut dozed_rings: Vec<usize> = Vec::new();
        let our_device = self.core.device_keypair.as_ref().map(|kp| *kp.public.as_bytes());
        let siblings = sibling_presence_snapshot(&self.core.contacts);
        for (i, c) in self.core.contacts.iter_mut().enumerate() {
            if only.is_some_and(|oi| oi != i) {
                continue;
            }
            // LOCKOUT: no pings, no punches, no stall re-fires, no doorbell rings toward a locked device — the fleet stopped talking to it, both directions.
            if c.locked_out {
                continue;
            }
            if let Some((_, at)) = c.validated_path {
                if at.elapsed() >= PATH_TTL {
                    c.validated_path = None;
                }
            }
            if c.is_online && c.validated_path.is_none() {
                // WHY: a u8 counting presence cycles — a friend online-but-unvalidated all afternoon passes 255 of them.
                // PROOF: a wrap would return it to 0 and re-fire the `== PUNCH_UNREACHABLE_THRESHOLD` edge every 256 cycles; saturating holds it past the edge for good.
                c.punch_unvalidated_cycles = c.punch_unvalidated_cycles.saturating_add(1);
                if c.punch_unvalidated_cycles == PUNCH_UNREACHABLE_THRESHOLD {
                    crate::logf!("TRAVERSE: {} online but no direct path after {} cycles — pending relay (M2)", crate::fp(&c.handle_proof).as_str(), PUNCH_UNREACHABLE_THRESHOLD);
                }
            }
            // Parked-ceremony safety net: our offer went out, a direct path is PROVEN up, and the peer's offer still hasn't arrived — so ours (or theirs) died in transit and nothing pong-driven will ever retry it. Re-fire ours every few cycles until the exchange moves; bounded to one half-MB transfer per threshold-crossing, self-terminating the moment their offer lands.
            // Reachable by ANY path counts — not just a validated direct one. A relay-online peer with a lost offer had NO re-send edge at all: the stall arm required a validated path, the dozed doorbell requires 90s of SILENCE (relay pongs keep last_heard fresh forever), and the one 573KB send was "delivered" into a dead pipe socket while the recipient slept thru a network change (field 2026-08-13: the sibling pair deadlocked cross-round — one side at proof of round A, the other awaiting a KEM to round B the peer never saw). Siblings are included: their re-fire is gated by the same no-peer-offer slot check, so only the side whose answer is genuinely missing re-sends, and ceremony_parked_by never parks a sibling by design.
            let stalled = c.clutch_state == crate::types::ClutchState::Pending
                && c.clutch_offer_sent
                && (c.validated_path.is_some() || c.is_online)
                && c.get_slot(&c.handle_hash)
                    .map_or(true, |s| s.offer.is_none())
                && !ceremony_parked_by(c, our_device, &siblings);
            if stalled {
                // WHY/PROOF: a u8 counting stalled cycles, which a ceremony parked for hours exceeds — a wrap would drop it back under OFFER_STALL_CYCLES and hide the stall.
                c.clutch_offer_stall_cycles = c.clutch_offer_stall_cycles.saturating_add(1);
                if c.clutch_offer_stall_cycles >= OFFER_STALL_CYCLES {
                    c.clutch_offer_stall_cycles = 0;
                    stalled_offers.push(i);
                }
            } else {
                c.clutch_offer_stall_cycles = 0;
            }
            // The DOZED flavour of a parked ceremony: offer sent, NO validated path, and total silence past the dozed threshold — their process probably isn't scheduled at all (phone in a pocket), so no amount of re-sending lands. Ring the doorbell; the woken phone re-punches, traffic flows, the ceremony drivers take it from there. Same double debounce as the chat ring.
            if c.clutch_state == crate::types::ClutchState::Pending
                && c.clutch_offer_sent
                && c.validated_path.is_none()
                && c.last_heard
                    .map_or(true, |t| t.elapsed() >= std::time::Duration::from_secs(90))
                && c.last_ring
                    .map_or(true, |t| t.elapsed() >= std::time::Duration::from_secs(300))
                && !ceremony_parked_by(c, our_device, &siblings)
            {
                c.last_ring = Some(std::time::Instant::now());
                dozed_rings.push(i);
            }
        }
        if !dozed_rings.is_empty() {
            if let Some(secret) = self.core.device_keypair.as_ref().map(|kp| *kp.secret.as_bytes()) {
                for i in dozed_rings {
                    crate::logf!(
                        "DOORBELL: {} ceremony parked with no path and no traffic — ringing",
                        crate::fp(&self.core.contacts[i].handle_proof)
                    );
                    crate::network::doorbell::spawn_ring(secret, self.core.contacts[i].handle_proof);
                }
            }
        }
        for i in stalled_offers {
            crate::logf!("CLUTCH: {} still has no offer from the peer after {} reachable ping cycles — re-firing ours", crate::fp(&self.core.contacts[i].handle_proof), OFFER_STALL_CYCLES);
            self.core.contacts[i].clutch_offer_sent = false;
            self.resend_clutch_offer(i);
        }

        let Some(checker) = self.core.status_checker.as_ref() else {
            return;
        };
        let mut pinged = 0;
        let now = std::time::Instant::now();
        let mut due: Vec<usize> = Vec::new();
        // Our fleet's locked set, read once: a locked device is never asked for presence, never named on a relay leg.
        let locked = self.locked_devices();
        // The people of the open conversation: theirs are the paths a NAT keepalive is for (contact_ping_due's keep_warm).
        let open_people: Vec<usize> = self.active_conversation.map(|id| self.people_of(id)).unwrap_or_default();
        for (i, contact) in self.core.contacts.iter().enumerate() {
            // A LOCKED-OUT sibling is never pinged: its verdicts are refused at the door, so presence_probed never latched and the unprobed-sibling fast path re-fired every sweep (Nick's ghost 1be949c1: 437 relay pings in one night, 2026-10-20).
            if contact.locked_out || contact.device_key().is_some_and(|k| locked.contains(&k)) {
                continue;
            }
            // Presence is a question about OTHER people. A conversation with no remote participants has nobody to ask, so it is not skipped by a self-check — there is simply no one in the loop. (Pinging it used to storm our own addresses: probe spam at ourselves, wrong-responder pongs, mobile radio burnt for nothing.)
            let has_remote = self
                .our_party_id(contact)
                .is_some_and(|us| contact.remote_count(&us) > 0);
            let keep_warm = contact.is_sibling || open_people.contains(&i);
            if has_remote && contact_ping_due(contact, now, keep_warm) {
                due.push(i);
            }
        }
        // Stamp before sending: a contact is "pinged this round" whether or not the send succeeds, or an unreachable address would be retried at the floor rate forever.
        // Same pass decides the boot ANNOUNCE (once per sibling device per launch, consumed here so the borrow-free ping loop below just reads a flag): the unsolicited pong that carries our About to the peer — see PingRequest::announce.
        let mut announce_flags: Vec<bool> = Vec::with_capacity(due.len());
        for &i in &due {
            let mut announce = false;
            if let Some(c) = self.core.contacts.get_mut(i) {
                c.last_pinged = Some(now);
                // The backoff is capped at PING_BACKOFF_MAX (6) by design — the cap is the schedule, and it keeps the +1 far from u8's ceiling.
                c.ping_backoff = (c.ping_backoff + 1).min(PING_BACKOFF_MAX);
                if c.is_sibling {
                    if let Some(dev) = c.public_identity.as_ref() {
                        announce = self.core.announced_devices.insert(*dev.as_bytes());
                    }
                }
                // A profile change owed to this contact (announce_profile): one announce pong carries the new name and avatar pin.
                if let Some(dev) = c.public_identity.as_ref() {
                    if self.core.profile_announce.remove(dev.as_bytes()) {
                        announce = true;
                    }
                }
            }
            announce_flags.push(announce);
        }
        for (&di, mut announce) in due.iter().zip(announce_flags) {
            let Some(contact) = self.core.contacts.get(di) else {
                continue;
            };
            // No device key ever learned = nothing to ping BY: presence pings track the pinged DEVICE, and the old zero placeholder here is exactly what scheduled pings at "00000000" and then marked "0000000000000000 offline" (field, MacBook 2026-08-30). Per-device endpoint pings below don't apply either (endpoints carry their own pubkeys but arrive only after a key is known); the contact simply isn't presence-pingable yet.
            let Some(primary_dev) = contact.public_identity.clone() else {
                continue;
            };
            // Ping the LAN address AND the public address (when both are known) rather than preferring LAN and never falling back. Two devices that once shared a LAN have a stored `local_ip`; the moment one moves to a different network (e.g. phone → cellular) that LAN address is stale and unreachable, but the public address in the registry is correct — pinging only LAN strands them offline forever. Each ping is tracked by a unique provenance hash and a single pong clears the whole per-contact failure counter (see status.rs StatusPong handler), so the unreachable address simply times out harmlessly while the reachable one keeps the contact online. On-LAN the LAN ping wins (no router hairpin / AP isolation); off-LAN the public ping wins.
            let lan_addr = match (contact.local_ip, contact.local_port) {
                (Some(ip), Some(port)) => {
                    Some(std::net::SocketAddr::new(std::net::IpAddr::V4(ip), port))
                }
                _ => None,
            };
            // Punch candidates, fired alongside the first ping (stale paths were cleared above):
            // - validated → keepalive: probe just the validated remote to keep its NAT mapping warm; its ack refreshes liveness so the path never expires while the contact stays reachable.
            // - unvalidated → (re)punch: probe all the peer's addresses, best-first, so the first to round-trip wins.
            let mut punch: Vec<std::net::SocketAddr> = match contact.validated_path {
                Some((remote, _)) => vec![remote],
                None => crate::network::traverse::gather::gather_peer_candidates(contact)
                    .sorted()
                    .into_iter()
                    .map(|c| c.addr)
                    .collect(),
            };
            // Belt-and-suspenders: the peer's public address MUST be probed even if the candidate gather missed it (two-device fleet keying, a stale endpoint set). For a remote peer behind NAT — reached via 464XLAT when we're IPv6-only — this WAN address is frequently the ONLY viable path, and a bug that dropped it stranded the whole ceremony (the IPv6-only side never sent one packet to the other's real public v4). Log the exact probe set so a stuck ceremony is diagnosable at a glance.
            if contact.validated_path.is_none() {
                if let Some(ip) = contact.ip {
                    if !punch.contains(&ip) {
                        punch.push(ip);
                    }
                }
                // No bogus candidate ever reaches the wire: the belt-and-suspenders ip push above has no filter of its own, and a poisoned-era contact.ip put 0.0.0.0:4383 in a live probe set (field, 2026-08-13).
                punch.retain(|a| !crate::network::traverse::gather::is_bogus_addr(a));
                if !punch.is_empty() {
                    let set = punch
                        .iter()
                        .map(|a| a.to_string())
                        .collect::<Vec<_>>()
                        .join(" , ");
                    crate::logf!(
                        "PUNCH: {} probing {}",
                        crate::fp(&contact.handle_proof),
                        set
                    );
                }
            }
            let mut sent = false;
            // THE DEVICE THAT OWNS THE ADDRESS (field 2026-09-12: "pong answered by fe46a74b but we pinged 90e571bf", dozens per log on every friend of a multi-device fleet): a contact's `ip` / `local_ip` are overwritten by whichever device's record was adopted last, while the ping was booked against the contact's FIRST-MET device — so a perfectly good pong from the MacBook at the MacBook's own address read as a mismatch, was re-armed, and the "ghost refusal" ticket chased a locked desktop that was never involved. Book each ping against the endpoint that carries that address; the primary device only when no endpoint claims it.
            let dev_for = |addr: std::net::SocketAddr| -> crate::types::DevicePubkey {
                contact
                    .device_endpoints
                    .iter()
                    .find(|ep| ep.has(addr))
                    .map(|ep| crate::types::DevicePubkey::from_bytes(ep.pubkey))
                    .unwrap_or_else(|| primary_dev.clone())
            };
            // No direct path proven → also ping over the relay pipe so PRESENCE works for a relay-only peer. Taken once per cycle so we don't relay the same ping three times (once per candidate address). A validated path means direct pings suffice — no relay ping needed.
            let mut relay_ping =
                relay_unless_direct_trusted(&contact, crate::network::udp::get_local_ip());
            relay_ping.retain(|d| !locked.contains(d));
            // An offline friend whose held direct path keeps the relay leg off can never come back on presence alone (Daniel 2026-11-06: delivered over the relay all day, painted offline, zero relay pings).
            // Name the path so the log says which address is holding it.
            if !contact.is_online && relay_ping.is_empty() && !contact.is_sibling {
                if let Some((vpath, at)) = contact.validated_path {
                    crate::logf!(
                        "PRESENCE: {} is offline but a held direct path {} (refreshed {}s ago, lan {}) keeps its pings off the relay; lan {} public {} booked to {}",
                        crate::fp(&contact.handle_proof),
                        vpath,
                        at.elapsed().as_secs(),
                        contact.validated_path_lan,
                        format!("{:?}", lan_addr),
                        format!("{:?}", contact.ip),
                        crate::fp(dev_for(vpath).as_bytes())
                    );
                }
            }
            // The punch-validated path is the one address PROVEN reachable — when it matches neither stored record (a reflexive-learned mapping can differ from both the registry ip and the LAN row), ping it too, or presence sits TIMEOUT on two dead addresses while the keepalive acks flow.
            if let Some((vpath, _)) = contact.validated_path {
                if Some(vpath) != lan_addr && Some(vpath) != contact.ip {
                    checker.ping(
                        vpath,
                        dev_for(vpath),
                        std::mem::take(&mut punch),
                        std::mem::take(&mut relay_ping),
                        std::mem::take(&mut announce),
                    );
                    sent = true;
                }
            }
            if let Some(addr) = lan_addr {
                checker.ping(
                    addr,
                    dev_for(addr),
                    std::mem::take(&mut punch),
                    std::mem::take(&mut relay_ping),
                    std::mem::take(&mut announce),
                );
                sent = true;
            }
            // Public address — skip only if it's identical to the LAN address we already pinged.
            if let Some(public) = contact.ip {
                if Some(public) != lan_addr {
                    checker.ping(
                        public,
                        dev_for(public),
                        std::mem::take(&mut punch),
                        std::mem::take(&mut relay_ping),
                        std::mem::take(&mut announce),
                    );
                    sent = true;
                }
            }
            // If neither address fired (relay-only peer with no stored endpoint at all), still send the presence ping over the relay so the pipe keepalive keeps them yellow. peer_addr is a sentinel the send drain will UDP-send to harmlessly; the relay_to fan-out is what matters.
            if !relay_ping.is_empty() {
                checker.ping(
                    crate::network::status::RELAY_ADDR,
                    primary_dev.clone(),
                    Vec::new(),
                    std::mem::take(&mut relay_ping),
                    std::mem::take(&mut announce),
                );
                sent = true;
            }
            if sent {
                pinged += 1;
            }
            // PER-DEVICE presence: every OTHER fleet device with a discovered endpoint gets its own ping at ITS OWN address(es), tracked by ITS pubkey — so each device answers for itself and the identity ring is "any device up". (The contact-level pings above already cover the active/first-met device; skip its endpoint to avoid a doubled ping.)
            for ep in &contact.device_endpoints {
                if Some(ep.pubkey) == contact.active_device
                    || Some(ep.pubkey) == contact.device_key()
                    || locked.contains(&ep.pubkey)
                    || contact.refused_devices.contains(&ep.pubkey)
                {
                    continue;
                }
                let dev = crate::types::DevicePubkey::from_bytes(ep.pubkey);
                for addr in ep.all().into_iter() {
                    checker.ping(addr, dev.clone(), Vec::new(), Vec::new(), false);
                }
            }
        }
        if pinged > 0 {
            crate::logf!("Status: pinged {} contact(s)", pinged);
        }
        // The LAN broadcast no longer rides the sweep: it goes on its edges (session start, a network change) and as answers to devices first heard (see advance_protocol and the LanPeerDiscovered arm).
        if let (Some(session), Some(hq)) = (self.core.session.as_ref(), self.core.handle_query.as_ref()) {
            // Live Wi-Fi Direct group, we're the CLIENT: also unicast the beacon at the GO each cadence — a contact added AFTER group-up (the woods-add flow) still gets announced, and multicast on the p2p iface can't be trusted to carry the broadcast above.
            if let Some((false, _our, go)) = crate::network::wfd::current_group() {
                checker.send_lan_unicast(
                    session.handle_proof,
                    hq.port(),
                    std::net::SocketAddr::new(std::net::IpAddr::V4(go), crate::PHOTON_PORT),
                );
            }
        }

        // Wi-Fi Direct STRANDED evaluation rides the ping cadence (the same edges that change reachability land here): the radio spins up only when a provisioned friend is unreachable AND the relay pipe is down — truly off-grid. Also the DRAINED teardown check for a live group whose peers all went silent.
        self.cancel_woods_add_if_left();
        self.drive_wfd_stranded();

        // Bell publish (Android only — desktops don't doze, so they publish nothing and are never rung): once Kotlin has handed over the FCM token, publish `fcm:<project>:<token>` under OUR handle_proof, and re-publish whenever the token rotates. Piggybacks the ping cadence so a late token or a rotation heals without dedicated machinery.
        #[cfg(target_os = "android")]
        if let Some((project, token)) = crate::platform::jni_android::fcm_bell() {
            let bell = format!("fcm:{}:{}", project, token);
            if self.published_bell.as_deref() != Some(bell.as_str()) {
                if let (Some(kp), Some(session)) =
                    (self.core.device_keypair.as_ref(), self.core.session.as_ref())
                {
                    crate::network::doorbell::spawn_publish_bells(
                        *kp.secret.as_bytes(),
                        session.handle_proof,
                        vec![bell.clone()],
                    );
                    self.published_bell = Some(bell);
                }
            }
        }

        // Recovery for a side stranded in AwaitingProof: while the peer is ONLINE and we still hold our computed proof, keep the resend budget topped up so we keep re-sending our proof every few cycles. The peer — already Complete — now treats our repeated proof as an implicit re-request and re-sends its ClutchComplete (see the Complete-state duplicate handler). So a ClutchComplete dropped during the original ceremony (e.g. before the v4-mapped-v6 send fix, or any single UDP loss) self-heals once both sides are online, instead of leaving us AwaitingProof forever with the peer already Complete. Bounded per-cycle so an offline peer doesn't spin; it only tops up when we actually have the peer online with a proof to send.
        // LIFETIME CAP: the re-arm was unbounded — a peer that answers but can never PLACE our proof (token mismatch: a stale-identity ghost, an interrupted re-genesis) kept us re-sending every cycle forever, each a relay request (the two-era ghost storm, ~13s cadence). Past the cap we latch `clutch_proof_gave_up` and stop: no more re-arms, no more relay spew. A fresh session re-tries once (retry_lifetime is runtime-only) in case the peer re-attested correctly.
        const PROOF_RETRY_LIFETIME_CAP: u16 = 40; // ~40 recovery cycles (minutes of online-together) before declaring the peer unable to place our proof
        for contact in self.core.contacts.iter_mut() {
            if contact.is_online
                && contact.clutch_state == crate::types::ClutchState::AwaitingProof
                && contact.clutch_our_eggs_proof.is_some()
                && contact.ceremony_id.is_some()
                && contact.clutch_proof_resends_left == 0
                && !contact.clutch_proof_gave_up
            {
                if contact.clutch_proof_retry_lifetime >= PROOF_RETRY_LIFETIME_CAP {
                    contact.clutch_proof_gave_up = true;
                    contact.clutch_our_eggs_proof = None; // stop holding it; nothing more to send
                    crate::logf!("CLUTCH: giving up proof retransmit to {} — peer answers but can't place our proof (stale identity / re-genesis?); remove & re-add to fix", crate::fp(&contact.handle_proof).as_str());
                } else {
                    contact.clutch_proof_retry_lifetime += 1;
                    contact.clutch_proof_resends_left = 1; // one re-send this cycle; re-armed next ping while still stuck (until the lifetime cap)
                }
            }
        }

        // PROACTIVE zombie-round expiry: AwaitingProof with NOTHING left to send — the proof was destroyed (give-up latch), drained, or lost at resume. The offer-arrival exit ramp can't save this shape when the peer has MOVED ON (completed its side and stopped offering — observed live 2026-07-24: one side Complete and silent, the other AwaitingProof holding fresh idle keys that no send path fires because every offer-send gates on Pending). While the peer is online, a provably-unrecoverable round (gave up outright, or empty-handed AND stale) discards to Pending; the keygen queue then mints a fresh round and our new offer goes out — a Complete peer accepts it as a re-key, an in-flight peer adopts it wholesale. Staleness guards the normal post-completion window where the proof budget has drained but the peer's proof is seconds away; the fresh round_started restamp is the natural rate limit.
        {
            const ZOMBIE_ROUND_STALE_OSC: i64 = 600 * vsf::OSCILLATIONS_PER_SECOND as i64;
            let now_osc = vsf::eagle_time_oscillations();
            let mut expired: Vec<usize> = Vec::new();
            for (i, contact) in self.core.contacts.iter().enumerate() {
                if !contact.is_online
                    || contact.clutch_state != crate::types::ClutchState::AwaitingProof
                {
                    continue;
                }
                if ceremony_parked_by(contact, our_device, &siblings) {
                    continue;
                }
                let empty_handed = contact.clutch_our_eggs_proof.is_none()
                    && contact.clutch_proof_resends_left == 0;
                let stale = contact
                    .clutch_round_started
                    .map_or(true, |t| now_osc - t > ZOMBIE_ROUND_STALE_OSC); // both local eagle stamps
                if contact.clutch_proof_gave_up || (empty_handed && stale) {
                    expired.push(i);
                }
            }
            for i in expired {
                crate::logf!("CLUTCH: {} zombie round expired — AwaitingProof with nothing left to send and the peer silent; discarding for a fresh ceremony", crate::fp(&self.core.contacts[i].handle_proof));
                let c = &mut self.core.contacts[i];
                c.discard_clutch_round();
                c.clutch_proof_retry_lifetime = 0;
                c.clutch_proof_gave_up = false;
                if let Some(storage) = self.core.storage.as_ref() {
                    crate::log_err!(crate::storage::contacts::save_contact(&self.core.contacts[i], storage), "save a contact after discarding its CLUTCH round");
                }
            }
        }

        // Retransmit the ClutchComplete proof for any contact with budget left. The proof is a lone unreliable UDP packet, so a single drop (or a send to a since-refreshed address) would strand the peer in AwaitingProof. Re-sending it for a few ping cycles converges both sides regardless of which completed first or which packet was lost. Self-terminates as the budget drains; a peer already Complete re-arms its own resend on the duplicate.
        self.retransmit_pending_clutch_proofs();
    }

    /// Re-send the ClutchComplete proof to every contact whose retransmit budget (`clutch_proof_resends_left`) is non-zero, decrementing each. See [`ping_contacts`] for why this exists. Clears our held proof once the budget reaches zero so it isn't kept forever.
    pub(super) fn retransmit_pending_clutch_proofs(&mut self) {
        use crate::crypto::clutch::{derive_conversation_token, ClutchCompletePayload};
        use crate::network::status::ClutchCompleteRequest;

        // PARTY ID (not raw seed): the last un-migrated seam site. First-completion sends derived the token from party ids; this retransmit path used the raw identity seed, so every friend-proof RETRANSMIT rode a token no receiver recognizes ("unknown conversation_token" forever at the peer) — a proof lost once could never land, and stalls that needed a proof retransmit never converged (live 2026-07-24: proofs for round 933db663 arriving under acbaf3c9 instead of 8586b07e).
        let Some(our_handle_hash) = self.own_party_id()
        else {
            return;
        };
        let Some(kp) = self.core.device_keypair.as_ref() else {
            return;
        };
        let device_pubkey = *kp.public.as_bytes();
        let device_secret = *kp.secret.as_bytes();
        let Some(checker) = self.core.status_checker.as_ref() else {
            return;
        };

        for contact in self.core.contacts.iter_mut() {
            if contact.clutch_proof_resends_left == 0 {
                continue;
            }
            let (Some(eggs_proof), Some(ceremony_id)) =
                (contact.clutch_our_eggs_proof, contact.ceremony_id)
            else {
                // Nothing to resend (proof/ceremony cleared) — drop the budget.
                contact.clutch_proof_resends_left = 0;
                continue;
            };
            let Some((primary, alt)) = contact.race_addrs() else {
                continue;
            };
            // A proof retransmit is addressed to a DEVICE; a contact whose key was never learned has nowhere to send one (and can't have a proof in flight anyway).
            let Some(recipient_key) = contact.device_key() else {
                continue;
            };
            // Party-id seam: sibling tokens derive from the device pids, not the shared seed.
            let our_pid = if contact.is_sibling {
                crate::crypto::clutch::sibling_party_id(&device_pubkey)
            } else {
                our_handle_hash
            };
            let conv_token = derive_conversation_token(&[our_pid, contact.handle_hash]);
            checker.send_complete_proof(ClutchCompleteRequest {
                peer_addr: primary,
                alt_addr: alt,
                conversation_token: conv_token,
                ceremony_id,
                payload: ClutchCompletePayload { eggs_proof },
                device_pubkey,
                device_secret,
                recipient_pubkey: recipient_key,
                relay_to: contact.relay_device_list(),
            });
            contact.clutch_proof_resends_left -= 1;
            crate::logf!(
                "CLUTCH: Retransmitted proof to {} ({} resends left)",
                crate::fp(&contact.handle_proof),
                contact.clutch_proof_resends_left
            );
            // Budget exhausted — stop holding the proof.
            if contact.clutch_proof_resends_left == 0
                && contact.clutch_state == crate::types::ClutchState::Complete
            {
                contact.clutch_our_eggs_proof = None;
            }
        }
    }

    /// THE MUTUALITY EDGE, one place: they have added us too — heard as their knock on this device, or adopted from the fleet roster because another of our devices heard it (2026-10-29: Josh knocked one desktop while the MacBook owned the ceremony, and the handshake waited forever).
    /// Records it, arms the ceremony the way a knock always has (keygen when none is held or running), and saves the contact; returns whether consent was new.
    pub(super) fn consent_confirmed(&mut self, ci: usize, via: &str) -> bool {
        if self.core.contacts[ci].consent_mutual {
            return false;
        }
        self.core.contacts[ci].consent_mutual = true;
        crate::logf!("CONSENT: mutual add confirmed with {} ({}) — arming the ceremony", crate::fp(&self.core.contacts[ci].handle_proof), via);
        let us = self.own_party_id();
        // On the alias alone the consent is recorded and no ceremony arms (the keygen pick's gate, conversation.rs): a friend's ceremony there waits for the friend CLUTCH on the alias.
        let may_start = super::alias::ceremony_may_start(self.alias_alone(), self.core.contacts[ci].is_sibling);
        if let Some(us) = us.filter(|_| may_start) {
            if self.core.contacts[ci].clutch_our_keypairs.is_none() && !self.core.contacts[ci].clutch_keygen_in_progress {
                let (id, them) = (self.core.contacts[ci].id.clone(), self.core.contacts[ci].handle_hash);
                self.core.contacts[ci].clutch_keygen_in_progress = true;
                let progress = self.spawn_clutch_keygen(id, us, them);
                self.core.contacts[ci].clutch_keygen_progress = Some(progress);
            }
        }
        if let Some(storage) = self.core.storage.as_ref() {
            if let Err(e) = crate::storage::contacts::save_contact(&self.core.contacts[ci], storage) {
                crate::logf!("CONSENT: contact save failed: {}", e);
            }
        }
        true
    }

    /// Send the consent KNOCK at a contact we added (2026-08-25): the few-hundred-byte signed intent frame that replaced the 548KB offer as the opening move — no key material travels until the add is reciprocated. Direct + relay like every small ceremony frame; loss is covered by the once-per-session re-knock on presence edges and, ultimately, by the peer's own add (the later adder initiates).
    pub(super) fn send_friend_knock(&mut self, ci: usize) {
        self.send_friend_knock_gated(ci, false);
    }

    /// THE KNOCK-BACK (field 2026-11-04, Jeff's reinstall): a knock from a contact we already hold with mutual consent means their side lost everything and is waiting on our add, which we can never type because the contact is still ours ("Already in your contacts").
    /// Our knock back is that add: it gives their side the mutuality it waits on, their ceremony offers, and ours takes the offer as a re-key from a peer that lost its chains. Once per session per contact, like any knock.
    pub(super) fn send_friend_knock_back(&mut self, ci: usize) {
        self.send_friend_knock_gated(ci, true);
    }

    fn send_friend_knock_gated(&mut self, ci: usize, back: bool) {
        let (token, primary, alt, recipient, relay) = {
            let Some(contact) = self.core.contacts.get(ci) else {
                return;
            };
            if (contact.consent_mutual && !back) || contact.is_sibling || contact.knocked_session {
                return;
            }
            let Some(us) = self.own_party_id()
            else {
                return;
            };
            let token =
                crate::crypto::clutch::derive_conversation_token(&[us, contact.handle_hash]);
            // A knock is addressed to the peer's known device; with no key ever learned there is no one to knock yet.
            let Some(recipient_key) = contact.device_key() else {
                return;
            };
            // No address is no reason to hold: with no validated path the send fans out over relay_to, same as the offer re-fire below.
            let primary = contact.ip.unwrap_or(crate::network::status::RELAY_ADDR);
            let alt = match (contact.local_ip, contact.local_port) {
                (Some(lan), Some(port)) => Some(std::net::SocketAddr::from((lan, port))),
                _ => None,
            };
            (token, primary, alt, recipient_key, contact.relay_device_list())
        };
        let Some(kp) = self.core.device_keypair.as_ref() else {
            return;
        };
        let device_pubkey = *kp.public.as_bytes();
        let device_secret = *kp.secret.as_bytes();
        match crate::network::fgtw::protocol::build_friend_knock_vsf(
            &token,
            &device_pubkey,
            &device_secret,
        ) {
            Ok(bytes) => {
                if let Some(checker) = self.core.status_checker.as_ref() {
                    checker.send_history(crate::network::status::HistorySendRequest {
                        peer_addr: primary,
                        alt_addr: alt,
                        recipient_pubkey: recipient,
                        vsf_bytes: bytes,
                        relay_to: relay,
                        tag: None,
                    });
                    if let Some(c) = self.core.contacts.get_mut(ci) {
                        c.knocked_session = true;
                        crate::logf!(
                            "CONSENT: knock sent to {} — ceremony waits for their add",
                            crate::fp(&c.handle_proof)
                        );
                    }
                }
            }
            Err(e) => crate::logf!("CONSENT: knock build failed: {}", e),
        }
    }

    /// Re-fire our full CLUTCH offer to `self.core.contacts[idx]`, outside the pong-driven send block. The normal driver re-sends only when a pong flips the contact online — useless when the peer's pongs don't flow (observed: presence sat TIMEOUT for twenty minutes while punch keepalives validated a perfectly good direct path, and the ceremony stayed parked in Pending because the offer's single PT transfer had died racing a dead carrier-NAT address). `race_addrs` routes the re-send over the validated path first; the receiver's ceremony-round scoping makes a crossed duplicate free. Callers reset `clutch_offer_sent` first — this sets it back on a successful hand-off to the checker.
    pub(super) fn resend_clutch_offer(&mut self, idx: usize) {
        use crate::network::fgtw::protocol::build_clutch_offer_vsf;
        use crate::network::status::ClutchOfferRequest;

        // Never an offer at a friend from the alias alone (no keygen runs for one there; this holds if keys ever did).
        if !super::alias::ceremony_may_start(self.alias_alone(), self.core.contacts[idx].is_sibling) {
            return;
        }
        // §4.2: a parked ceremony never re-fires its offer — the owner drives; our re-send would hand the friend a competing instance.
        if self.ceremony_parked(&self.core.contacts[idx]) {
            crate::logf!(
                "CLUTCH: not re-sending offer to {} — ceremony is parked (owner drives)",
                crate::fp(&self.core.contacts[idx].handle_proof)
            );
            return;
        }
        // PARTY ID (not raw seed) + the sibling seam: the fresh-send paths derive the token from party ids, but this RE-SEND path used the raw identity seed — every re-fired offer (stall re-fire, queued-KEM recovery, addr-change re-arm) rode a token the peer can't place, which is exactly the "offers under an unknown token" storms in the field logs (the 0d9b7fc0 flood in the field logs was OUR re-sends, not a ghost device).
        let Some(our_handle_hash) = self.own_party_id()
        else {
            return;
        };
        let our_handle_hash = if self.core.contacts[idx].is_sibling {
            match self.core.device_keypair.as_ref() {
                Some(kp) => crate::crypto::clutch::sibling_party_id(kp.public.as_bytes()),
                None => return,
            }
        } else {
            our_handle_hash
        };
        let Some((device_pubkey, device_secret)) = self
            .core
            .device_keypair
            .as_ref()
            .map(|kp| (*kp.public.as_bytes(), *kp.secret.as_bytes()))
        else {
            return;
        };
        let Some(checker) = self.core.status_checker.as_ref() else {
            return;
        };
        let contact = &mut self.core.contacts[idx];
        // An offer re-fire is addressed to the peer's known device; keyless = no one to re-fire at yet.
        let Some(recipient_key) = contact.device_key() else {
            return;
        };
        let Some(ref keypairs) = contact.clutch_our_keypairs else {
            // Keygen hasn't (re)filled the ephemerals — the serialized keygen worker will, and its own completion path sends the offer.
            return;
        };
        // No known address is NOT a reason to hold the offer: with no validated path the send already fans out over the relay (relay_to below), and the relay demonstrably carries traffic exactly when addressing is broken. This gate used to return here, which is why a contact whose relayed pongs proved it ALIVE still sat Pending forever — relayed pongs never set `contact.ip` (they carry the RELAY sentinel), so the offer waited on an address it never needed. The sentinel peer_addr is harmless to the send drain; the relay_to fan-out is the real delivery.
        let ip = contact.ip.unwrap_or(crate::network::status::RELAY_ADDR);

        let payload = crate::crypto::clutch::ClutchOfferPayload::from_keypairs(keypairs);
        let conversation_token = crate::crypto::clutch::derive_conversation_token(&[
            our_handle_hash,
            contact.handle_hash,
        ]);
        match build_clutch_offer_vsf(
            &conversation_token,
            &payload,
            &device_pubkey,
            &device_secret,
            contact
                .clutch_round_started
                .unwrap_or_else(vsf::eagle_time_oscillations),
        ) {
            Ok((vsf_bytes, our_offer_provenance)) => {
                crate::logf!(
                    "CLUTCH: re-sending full offer to {} (prov={}...)",
                    crate::fp(&contact.handle_proof),
                    hex::encode(&our_offer_provenance[..4])
                );
                contact.note_offer_provenance(our_offer_provenance, true);
                let (primary, alt) = contact.race_addrs().unwrap_or((ip, None));
                checker.send_offer(ClutchOfferRequest {
                    peer_addr: primary,
                    alt_addr: alt,
                    vsf_bytes,
                    recipient_pubkey: recipient_key,
                    relay_to: contact.relay_device_list(),
                });
                contact.clutch_offer_sent = true;
                if let Some(storage) = self.core.storage.as_ref() {
                    let c = &self.core.contacts[idx];
                    if let Err(e) = crate::storage::contacts::save_clutch_slots(
                        &c.clutch_slots,
                        &c.offer_provenances,
                        c.ceremony_id,
                        &c.handle_hash,
                        storage,
                    ) {
                        crate::logf!("Failed to persist CLUTCH provenance: {}", e);
                    }
                }
            }
            Err(e) => {
                crate::logf!(
                    "CLUTCH: Failed to build offer VSF for {}: {}",
                    crate::fp(&self.core.contacts[idx].handle_proof),
                    e
                );
            }
        }
    }

    /// Reliability sweep (every tick): resend any unacked outgoing message whose backoff deadline has passed, with exponential backoff, until an ACK clears it or it exhausts its attempts. This is the per-message retry the protocol was missing — without it, a single dropped message OR a single dropped ACK desyncs the chain permanently (the sender advances on ACK, so a lost ACK freezes its chain while the receiver's has moved on → every later message decrypts as garbage). Resending is safe: the receiver dedupes by eagle_time and its ACK is deterministic, so a redelivered message just yields a free re-ACK. Uses the same LAN-preferring `race_addrs()` as the live send.
    /// A route for a RETRANSMIT, held to the foreign-LAN rule: a peer's private address on a subnet that isn't ours is a black hole PT would retry into forever — a reachable alternate takes its place, and with none the route survives on the relay alone (the sentinel address sends nowhere harmlessly, relay_to carries it). A same-subnet private address is kept: that is a real fast path. None = no direct path and no relay.
    fn retransmit_route(mut r: super::Route, our_lan_v4: Option<std::net::Ipv4Addr>, who: &str) -> Option<super::Route> {
        use crate::network::traverse::gather::is_foreign_peer_lan;
        if r.peer_addr != crate::network::status::RELAY_ADDR && is_foreign_peer_lan(&r.peer_addr, our_lan_v4) {
            match r.alt_addr.take().filter(|a| !is_foreign_peer_lan(a, our_lan_v4)) {
                Some(reachable) => r.peer_addr = reachable,
                None => {
                    if r.relay_to.is_empty() {
                        crate::logf!("CHAT: {} retransmit has no reachable path (foreign LAN {}, no relay) — skipping", who, r.peer_addr);
                        return None;
                    }
                    r.peer_addr = crate::network::status::RELAY_ADDR;
                }
            }
        } else if r.alt_addr.is_some_and(|a| is_foreign_peer_lan(&a, our_lan_v4)) {
            r.alt_addr = None;
        }
        Some(r)
    }

    pub(super) fn retransmit_due_messages(&mut self) {
        // Nothing pending anywhere: nothing to route (this runs every tick; the route build below is the expensive half).
        if !self.core.friendship_chains.iter().any(|(_, ch)| ch.has_pending_messages()) {
            return;
        }
        let now_osc = vsf::eagle_time_oscillations();

        // Snapshot (friendship_id → primary + alt addr + recipient pubkey) from contacts so we don't hold a contacts borrow across the mutable chains sweep. Only Complete contacts with a known address. Carry BOTH addresses — a retransmit that only re-hit the primary would keep blackholing an off-LAN peer for the whole retry budget (observed: 8 attempts all to a dead LAN IPv4).
        // OUR own LAN v4 (if any) decides whether a peer's private-v4 address is a same-subnet fast path or a foreign black hole. Computed ONCE for the whole sweep — it's a syscall.
        let our_lan_v4 = crate::network::udp::get_local_ip();
        // ONE PASS at any size (docs/conversations.md Phase 2): every conversation's chains with a pending, its members' routes (a pair's friend, a group's standing members, a friend's bond on the friend's route), each route held to the foreign-LAN rule below.
        let fix = |r: super::Route, who: &str| -> Option<super::Route> { Self::retransmit_route(r, our_lan_v4, who) };
        let mut routes: Vec<(crate::types::FriendshipId, Vec<super::Route>)> = Vec::new();
        for c in &self.core.contacts {
            let Some(fid) = c.friendship_id else { continue };
            if !self.core.friendship_chains.iter().any(|(id, ch)| *id == fid && ch.has_pending_messages() && !ch.molecule) {
                continue;
            }
            if let Some(r) = Self::route_to_contact(c).and_then(|r| fix(r, &crate::fp(&c.handle_proof))) {
                routes.push((fid, vec![r]));
            }
        }
        // BONDS (docs/conversations.md §7): a friend's bond rides the friend's own route — a lost invitation, join or decline retransmits like any pending.
        for c in self.core.contacts.iter().filter(|c| !c.is_sibling) {
            let Some(bfid) = self.our_party_id(c).and_then(|us| c.bond_id(&us)).map(|b| crate::types::FriendshipId::from_bytes(b.0)) else { continue };
            if !self.core.friendship_chains.iter().any(|(id, ch)| *id == bfid && ch.has_pending_messages()) {
                continue;
            }
            if let Some(r) = Self::route_to_contact(c).and_then(|r| fix(r, &crate::fp(&c.handle_proof))) {
                routes.push((bfid, vec![r]));
            }
        }
        if let Some(us) = self.own_party_id() {
            for (g, _) in &self.core.molecule_rosters {
                let fid = crate::types::FriendshipId::from_bytes(g.0);
                if !self.core.friendship_chains.iter().any(|(id, c)| *id == fid && c.has_pending_messages()) {
                    continue;
                }
                let rs: Vec<super::Route> = self.routes_for_conversation(fid, &us).into_iter().filter_map(|r| fix(r, &hex::encode(&g.0[..4]))).collect();
                routes.push((fid, rs));
            }
        }
        if routes.is_empty() {
            return;
        }

        let Some(checker) = self.core.status_checker.as_ref() else {
            return;
        };

        let mut undelivered_fids: Vec<crate::types::FriendshipId> = Vec::new();
        let mut gave_up_fids: Vec<crate::types::FriendshipId> = Vec::new();
        let mut gave_up_rows: Vec<(crate::types::FriendshipId, i64)> = Vec::new();
        for (fid, croutes) in routes {
            let Some((_, chains)) = self.core.friendship_chains.iter_mut().find(|(id, _)| *id == fid)
            else {
                continue;
            };
            let conversation_token = chains.conversation_token;
            // Pendings exist only on the lane WE minted, so a retransmit always rides our label.
            let Some(lane) = chains.our_label().copied() else {
                continue;
            };
            let mut any_due = false;
            // Pendings never outlive their era (a cutover clears them), so a retransmit is always current-era.
            let era = chains.era_tag();
            for (eagle_time, prev_msg_hp, ciphertext, attempts, exhausted) in chains.collect_due_retransmits(now_osc) {
                any_due = true;
                // Only the members whose ACK is still missing — every route when the pending names no targets.
                let owed = chains.pending_unacked(eagle_time);
                for r in croutes.iter().filter(|r| owed.as_ref().is_none_or(|o| r.party.is_some_and(|p| o.contains(&p)))) {
                    checker.send_message(crate::network::status::MessageRequest {
                        peer_addr: r.peer_addr,
                        alt_addr: r.alt_addr,
                        recipient_pubkey: r.recipient_pubkey,
                        conversation_token,
                        lane,
                        prev_msg_hp,
                        ciphertext: ciphertext.clone(),
                        eagle_time,
                        relay_to: r.relay_to.clone(),
                        era,
                    });
                }
                if exhausted {
                    crate::logf!("CHAT: retransmit GAVE UP on msg eagle_time {} after {} attempts (undelivered)", eagle_time, attempts);
                    gave_up_fids.push(fid);
                    // The give-up is a VERDICT the bridge must hear (field 2026-08-27): a wedged command from a dead session kept the prompt gate held on a "running" command whose 8 attempts had all failed — zombie in-flight forever, fresh commands gated behind ghosts. Collected here, stamped released after the loop.
                    gave_up_rows.push((fid, eagle_time));
                } else {
                    crate::logf!(
                        "CHAT: retransmit msg eagle_time {} (attempt {})",
                        eagle_time,
                        attempts
                    );
                }
            }
            if any_due {
                undelivered_fids.push(fid);
            }
        }
        // BRIDGE: a given-up row on a TERMINAL lane also ROTATES the lane — the ephemeral-terminal doctrine's sanctioned abandon. A dead pending can't be removed alone (mid-chain hash hole), so it used to cycle give-up → re-arm forever: the field zombies survived days and every bridge reopen because they lived in whichever sibling conversation was NOT being reopened. Rotation retires the lane wholesale (pendings legally dropped — for a terminal, stale is dead by definition); the next command mints fresh. Chat lanes are untouched: their give-up/revive dance is the durable design.
        {
            let mut rotated: Vec<crate::types::friendship::FriendshipId> = Vec::new();
            for (fid, _) in &gave_up_rows {
                if rotated.contains(fid) {
                    continue;
                }
                let is_sib = self
                    .core
                    .contacts
                    .iter()
                    .any(|c| c.is_sibling && c.friendship_id == Some(*fid));
                if !is_sib {
                    continue;
                }
                if let Some((_, chains)) = self
                    .core
                    .friendship_chains
                    .iter_mut()
                    .find(|(id, _)| *id == *fid)
                {
                    if let Some((dead, fresh, retired)) = chains.rotate_our_lane() {
                        crate::logf!("BRIDGE: give-up on a terminal lane — rotated {}... to {}... ({} dead pending(s) dropped for good)", hex::encode(&dead[..4]), hex::encode(&fresh[..4]), retired);
                        rotated.push(*fid);
                    }
                }
            }
            for fid in rotated {
                self.persist_chains_async(&fid);
            }
        }
        for (fid, t) in gave_up_rows {
            let Some(ci) = self
                .core
                .contacts
                .iter()
                .position(|c| c.is_sibling && c.friendship_id == Some(fid))
            else {
                continue;
            };
            let is_cmd = self.conv_of(ci).map_or(false, |conv| {
                conv.messages.iter().any(|m| {
                    m.is_outgoing
                        && m.timestamp == t
                        && matches!(m.reference, Some((crate::types::RefKind::BridgeCmd, _)))
                })
            });
            if !is_cmd {
                continue;
            }
            let already_done = self.conv_of(ci).map_or(false, |conv| {
                conv.messages.iter().any(|m| {
                    m.reference == Some((crate::types::RefKind::BridgeOut, t))
                        && m.bridge_exit.is_some()
                })
            });
            if already_done {
                continue;
            }
            if let Some(conv) = self.conv_mut_of(ci) {
                let mut msg = crate::types::ChatMessage::new_with_timestamp(
                    tr(Msg::CommandUndeliverable).into_owned(),
                    false,
                    vsf::eagle_time_oscillations(),
                );
                msg.reference = Some((crate::types::RefKind::BridgeOut, t));
                msg.bridge_exit = Some(-1);
                msg.bridge_seq = u64::MAX;
                conv.insert_message_sorted(msg);
                self.mark_dirty();
                crate::logf!("BRIDGE: command at eagle_time {} given up — prompt released", t);
            }
            if self.core.bridge_int.map_or(false, |(t0, _)| t0 == t) {
                self.core.bridge_int = None;
            }
        }

        // A give-up's only revival is the peer's tip in a pong's sync records — and an hour-deep presence backoff sits on exactly that exchange. Giving up IS the "this contact matters right now" edge: collapse the backoff so the tip flows on the next sweep instead of next hour.
        for fid in gave_up_fids {
            if let Some(c) = self
                .core
                .contacts
                .iter_mut()
                .find(|c| c.friendship_id == Some(fid))
            {
                c.ping_backoff = 0;
                c.last_pinged = None;
            }
        }

        // The doorbell cascade (docs/reachability-doorbell.md): a due retransmit IS "I have something for this peer and direct isn't landing". If we also haven't heard ANY signed traffic from them past the dozed threshold, their process likely isn't scheduled — ring the bell once. Double-debounced: `last_ring` here, the per-target guard on the worker. Under-ringing is the design bias: a brief packet-loss blip on a live conversation never wakes anyone (their pongs/acks keep last_heard fresh).
        const DOZED_THRESHOLD: std::time::Duration = std::time::Duration::from_secs(90);
        const RE_RING_MIN: std::time::Duration = std::time::Duration::from_secs(300);
        if !undelivered_fids.is_empty() {
            if let Some(secret) = self.core.device_keypair.as_ref().map(|kp| *kp.secret.as_bytes()) {
                for c in self.core.contacts.iter_mut() {
                    let Some(fid) = c.friendship_id else { continue };
                    if !undelivered_fids.contains(&fid) {
                        continue;
                    }
                    let dozed = c
                        .last_heard
                        .map_or(true, |t| t.elapsed() >= DOZED_THRESHOLD);
                    let ring_ok = c.last_ring.map_or(true, |t| t.elapsed() >= RE_RING_MIN);
                    if dozed && ring_ok {
                        c.last_ring = Some(std::time::Instant::now());
                        crate::logf!(
                            "DOORBELL: {} has undelivered traffic and {}s+ of silence — ringing",
                            crate::fp(&c.handle_proof),
                            DOZED_THRESHOLD.as_secs()
                        );
                        crate::network::doorbell::spawn_ring(secret, c.handle_proof);
                    }
                }
            }
        }
    }

    /// Resolve a conversation token to the FRIEND (or self) contact it belongs to by DERIVING each contact's token from the participant party ids — no chain needed, so a fresh device can serve/merge fleet history before any CLUTCH completes. The self notes conversation derives from [our_pid, our_pid]. Chains, when they exist, derive the identical token (same participant set), so this agrees with the chain-bound friend route.
    /// The conversation a wire token names, any size (docs/conversations.md Phase 2): a friend's pair conversation by derivation (it may not be materialized yet), else any conversation we hold by its own token (a roster conversation).
    pub(super) fn conversation_for_token(&self, token: &[u8; 32]) -> Option<crate::types::ConversationId> {
        if let Some(ci) = self.contact_idx_for_conversation_token(token) {
            let c = &self.core.contacts[ci];
            return Some(c.conversation(&self.our_party_id(c)?).id());
        }
        self.core.conversations.iter().map(|v| v.id()).find(|id| self.conversation_token_of(*id) == Some(*token))
    }

    pub(super) fn contact_idx_for_conversation_token(&self, token: &[u8; 32]) -> Option<usize> {
        let our_pid =
            self.own_party_id()?;
        // The pair's conversation token, or its BOND's (docs/conversations.md §7) — both name exactly one friend.
        self.core.contacts.iter().position(|c| {
            !c.is_sibling
                && (crate::crypto::clutch::derive_conversation_token(&[our_pid, c.handle_hash]) == *token
                    || c.bond_id(&our_pid).is_some_and(|b| b.token() == *token))
        })
    }

    /// The COMPLETE-WITHOUT-CHAINS re-key: discard the lying Complete state and open a fresh ceremony. Two callers, both evidence-gated: the no-siblings immediate heal (single-device wipe), and the all-live-siblings-answered-miss verdict from chain_pull (the fleet truly holds nothing). Callers log the WHY; this is the mechanism only.
    pub(super) fn rekey_without_chains(&mut self, ci: usize) {
        let Some(us) = self.own_party_id()
        else {
            return;
        };
        // Never a friend's re-key on the alias alone: its chains come from its siblings, and a lie of Complete here is theirs to answer, never a fresh ceremony at the friend.
        if !super::alias::ceremony_may_start(self.alias_alone(), self.core.contacts[ci].is_sibling) {
            crate::logf!("CLUTCH: no re-key of {} on the alias alone — its chains come from our siblings", crate::fp(&self.core.contacts[ci].handle_proof));
            return;
        }
        let them = self.core.contacts[ci].handle_hash;
        let id = self.core.contacts[ci].id.clone();
        self.core.contacts[ci].discard_clutch_round();
        // A friend's re-key is the BOND's (docs/conversations.md §7): a conversation whose keys we hold stays named.
        let keep_conversation = !self.core.contacts[ci].is_sibling && self.core.contacts[ci].friendship_id.is_some_and(|f| self.core.friendship_chains.iter().any(|(id, _)| *id == f));
        if !keep_conversation {
            self.core.contacts[ci].friendship_id = None;
        }
        self.core.contacts[ci].init_clutch_slots(us);
        self.core.contacts[ci].clutch_keygen_in_progress = true;
        let progress = self.spawn_clutch_keygen(id, us, them);
        self.core.contacts[ci].clutch_keygen_progress = Some(progress);
        if let Some(storage) = self.core.storage.as_ref() {
            let snapshot = self.core.contacts[ci].clone();
            if let Err(e) = crate::storage::contacts::save_contact(&snapshot, storage) {
                crate::logf!("CLUTCH: re-key contact save failed: {}", e);
            }
        }
    }

    /// Fleet chain replication, the PUSH half ("if another device is ahead, I just catch up" — the catch-up is the ChainSyncReceived adopt arm). Per tick: any FRIEND chain whose mutated_osc is newer than the last push ships to EVERY sibling as a fleet-sealed chain_sync frame (canonical chains VSF bytes, kete-sealed under the fleet key, device-signed). Sibling 1:1 chains never replicate (device-pair-local by definition). The receiving sibling adopts iff the stamp is newer than its copy — so after any device advances a friendship (send ACK, receive), the whole fleet converges on the new head within transport latency, and any device can transmit next. Concurrent same-instant sends from two devices can still fork the braid (the §14 linearizer is the real serializer); catch-up shrinks that window to transport latency, and the fork-repair machinery (reset + re-key streak) is the backstop.
    /// ALIAS SIBLINGS TOO (the owner 2026-11-18: "Yes, friendship keys get copied to every device"): a Photon of ours outside the fleet (a ferros one) gets every frame sealed under the pair secret our sibling ceremony made with it (alias_seal_key), one frame per alias sibling, and a fleet member serves it every friendship whole when its pair secret is first read and each time it comes online (alias_chains_owed).
    /// A device dropped from the alias's list loses its sibling row, its place in `alias_pairs` and so every frame; what it already holds still reads each friendship's current era (its lane root derives every lane of it, its history key opens that era's pages) until that friendship re-keys.
    pub(super) fn drive_chain_replication(&mut self) {
        // The B3 re-seal: fleet siblings' chain_sync frames seal under the EPOCH chain_sync key, never the raw fleet key. No spine yet = the bounded bootstrap window — a member holds the whole push (the lane re-pushes the moment it next advances) rather than fork the seal, or stamp a lane pushed past a fleet sibling that never had it.
        // Photon on the alias alone has no spine and no fleet sibling: every sibling of its is an alias sibling, and its frames need only the pair keys.
        let fleet_seal = match (self.core.fleet_epoch, self.fleet_key_cached()) {
            (Some((k, epoch)), Some(_)) => Some((k, crate::crypto::clutch::fleet_epoch_seal_key(&epoch, b"chain_sync"))),
            _ => None,
        };
        if fleet_seal.is_none() && !self.alias_alone() {
            return;
        }
        let (Some(kp), Some(checker)) =
            (self.core.device_keypair.as_ref(), self.core.status_checker.as_ref())
        else {
            return;
        };
        let has_sibling = self.core.contacts.iter().any(|c| c.is_sibling);
        if !has_sibling {
            return;
        }
        // Sibling 1:1 chains stay pair-local.
        let sibling_fids: crate::linear_map::SortedSet<[u8; 32]> = self
            .core
            .contacts
            .iter()
            .filter(|c| c.is_sibling && !c.locked_out)
            .filter_map(|c| c.friendship_id.map(|f| *f.as_bytes()))
            .collect();
        // AN UNCONFIRMED ERA STAYS HERE (2026-11-01): a ceremony supersedes our era at its eggs, before the friend's proof — a phone pushed such an era, the friend never confirmed it, and the whole fleet left the era the friend was on. Until the proof lands (AwaitingProof → Complete) the friendship is not pushed; if it never lands, the friend's era comes back to this device from its siblings (conversation.rs drain_chain_syncs).
        let unconfirmed: Vec<[u8; 32]> = self
            .core
            .contacts
            .iter()
            .filter(|c| !c.is_sibling && c.clutch_state == crate::types::ClutchState::AwaitingProof)
            .filter_map(|c| self.bond_chains_id(c).or(c.friendship_id))
            .map(|f| *f.as_bytes())
            .collect();
        // Collect due frames first (read-only pass over the chains); the encode + seal + frame build ride ONE worker — kete over 17KB+ per changed friendship ran inline on the render thread, and an adopt storm (fresh sibling join repushes everything) multiplied it.
        let mut frames: Vec<(
            [u8; 32],
            i64,
            Vec<([u8; 32], u64)>,
            Option<crate::types::friendship::FriendshipChains>,
        )> = Vec::new();
        for (fid, chains) in &self.core.friendship_chains {
            let fid_bytes = *fid.as_bytes();
            if sibling_fids.contains(&fid_bytes) {
                continue;
            }
            if unconfirmed.contains(&fid_bytes) {
                continue;
            }
            let pushed = self.core.chain_pushed_osc.get(&fid_bytes).copied().unwrap_or(0);
            let serve = self.core.era_serves.contains(&fid_bytes);
            if chains.mutated_osc <= pushed && !serve {
                continue; // coarse gate: nothing on this friendship moved since the last push
            }
            // PER-LANE: send only the lanes whose position advanced past what we last pushed — a per-lane checkpoint subset, not the whole blob. A key of fid ‖ label.
            let changed: Vec<([u8; 32], u64)> = chains
                .lane_summary()
                .into_iter()
                .filter(|(label, pos)| {
                    let mut key = [0u8; 64];
                    key[..32].copy_from_slice(&fid_bytes);
                    key[32..].copy_from_slice(label);
                    self.core.lane_pushed_pos.get(&key).copied().unwrap_or(0) < *pos
                })
                .collect();
            if changed.is_empty() && serve {
                // AN ERA SERVE (2026-11-01): a sibling asked for the era we hold, and an era just superseded has no lane moved yet — the frame carries the era itself, lane-less, or the asker would get neither a blob nor a miss.
                frames.push((fid_bytes, chains.mutated_osc, Vec::new(), Some(chains.replication_subset(&[]))));
                continue;
            }
            if changed.is_empty() {
                // A GROUP'S ROSTER EDGE moves no lane — and a freshly founded atom has no lanes at all — so the lane filter alone never carried it (Nick 2026-10-24: "strawberry" founded on the MacBook never reached the desktop, so Emma's join had one device to answer it and that one was asleep).
                // The roster rides every chains frame; push a lane-less frame whenever it changed since the last push, and a sibling that never held the group adopts it whole, keys included.
                if chains.molecule && !chains.molecule_roster().is_empty() {
                    let digest = *blake3::hash(chains.molecule_roster()).as_bytes();
                    if self.core.molecule_roster_pushed.get(&fid_bytes) != Some(&digest) {
                        frames.push((fid_bytes, chains.mutated_osc, Vec::new(), Some(chains.replication_subset(&[]))));
                        continue;
                    }
                }
                // mutated_osc moved but no lane position did (e.g. a last_plaintext-only touch); record the coarse stamp so we don't re-scan every tick.
                frames.push((fid_bytes, chains.mutated_osc, Vec::new(), None));
                continue;
            }
            let changed_labels: Vec<[u8; 32]> = changed.iter().map(|(l, _)| *l).collect();
            let subset = chains.replication_subset(&changed_labels);
            frames.push((fid_bytes, chains.mutated_osc, changed, Some(subset)));
        }
        for f in &frames {
            self.core.era_serves.remove(&f.0);
        }
        if frames.is_empty() && self.core.alias_chains_owed.is_empty() {
            return;
        }
        // Sibling targets once — identical for every frame this tick. EVERY sibling, reachable or not: direct legs race, the relay covers the rest. Each carries its seal: the pair key for an alias sibling, else the fleet's epoch key (none yet = not a target, see the hold above).
        let unspecified = std::net::SocketAddr::from(([0, 0, 0, 0], 0));
        let mut targets: Vec<(
            std::net::SocketAddr,
            Option<std::net::SocketAddr>,
            [u8; 32],
            Vec<[u8; 32]>,
            Option<[u8; 32]>,
        )> = Vec::new();
        for sib in self
            .core
            .contacts
            .iter()
            .filter(|c| c.is_sibling && !c.locked_out)
        {
            let Some(sib_key) = sib.device_key() else {
                continue; // a sibling row always carries its key; never fabricate one
            };
            let alias = self.alias_seal_key(&sib_key, b"chain_sync");
            if alias.is_none() && fleet_seal.is_none() {
                continue;
            }
            let (primary, alt, relay_to) = match sib.race_addrs() {
                Some((p, a)) => (
                    p,
                    a,
                    relay_unless_direct_trusted(&sib, crate::network::udp::get_local_ip()),
                ),
                None => {
                    let relays = sib.relay_device_list();
                    if relays.is_empty() {
                        continue;
                    }
                    (unspecified, None, relays)
                }
            };
            targets.push((primary, alt, sib_key, relay_to, alias));
        }
        let kp_pub = *kp.public.as_bytes();
        let kp_sec = *kp.secret.as_bytes();
        let dispatch = checker.history_dispatch();
        // (friendship, subset, lanes in it, only these devices — None for every target)
        let mut work: Vec<([u8; 32], crate::types::friendship::FriendshipChains, usize, Option<Vec<[u8; 32]>>)> = Vec::new();
        let alias_targets = targets.iter().filter(|t| t.4.is_some()).count();
        for (fid_bytes, osc, changed, subset) in frames {
            // A subset-less entry is the "stamp moved but no lane did" case: record the coarse stamp and move on, no transmit.
            let Some(subset) = subset else {
                self.core.chain_pushed_osc.insert(fid_bytes, osc);
                continue;
            };
            crate::logf!("CHAIN-SYNC: pushing {} changed lane(s) for {} to {} sibling(s) ({} alias; per-lane checkpoint{})", changed.len(), crate::fp(&fid_bytes), targets.len(), alias_targets, if subset.molecule { ", group roster" } else { "" });
            if subset.molecule {
                self.core.molecule_roster_pushed.insert(fid_bytes, *blake3::hash(subset.molecule_roster()).as_bytes());
            }
            // Positions record at DISPATCH — the same optimism as before this moved off-thread (send_history only ever queued; delivery was never confirmed here). A worker failure is loud and impossible-class (deterministic encode + seal with a held key); the lane re-pushes the moment it advances again.
            self.core.chain_pushed_osc.insert(fid_bytes, osc);
            for (label, pos) in &changed {
                let mut key = [0u8; 64];
                key[..32].copy_from_slice(&fid_bytes);
                key[32..].copy_from_slice(label);
                self.core.lane_pushed_pos.insert(key, *pos);
            }
            work.push((fid_bytes, subset, changed.len(), None));
        }
        // THE WHOLE SET to each alias sibling owed it (alias::owe_alias_chains): every friendship and group we hold, every lane, to that device alone, so a ferros Photon holds every friendship's chains from first contact, not only those that advance later. The fleet's watermarks stay as they are; a sibling holding a lane already adopts nothing from it.
        // One not reachable this tick stays owed for the next.
        let (serve, later): (Vec<[u8; 32]>, Vec<[u8; 32]>) = std::mem::take(&mut self.core.alias_chains_owed).into_iter().partition(|d| targets.iter().any(|t| t.2 == *d && t.4.is_some()));
        self.core.alias_chains_owed = later;
        if !serve.is_empty() {
            let mut whole = 0usize;
            for (fid, chains) in &self.core.friendship_chains {
                let fid_bytes = *fid.as_bytes();
                if sibling_fids.contains(&fid_bytes) || unconfirmed.contains(&fid_bytes) {
                    continue;
                }
                let labels: Vec<[u8; 32]> = chains.lane_summary().into_iter().map(|(l, _)| l).collect();
                work.push((fid_bytes, chains.replication_subset(&labels), labels.len(), Some(serve.clone())));
                whole += 1;
            }
            for d in &serve {
                crate::logf!("CHAIN-SYNC: every friendship's chains ({}) to alias sibling {} under its pair key", whole, crate::fp(d));
            }
        }
        if work.is_empty() || targets.is_empty() {
            return;
        }
        queue_job(&self.core.seal_job_tx, move || {
            for (fid_bytes, subset, lane_count, only) in work {
                let bytes = match crate::storage::friendship::chains_to_vsf_bytes(&subset) {
                    Ok(b) => b,
                    Err(e) => {
                        crate::logf!("CHAIN-SYNC CRITICAL: encode failed off-thread: {} — {} lane(s) for {} unpushed until the lane next advances", e, lane_count, crate::fp(&fid_bytes));
                        continue;
                    }
                };
                // One frame per seal: the fleet's (built once, for every fleet sibling) and each alias sibling's own.
                let mut fleet_frame: Option<Vec<u8>> = None;
                for (primary, alt, pk, relay_to, alias) in targets.iter().filter(|t| only.as_ref().is_none_or(|o| o.contains(&t.2))) {
                    let frame = match (alias, fleet_seal) {
                        // An alias sibling opens by its pair key, never by the epoch the frame names (0 here).
                        (Some(key), _) => seal_chain_sync(&bytes, &subset.conversation_token, key, 0, &kp_pub, &kp_sec),
                        (None, Some((epoch_k, key))) => match fleet_frame.as_ref() {
                            Some(f) => Ok(f.clone()),
                            None => seal_chain_sync(&bytes, &subset.conversation_token, &key, epoch_k, &kp_pub, &kp_sec).map(|f| {
                                fleet_frame = Some(f.clone());
                                f
                            }),
                        },
                        (None, None) => continue,
                    };
                    let frame = match frame {
                        Ok(f) => f,
                        Err(e) => {
                            crate::logf!("CHAIN-SYNC CRITICAL: seal or frame build failed off-thread: {} — {} lane(s) for {} unpushed to {} until the lane next advances", e, lane_count, crate::fp(&fid_bytes), crate::fp(pk));
                            continue;
                        }
                    };
                    crate::log_err!(dispatch.send(crate::network::status::HistorySendRequest {
                        peer_addr: *primary,
                        alt_addr: *alt,
                        recipient_pubkey: *pk,
                        relay_to: relay_to.clone(),
                        vsf_bytes: frame,
                        tag: None,
                    }), "queue a history page to a sibling");
                }
            }
        });
    }

    /// Live fleet propagation: push just-written conversation rows for the friend/self contact at `idx` to EVERY sibling (reachable-or-not — direct legs race, relay covers the rest) as an unsolicited hist_page under the FLEET key. The receiving sibling merges them verbatim (an unmatched rid from a sibling IS the push signature) and re-pushes anything genuinely fresh, so a message hops the whole fleet even when only one device can reach its origin. Probe rows are filtered; a lost push self-heals via the sibling-online history sweep. `exclude_device` keeps a gossip hop from echoing straight back at its sender.
    pub(super) fn push_rows_to_siblings(&self, idx: usize, rows: &[crate::types::ChatMessage], exclude_device: Option<[u8; 32]>) {
        let contact = &self.core.contacts[idx];
        if contact.is_sibling {
            return; // sibling↔sibling chatter stays device-pair-local
        }
        if let Some(conv_id) = self.our_party_id(contact).map(|us| contact.conversation(&us).id()) {
            self.push_conversation_rows_to_siblings(conv_id, rows, exclude_device);
        }
    }

    /// The wire token of any conversation (docs/conversations.md §7): the token its keys carry as data; a group's from its id; one with no keys yet the token its participants derive.
    pub(super) fn conversation_token_of(&self, conv_id: crate::types::ConversationId) -> Option<[u8; 32]> {
        if let Some((_, chains)) = self.core.friendship_chains.iter().find(|(id, _)| *id == conv_id) {
            return Some(chains.conversation_token);
        }
        let conv = self.core.conversations.iter().find(|v| v.id() == conv_id)?;
        if conv.is_molecule() {
            return Some(crate::types::molecule::MoleculeId(*conv_id.as_bytes()).token());
        }
        Some(crate::crypto::clutch::derive_conversation_token(conv.participants()))
    }

    /// Push rows of any conversation to our siblings under its own token — the conversation-keyed door every caller converges on.
    pub(super) fn push_conversation_rows_to_siblings(&self, conv_id: crate::types::ConversationId, rows: &[crate::types::ChatMessage], exclude_device: Option<[u8; 32]>) {
        // A conversation WITH one of our own devices (the bridge terminal) stays device-pair-local.
        if self.core.contacts.iter().any(|c| c.is_sibling && self.our_party_id(c).is_some_and(|us| c.conversation(&us).id() == conv_id)) {
            return;
        }
        let Some(token) = self.conversation_token_of(conv_id) else {
            return;
        };
        self.push_rows_to_siblings_token(token, &hex::encode(&conv_id.as_bytes()[..4]), rows, exclude_device);
    }

    /// The token-keyed core of the sibling row push (docs/molecules.md step 6): a GROUP pushes under its own token (`MoleculeId::token`), a friendship under the pair's. `label` is only for the log line.
    pub(super) fn push_rows_to_siblings_token(
        &self,
        token: [u8; 32],
        label: &str,
        rows: &[crate::types::ChatMessage],
        exclude_device: Option<[u8; 32]>,
    ) {
        // Control rows cross to our own devices only when they are fleet business — a wave signal stops the other devices' rings; probes, deletes, era and group rows stay put (the era replicates by chain-sync, the others are device-pair or roster-rebuilt).
        let hist_rows: Vec<crate::network::history_pages::HistoryRow> = rows
            .iter()
            .filter(|m| m.control.as_ref().is_none_or(|c| c.wave().is_some()))
            .map(crate::network::history_pages::HistoryRow::from_message)
            .collect();
        self.push_history_rows_to_siblings(token, label, hist_rows, exclude_device);
    }

    /// The push itself, for rows already shaped as page rows (an invitation carries its snapshot in the `gpl` column, which a chat row never has).
    pub(super) fn push_history_rows_to_siblings(&self, token: [u8; 32], label: &str, hist_rows: Vec<crate::network::history_pages::HistoryRow>, exclude_device: Option<[u8; 32]>) {
        use crate::network::history_pages::{seal_history_page, HistoryPagePlain};
        let (Some(kp), Some(checker)) = (self.core.device_keypair.as_ref(), self.core.status_checker.as_ref()) else {
            return;
        };
        // The B-arc re-seal: live fleet pages seal under the EPOCH hist_page key, never the raw fleet key. No spine yet = the bounded bootstrap window — the push to fleet siblings is held (the sibling-online history sweep re-covers these rows) rather than fork the seal, exactly the chain_sync rule.
        // An ALIAS sibling (a Photon of ours outside the fleet, a ferros one) gets the page sealed under the pair secret our sibling ceremony made with it instead (alias_seal_key, 2026-11-17): it holds no fleet key, and no friendship key ever reaches it, so a lost device is cut off by removing it. That needs no fleet epoch or session, which is how Photon on the alias alone forwards its own sends.
        let fleet_seal = self.core.fleet_epoch.filter(|_| self.core.session.is_some()).map(|(k, e)| (k, crate::crypto::clutch::fleet_epoch_seal_key(&e, b"hist_page")));
        if hist_rows.is_empty() {
            return;
        }
        let page = HistoryPagePlain {
            oldest_osc: hist_rows.iter().map(|r| r.timestamp).min().unwrap_or(0),
            more: false,
            rows: hist_rows,
        };
        let rid: [u8; 32] = rand::random();
        // Targets first (needs &self); the kete seal + frame build + send ride a worker — sealing a full page inline was another render-thread cost on every live push and every gossip hop.
        let unspecified = std::net::SocketAddr::from(([0, 0, 0, 0], 0));
        let mut targets: Vec<(
            std::net::SocketAddr,
            Option<std::net::SocketAddr>,
            [u8; 32],
            Vec<[u8; 32]>,
            Option<[u8; 32]>,
        )> = Vec::new();
        let mut skipped = 0usize;
        let mut parked = 0usize;
        // Every sibling NOT known to be away: an unprobed sibling still gets the push (sibling presence once proved unreliable, and gating on it silenced the whole fleet plane), its direct legs racing the relay.
        // A sibling with an offline verdict, or Pending and never seen up, is parked: the relay has no mailbox, so every leg died in a closed pipe (Nick's Pixel cacbc223, 2026-10-20 overnight: 345 history relays dropped).
        // Its online edge delivers what parking held back: the sibling pulls on seeing us, and our fleet_sweep_due edge re-serves undelivered forwards.
        for sib in self
            .core
            .contacts
            .iter()
            .filter(|c| c.is_sibling && !c.locked_out)
        {
            let Some(sib_key) = sib.device_key() else {
                continue; // a sibling row always carries its key; never fabricate one
            };
            if exclude_device == Some(sib_key) {
                continue;
            }
            if sib.sibling_parked() {
                parked += 1;
                continue;
            }
            // A sibling that waits for the alias's list (a fleet member that is not a Photon, or one not yet listed) is no Photon to push rows to.
            if self.sibling_awaits_list(sib) {
                continue;
            }
            // Its seal: the pair key for an alias sibling, else the fleet's (none yet = held, see above).
            let alias = self.alias_seal_key(&sib_key, b"hist_page");
            if alias.is_none() && fleet_seal.is_none() {
                continue;
            }
            let (primary, alt, relay_to) = match sib.race_addrs() {
                Some((p, a)) => (
                    p,
                    a,
                    relay_unless_direct_trusted(&sib, crate::network::udp::get_local_ip()),
                ),
                // No known address: relay-only (the unspecified primary skips the direct legs in the send worker).
                None => {
                    let relays = sib.relay_device_list();
                    if relays.is_empty() {
                        skipped += 1;
                        continue;
                    }
                    (unspecified, None, relays)
                }
            };
            targets.push((primary, alt, sib_key, relay_to, alias));
        }
        // ALWAYS log, zero included — a silently-no-op fleet push is exactly how this path shipped broken.
        crate::logf!(
            "FLEET-HIST: live push {} row(s) for {} → {} sibling(s) ({} alias, {} unreachable, {} parked offline)",
            page.rows.len(),
            label,
            targets.len(),
            targets.iter().filter(|t| t.4.is_some()).count(),
            skipped,
            parked
        );
        if targets.is_empty() {
            return;
        }
        let kp_pub = *kp.public.as_bytes();
        let kp_sec = *kp.secret.as_bytes();
        let dispatch = checker.history_dispatch();
        queue_job(&self.core.seal_job_tx, move || {
            // One frame per seal: the fleet's (built once, for every fleet sibling) and each alias sibling's own.
            let build = |key: &[u8; 32], epoch_k: u64| {
                let skf = u32::from_le_bytes(blake3::hash(key).as_bytes()[..4].try_into().unwrap()) as u64;
                seal_history_page(&page, key).and_then(|sealed| crate::network::fgtw::protocol::build_history_page_vsf(&token, &rid, Some(epoch_k), Some(skf), sealed, &kp_pub, &kp_sec))
            };
            let mut fleet_frame: Option<Vec<u8>> = None;
            for (primary, alt, pk, relay_to, alias) in targets {
                let vsf_bytes = match (alias, fleet_seal) {
                    // An alias sibling opens by its pair key, never by the epoch the frame names (0 here).
                    (Some(key), _) => build(&key, 0),
                    (None, Some((epoch_k, key))) => match fleet_frame.as_ref() {
                        Some(f) => Ok(f.clone()),
                        None => build(&key, epoch_k).map(|f| {
                            fleet_frame = Some(f.clone());
                            f
                        }),
                    },
                    (None, None) => continue,
                };
                let vsf_bytes = match vsf_bytes {
                    Ok(b) => b,
                    Err(e) => {
                        crate::logf!("FLEET-HIST: live push build failed: {}", e);
                        continue;
                    }
                };
                crate::log_err!(dispatch.send(crate::network::status::HistorySendRequest {
                    peer_addr: primary,
                    alt_addr: alt,
                    recipient_pubkey: pk,
                    relay_to,
                    vsf_bytes,
                    tag: None,
                }), "queue a history page to a sibling");
            }
        });
    }

    /// Sibling fork repair, the APPLY half: deterministically rebuild the sibling 1:1 chains from `nonce`, reset the weave, persist, optionally echo the frame (once — the nonce dedup in the drain stops the ping-pong), and re-probe. Both sides run exactly this from the same nonce and land on byte-identical chains: synthetic "eggs" = BLAKE3-XOF(domain ‖ fleet_key ‖ nonce ‖ sorted sibling pids), fed thru the SAME from_clutch path a real ceremony uses. Fleet-key-derived is sound here because a sibling 1:1 is between two devices of ONE owner — the chain provides transport integrity, not inter-device secrecy. Rarangi rows are untouched: history survives, only chain state re-anchors. The 2MB avalanche expand runs inline (~1s, rare repair event — same UI-thread cost as the known ceremony hitch).
    pub(super) fn apply_sibling_chain_reset(&mut self, idx: usize, nonce: [u8; 32], echo: bool) {
        let (Some(fleet_key), Some(kp)) = (self.fleet_key_cached(), self.core.device_keypair.as_ref())
        else {
            crate::log("CHAIN-RESET: missing fleet key or device key — cannot apply");
            return;
        };
        let our_pid = crate::crypto::clutch::sibling_party_id(kp.public.as_bytes());
        let device_pub = *kp.public.as_bytes();
        let device_sec = *kp.secret.as_bytes();
        let their_pid = self.core.contacts[idx].handle_hash;
        let mut sorted = [our_pid, their_pid];
        sorted.sort();
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"PHOTON_SIBLING_CHAIN_RESET_v0");
        hasher.update(&fleet_key);
        hasher.update(&nonce);
        hasher.update(&sorted[0]);
        hasher.update(&sorted[1]);
        let mut egg_bytes = [0u8; 640];
        hasher.finalize_xof().fill(&mut egg_bytes);
        let eggs: Vec<[u8; 32]> = egg_bytes
            .chunks_exact(32)
            .map(|c| {
                let mut e = [0u8; 32];
                e.copy_from_slice(c);
                e
            })
            .collect();
        crate::logf!(
            "CHAIN-RESET: rebuilding sibling chains with {} (nonce {})",
            crate::fp(&self.core.contacts[idx].handle_proof),
            hex::encode(&nonce[..4])
        );
        let chains =
            crate::types::friendship::FriendshipChains::from_clutch(&[our_pid, their_pid], &eggs);
        let fid = chains.friendship_id;
        let conversation_token = chains.conversation_token;
        self.core.friendship_chains.retain(|(id, _)| *id != fid);
        self.core.friendship_chains.push((fid, chains));
        if let Some(storage) = self.core.storage.as_ref() {
            if let Some((_, c)) = self.core.friendship_chains.iter().find(|(id, _)| *id == fid) {
                if let Err(e) = crate::storage::friendship::save_friendship_chains(c, storage) {
                    crate::logf!("CHAIN-RESET: persist failed: {}", e);
                }
            }
        }
        {
            let contact = &mut self.core.contacts[idx];
            contact.friendship_id = Some(fid);
            contact.probe_sent = false;
            contact.their_probe_seen = false;
            contact.their_probe_ceremony = None; // the chain itself is gone — drop the attribution so a stale id can't match a future ceremony
            contact.chain_advanced_by_ack = false;
            contact.chain_woven = false;
            contact.chain_fail_streak = 0;
            contact.last_chain_reset_nonce = Some(nonce);
            if let Some(storage) = self.core.storage.as_ref() {
                crate::log_err!(crate::storage::contacts::save_contact(contact, storage), "save a contact after a chain reset");
            }
        }
        if echo {
            let sealed = match kete::encrypt_bytes(&nonce, &fleet_key) {
                Ok(s) => s,
                Err(e) => {
                    crate::logf!("CHAIN-RESET: seal failed: {}", e);
                    return;
                }
            };
            match crate::network::fgtw::protocol::build_chain_reset_vsf(
                &conversation_token,
                sealed,
                &device_pub,
                &device_sec,
            ) {
                Ok(vsf_bytes) => {
                    if let (Some(checker), Some((primary, alt)), Some(recipient_key)) = (
                        self.core.status_checker.as_ref(),
                        self.core.contacts[idx].race_addrs(),
                        self.core.contacts[idx].device_key(),
                    ) {
                        checker.send_history(crate::network::status::HistorySendRequest {
                            peer_addr: primary,
                            alt_addr: alt,
                            recipient_pubkey: recipient_key,
                            relay_to: if self.core.contacts[idx].validated_path.is_none() {
                                self.core.contacts[idx].relay_device_list()
                            } else {
                                Vec::new()
                            },
                            vsf_bytes,
                            tag: None,
                        });
                    }
                }
                Err(e) => crate::logf!("CHAIN-RESET: frame build failed: {}", e),
            }
        }
        // Fresh chain, fresh weave: fire the hidden probe so the repaired pair proves itself end-to-end and seals.
        self.maybe_send_chain_probe(idx);
    }

    /// Friend fork repair: a woven pair whose chains diverged has no shared key to rebuild from, but a fresh ceremony is always legal — nuke our chains + round, claim the ceremony (§4.2, so our siblings park), and let the keygen queue mint the new offer; the friend's Complete-rekey path accepts it, both weave fresh, history rows survive, and recovery backfills anything the fork swallowed. Rate-limited on the same cooldown slot as the sibling reset.
    pub(super) fn initiate_friend_rekey(&mut self, idx: usize) {
        const RESET_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(60);
        if self.core.contacts[idx]
            .last_chain_reset_sent
            .is_some_and(|t| t.elapsed() < RESET_COOLDOWN)
        {
            return;
        }
        self.core.contacts[idx].last_chain_reset_sent = Some(std::time::Instant::now());
        crate::logf!(
            "CHAIN-REKEY: {} — forked woven chain; running a fresh ceremony while the current chain keeps carrying traffic (nothing is destroyed until the new era completes)",
            crate::fp(&self.core.contacts[idx].handle_proof)
        );
        let our_device = self.core.device_keypair.as_ref().map(|kp| *kp.public.as_bytes());
        let c = &mut self.core.contacts[idx];
        c.discard_clutch_round();
        c.chain_fail_streak = 0;
        c.chain_woven = false;
        c.probe_sent = false;
        c.their_probe_seen = false;
        c.their_probe_ceremony = None; // ditto: the round was discarded, so nothing may inherit its seal
        c.chain_advanced_by_ack = false;
        c.clutch_proof_retry_lifetime = 0;
        c.clutch_proof_gave_up = false;
        if let Some(dev) = our_device {
            c.ceremony_owner = Some(dev);
            c.owner_woven = false;
            c.roster_updated = vsf::eagle_time_oscillations();
        }
        if let Some(storage) = self.core.storage.as_ref() {
            crate::log_err!(crate::storage::contacts::save_contact(&self.core.contacts[idx], storage), "save a contact's ceremony owner");
        }
    }

    /// Sibling fork repair, the INITIATE half: rate-limited nonce mint + local apply + frame send (the apply's echo path IS the send). The responder applies on receipt and echoes once; the initiator's nonce dedup swallows the echo. A lost frame self-heals: the fork persists, the detector re-fires past the rate-limit window with a fresh nonce.
    pub(super) fn initiate_sibling_chain_reset(&mut self, idx: usize) {
        const RESET_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(30);
        if self.core.contacts[idx]
            .last_chain_reset_sent
            .is_some_and(|t| t.elapsed() < RESET_COOLDOWN)
        {
            return;
        }
        self.core.contacts[idx].last_chain_reset_sent = Some(std::time::Instant::now());
        let nonce: [u8; 32] = rand::random();
        self.apply_sibling_chain_reset(idx, nonce, true);
    }

    /// Fleet history sweep: (re-)arm history recovery for every friend/self conversation so the driver walks each one from the head — served by a sibling when the friend can't. Early-stop makes a re-sweep of an already-complete conversation cost ONE page (zero new rows → complete again), so this fires freely on sibling-online edges and roster merges; conversations mid-walk are left alone.
    /// DURABLE FLEET-FORWARD (the clamshell lesson, 2026-08-30): the live push in `drain_pending_chain_sends` is one shot into possibly-dead pipes — a sibling asleep thru the relay delivery never sees the row, and a chainless origin has no retransmit ladder of its own (chain_transmit never ran), so the message sat undelivered forever while the log said "delivered". Re-offer every outgoing undelivered row to the fleet on the backstop + sibling-online edges until some device transmits and the delivered upgrade replicates back. Receiving siblings dedup known rows (the merge is (timestamp, content)-keyed and only FRESH rows drain to the wire), so a re-push is merge-noise at worst.
    pub(super) fn reserve_fleet_forwards(&self) {
        if !self.core.contacts.iter().any(|c| c.is_sibling && !c.locked_out) {
            return;
        }
        for ci in 0..self.core.contacts.len() {
            self.reserve_fleet_forward_one(ci);
        }
    }

    /// One contact's re-serve, on the edge its conversation's rows land after Ready (rows_load.rs): the sweep skipped it while they loaded.
    pub(super) fn reserve_fleet_forward_for(&self, ci: usize) {
        if self.core.contacts.iter().any(|c| c.is_sibling && !c.locked_out) {
            self.reserve_fleet_forward_one(ci);
        }
    }

    fn reserve_fleet_forward_one(&self, ci: usize) {
        const FWD_BURST: usize = 8; // oldest-first, same burst shape as the friend re-serve
        let c = &self.core.contacts[ci];
        if c.is_sibling {
            return;
        }
        // A device that can transmit itself owns delivery thru its own retransmit ladder — re-serving to siblings is the CHAINLESS origin's only path.
        // Photon on the alias alone is such an origin whatever chains it holds: it sends a friend nothing itself (transmit_core), so its forwards are re-served like a chainless device's.
        if !self.alias_alone() && (c.chain_woven || self.lane_transmit_capable(ci)) {
            return;
        }
        // Rows still loading after Ready: the undelivered ones may not be in RAM yet, and the load edge calls back here.
        let Some(conv) = self.conv_of(ci).filter(|v| !v.rows_pending) else { return };
        let mut rows: Vec<crate::types::ChatMessage> = conv
            .messages
            .iter()
            // Same sendable shape as resend_held_messages: a reaction RETRACT is a legal empty-content row; a plain empty row stays filtered.
            .filter(|m| {
                m.is_outgoing
                    && !m.delivered
                    && !m.deleted
                    && (!m.content.is_empty() || m.reference.is_some() || m.file.is_some())
            })
            .cloned()
            .collect();
        if rows.is_empty() {
            return;
        }
        rows.sort_by_key(|m| m.timestamp);
        rows.truncate(FWD_BURST);
        crate::logf!(
            "FLEET-HIST: re-serving {} undelivered forward(s) for {} (chainless origin)",
            rows.len(),
            crate::fp(&c.handle_proof)
        );
        self.push_rows_to_siblings(ci, &rows, None);
    }

    pub(super) fn kick_fleet_history_sweep(&mut self, reason: &str) {
        let mut kicked = 0usize;
        // Every conversation, any size (docs/conversations.md Phase 2): each friend's pair conversation (materialized here) and every roster conversation we hold.
        let mut ids: Vec<crate::types::ConversationId> = Vec::new();
        for ci in 0..self.core.contacts.len() {
            if self.core.contacts[ci].is_sibling {
                continue;
            }
            if let Some(conv) = self.conv_mut_of(ci) {
                ids.push(conv.id());
            }
        }
        ids.extend(self.core.molecule_rosters.iter().map(|(g, _)| crate::types::FriendshipId::from_bytes(g.0)).filter(|id| self.core.conversations.iter().any(|v| v.id() == *id)));
        for id in ids {
            let Some(conv) = self.conv_by_id_mut(id) else {
                continue;
            };
            if conv.history_recovery.as_ref().is_some_and(|r| !r.complete) {
                continue; // mid-walk — the driver is already on it
            }
            // EARLY-STOP IS EVIDENCE-GATED (field 2026-09-24): a sweep may short-circuit on the head page only when NO peer has advertised rows we lack.
            // `was_complete_before` alone made every sweep on a once-complete conversation stop at page one — 845 of the day's 1010 page requests were "before HEAD", and the hole underneath was never reached until a process restart.
            let was_complete_before = conv
                .history_recovery
                .as_ref()
                .map(|r| r.complete)
                .unwrap_or(false)
                && !conv.peer_ahead;
            conv.history_recovery = Some(crate::types::HistoryRecovery {
                oldest_recovered_osc: i64::MAX,
                complete: false,
                in_flight: None,
                next_request_osc: 0,
                urgent: false, // background catch-up rides the trickle
                was_complete_before,
                decrypt_fail_streak: 0,
                    expire_streak: 0,
                    pending_alert: Vec::new(),
                parked_key_fp: None,
            });
            kicked += 1;
        }
        if kicked > 0 {
            crate::logf!(
                "HISTORY: fleet sweep armed {} conversation(s) ({})",
                kicked,
                reason
            );
        }
    }

    /// History-recovery driver (every tick): for each contact mid-backfill, expire a lost in-flight request and fire the next page request when due. Newest-first cursor pagination — `urgent` (weave-seal kickoff / scrollback) jumps the trickle interval; otherwise pages are rate-limited to one per HIST_TRICKLE_OSC so a 10-year backfill hums along in the background without competing with live traffic. Requests are idempotent (rid-correlated, merge dedups), so an expiry + re-request after a lost page is always safe. Each request routes to whichever SOURCE is available right now: the friend (woven chain, history key) or a fleet sibling (fleet key) — the cursor is conversation-level, so the walk continues seamlessly across sources.
    pub(super) fn drive_history_recovery(&mut self) {
        const HIST_TRICKLE_OSC: i64 = 2 * crate::OSC_PER_SEC; // one page per ~2s in background
        const HIST_INFLIGHT_TIMEOUT_OSC: i64 = 45 * crate::OSC_PER_SEC; // lost request/page — longer than PT's ~31s ladder-then-relay so the fallback can actually fire before the request is abandoned (15s starved it forever)

        // WAVE-ACTIVE QUIESCENCE (Emma's log 2026-09-01: a full-resync walk paged 50-row chunks thru the ENTIRE wave — each page a decrypt+merge on the recv path the media shares, arrival jitter straight into the playout queue): while a wave is ACTIVE, history waits. Edges, not timers — the walk resumes on the very next drive after engine-down. Ringing/Outgoing don't pause (setup still wants gap heals; express signals cover the doorbell regardless), and nothing in-flight is cancelled — this only stops NEW page requests.
        if self
            .core
            .active_wave
            .as_ref()
            .is_some_and(|c| c.phase == crate::wave::WavePhase::Active)
        {
            return;
        }
        // The same quiescence for every realtime stream this device runs: a group wave's links and a beam ride no active_wave (network::rank, 2026-11-05).
        if crate::network::rank::realtime_live() {
            return;
        }

        let now_osc = vsf::eagle_time_oscillations();

        // Snapshot device keys once (frame building signs on this thread).
        let Some(kp) = self.core.device_keypair.as_ref() else {
            return;
        };
        let device_pubkey = *kp.public.as_bytes();
        let device_secret = *kp.secret.as_bytes();

        // Photon on the alias alone (a ferros one) asks an alias sibling, which answers under their pair key (alias_seal_key); a fleet member asks only fleet siblings (an alias sibling holds part of the history at best).
        let alias_only = self.core.photon_keys.as_ref().is_some_and(|k| k.legacy_seed.is_none());
        let eligible = |c: &crate::types::Contact| c.device_key().is_some_and(|d| self.core.alias_pairs.iter().any(|(x, _)| *x == d) == alias_only);
        // Route material computed once: a sibling serves fleet-route requests, and the fleet key gates them (the sibling seals under it). Presence discipline (2026-08-26): prefer an online sibling with a direct address; the fallback arms accept UNPROBED siblings (a hard is_online gate starved the fleet backfill during the boot race) but exclude a POSITIVE offline verdict — the relay already said that pipe is closed, and re-asking every expiry cycle was the 497-retry storm.
        let sibling_target: Option<(
            std::net::SocketAddr,
            Option<std::net::SocketAddr>,
            [u8; 32],
            Vec<[u8; 32]>,
        )> = if self.fleet_key_cached().is_some() || alias_only {
            // EVERY arm excludes a locked-out sibling: the lockout also stops pings, so the ghost never earns the probed-offline verdict the fallback arms key on — the pre-fix phone selected its own locked dead desktop as the fleet-history target forever (7,458 requests + 7,316 expiry re-requests + 5,700 dropped relay frames in ONE submitted log, 2026-08-31 — the "abnormally long log").
            let unspecified = std::net::SocketAddr::from(([0, 0, 0, 0], 0));
            self.core.contacts
                .iter()
                .filter(|c| c.is_sibling && !c.locked_out && c.is_online && eligible(c))
                .find_map(|c| {
                    c.race_addrs().and_then(|(p, a)| {
                        Some((
                            p,
                            a,
                            c.device_key()?,
                            relay_unless_direct_trusted(&c, crate::network::udp::get_local_ip()),
                        ))
                    })
                })
                .or_else(|| {
                    // Fallback arms exclude only a POSITIVE offline verdict (probed + 3-timeout), never the unprobed boot state — the ungated version picked the offline phone as the relay-only target and fired a request into its closed pipe every expiry cycle forever (497 retries + ~470 dropped 17KB frames in one 35-min field log). The came-online edge re-includes the device naturally.
                    self.core.contacts
                        .iter()
                        .filter(|c| c.is_sibling && !c.locked_out && !(c.presence_probed && !c.is_online) && eligible(c))
                        .find_map(|c| {
                            c.race_addrs().and_then(|(p, a)| {
                                Some((p, a, c.device_key()?, c.relay_device_list()))
                            })
                        })
                })
                .or_else(|| {
                    self.core.contacts
                        .iter()
                        .filter(|c| c.is_sibling && !c.locked_out && !(c.presence_probed && !c.is_online) && eligible(c))
                        .find_map(|c| {
                            let relays = c.relay_device_list();
                            if relays.is_empty() {
                                None
                            } else {
                                Some((unspecified, None, c.device_key()?, relays))
                            }
                        })
                })
        } else {
            None
        };
        let our_pid = self.own_party_id();

        // Candidate pass (read-only): eligible contacts + the best available route. FRIEND route (woven keyed chain, friend online) is preferred — it's the authoritative two-party copy; otherwise the FLEET route asks an online sibling under the fleet key, which needs no chain at all (a roster-merged contact backfills before its first CLUTCH, and the self notes conversation only ever has this route).
        // (the conversation, the chains whose history key fingerprints a parked walk, token, primary, alt, recipient, relay)
        let mut candidates: Vec<(
            crate::types::ConversationId,
            Option<crate::types::FriendshipId>,
            [u8; 32],
            std::net::SocketAddr,
            Option<std::net::SocketAddr>,
            [u8; 32],
            Vec<[u8; 32]>,
        )> = self
            .core
            .contacts
            .iter()
            .filter_map(|c| {
                if c.is_sibling {
                    return None;
                }
                // A walk merges pages against the rows we hold, so a conversation whose rows are still loading after Ready (rows_load.rs) walks once they land.
                let rec = dm_conversation(&self.core.conversations, &our_pid?, c)
                    .filter(|v| !v.rows_pending)?
                    .history_recovery
                    .as_ref()?;
                if rec.complete {
                    return None;
                }
                // Friend route: token from the chain (identical to the derived one — same participant set). No chain_woven gate — the page-seal capability is the HISTORY KEY (required just below), and stale woven flags from the wedge/rotation era stranded a behind device with an armed walk it could never drive (2026-08-11).
                // Never on the alias alone: a friend's device takes no request from it, and an alias sibling serves the walk (the fleet route below).
                if c.is_online && !alias_only {
                    if let Some(fid) = c.friendship_id {
                        if let Some((_, chains)) =
                            self.core.friendship_chains.iter().find(|(id, _)| *id == fid)
                        {
                            if chains.history_key().is_some() {
                                if let Some((primary, alt)) = c.race_addrs() {
                                    // No validated direct path → the request ALSO rides the relay immediately (chat's relay_to rule); PT's own ladder-then-relay takes longer than the requester's expiry, so relay-only friends starved on it forever.
                                    let relay_to = relay_unless_direct_trusted(
                                        &c,
                                        crate::network::udp::get_local_ip(),
                                    );
                                    return Some((
                                        c.conversation(&our_pid?).id(),
                                        Some(fid),
                                        chains.conversation_token,
                                        primary,
                                        alt,
                                        c.device_key()?,
                                        relay_to,
                                    ));
                                }
                            }
                        }
                    }
                }
                // Fleet route: derive the token from the participant party ids; the relay list rides from the target pick so an unreachable-direct sibling still serves via its pipe.
                let (primary, alt, sib_pk, sib_relay) = sibling_target.clone()?;
                let pid = our_pid?;
                Some((
                    c.conversation(&pid).id(),
                    c.friendship_id,
                    crate::crypto::clutch::derive_conversation_token(&[pid, c.handle_hash]),
                    primary,
                    alt,
                    sib_pk,
                    sib_relay,
                ))
            })
            .collect();
        // ROSTER CONVERSATIONS walk too (docs/conversations.md Phase 2 — the walk used to be contacts-only, so a molecule's missing rows waited on live re-sends alone): the group's token and history key; asked of an online friend member at their direct path, else any member's device at its phonebook addresses or the relay alone, else our own fleet under the fleet key.
        for (gid, roster) in &self.core.molecule_rosters {
            let fid = crate::types::FriendshipId::from_bytes(gid.0);
            if !self.core.conversations.iter().any(|v| v.id() == fid && !v.rows_pending && v.history_recovery.as_ref().is_some_and(|r| !r.complete)) {
                continue;
            }
            let Some((_, chains)) = self.core.friendship_chains.iter().find(|(id, c)| *id == fid && c.molecule) else { continue };
            if chains.history_key().is_none() {
                continue;
            }
            let others: Vec<[u8; 32]> = roster.standing().into_iter().filter(|p| Some(*p) != our_pid).collect();
            let friend = others.iter().find_map(|p| {
                let c = self.core.contacts.iter().find(|c| !c.is_sibling && c.handle_hash == *p && c.is_online)?;
                let (primary, alt) = c.race_addrs()?;
                Some((primary, alt, c.device_key()?, relay_unless_direct_trusted(c, crate::network::udp::get_local_ip())))
            });
            let any_member = || {
                others.iter().find_map(|p| {
                    let dev = *super::molecules::member_devices(&self.core.contacts, &self.core.molecule_peers, p).first()?;
                    let addrs = self.device_addresses(&dev);
                    Some((addrs.first().copied().unwrap_or(crate::network::status::RELAY_ADDR), addrs.get(1).copied(), dev, vec![dev]))
                })
            };
            // On the alias alone only an alias sibling is asked, as for a pair.
            let route = if alias_only { sibling_target.clone() } else { friend.or_else(any_member).or_else(|| sibling_target.clone()) };
            if let Some((primary, alt, pk, relay)) = route {
                candidates.push((fid, Some(fid), chains.conversation_token, primary, alt, pk, relay));
            }
        }
        if candidates.is_empty() {
            return;
        }
        let Some(checker) = self.core.status_checker.as_ref() else {
            return;
        };

        for (cid, park_fid, token, primary, alt, recipient_pubkey, relay_to) in candidates {
            // Field-precise lookup (`checker` holds a field borrow of self across this loop, so no &mut self method fits here).
            let Some(rec) = self
                .core
                .conversations
                .iter_mut()
                .find(|v| v.id() == cid)
                .and_then(|v| v.history_recovery.as_mut())
            else {
                continue;
            };
            // DIVERGENCE PARK: while the conversation's history key still fingerprints as the one that kept failing to open pages, a re-request just re-downloads the same undecryptable 17KB — skip until the key CHANGES (re-key completed / era adopted), which is the resume edge. State comparison per sweep, no timer.
            if let Some(parked) = rec.parked_key_fp {
                let current_fp: Option<[u8; 4]> = park_fid
                    .and_then(|fid| self.core.friendship_chains.iter().find(|(id, _)| *id == fid))
                    .and_then(|(_, c)| c.history_key().copied())
                    .map(|k| blake3::hash(&k).as_bytes()[..4].try_into().unwrap());
                if current_fp == Some(parked) {
                    continue;
                }
                rec.parked_key_fp = None;
                rec.decrypt_fail_streak = 0;
                crate::logf!(
                    "HISTORY: walk RESUMED — history key changed (was key#{})",
                    hex::encode(parked)
                );
            }
            // Expire a lost in-flight request so the walk resumes — with a DOUBLING wait per consecutive expiry (capped at 32x trickle): an unanswered route is a black hole, and re-requesting at full cadence into it was 7,316 log lines in one field night. Any page arriving clears the streak (see the page arm).
            if let Some((_, sent_osc, _)) = rec.in_flight {
                if now_osc - sent_osc > HIST_INFLIGHT_TIMEOUT_OSC { // our own request's stamp
                    rec.in_flight = None;
                    // The answer may be dying on a one-way reverse path: the next asks to this device want the relay copy too.
                    self.core.hist_relay_wanted.insert(recipient_pubkey);
                    rec.expire_streak += 1; // u32, one per expired request — the doubling it drives is capped at 1 << 5 below
                    let backoff_mult = 1i64 << rec.expire_streak.min(5);
                    rec.next_request_osc = now_osc + HIST_TRICKLE_OSC * backoff_mult;
                    rec.urgent = false;
                    crate::logf!(
                        "HISTORY: in-flight request expired (streak {}) — next attempt {}x trickle out",
                        rec.expire_streak,
                        backoff_mult
                    );
                    continue;
                } else {
                    continue; // one request at a time per conversation
                }
            }
            if !rec.urgent && now_osc < rec.next_request_osc {
                continue; // trickle interval not up yet
            }

            let rid: [u8; 32] = rand::random();
            let before = rec.oldest_recovered_osc;
            // The relay copy only when needed: no trusted direct path (the ask itself rides the relay), or an earlier ask to this device went unanswered.
            let relay_copy = !relay_to.is_empty() || self.core.hist_relay_wanted.contains(&recipient_pubkey);
            match crate::network::fgtw::protocol::build_history_request_vsf(
                &token,
                before,
                crate::network::history_pages::MAX_PAGE_ROWS as u32,
                &rid,
                relay_copy,
                &device_pubkey,
                &device_secret,
            ) {
                Ok(vsf_bytes) => {
                    rec.in_flight = Some((rid, now_osc, before));
                    rec.next_request_osc = now_osc + HIST_TRICKLE_OSC;
                    rec.urgent = false;
                    // Authoritative rid registry (see hist_rid_map): sweep stale entries, then register this request so its page merges even if another contact resolving the same peer re-arms this conversation's in_flight before the answer lands.
                    // The registry outlives the in-flight timeout ×8: an expired request is re-asked at the timeout, but its page may still be on its way (relay leg, PT ladder) — the rid is one WE minted and merging is idempotent, so a late answer merges instead of "DROPPED — rid unmatched" (Emma's new device, 2026-10-21: Nick's desktop answered after her 45 s window, every page dropped).
                    // An ANSWERED entry only has to outlive its own twin (the relay copy lands seconds after the PT copy), so it goes after one in-flight timeout and the linear map stays small.
                    self.core.hist_rid_map.retain(|_, (_, sent, answered)| {
                        let horizon = if answered.is_some() { HIST_INFLIGHT_TIMEOUT_OSC } else { 8 * HIST_INFLIGHT_TIMEOUT_OSC };
                        now_osc - *sent <= horizon
                    });
                    self.core.hist_rid_map.insert(rid, (cid, now_osc, None));
                    crate::logf!(
                        "HISTORY: requesting page before {} from {}",
                        if before == i64::MAX {
                            "HEAD".to_string()
                        } else {
                            before.to_string()
                        },
                        primary
                    );
                    checker.send_history(crate::network::status::HistorySendRequest {
                        peer_addr: primary,
                        alt_addr: alt,
                        recipient_pubkey,
                        vsf_bytes,
                        relay_to: relay_to.clone(),
                        tag: None,
                    });
                }
                Err(e) => crate::logf!("HISTORY: request build failed: {}", e),
            }
        }
    }

    /// Blind-ops driver (every tick, beside `drive_history_recovery`): keeps the friend-blinded private-identity-secret machinery converged. Per eligible friend (online, woven, mutual, not a sibling): expire a lost in-flight op (~15s), then fire the ONE op this contact needs — a `blind_get` while S is unknown and this friend hasn't answered `found=0` yet (probe and reconstitute are the SAME op), or a `blind_put` while S exists and this friend hasn't disk-confirmed our deposit. One op in flight per contact; responses land in the `BlindFrameReceived` arm. Steady state (S live, deposits confirmed everywhere) is a pure no-op.
    pub(super) fn drive_blind_ops(&mut self) {
        // A friend made Complete by replicated chains on the alias alone gets no blind op from us: its devices take no frame from us yet, and the private identity secret is the fleet's business.
        if self.alias_alone() {
            return;
        }
        use crate::crypto::blind::PrivateS;
        const BLIND_INFLIGHT_TIMEOUT_OSC: i64 = 15 * crate::OSC_PER_SEC;
        let now_osc = vsf::eagle_time_oscillations();

        let Some(our_identity_pid) = self.own_party_id() else {
            return;
        };
        let Some(kp) = self.core.device_keypair.as_ref() else {
            return;
        };
        let device_pubkey = *kp.public.as_bytes();
        let device_secret = *kp.secret.as_bytes();
        let s_known = !matches!(self.core.private_s, PrivateS::None);
        // A stack copy for blob building inside the contacts borrow; lives only this call.
        let s_copy: Option<zeroize::Zeroizing<[u8; 32]>> = self
            .core
            .private_s
            .secret()
            .map(|s| zeroize::Zeroizing::new(**s));
        let Some(checker) = self.core.status_checker.as_ref() else {
            return;
        };

        for contact in self.core.contacts.iter_mut() {
            if !contact.is_online || !contact.chain_woven || !contact.is_mutual() {
                continue;
            }
            // Expire a lost op so the machinery retries.
            if let Some((_, sent_osc, _)) = contact.blind_in_flight {
                if now_osc - sent_osc > BLIND_INFLIGHT_TIMEOUT_OSC { // our own op's stamp
                    crate::log("BLIND: in-flight op expired — retrying");
                    contact.blind_in_flight = None;
                } else {
                    continue; // one op at a time per contact
                }
            }
            // Which op does this contact need? Siblings are PROBE-only — an S-less device pulls S over the sealed sibling channel (blind_get → AEAD-sealed srv); deposits go to friends only (a sibling holding our OTP blind would be pointless — it serves S itself when it has one).
            let want_probe = !s_known && !contact.blind_probe_missed;
            let want_put = s_known && !contact.blind_deposited && !contact.is_sibling;
            if !want_probe && !want_put {
                continue;
            }
            let Some((primary, alt)) = contact.race_addrs() else {
                continue;
            };
            // Blind frames are addressed to the peer's known device; keyless = no blind exchange possible yet.
            let Some(recipient_key) = contact.device_key() else {
                continue;
            };
            // Party-id seam: sibling tokens derive from the device pids (fleet weave), friend tokens from the identity PARTY IDS — the same inputs the peer derives with. (Was the raw seed: my {seed, their_pid} vs their {their_seed, my_pid} never agreed, so every blind put/get bounced off the peer's unknown-token gate — the exact seam class that hung chat/CLUTCH/history.)
            let our_pid = if contact.is_sibling {
                crate::crypto::clutch::sibling_party_id(&device_pubkey)
            } else {
                our_identity_pid
            };
            let token =
                crate::crypto::clutch::derive_conversation_token(&[our_pid, contact.handle_hash]);
            let rid: [u8; 32] = rand::random();
            let built = if want_probe {
                crate::network::fgtw::protocol::build_blind_get_vsf(
                    &token,
                    &rid,
                    &device_pubkey,
                    &device_secret,
                )
            } else {
                let Some(s) = s_copy.as_ref() else { continue };
                let pad =
                    crate::crypto::blind::derive_blind_pad(&device_secret, &contact.handle_hash);
                let blob = crate::crypto::blind::make_blind_blob(s, &pad);
                crate::network::fgtw::protocol::build_blind_put_vsf(
                    &token,
                    &rid,
                    &blob,
                    &device_pubkey,
                    &device_secret,
                )
            };
            match built {
                Ok(vsf_bytes) => {
                    contact.blind_in_flight = Some((rid, now_osc, want_probe));
                    crate::logf!(
                        "BLIND: {} {}",
                        if want_probe {
                            "probing for our deposit at"
                        } else {
                            "depositing our blind with"
                        },
                        crate::fp(&contact.handle_proof)
                    );
                    // BLIND frames ALWAYS ride the relay alongside any direct path. A validated path can be one-directional (their probes reach us, our answers vanish — observed live: one side served found=0 every 15s while the peer's probe expired every 15s, forever), and a lost blind frame stalls S-recovery silently. The frames are tiny and idempotent by request id, so the duplicate costs nothing.
                    checker.send_history(crate::network::status::HistorySendRequest {
                        peer_addr: primary,
                        alt_addr: alt,
                        recipient_pubkey: recipient_key,
                        relay_to: contact.relay_device_list(),
                        vsf_bytes,
                        tag: None,
                    });
                }
                Err(e) => crate::logf!("BLIND: frame build failed: {}", e),
            }
        }
    }

    /// Probe-before-generate verdict, called when a `blind_srv` miss lands while S is None. Generates a fresh S ONLY when no probe is still in flight and EVERY eligible online+woven friend has answered `found=0` — i.e. the network reachable right now provably holds no deposit for this device. A single hit anywhere reconstitutes instead (handled at the srv arrival). This asymmetry is the whole point: a `[]n`-reset device must RECOVER its S, never mint a second one while a deposit is reachable.
    pub(super) fn maybe_generate_s(&mut self) {
        use crate::crypto::blind::PrivateS;
        if !matches!(self.core.private_s, PrivateS::None) {
            return;
        }
        let mut any_eligible = false;
        for c in &self.core.contacts {
            // Siblings count: a woven sibling holding S serves it (a hit); one without answers found=0 like a friend, so the all-missed rule still converges. (Two FRESH siblings with zero friends can both generate — the deterministic lower-s_id tie-break at srv-adoption converges them after.)
            if !c.is_online || !c.chain_woven || !c.is_mutual() {
                continue;
            }
            any_eligible = true;
            if c.blind_in_flight.map_or(false, |(_, _, is_get)| is_get) {
                return; // a probe is still out — its answer decides
            }
            if !c.blind_probe_missed {
                return; // not asked/answered yet — the driver will probe it
            }
        }
        if !any_eligible {
            return; // nobody reachable to attest a miss — keep waiting
        }
        let mut s = zeroize::Zeroizing::new([0u8; 32]);
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), s.as_mut());
        crate::log("S: generated (provisional) — no deposit found at any reachable friend");
        self.core.private_s = PrivateS::Provisional(s);
        for c in self.core.contacts.iter_mut() {
            c.blind_deposited = false;
        }
        // Deposit immediately (the answering friend is online right now); Provisional→Live flips on the first blind_ack.
        self.drive_blind_ops();
    }

    /// Ping a single contact (on conversation-enter) so its presence refreshes promptly. Same LAN-IPv4-preferring address selection as `ping_contacts`.
    pub(super) fn ping_contact(&mut self, idx: usize) {
        let Some(checker) = self.core.status_checker.as_ref() else {
            return;
        };
        let Some(contact) = self.core.contacts.get(idx) else {
            return;
        };
        // The SELF contact is this fleet, not a network peer: pinging it makes our own devices answer as "wrong responder", and the punch machinery then storms our own addresses forever (the 7ff3835f probe spam in every 2026-07-26 log). Presence for our devices rides the SIBLING contacts.
        if self.own_party_id()
            == Some(contact.handle_hash)
        {
            return;
        }
        let addr = match (contact.local_ip, contact.local_port) {
            (Some(ip), Some(port)) => {
                Some(std::net::SocketAddr::new(std::net::IpAddr::V4(ip), port))
            }
            _ => contact.ip,
        };
        if let Some(ip) = addr {
            let punch: Vec<std::net::SocketAddr> = match contact.validated_path {
                Some((remote, _)) => vec![remote], // keepalive the validated path
                None => crate::network::traverse::gather::gather_peer_candidates(contact)
                    .sorted()
                    .into_iter()
                    .map(|c| c.addr)
                    .collect(),
            };
            let relay_to =
                relay_unless_direct_trusted(&contact, crate::network::udp::get_local_ip());
            // A presence ping tracks the pinged DEVICE — keyless contacts aren't presence-pingable (the "00000000" class).
            if let Some(dev) = contact.public_identity.clone() {
                checker.ping(ip, dev.clone(), punch, relay_to.clone(), false);
                // OWNERLESS FAN-OUT (2026-09-01, the last boss of the head-gap arc): ping EVERY other known device of this contact too, each at its own best address with its own relay leg. One pinned target meant sync-record testimony only flowed between the pinned pair — Emma's phone never SAW the MacBook's behind-tip record, so its per-device re-serve never fired and the MacBook's lane wedged thru a ringing, answered, silent wave (field 2026-09-01). Pings are tiny + idempotent; each pong now feeds the per-device (fid, device) re-serve slot for ITS sender, so every live device on each side serves every wedged device on the other. The offline edge still rotates the PRIMARY; the fan just stops testimony from depending on that choice.
                let primary = *dev.as_bytes();
                for ep in &contact.device_endpoints {
                    if ep.pubkey == primary || contact.refused_devices.contains(&ep.pubkey) {
                        continue;
                    }
                    let ep_addr = ep.lan().or(ep.public());
                    let Some(ep_addr) = ep_addr else { continue };
                    let ep_punch: Vec<std::net::SocketAddr> =
                        ep.all().into_iter().collect();
                    checker.ping(
                        ep_addr,
                        crate::types::DevicePubkey::from_bytes(ep.pubkey),
                        ep_punch,
                        vec![ep.pubkey],
                        false,
                    );
                }
            }
        }
    }

    /// Wi-Fi Direct STRANDED/DRAINED driver (docs/offgrid.md), riding the ping cadence. Advertise + discovery run only while some provisioned friend has no path AND the relay pipe is down (we are truly off-grid); they stop the moment either recovers. A live group whose p2p peers have all gone silent (the failed-ping hysteresis marked them offline) is DRAINED — removed so the radio quiets.
    /// The woods-add abandon edge: the user left the add flow (Ready/Searching are where the contacts search box lives) while an open house or a pending proof-match was still armed — disarm everything, group included, because nobody was found. A COMPLETED find already cleared all of this (stop_open_house(true) kept the group for the ceremony), so this is a no-op then.
    pub(super) fn cancel_woods_add_if_left(&mut self) {
        let armed = self.pending_woods_add.is_some()
            || self.woods_add_rx.is_some()
            || crate::network::wfd::open_house_active();
        if !armed {
            return;
        }
        if matches!(self.state, AppState::Ready | AppState::Searching) {
            return;
        }
        crate::log("add-friend: left the add flow with the open house armed — disarming");
        self.pending_woods_add = None;
        self.woods_add_rx = None;
        crate::network::wfd::stop_open_house(false);
    }

    pub(super) fn drive_wfd_stranded(&self) {
        // UNIVERSAL-TOKEN mode (user ruling 2026-09-01): the bearer no longer needs per-pair provisioned credentials — a stranded/metered device arms the SAME open house the deliberate add uses (universal token + cleartext group creds in the TXT record), and further auth is the chain layer once frames flow. The per-pair seed/cred layer is retired: its distribution dependency kept the whole bearer dark in the field (nothing ever minted the pairwise seed — Emma's disconnected-wifi test, zero WFD lines fleet-wide).
        let mut any_stranded = false;
        let mut any_metered = false;
        let mut any_p2p = false;
        let mut any_p2p_online = false;
        for c in &self.core.contacts {
            if c.is_sibling {
                continue;
            }
            if c.validated_path.is_none() && !c.is_online {
                any_stranded = true;
            }
            // METERED WIDENING: the friend may be reachable, but every path we have rides the tower — no LAN path (a validated LAN path means the AP hop is free and WFD buys nothing but battery). Co-located peers should hear each other over the direct radio: zero data cost, ~2-5ms instead of ~50-100ms RTT, and ~8× the throughput of a congested cellular uplink for a live wave. The arming only runs on this edge (metered + no LAN), so the battery cost is bounded to exactly the situations where WFD wins; the relay working over cellular is irrelevant — it is just the expensive way to reach someone at arm's length.
            if crate::network::wfd::net_metered()
                && !(c.validated_path.is_some() && c.validated_path_lan)
            {
                any_metered = true;
            }
            if c.p2p_addr.is_some() {
                any_p2p = true;
                if c.is_online {
                    any_p2p_online = true;
                }
            }
        }
        if crate::network::wfd::bearer_state() == crate::network::wfd::WfdState::Up
            && any_p2p
            && !any_p2p_online
        {
            crate::network::wfd::drained();
            return;
        }
        if (any_stranded && !crate::network::wfd::relay_reachable()) || any_metered {
            crate::network::wfd::arm_stranded_house();
        } else {
            crate::network::wfd::disarm_stranded_house();
        }
    }

}

/// Seal a friendship's chains (storage::friendship::chains_to_vsf_bytes) under `key` into a device-signed chain_sync frame naming epoch `epoch_k`: the fleet's epoch key for a fleet sibling, an alias sibling's pair key with epoch 0 (it opens by the pair, never by an epoch).
pub(super) fn seal_chain_sync(chains: &[u8], token: &[u8; 32], key: &[u8; 32], epoch_k: u64, device_pubkey: &[u8; 32], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    let sealed = kete::encrypt_bytes(chains, key)?;
    crate::network::fgtw::protocol::build_chain_sync_vsf(token, epoch_k, sealed, device_pubkey, device_secret)
}

/// Open a chain_sync blob under the first of `keys` it opens under (an AEAD failure under one key is the answer "not this one").
pub(super) fn open_chain_sync(sealed: &[u8], keys: &[[u8; 32]]) -> Option<Vec<u8>> {
    keys.iter().find_map(|k| kete::decrypt_bytes(sealed, k).ok())
}
