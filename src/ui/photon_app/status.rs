//! `check_status_updates` — the status-channel drain: every inbound ping/pong/chat/ACK/CLUTCH frame lands here and mutates contacts, conversations, and ceremonies.

use super::*;

impl PhotonApp {
    /// Drain `StatusUpdate`s from the checker and apply them to contacts. v1 (presence checkpoint) handles only `Online`: match the pong's pubkey to a contact, update its `ip` from the source address, and flip `is_online`. Returns true if any contact changed (→ redraw the list ring). The CLUTCH arms (offer/KEM/complete) land in the follow-up commit. Chat/ack/PT arms are intentionally ignored (messaging not yet ported).
    pub fn check_status_updates(&mut self) -> bool {
        use crate::crypto::clutch;
        use crate::network::status::StatusUpdate;
        // NOTE: ClutchRequest and ClutchRequestType imports removed - legacy v1 CLUTCH no longer used
        use crate::types::ClutchState;

        // Per-DRAIN stall attribution, the arm timer's sibling: the 2026-08-08 field log showed 400-1700ms ticks with almost no arm attribution — the time was in these drains, which nothing named. >50ms logs the drain, so the next log round points at code instead of at a guess.
        macro_rules! timed_drain {
            ($label:literal, $body:expr) => {{
                let __t = std::time::Instant::now();
                let __r = $body;
                let __ms = __t.elapsed().as_millis();
                if __ms > 50 {
                    crate::logf!("PERF: drain {} took {}ms (UI thread)", $label, __ms);
                }
                __r
            }};
        }
        // Region attribution (2026-08-15 field log): the OUTER timer showed 400-1794ms while the pass profile (>200ms) stayed SILENT — the cost lives outside the arm loop, in the pre-loop drains or the post-loop deferred section, which nothing named. Two coarse region timers pin the side; the guilty region gets fine-grained timers next round.
        let preloop_t = std::time::Instant::now();
        let preloop_ms_f: f32;
        // Peer avatars: install any completed downloads, then kick a fetch (once/session/handle) for any contact still without one. Cache-first + dedup'd by avatar_dl_started, so this is cheap to run every tick — it spawns at most one thread per peer per session.
        // Express wave signals FIRST — a doorbell outranks every other drain on the tick (rare + tiny; empty = one mutex).
        timed_drain!("wave_express", self.drain_express_signals());
        // Media-liveness measurement on the live wave (two atomic loads when idle).
        timed_drain!("wave_drought", self.wave_drought_tick());
        timed_drain!("grants", self.grants_tick());
        timed_drain!("settings_tests", self.settings_tests_tick());
        timed_drain!("beam_armed", self.beam_armed_tick());
        // The camera worker's answer: a sender to install, or why not (one try_recv while a camera opens, nothing otherwise).
        timed_drain!("beam_open", self.drain_beam_open());
        // Ring-lease heartbeat: caller beats the offer ~1s, the answering side lapses a stale ring ~3s (two atomics + a compare when idle).
        timed_drain!("wave_ring", self.core.wave_ring_tick());
        // Preview worker finished → flip the Play/Stop pill back (one atomic read when idle).
        self.tick_playback_done();
        // One-shot: recover waves a crash left mid-keep (flag-guarded; a bool check per tick after).
        self.core.recover_orphan_waves();
        // A finished audio calibration posts its profile here (rare; empty = one mutex).
        timed_drain!("audio_cal", self.core.drain_audio_cal());
        timed_drain!("avatar", self.drain_avatar_downloads());
        timed_drain!("attach", self.drain_attach_installed());
        timed_drain!("pigeon", self.core.drain_pigeon_landed());
        timed_drain!("pigeon_prep", self.core.drain_pigeon_prepared());
        // Command rows whose root grant a worker finished signing → sent now, grant aboard.
        timed_drain!("root_signed", self.core.drain_root_signed());
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        self.drain_root_install();
        // Picked files the preparation worker finished (kind, dims, micro preview) → row + blob send.
        timed_drain!("attach_prep", self.drain_attach_prepared());
        // Decoded attachment pictures → the cache; preview wants → decode jobs / fetches.
        timed_drain!("presence", self.drain_presence_probes());
        // Group pictures: ours made, held ones read (group_avatar.rs); then one look on the edge a roster change, a landing or a presence answer raised.
        timed_drain!("group_faces", self.drain_group_faces());
        self.group_faces_tick();
        // One look per process for a root move the selection left owed (Android onto Widevine, Linux and Windows onto the papers).
        #[cfg(any(target_os = "android", target_os = "linux", target_os = "windows"))]
        self.core.root_conversion_tick();
        timed_drain!("img_decoded", self.drain_img_decoded());
        timed_drain!("img_view", self.drain_img_view());
        timed_drain!("img_wants", self.drain_img_wants());
        timed_drain!("heads_loaded", self.drain_heads_loaded());
        timed_drain!("head_wants", self.drain_head_wants());
        // History pages the decrypt workers finished since last tick — merge before the arm loop so a walk's next request goes out on this tick's sweep, not the next.
        timed_drain!("history_pages", self.drain_history_pages());
        // Chain-sync blobs the open workers finished — adopt before the arm loop so this tick's replication push already carries the adopted heads.
        timed_drain!("chain_syncs", self.core.drain_chain_syncs());
        // Bridge command output the off-thread executor finished — reply over the chain (RefKind::BridgeOut). Zero shell work here; the exec thread did that.
        #[cfg(all(unix, not(target_os = "android")))]
        timed_drain!("bridge_out", self.drain_bridge_output());
        // Braid decrypts the workers finished — commit before the arm loop so a gap-refill replay re-enters THIS tick's gates.
        timed_drain!("braid_rx", self.drain_braid_rx());
        // Send encrypts the workers finished — commit + hand to the durable-transmit writer.
        timed_drain!("braid_tx", self.core.drain_braid_tx());
        // Durable verdicts from the message writer — self rows flip bright + release their sibling push only HERE, after the disk confirmed (the zero-remote write-confirm-then-send law, 2026-08-21 erasure ticket).
        timed_drain!("persist_done", self.core.drain_persist_done());

        // Our OWN just-picked avatar, arriving from the off-thread set pipeline (decode ran there too): install + repaint, then drop the channel — one avatar per pick.
        if let Some(rx) = self.avatar_set_rx.as_ref() {
            if let Ok(px) = rx.try_recv() {
                self.device_avatar_pixels = Some(px);
                self.own_avatar_row = None;
                self.device_avatar_scaled = None;
                self.device_avatar_scaled_diameter = 0;
                self.core.mark_dirty();
                self.avatar_set_rx = None;
                crate::log("avatar picker: display pixels installed");
            }
        }

        // Fleet-locked pubkeys, snapshotted before the contacts loop borrows (the rotation filter below reads it mid-&mut-walk).
        let locked_device_set = self.core.locked_devices();
        // Clock sanity: drain any completed nunc verdict, then (if the wall clock has grossly jumped since the last baseline) spawn a fresh re-check. Both are cheap — the jump check is two clock reads and a subtraction; a re-check only spawns on an actual jump.
        self.core.drain_clock_check();
        // A key exchange wedged on repeated ceremony-id mismatches is discarded and re-keyed from its deterministic posture.
        self.core.break_wedged_ceremonies();
        // Surface any fleet-inbox alerts pulled since the last tick (bind attempts on our devices).
        self.core.drain_fleet_inbox();
        // Clock discipline refresh: on the jump edge (an NTP step, a long sleep, a hand on the clock) OR on the hourly cadence, because quartz drifts ±20-50 ppm — up to ~180 ms an hour, which is the scale that reorders a live conversation. A measurement cadence, like the engine's learner tick or PT's RTO; never UI timing.
        const CLOCK_REFRESH: std::time::Duration = std::time::Duration::from_secs(3600);
        let due = self
            .core
            .clock_last_check
            .map_or(true, |t: std::time::Instant| t.elapsed() >= CLOCK_REFRESH);
        if self.network_reachable() && (self.core.clock_jump.check_and_reset() || due) {
            self.core.clock_last_check = Some(std::time::Instant::now());
            crate::log("Clock: re-verifying via nunc consensus (jump edge or hourly refresh)");
            #[cfg(not(target_os = "android"))]
            if let Some(proxy) = self.core.event_proxy.clone() {
                crate::network::spawn_clock_check(self.core.clock_check_tx.clone(), Some(proxy));
            }
            #[cfg(target_os = "android")]
            crate::network::spawn_clock_check(self.core.clock_check_tx.clone(), None);
        }
        // Avatar acquisition policy (once/session/contact). A MUTUAL contact (CLUTCH Complete, which is impossible unless both added each other) gets a direct P2P AvatarRequest — a friend's avatar comes from the friend. We fall back to FGTW for that friend ONLY if no AvatarResponse has installed an avatar within AVATAR_P2P_FALLBACK_OSC (the friend is offline or avatar-less). A non-mutual contact never gets a direct request — it only ever pulls the public FGTW copy. Never blocks; each branch is dedup'd so the per-tick sweep is cheap.
        /// ~3 seconds (oscillations) before a mutual peer's silent P2P request falls back to FGTW.
        const AVATAR_P2P_FALLBACK_OSC: i64 = 3 * crate::OSC_PER_SEC;
        enum AvatarPlan {
            // Cached locally (the common launch case): just kick the local-first background load, which reads the vault and never touches the network. Keeps the P2P/FGTW escalation from firing a redundant request every launch when we already hold the avatar. `spawn_avatar_download`'s worker is cache-first, so this IS the "look local first" path — the caller states intent, the fetch layer serves it from the vault.
            LocalCached {
                ci: usize,
            },
            // Complete + addressable, NOT cached: try the peer directly; FGTW only after the timeout.
            P2pThenFgtw {
                peer_addr: std::net::SocketAddr,
                recipient_pubkey: [u8; 32],
                ci: usize,
            },
            // Non-mutual (or Complete-but-unaddressable) and not cached: public FGTW copy only.
            FgtwOnly {
                ci: usize,
            },
        }
        // Steady state: every contact already has an avatar → skip the sweep entirely (no timestamp read, no allocation) since this runs every tick. Only do the work when something's missing.
        if self.core.contacts.iter().any(|c| c.avatar_pixels.is_none()) {
            let now = vsf::eagle_time_oscillations();
            // Probe cache taken out for the closure (contacts holds the self borrow), restored after. The vault read behind a miss takes the VAULT MUTEX that persist workers hold thru whole table writes — per-tick probing turned every background write into a UI stall (2026-08-15 "status pre-loop" 400-1794ms). One probe per contact per session; avatar installs / pin adoptions clear the map.
            let mut probe_cache = std::mem::take(&mut self.avatar_probe_cache);
            // A friend made Complete by replicated chains on the alias alone is never asked directly: its devices take no frame from us yet, so its avatar comes as it did before the chains (FGTW, or a sibling).
            let alias_alone = self.core.alias_alone();
            let plans: Vec<AvatarPlan> = self
                .core
                .contacts
                .iter()
                .enumerate()
                .filter(|(_, c)| c.avatar_pixels.is_none())
                .map(|(ci, c)| {
                    // Local vault first — remembered from the one probe. If we have it, the network never runs. This is what stops the every-launch redundant P2P request: the friend's avatar is already cached, so we don't re-ask them for it.
                    let cached = *probe_cache.entry(c.handle_hash).or_insert_with(|| {
                        self.core.storage.as_ref().is_some_and(|s| {
                            crate::ui::avatar::has_cached_avatar_from_seed(&c.handle_hash, s)
                        })
                    });
                    if cached {
                        return AvatarPlan::LocalCached { ci };
                    }
                    if c.is_mutual() && !alias_alone {
                        if let (Some((addr, _alt)), Some(recipient_key)) = (c.race_addrs(), c.device_key()) {
                            return AvatarPlan::P2pThenFgtw {
                                peer_addr: addr,
                                recipient_pubkey: recipient_key,
                                ci,
                            };
                        }
                    }
                    AvatarPlan::FgtwOnly { ci }
                })
                .collect();
            for plan in plans {
                match plan {
                    // Cache-first background load; never hits the network for an already-cached avatar.
                    AvatarPlan::LocalCached { ci } => self.core.spawn_avatar_download(ci),
                    AvatarPlan::FgtwOnly { ci } => self.core.spawn_avatar_download(ci),
                    AvatarPlan::P2pThenFgtw {
                        peer_addr,
                        recipient_pubkey,
                        ci,
                    } => match self.core.avatar_req_pending.get(&recipient_pubkey).copied() {
                        // Never asked this peer — send the P2P request now, record when.
                        None => {
                            self.core.spawn_avatar_request_p2p(peer_addr, recipient_pubkey, now);
                        }
                        // Asked, but the peer hasn't answered within the window — fall back to FGTW (dedup'd by avatar_dl_started, so this fires at most once per peer).
                        Some(sent_at) if now - sent_at > AVATAR_P2P_FALLBACK_OSC => {
                            self.core.spawn_avatar_download(ci);
                        }
                        // Asked recently — still waiting on the peer; do nothing this tick.
                        Some(_) => {}
                    },
                }
            }
            self.avatar_probe_cache = probe_cache;
        } // end avatar sweep (skipped when every contact already has an avatar)

        // A device with no party id holds no identity yet: a join is all that can be under way, and every arm below needs the identity it does not hold.
        // Until 2026-11-22 the drain returned here and dropped everything, the answers a joiner's beacon draws included, so a join over the LAN never heard a fleet device (the 8a joining Brittany).
        if self.core.own_party_id().is_none() {
            return self.drain_joining_updates();
        }

        let checker = match &self.core.status_checker {
            Some(c) => c,
            None => return false,
        };

        // Our party id for CLUTCH: the identity PUBKEY (the value contacts pin at first-met). It rides CLUTCH offers for contact matching — public by design; the secret identity binding is the friendship-secret egg, never this id. (Was the raw identity seed, which also parked our seed in every peer's contact row — docs/identity-profile.md.)
        let our_handle_hash = match self.core.own_party_id()
        {
            Some(h) => h,
            None => return false, // Can't do CLUTCH without our party id
        };

        // Alias kept for the keygen-spawn call below (same value — the party id).
        let our_identity_seed = our_handle_hash;

        // Our device pubkey, hoisted for the sibling party-id shadow inside the contacts loop (a &self method call there would conflict with the &mut contacts borrow).
        let our_device_pubkey = match self.core.device_keypair.as_ref() {
            Some(kp) => *kp.public.as_bytes(),
            None => return false,
        };

        // Where this drain changed what the screen draws, each change by its own line (`RedrawAsk`): empty = nothing to draw.
        let mut changed: Vec<super::RedrawAsk> = Vec::new();
        macro_rules! changed {
            () => {
                changed.push(super::RedrawAsk::here())
            };
        }
        let mut ceremony_completions: Vec<usize> = Vec::new(); // Contact indices to complete after loop
                                                               // Deferred KEM decapsulation spawns (spawn_clutch_kem_decap needs &self; the loop holds contact borrows) — same deferral discipline as ceremony_completions.
        let mut decap_spawns: Vec<(
            crate::types::ContactId,
            crate::crypto::clutch::ClutchKemResponsePayload,
            crate::crypto::clutch::ClutchAllKeypairs,
        )> = Vec::new();
        let mut lan_ping_indices: Vec<usize> = Vec::new(); // Contact indices to ping immediately on new LAN discovery
                                                           // Collect pending message retransmit requests (friendship_id, ip, handle, device_pubkey, last_received_ef6) to process after loop last_received_ef6 from pong tells us what they already have - only retransmit newer
        let mut retransmit_requests: Vec<(
            crate::types::FriendshipId,
            std::net::SocketAddr,
            Option<std::net::SocketAddr>, // alt address to race (public/LAN counterpart)
            String,
            [u8; 32], // Recipient device pubkey for relay fallback
            Option<i64>,
        )> = Vec::new();
        // Flag to update sync records after the loop (when borrows are released)

        // Deferred probe-before-generate verdict (maybe_generate_s needs &mut self; the loop holds the checker borrow) — set when a blind_srv miss lands while S is None.
        let mut check_s_genesis = false;
        // A LAN-address move forgot our reflexive: re-seed it from FGTW after the borrow of the checker ends (see reseed_reflexive_from_fgtw).
        let mut reseed_after = false;

        // Chain-weave probe deferrals — the loop holds an immutable `checker` borrow of `self`, so the `&mut self` seal/probe helpers can't run inline; collect contact indices and process them after the loop, like ceremony_completions / lan_ping_indices already do.
        let mut chain_seal_indices: Vec<usize> = Vec::new(); // seal_chain_if_ready after loop
        let mut chain_reset_apply: Vec<(usize, [u8; 32], bool)> = Vec::new(); // (contact idx, nonce, echo_back) from ChainResetReceived — applied after loop
        let mut chain_probe_indices: Vec<usize> = Vec::new(); // maybe_send_chain_probe after loop
                                                              // Parked-ceremony offer re-fires on a path-up edge (resend_clutch_offer needs &mut self) — same deferral discipline.
        let mut offer_refire_indices: Vec<usize> = Vec::new();
        // Fleet history sweep deferral: a sibling coming online means it may hold conversation rows we don't — arm the per-conversation walk after the loop (the sweep needs &mut contacts).
        let mut fleet_sweep_due = false;
        // Fleet-attention moves + claim drop-sweeps, deferred past the checker borrow (the drain can't take &mut self). attn_adopt keeps only the LWW winner across a multi-frame drain; attn_void records the offline-verdict holder (applied before adopt, so a live frame in the same drain still wins); heal_due fires the stored-osc re-announce at a sibling's online edge.
        let mut attn_adopt: Option<([u8; 32], i64)> = None;
        let mut attn_void: Option<[u8; 32]> = None;
        let mut claim_sweeps: Vec<([u8; 32], i64)> = Vec::new();
        // Conversations a sibling just opened (its clearer claim): read there, so their unread clears here after the loop.
        let mut claim_reads: Vec<[u8; 32]> = Vec::new();
        let mut heal_due = false;
        // Conversations whose message table changed in an arm below — persisted AFTER the loop via the async writer (the arms hold a &mut contact borrow; the inline save_messages here was the named 600ms-5.7s UI stall).
        let mut persist_hashes: Vec<[u8; 32]> = Vec::new();
        // Friendships whose chains changed in a SAFE-to-delay way (ACK pending-removal, chain-sync adopt) — persisted AFTER the loop via the coalescing chains writer. The `checker` borrow spans the loop, so a &mut self method can't run inside it (the same deferral every arm here uses).
        let mut chains_persist_fids: Vec<crate::types::friendship::FriendshipId> = Vec::new();
        // GROUP ACKs (docs/molecules.md step 4): (group, acking device, eagle time) — applied AFTER the loop to the per-member ledger.
        let mut molecule_acks: Vec<(crate::types::molecule::MoleculeId, [u8; 32], i64)> = Vec::new();
        // GROUPS whose current-era frames we could not open (a mint we slept thru) — flipped to Catching up after the loop.
        let mut catching_up: Vec<crate::types::molecule::MoleculeId> = Vec::new();
        // Member devices whose frame rode an era we hold this batch, with its stamp (settle_catching_up drops their older copies).
        let mut molecule_current_from: Vec<(crate::types::molecule::MoleculeId, [u8; 32], i64)> = Vec::new();
        // GROUP MEMBERS still writing on an era we retired (a wrap that never reached them): (conversation, their party), each handed the current era whole over our bond after the loop.
        let mut molecule_stragglers: Vec<(crate::types::FriendshipId, [u8; 32])> = Vec::new();
        // GROUP frames from a signer our roster does not name yet (a member whose join records are still on their way): held after the loop and replayed when that roster advances, never dropped.
        let mut molecule_held: Vec<(crate::types::molecule::MoleculeId, StatusUpdate)> = Vec::new();
        // Frames and ACKs for a conversation whose stored rows are still loading after Ready (rows_load.rs): held after the loop and replayed thru their arm on that conversation's load edge.
        // The arms read the rows as the whole (the duplicate gate, the braid's strand resolution, the delivered flip, is_new_row's ring), so a partial set would ring old rows, miss strands or lose a delivered tick.
        let mut rows_held: Vec<(crate::types::ConversationId, StatusUpdate)> = Vec::new();
        // Devices the presence plane just declared offline (the 3-strike verdict): a group ring whose every waving device went away ends (docs/group-waves.md — the lease a group ring has, an edge, never a timer).
        let mut wave_devices_offline: Vec<[u8; 32]> = Vec::new();
        // GROUP frames on a lane we hold, kept for relaying to members who miss them; and members' advertised lane heads per group, the relay's trigger — both applied after the loop.
        let mut group_frames_after: Vec<super::molecules::GroupFrame> = Vec::new();
        let mut group_heads_after: Vec<(crate::types::molecule::MoleculeId, [u8; 32], u32, Vec<([u8; 32], i64)>)> = Vec::new();

        // The braid / strict-ordering replay queue: when a committed decrypt fills a hash-chain gap, commit_braid_rx minted the now-contiguous buffered frames as synthetic ChatMessage updates on chat_replay_queue — seeded here so they re-enter the arm's full gates BEFORE the next channel item (a refilled N+1 processes ahead of anything newer, and can itself cascade). FIFO front-drain.
        let mut replay_queue: std::collections::VecDeque<StatusUpdate> =
            std::mem::take(&mut self.core.chat_replay_queue);

        // Wi-Fi Direct platform events (Kotlin/D-Bus up-calls, queued off-thread): converted here to StatusUpdates so they ride the same arms as everything else. Token matching happens here because it needs the contacts.
        for ev in crate::network::wfd::drain_events() {
            match ev {
                crate::network::wfd::WfdEvent::ServiceFound(txt) => {
                    for c in &self.core.contacts {
                        if c.is_sibling || c.wfd_cred.is_none() {
                            continue;
                        }
                        let Some(seed) = c.relationship_seed.as_ref() else {
                            continue;
                        };
                        let mut devs = c.fleet_members.clone();
                        if let Some(d) = c.device_key() {
                            devs.push(d);
                        }
                        if let Some(dev) = crate::network::wfd::match_txt_tokens(
                            &txt,
                            seed.as_bytes(),
                            &devs,
                        ) {
                            replay_queue
                                .push_back(StatusUpdate::WfdFriendNearby { device_pubkey: dev });
                            break;
                        }
                    }
                }
                crate::network::wfd::WfdEvent::GroupChanged {
                    formed,
                    is_go,
                    our_ip,
                    go_ip,
                } => {
                    replay_queue.push_back(if formed {
                        StatusUpdate::WfdGroupUp {
                            is_go,
                            our_ip,
                            go_ip,
                        }
                    } else {
                        StatusUpdate::WfdGroupDown
                    });
                }
                crate::network::wfd::WfdEvent::OpenHouseHeard { ssid, psk } => {
                    // Gated + tie-broken inside (only meaningful while OUR open house is armed too).
                    crate::network::wfd::open_house_join(&ssid, &psk);
                }
            }
        }

        // Off-thread woods-add PoW finished → arm the beacon matcher.
        if let Some(rx) = self.woods_add_rx.as_ref() {
            if let Ok((handle, hp)) = rx.try_recv() {
                // The proof's fingerprint, never the handle: a handle typed here went into the log, and logs are filed (found 2026-12-14 reading a contributor's patch that touched the next line).
                crate::logf!("add-friend: proof derived for the off-grid add of {}", crate::fp(&hp));
                self.pending_woods_add = Some((handle, hp));
                // Only a beacon heard from now on can match, and a network both sides already joined has none left to send: beacon again, which the other side answers.
                self.core.last_lan_beacon = None;
                self.woods_add_rx = None;
            }
        }

        // Per-ARM stall attribution. PERF already showed check_status_updates blocking the UI thread for seconds, but not WHICH update type — this names it. Timed from loop top to loop top (arms `continue`, so an end-of-body probe would be skipped); the post-loop check closes the last iteration.
        fn arm_label(u: &StatusUpdate) -> &'static str {
            match u {
                StatusUpdate::Online { .. } => "Online",
                StatusUpdate::ChatMessage { .. } => "ChatMessage",
                StatusUpdate::ChainResetReceived { .. } => "ChainResetReceived",
                StatusUpdate::PongSealMissing { .. } => "PongSealMissing",
                StatusUpdate::ChainSyncReceived { .. } => "ChainSyncReceived",
                StatusUpdate::CkptRootReceived { .. } => "CkptRootReceived",
                StatusUpdate::CkptReqReceived { .. } => "CkptReqReceived",
                StatusUpdate::ChainPullReceived { .. } => "ChainPullReceived",
                StatusUpdate::ChainPullMissReceived { .. } => "ChainPullMissReceived",
                StatusUpdate::DepartFrame { .. } => "DepartFrame",
                StatusUpdate::FleetChainAsked { .. } => "FleetChainAsked",
                StatusUpdate::FanoutAsked { .. } => "FanoutAsked",
                StatusUpdate::BindReqFrame { .. } => "BindReqFrame",
                StatusUpdate::FanoutReceived { .. } => "FanoutReceived",
                StatusUpdate::FleetStatePushed { .. } => "FleetStatePushed",
                StatusUpdate::AliasListPushed { .. } => "AliasListPushed",
                StatusUpdate::SpacePushed { .. } => "SpacePushed",
                StatusUpdate::SpaceWanted { .. } => "SpaceWanted",
                StatusUpdate::AvatarWanted { .. } => "AvatarWanted",
                StatusUpdate::AvatarGiven { .. } => "AvatarGiven",
                StatusUpdate::AddrBookReceived { .. } => "AddrBookReceived",
                StatusUpdate::ReleaseTold { .. } => "ReleaseTold",
                StatusUpdate::ReleaseClaimed { .. } => "ReleaseClaimed",
                StatusUpdate::CardClaimed { .. } => "CardClaimed",
                StatusUpdate::CardWanted { .. } => "CardWanted",
                StatusUpdate::CardGiven { .. } => "CardGiven",
                StatusUpdate::FleetChainReceived { .. } => "FleetChainReceived",
                StatusUpdate::RotationReceived { .. } => "RotationReceived",
                StatusUpdate::AddressPushed { .. } => "AddressPushed",
                StatusUpdate::BindSelectReceived { .. } => "BindSelectReceived",
                StatusUpdate::LanFleetAsked { .. } => "LanFleetAsked",
                StatusUpdate::StrangerFrame { .. } => "StrangerFrame",
                StatusUpdate::FocusClaimReceived { .. } => "FocusClaimReceived",
                StatusUpdate::FriendKnockReceived { .. } => "FriendKnockReceived",
                StatusUpdate::AttentionReceived { .. } => "AttentionReceived",
                StatusUpdate::CkptStateReceived { .. } => "CkptStateReceived",
                StatusUpdate::AttachBlobReceived { .. } => "AttachBlobReceived",
                StatusUpdate::AttachProgress { .. } => "AttachProgress",
                StatusUpdate::AttachHaveReceived { .. } => "AttachHaveReceived",
                StatusUpdate::AttachNoneReceived { .. } => "AttachNoneReceived",
                StatusUpdate::PeerUnreachable { .. } => "PeerUnreachable",
                StatusUpdate::HoldingsReceived { .. } => "HoldingsReceived",
                StatusUpdate::ForeignResponder { .. } => "ForeignResponder",
                StatusUpdate::AttachManifestReceived { .. } => "AttachManifestReceived",
                StatusUpdate::AttachChunkReceived { .. } => "AttachChunkReceived",
                StatusUpdate::PigeonChunkReceived { .. } => "PigeonChunkReceived",
                StatusUpdate::PigeonAckReceived { .. } => "PigeonAckReceived",
                StatusUpdate::PigeonWantReceived { .. } => "PigeonWantReceived",
                StatusUpdate::FleetBridgeReceived { .. } => "FleetBridgeReceived",
                StatusUpdate::FleetBridgePlain { .. } => "FleetBridgePlain",
                StatusUpdate::AttachReqReceived { .. } => "AttachReqReceived",
                StatusUpdate::MessageAck { .. } => "MessageAck",
                StatusUpdate::AvatarRequestReceived { .. } => "AvatarRequestReceived",
                StatusUpdate::AvatarReceived { .. } => "AvatarReceived",
                StatusUpdate::HistoryRequestReceived { .. } => "HistoryRequestReceived",
                StatusUpdate::HistoryPageReceived { .. } => "HistoryPageReceived",
                StatusUpdate::BlindFrameReceived { .. } => "BlindFrameReceived",
                StatusUpdate::PTReceived { .. } => "PTReceived",
                StatusUpdate::PTSendComplete { .. } => "PTSendComplete",
                StatusUpdate::ClutchOfferReceived { .. } => "ClutchOfferReceived",
                StatusUpdate::ClutchKemResponseReceived { .. } => "ClutchKemResponseReceived",
                StatusUpdate::ClutchCompleteReceived { .. } => "ClutchCompleteReceived",
                StatusUpdate::LanPeerDiscovered { .. } => "LanPeerDiscovered",
                StatusUpdate::SiblingHeardAt { .. } => "SiblingHeardAt",
                StatusUpdate::OurLanAddrObserved { .. } => "OurLanAddrObserved",
                StatusUpdate::ReflexiveLearned { .. } => "ReflexiveLearned",
                StatusUpdate::PathValidated { .. } => "PathValidated",
                StatusUpdate::WfdFriendNearby { .. } => "WfdFriendNearby",
                StatusUpdate::WfdGroupUp { .. } => "WfdGroupUp",
                StatusUpdate::WfdGroupDown => "WfdGroupDown",
                StatusUpdate::WfdCredReceived { .. } => "WfdCredReceived",
            }
        }
        {
            let el = preloop_t.elapsed();
            let ms = el.as_millis();
            if ms > 100 {
                crate::logf!("PERF: status pre-loop took {}ms (UI thread)", ms as u64);
            }
            preloop_ms_f = el.as_secs_f32() * 1000.0;
        }
        let mut arm_timer: Option<(&'static str, std::time::Instant)> = None;
        // Per-PASS accounting beside the per-arm timer: the 2026-08-11 desktop showed 1.8s passes with ZERO arms over 100ms — death by hundreds of moderate updates, invisible to a threshold that only names single offenders. The profile line names the cumulative eaters; the budget below bounds the stall.
        let pass_start = std::time::Instant::now();
        let mut pass_updates: u32 = 0;
        let mut pass_profile: crate::linear_map::LinearMap<&'static str, (u32, u128)> =
            crate::linear_map::LinearMap::new();
        macro_rules! close_arm_timer {
            () => {
                if let Some((label, t)) = arm_timer.take() {
                    let ms = t.elapsed().as_millis();
                    let slot = pass_profile.entry(label).or_insert((0, 0));
                    slot.0 += 1;
                    slot.1 += ms;
                    if ms > 100 {
                        crate::logf!(
                            "PERF: status arm {} took {}ms (UI thread)",
                            label,
                            ms as u64
                        );
                    }
                }
            };
        }

        // Friendships whose send lane the wedge heal rotated this pass — persisted and row-flushed after the drain loop, where &mut self is available again.
        let mut rotated_flush: Vec<crate::types::friendship::FriendshipId> = Vec::new();
        // ACKs that landed on a BOND (docs/conversations.md §0): the minter's cutover edge for a conversation era it delivered — run after the drain, where &mut self is free.
        let mut bond_acks_after: Vec<(crate::types::friendship::FriendshipId, i64)> = Vec::new();
        // Era observations with the DEVICE that advertised them: the mismatch heal acts only on a friend's own devices, never on a sibling of ours that lags (docs/conversations.md §7).
        let mut era_heals_after: Vec<(crate::types::friendship::FriendshipId, [u8; 32], u32)> = Vec::new();
        // Sender-side re-serve jobs (Nick's go, 2026-08-20): (contact idx, rows as (eagle_time, content, reference)) collected during the drain — chain_transmit needs &mut self, so execution waits for the checker borrow to release, same as rotated_flush.
        let mut reserve_jobs: Vec<(
            usize,
            (crate::types::friendship::FriendshipId, [u8; 32]),
            Vec<(i64, String, Option<(crate::types::RefKind, i64)>)>,
        )> = Vec::new();
        // Consent gate (2026-08-25): knocks to fire and the roster ride for a Mutual flip — both need &mut self, so they wait out the drain like the jobs above.
        let mut knock_after: Vec<crate::types::ContactId> = Vec::new();
        // Contacts whose knock reached us while we still waited on them — confirmed after the drain (consent_confirmed takes &mut self, and the drain holds the checker).
        let mut knock_consent: Vec<crate::types::ContactId> = Vec::new();
        // Friends we hold complete who knocked this drain (their side lost the friendship): knocked back after the drain.
        let mut knock_back_after: Vec<usize> = Vec::new();
        // Contacts that came online this drain: every molecule offer this device sent them and never saw answered goes again after the drain (an offer rides the wire once and friend history pages carry no control rows, so an invitee who was offline at the moment never got it — Jeff and the other invitees, 2026-11-04).
        let mut reoffer_after: Vec<crate::types::ContactId> = Vec::new();
        // Pong-seal reseed request(s) this drain — one walk after the loop no matter how many unkeyed devices reported (the per-drain edge that replaced the 10s clock).
        let mut seal_reseed_requested = false;
        // Fold-freshness tripwire (the Jon incident): friend hps whose pong claimed a NEWER chain tip than our stored fold — refetch after the drain (the contacts loop holds &mut self.core.contacts, so the &mut-self spawn defers, the knock_after idiom). The claim rides along so the pursuit map records what we acted on.
        let mut stale_fold_hps: Vec<([u8; 32], i64)> = Vec::new();
        // Contacts that answered while their device list is still unfolded: if our mesh ask for their chain went unanswered, this pong is the edge that sends the ask to the seed (peers first, seed last — "last" needs an edge, and a lost direct ask has none).
        let mut fold_unanswered: Vec<[u8; 32]> = Vec::new();
        // Snapshot of the pursuit map for the in-loop gate (the loop holds &mut self.core.contacts; the map lives on self).
        let stale_fold_claims = self.core.fleet_tip_pursuit.clone();
        // chain_pull request/miss events, deferred past the checker borrow (their handling mutates watermarks / re-keys).
        let mut chain_pull_reqs_after: Vec<([u8; 32], [u8; 32], Option<u64>, Option<u32>, crate::network::fgtw::protocol::OwnerAsk)> = Vec::new();
        // Era observations from the pong loop (which holds the chains borrow) — dispatched after it (era ratchet stage 2).
        let mut era_triggers_after: Vec<(crate::types::friendship::FriendshipId, super::era::RepairTrigger)> = Vec::new();
        // Pigeon progress words, applied after the drain (on_pigeon_ack takes &mut self).
        let mut pigeon_acks_after: Vec<([u8; 32], u32, u32, [u8; 32])> = Vec::new();
        // Pigeon chunks and repair asks likewise (both take &mut self: the spool, the bar, the outbound record).
        let mut pigeon_chunks_after: Vec<([u8; 32], u32, Vec<u8>, Option<u64>, Option<Vec<u8>>, [u8; 32])> = Vec::new();
        let mut pigeon_wants_after: Vec<([u8; 32], Vec<u32>, [u8; 32])> = Vec::new();
        // The fleet bridge's documents, in the order they arrived (fleet_bridge.rs takes &mut self).
        let mut fleet_bridge_after: Vec<(Vec<u8>, [u8; 32])> = Vec::new();
        let mut fleet_bridge_plain_after: Vec<(Vec<u8>, std::net::SocketAddr)> = Vec::new();
        let mut fleet_bridge_sent_after = false;
        // A sibling's presence VERDICT changed (first probe, or online↔offline): the computed ceremony owner may have moved — recomputed after the drain (era.rs).
        let mut owner_edge = false;
        let mut chain_pull_misses_after: Vec<([u8; 32], [u8; 32])> = Vec::new();
        // Departure frames (requests and denies) from live members of our fleet, deferred past the checker borrow: (the frame, where it came from).
        let mut depart_frames_after: Vec<(Vec<u8>, std::net::SocketAddr)> = Vec::new();
        // Membership chains over the mesh (docs/peers-are-fgtw.md), deferred past the checker borrow: asks to answer (handle, asker, where), and chains handed to us (handle, bytes, sender).
        let mut fleet_asks_after: Vec<([u8; 32], [u8; 32], std::net::SocketAddr)> = Vec::new();
        // Siblings asking for our fan-out (`fanout_req`), answered after the drain: (handle proof, the revision they hold, the asker, where it asked from).
        let mut fanout_asks_after: Vec<([u8; 32], u64, [u8; 32], std::net::SocketAddr)> = Vec::new();
        let mut fleet_chains_after: Vec<([u8; 32], Vec<u8>, [u8; 32])> = Vec::new();
        // Contacts' rotations, taken after the drain and after its chains, so a chain that came in the same batch is the one each is checked against: (handle proof, the rotation's bytes, the sender).
        let mut rotations_after: Vec<([u8; 32], Vec<u8>, [u8; 32])> = Vec::new();
        let mut addresses_after: Vec<crate::network::fgtw::PeerRecord> = Vec::new();
        // The join over the mesh, deferred likewise: binding request frames handed to this sponsor (for the Add machine, screen up or not), and fan-outs handed to this device.
        let mut bind_reqs_after: Vec<(Vec<u8>, std::net::SocketAddr, [u8; 32])> = Vec::new();
        // Fleet devices heard on this network while joining: told to the Join machine after the drain.
        let mut join_heard_after: Vec<([u8; 32], std::net::SocketAddr)> = Vec::new();
        // Own-handle LAN beacons heard this drain, for the Add machine (it marks the device nearby).
        let mut lan_heard_after: Vec<[u8; 32]> = Vec::new();
        let mut fanouts_after: Vec<([u8; 32], Vec<u8>, [u8; 32])> = Vec::new();
        // Fleet state a sibling pushed us (sealed, sender) — opened and merged after the loop.
        let mut fstate_pushes_after: Vec<(Vec<u8>, [u8; 32])> = Vec::new();
        // A friend's avatar among our own devices, asked or answered by a sibling: handled after the loop (it needs &mut self).
        let mut avatar_wants_after: Vec<([u8; 32], [u8; 32])> = Vec::new();
        let mut avatar_gives_after: Vec<([u8; 32], Vec<u8>, [u8; 32])> = Vec::new();
        // Carried documents (card.rs): a pong's claim, an ask and a hand-over, each handled after the loop (they need &mut self).
        let mut card_claims_after: Vec<([u8; 32], [u8; 32], i64)> = Vec::new();
        let mut card_wants_after: Vec<([u8; 32], [u8; 32])> = Vec::new();
        let mut card_gives_after: Vec<(Vec<u8>, [u8; 32])> = Vec::new();
        // A sibling's address book (sealed, sender), opened and adopted after the loop.
        let mut addr_books_after: Vec<(Vec<u8>, [u8; 32])> = Vec::new();
        // Release manifests handed to us and release claims off pongs (network/peer_release.rs), taken after the loop (they may send frames).
        let mut releases_told_after: Vec<(Vec<u8>, [u8; 32])> = Vec::new();
        let mut release_claims_after: Vec<([u8; 32], crate::network::peer_release::ReleaseClaim)> = Vec::new();
        // An address edge this drain (a device came online, a new direct path proved out): fetches that found nobody to ask are asked again after the loop.
        let mut addr_edge = false;
        // Siblings that just came online, owed our fleet state.
        let mut fstate_to_siblings_after: Vec<[u8; 32]> = Vec::new();
        let mut alias_lists_after: Vec<(Vec<u8>, [u8; 32])> = Vec::new();
        let mut spaces_after: Vec<(fgtw::space::Sealed, [u8; 32])> = Vec::new();
        // Siblings that answered a ping this drain: the Depart machine hands them a departure frame they have not taken (fgtw::flow Reachable).
        let mut reachable_after: Vec<[u8; 32]> = Vec::new();
        // Departure have-set frames (holdings.rs), handled after the drain: (kind, nonce, sealed, sender device, sender addr).
        let mut holdings_after: Vec<(crate::network::fgtw::protocol::HoldingsKind, [u8; 32], Vec<u8>, [u8; 32], std::net::SocketAddr)> = Vec::new();
        // Fetch edges (attach_none, an unreachable peer) wait for the loop to end: the fetch state is &mut self, and the loop holds the checker.
        let mut fetch_none_after: Vec<([u8; 32], [u8; 32])> = Vec::new();
        let mut fetch_pongs_after: Vec<[u8; 32]> = Vec::new();
        let mut fetch_unreachable_after: Vec<(Option<std::net::SocketAddr>, Option<[u8; 32]>)> = Vec::new();
        // Friend folds proven stale by a ForeignResponder (an unknown device answered for one of their devices): refreshed after the drain.
        let mut stale_folds_after: Vec<[u8; 32]> = Vec::new();
        // Unknown keys that announced a signed transfer at us (StrangerFrame): each new one re-asks the seed for every contact whose mesh ask stands unanswered, after the drain.
        let mut strangers_after: Vec<[u8; 32]> = Vec::new();
        let mut wrong_responders_after: Vec<([u8; 32], [u8; 32])> = Vec::new();
        let mut self_atom_wanted_after = false;
        // Wi-Fi Direct credential provisioning, collected on came-online edges (after releasing the checker borrow): the elected-GO side mints/re-offers the pair's group credential once per session (docs/offgrid.md).
        // Wi-Fi Direct beacon answer-back target, collected on the p2p learn edge (the reply teaches the peer OUR group address).
        let mut wfd_beacon_reply: Option<std::net::SocketAddr> = None;
        // A JOINER's beacon (our handle, a device our fold does not hold): answered with a unicast beacon from the main socket — it tells the joiner where we are even where the access point passes no multicast between wireless clients, and it opens a host firewall's return path for the request the joiner will send (2026-10-26).
        let mut joiner_beacon_reply: Vec<std::net::SocketAddr> = Vec::new();
        let mut consent_roster_push = false;
        // Complete-without-chains probe (field 2026-08-26, Emma's post-wipe Frankenstein): tokens whose inbound frames found NO friendship chains — checked post-drain against the contact's claimed ceremony state.
        let mut rekey_probe: Vec<[u8; 32]> = Vec::new();
        // Whether the screen shows presence by the contacts list's rings alone: then a presence flip is the ring diff's to draw (`ring_damage`, its row's box), and asks no whole frame here.
        let ring_carries_presence = self.ring_carries_presence();
        loop {
            // TIME BUDGET — the UI thread's stall is bounded whatever the storm size: past 250ms the rest of the backlog waits for the next tick (the channel holds it; un-replayed synthetic frames go back on chat_replay_queue below, order preserved). Unbounded, a churny catch-up pass measured 1.8s on the desktop — taps landed but nothing painted until the drain yielded (2026-08-11).
            if pass_start.elapsed().as_millis() > 250 {
                crate::logf!("PERF: status pass hit the 250ms budget after {} update(s) — deferring the rest to the next tick", pass_updates);
                break;
            }
            let update = match replay_queue.pop_front() {
                Some(u) => u,
                None => match checker.try_recv() {
                    Some(u) => u,
                    None => break,
                },
            };
            // OWN-FRAME GUARD — the one seam every receive path funnels thru. A frame we authored can loop back (relay echo, LAN multicast loopback, a send aimed at an endpoint already poisoned to our own address), and the arms below adopt endpoints/addresses/liveness from whatever sender they see: one echoed offer elected US the sibling's active device, every later send aimed at ourselves, and the ceremony parked for a day ringing its own doorbell (field, 2026-08-12). Nothing a device tells ITSELF over the network is information — drop it before any arm can act on it.
            if let (Some(sender), Some(kp)) = (update.sender_device(), self.core.device_keypair.as_ref())
            {
                if sender == kp.public.as_bytes() {
                    crate::logf!(
                        "ECHO: own {} frame back at us (relay echo / LAN loopback) — dropped",
                        arm_label(&update)
                    );
                    continue;
                }
            }
            pass_updates += 1;
            close_arm_timer!();
            arm_timer = Some((arm_label(&update), std::time::Instant::now()));
            match update {
                StatusUpdate::Online {
                    peer_pubkey,
                    is_online,
                    peer_addr,
                    sync_records,
                    display_name,
                    avatar_pin,
                    locked_reports,
                    about,
                    fleet_tip,
                    braid,
                    profile_records,
                } => {
                    // A peer answered: the network is up, so an alias settle owed to fgtw.org may go again (taken by the tick: the checker is borrowed here).
                    self.core.alias_peer_answered = true;
                    // The node count is who answers: this device joins it on an answer and leaves it when found silent.
                    if let Some(store) = self.core.peer_store.as_ref() {
                        store.lock().unwrap().note_heard(&peer_pubkey.key, is_online);
                    }
                    // A pong is the edge a fetch aimed at this device moves on at when its answer was lost (fetch_pong_from, applied after the batch).
                    if is_online {
                        fetch_pongs_after.push(peer_pubkey.key);
                    }
                    // Stall recovery (runs EVERY ping that carries sync records, not just the offline→online edge): each record advertises the peer's contiguous head. Re-arm any pending of ours newer than the head for OUR lane AND already given up (exhausted attempts) — so a gap-filler the sender abandoned gets resent and a receiver stuck behind a permanently-lost message un-sticks. The staleness gate stays (a fresh send is left to normal backoff; only a given-up one is revived), which keeps a pong that merely raced ahead of the ACK from double-sending. collect_due_retransmits (the tick path) then actually sends the revived messages.
                    let now_osc = vsf::eagle_time_oscillations();
                    // Lanes rotated by the wedge heal below — flushed AFTER the record loop (the loop holds the chains borrow; resend_held_messages needs &mut self).
                    let mut rotated_fids: Vec<crate::types::friendship::FriendshipId> = Vec::new();
                    // WHO TESTIFIES: a pong's sealed tail carries the responder's records for EVERY conversation it holds, so one of our own siblings advertises heads for friendships whose lane from us it never receives.
                    // Its tip 0 for our lane read as "the friend is at the anchor" and rotated the lane every two minutes while the friend was offline (field 2026-10-25: 253 rotations of one friendship, each re-serving the same two rows).
                    let responder_is_sibling = self.core.contacts.iter().any(|c| c.is_sibling && c.knows_device(&peer_pubkey.key));
                    for record in &sync_records {
                        if let Some((fid, chains)) = self
                            .core
                            .friendship_chains
                            .iter_mut()
                            .find(|(_, c)| c.conversation_token == record.conversation_token)
                        {
                            // The peer's head for the lane WE send on — exact when it carries per-lane heads, the max-across-lanes tip for a legacy peer. Absence of our lane among non-empty heads = they've received nothing on it → send from the anchor (tip 0).
                            let tip = if record.lane_heads.is_empty() {
                                record.last_received_osc
                            } else {
                                chains
                                    .our_label()
                                    .and_then(|l| {
                                        record
                                            .lane_heads
                                            .iter()
                                            .find(|(lab, _)| lab == l)
                                            .map(|(_, t)| *t)
                                    })
                                    .unwrap_or(0)
                            };
                            // The tip settles our lane only as the receiver's own word: a sibling never receives it, and in a molecule one member's head says nothing of the members still owed (each party's ACK settles its own share), so neither rotates the lane nor clears a pending.
                            // A member's head may still revive a given-up group pending: the resend goes only to the parties still owed.
                            let lane_testimony = !responder_is_sibling && !chains.molecule;
                            // LANE WEDGE HEAL — checked BEFORE stall recovery, because the wedge's terminal loop was exactly that re-arm: give-up → "past peer lane tip 0" revive → give-up, forever (2,913 retransmit lines in one overnight log, 2026-08-09, every frame gap-buffered by a peer that lost the lane state and expects the anchor — unlinkable by hash AND undecryptable at their position-0 key). Rotation retires the dead lane and its pendings; the post-loop flush re-serves every undelivered row thru chain_transmit on the fresh lane at the ORIGINAL eagle_times, so row identity — and history — converges instead of forking.
                            if lane_testimony && chains.our_lane_wedged_at_peer_anchor(tip) {
                                if let Some((dead, fresh, retired)) = chains.rotate_our_lane() {
                                    crate::logf!("LANE: peer at the ANCHOR of {}... with {} unlinkable exhausted pending(s) — rotated to {}..., re-serving undelivered rows on the fresh lane", hex::encode(&dead[..4]), retired, hex::encode(&fresh[..4]));
                                    rotated_fids.push(*fid);
                                }
                            } else if lane_testimony && chains.rotation_hold_edge(tip) {
                                crate::log("LANE: peer still at the ANCHOR after a rotation and nothing heard from them since — holding the lane (their device may not hold this friendship's keys; a photon or an ACK from them lifts the hold)");
                            }
                            // Tip testimony clears BEFORE stall recovery re-arms: pendings at/below the peer's contiguous lane head are received-in-order facts, not in-flight sends — un-re-ACKable pre-fix rows sat there wedging the window shut against the very send whose ACK could have implied them away.
                            // ERA (stage 2): the peer's advertised era makes a stale era visible on the presence edge, before any frame fails. Change-edge per (friendship, peer device): a new observation is logged and handed to the repair decision; a repeat is silent.
                            if chains.molecule {
                                group_heads_after.push((crate::types::molecule::MoleculeId(*fid.as_bytes()), peer_pubkey.key, record.era_tag, record.lane_heads.clone()));
                            }
                            if record.era_tag != 0 {
                                let seen = self.core.peer_era_seen.insert((*fid, peer_pubkey.key), (record.era_index, record.era_tag));
                                // Every index ever advertised for this conversation: the next era we mint goes past all of them (bonds.rs `era_index_floor`).
                                let high = self.core.era_index_seen.entry(*fid).or_insert(0);
                                *high = (*high).max(record.era_index);
                                let ours_tag = chains.era_tag();
                                if seen != Some((record.era_index, record.era_tag)) && ours_tag != Some(record.era_tag) {
                                    let ours_s = ours_tag.map(|t| format!("{t:08x}")).unwrap_or_else(|| "none".into());
                                    crate::logf!("ERA: {} advertises era#{:08x} (index {}) for a friendship we hold at era#{} (index {})", crate::fp(&peer_pubkey.key), record.era_tag, record.era_index, ours_s, chains.era_index);
                                    era_triggers_after.push((*fid, super::era::RepairTrigger::StaleEraObserved { peer_index: record.era_index, peer_tag: record.era_tag }));
                                    era_heals_after.push((*fid, peer_pubkey.key, record.era_tag));
                                }
                                // RETIRE EDGE: the peer is on our era and has already delivered a current-era frame — everything it still had on the old era re-serves on the new one, so the retired era has nothing left to decrypt.
                                if ours_tag == Some(record.era_tag) && chains.retired_era().is_some() && chains.rows_since_ratchet >= 1 {
                                    let r = chains.retired_era().map_or(0, |r| r.era_index);
                                    if chains.drop_retired_era() {
                                        crate::logf!("ERA: retired era #{} dropped — {} is on era#{:08x} and a current-era frame has landed", r, crate::fp(&peer_pubkey.key), record.era_tag);
                                    }
                                }
                            }
                            let cleared = if lane_testimony { chains.clear_pending_up_to(tip) } else { 0 };
                            if cleared > 0 {
                                crate::logf!("CHAT: {} pending(s) at/below peer lane tip {} — implied-delivered by the sync record", cleared, tip);
                            }
                            let n = if responder_is_sibling { 0 } else { chains.rearm_pending_after(tip, now_osc) };
                            if n > 0 {
                                crate::logf!("CHAT: re-armed {} given-up pending msg(s) past peer lane tip {} (stall recovery)", n, tip);
                                // STUCK-TIP WEDGE — the anchor wedge in disguise (round-9 field, 2026-08-17): the peer's head for our lane is NONZERO but never moves (its lane stalled exactly where ours wedged; the rows above it reached the fleet as forwards nobody can re-ACK), so exhaust → re-arm → exhaust loops forever below the tip-0 detector. Two FULL retry ladders re-armed at the very same advertised head = the peer provably cannot advance past it; rotate, and the re-serve converges rows by identity exactly like the anchor heal.
                                let ladders = {
                                    let e = self.core.lane_rearm_cycles.entry(*fid).or_insert((tip, 0));
                                    if e.0 == tip {
                                        // WHY/PROOF: a u8 of re-arm cycles at an unmoved tip — a wedged lane passes 255 in an afternoon, and a wrap would restart the escalation it gates.
                                        e.1 = e.1.saturating_add(1);
                                    } else {
                                        *e = (tip, 1);
                                    }
                                    e.1
                                };
                                // The same hold as the anchor branch (review 2026-12-02): nothing heard from the friend since the last rotation means their device may not hold this friendship's keys, and another fresh lane changes nothing; a photon or an ACK from them lifts it.
                                if ladders >= 2 && lane_testimony && chains.rotation_unheard {
                                    crate::logf!("LANE: peer's head for our lane STUCK at {} thru {} ladders, but nothing heard from them since the last rotation — holding the lane", tip, ladders);
                                } else if ladders >= 2 && lane_testimony {
                                    if let Some((dead, fresh, retired)) = chains.rotate_our_lane() {
                                        crate::logf!("LANE: peer's head for our lane STUCK at {} thru {} exhaust→re-arm ladders ({} pending(s)) — rotated {}... to {}..., re-serving on the fresh lane", tip, ladders, retired, hex::encode(&dead[..4]), hex::encode(&fresh[..4]));
                                        rotated_fids.push(*fid);
                                        self.core.lane_rearm_cycles.remove(fid);
                                    }
                                }
                            }
                            // ANTI-ENTROPY: the pong carries the peer's (row_count, XOR-fold) for this conversation. A digest mismatch means the two sides provably hold DIFFERENT message sets — the heuristic cursor walk left a hole (the greyed sends a peer never got, 2026-07-25) — so force a FULL recovery walk (early-stop disabled). Zero count+digest = legacy peer, no comparison. Cooldown per contact so a persistent mismatch (peer can't serve) re-fires at a polite cadence instead of every pong.
                            // A sibling's testimony is what the Release warning counts our rows against (holdings::rows_only_here); (0, zero) is a sibling whose rows still load, which says nothing.
                            if responder_is_sibling && (record.row_count != 0 || record.row_digest != [0u8; 32]) {
                                let testimony = (record.row_count, record.row_digest);
                                if self.core.sibling_rows_seen.insert((*fid, peer_pubkey.key), testimony) != Some(testimony) {
                                    self.core.release_unsynced_dirty = true;
                                }
                            }
                            if record.row_count != 0 || record.row_digest != [0u8; 32] {
                                let fid = *fid;
                                // No chain_woven gate here: the wedge/rotation era leaves woven flags stale while the HISTORY KEY (the actual page-seal capability, checked at the route) is present — and gating the digest kick on woven left a receiving-fine device 100 rows behind with its walk never arming (field, 2026-08-11: 8 rows vs the peer's advertised 109, zero pull attempts all session).
                                let ci = self
                                    .core
                                    .contacts
                                    .iter()
                                    .position(|c| c.friendship_id == Some(fid))
                                    .filter(|&ci| !self.core.contacts[ci].is_sibling);
                                // Field-precise conversation lookup — `chains` above holds a borrow of `friendship_chains`, so no &mut self method fits here.
                                if let Some(ci) = ci {
                                    let cid = self.core.contacts[ci].conversation(&our_handle_hash).id();
                                    // A conversation whose rows are still loading after Ready (rows_load.rs) holds only its head: counted as ours, it would read every friend as ahead and arm a full walk, or read us as ahead and re-serve rows they hold. The next pong after its rows land compares.
                                    if let Some(conv) =
                                        self.core.conversations.iter_mut().find(|v| v.id() == cid && !v.rows_pending)
                                    {
                                        // SAME digest the producer publishes — the cached, order-dependent rolling hash (Conversation::anti_entropy_digest). Both sides MUST compute it identically or every comparison false-mismatches.
                                        let (n_rows, digest) = conv.anti_entropy_digest();
                                        // DIVERGENCE EVIDENCE (field 2026-09-24): remember that SOME peer — sibling or friend, whoever pongs — advertises more rows for this conversation than we hold.
                                        // The head-page early-stop in the page merge cannot see a hole older than the newest page: the phone asked for page one five times over six hours, found it identical every time, declared itself complete, and sat 44 rows short of the friend until the v103 restart happened to arm a walk that ran deeper.
                                        // Sticky until a walk reaches a page the peer calls last, so the deficit cannot be forgotten between pongs.
                                        if record.row_count > n_rows {
                                            conv.peer_ahead = true;
                                        }
                                        // REPLICATED edge (delivery ladder): a SIBLING pong whose (count, digest) EXACTLY matches ours is testimony that device holds every syncable row of this conversation — flip the fleet-replication tick on our outgoing rows. Runtime state; delivered outranks it, and a friend's matching pong proves nothing about our fleet so it's sibling-gated.
                                        if n_rows == record.row_count
                                            && digest == record.row_digest
                                            && self.core.contacts.iter().any(|c| {
                                                c.is_sibling
                                                    && c.device_key() == Some(peer_pubkey.key)
                                            })
                                        {
                                            for m in conv
                                                .messages
                                                .iter_mut()
                                                .filter(|m| m.is_outgoing && !m.replicated)
                                            {
                                                m.replicated = true;
                                            }
                                        }
                                        // A history walk PULLS rows FROM the peer, so it can only help when the peer has rows WE lack. When we already hold MORE than the peer (n_rows > theirs), a pull returns 0 new every time — it cannot deliver our extra row to THEM. That was a permanent loop: one undelivered message we hold (a lane wedged at the peer's anchor) kept ours = theirs+1 forever, re-walking every 120s and decrypting pages on the UI thread (the 2026-08-08 typing lag). Only walk when the peer is at-least-even (they may have rows we're missing, or an equal-count content divergence a walk can reconcile). When we're strictly ahead the fix is on the delivery side (re-serve / lane repair), not a pull.
                                        let we_might_be_behind = record.row_count >= n_rows;
                                        let mismatch = (n_rows != record.row_count
                                            || digest != record.row_digest)
                                            && we_might_be_behind;
                                        const DIGEST_KICK_COOLDOWN_OSC: i64 =
                                            120 * vsf::OSCILLATIONS_PER_SECOND as i64;
                                        let idle = conv
                                            .history_recovery
                                            .as_ref()
                                            .map_or(true, |r| r.complete);
                                        // ONLY A CHANGED TESTIMONY RE-KICKS: a walk that completed against this exact (count, digest) and left the mismatch standing will find the same nothing again (the re-serve rule below, applied to the pull).
                                        let testimony = (record.conversation_token, record.row_count, record.row_digest);
                                        let same_testimony = self.core.contacts[ci].digest_kick_testimony.contains(&testimony);
                                        if mismatch
                                            && idle
                                            && !same_testimony
                                            && now_osc - self.core.contacts[ci].digest_kick_osc > DIGEST_KICK_COOLDOWN_OSC
                                        {
                                            self.core.contacts[ci].digest_kick_osc = now_osc;
                                            self.core.contacts[ci].digest_kick_testimony.retain(|t| t.0 != record.conversation_token);
                                            self.core.contacts[ci].digest_kick_testimony.push(testimony);
                                            crate::logf!("HISTORY: digest mismatch with {} (ours {} rows, theirs {}) — full resync walk", crate::fp(&self.core.contacts[ci].handle_proof), n_rows, record.row_count);
                                            conv.history_recovery =
                                                Some(crate::types::HistoryRecovery {
                                                    oldest_recovered_osc: i64::MAX,
                                                    complete: false,
                                                    in_flight: None,
                                                    next_request_osc: 0,
                                                    urgent: true,
                                                    was_complete_before: false,
                                                    decrypt_fail_streak: 0,
                    expire_streak: 0,
                    pending_alert: Vec::new(),
                                                    parked_key_fp: None,
                                                });
                                        }
                                        // SENDER-SIDE RE-SERVE (Nick's go, 2026-08-20) — the delivery-side fix the pull-gate comment above promises. The pending list only retransmits rows it still holds; a row implied-delivered by a FLEET ack that THIS peer device never received leaves their lane wedged forever — they gap-buffer every later row (twice on 2026-08-20 that hostage was a wave ANSWER). The sealed tip is per-device cryptographic testimony of what they hold contiguously, and their row_count deficit is content-level evidence they lack rows — so when WE are strictly ahead, re-serve the oldest rows above the tip from the DURABLE store at their ORIGINAL stamps (the lane-rotation flush's proven semantics). The receiver's row-store dedup absorbs anything it already had and Re-ACKs it, clearing the fresh pending; a genuinely missing row processes normally and un-jams the gap cascade.
                                        // ONLY THE FRIEND'S OWN WORD: one of our own devices holding fewer rows of this conversation is a fleet-replication gap, not evidence the friend lacks anything, and its tip for our lane is its view, not theirs.
                                        // A MacBook's record re-encrypted four old rows onto the live lane toward Brittany in two minutes, and the next new photon went unacknowledged (2026-11-12, 01:37-01:39).
                                        if n_rows > record.row_count && !responder_is_sibling {
                                            // Cap = rows TRANSMITTED per testimony, not bursts attempted (2026-09-01): the serial-send gate lets ~1 row out per burst, so a burst-attempt cap of 2 parked any hole deeper than ~2 rows forever ('re-serving 8 → re-served 1' in the field log). 16 covers the deficit window; the deferred loop below charges actual transmits.
                                            const RESERVE_ROWS_PER_TESTIMONY: u8 = 16;
                                            const RESERVE_ROWS_PER_BURST: usize = 8;
                                            // Convergence rule (field 2026-08-21, the hours-long loop): the spend is against the peer device's EXACT testimony (tip, row_count, row_digest), and only a testimony CHANGE re-arms it — re-serving into unchanged testimony is evidence the peer already holds (and dedups) the rows, so the count deficit is a counting divergence, not a delivery hole. Device-keyed because sibling devices pong different lane views; the old fid-keyed tip slot reset on every alternation.
                                            let allowed = {
                                                let e = self
                                                    .core
                                                    .lane_reserve_bursts
                                                    .entry((fid, peer_pubkey.key))
                                                    .or_insert((
                                                        tip,
                                                        record.row_count,
                                                        record.row_digest,
                                                        0,
                                                    ));
                                                if (e.0, e.1, e.2)
                                                    != (tip, record.row_count, record.row_digest)
                                                {
                                                    *e = (
                                                        tip,
                                                        record.row_count,
                                                        record.row_digest,
                                                        0,
                                                    );
                                                }
                                                if e.3 < RESERVE_ROWS_PER_TESTIMONY {
                                                    true
                                                } else {
                                                    if e.3 == RESERVE_ROWS_PER_TESTIMONY {
                                                        e.3 += 1;
                                                        crate::logf!("CHAT: re-serve cap spent at tip {} with peer testimony unchanged (theirs {} rows vs ours {}) — parked until their sync record moves", tip, record.row_count, n_rows);
                                                    }
                                                    false
                                                }
                                            };
                                            if allowed {
                                                // LIVE pendings only (2026-09-01, the head-gap last boss): a pending that exhausted MAX_SEND_ATTEMPTS never retransmits again — it sits in the list solely so a late ACK can clear it — yet the old whole-list exclusion treated it as "already retransmitting" and hid exactly the head row the peer's in-order gate was starving on (the MacBook's ringing-answered-silent wave: the ANSWER buffered behind one exhausted pending forever). Given-up rows are re-servable; live ones still are not (their ladder covers them).
                                                let pending_times: crate::linear_map::SortedSet<i64> =
                                                    chains
                                                        .pending_messages
                                                        .iter()
                                                        .filter(|m| m.attempts < crate::types::friendship::MAX_SEND_ATTEMPTS)
                                                        .map(|m| m.eagle_time)
                                                        .collect();
                                                // Oldest-first: the OLDEST missing row is the one holding the peer's in-order gate shut; later holes fill on subsequent tip observations. LIVE pending rows are excluded (they already retransmit); deleted and friend-recovered rows never re-serve.
                                                let mut rows: Vec<(
                                                    i64,
                                                    String,
                                                    Option<(crate::types::RefKind, i64)>,
                                                )> = conv
                                                    .messages
                                                    .iter()
                                                    .filter(|m| {
                                                        m.is_outgoing
                                                            && !m.recovered
                                                            && !m.deleted
                                                            && m.timestamp > tip
                                                            && !pending_times.contains(&m.timestamp)
                                                            && !self.core.lane_reserved_rows.contains(&(fid, m.timestamp))
                                                    })
                                                    .map(|m| {
                                                        (
                                                            m.timestamp,
                                                            m.content.clone(),
                                                            m.reference,
                                                        )
                                                    })
                                                    .collect();
                                                rows.sort_by_key(|(t, _, _)| *t);
                                                rows.truncate(RESERVE_ROWS_PER_BURST);
                                                if !rows.is_empty() {
                                                    crate::logf!("CHAT: peer device {} {} row(s) behind with our lane tip {} — re-serving {} row(s) from the durable store (the pending list called them delivered)", crate::fp(&peer_pubkey.key), n_rows - record.row_count, tip, rows.len());
                                                    // Tip 0 means their record names none of our lanes — print what we looked ourselves up by against what they listed, so the next field log convicts a label mismatch (or a stale twin blob) instead of a theory.
                                                    if tip == 0 {
                                                        let theirs: Vec<String> = record.lane_heads.iter().map(|(l, t)| format!("{}@{}", hex::encode(&l[..4]), t)).collect();
                                                        crate::logf!("CHAT: tip 0 from {} — our label {} vs their {} lane head(s) [{}] (record last_received_osc {}, {} rows)", crate::fp(&peer_pubkey.key), chains.our_label().map(|l| hex::encode(&l[..4])).unwrap_or_else(|| "NONE".into()), theirs.len(), theirs.join(" "), record.last_received_osc, record.row_count);
                                                    }
                                                    reserve_jobs.push((ci, (fid, peer_pubkey.key), rows));
                                                } else if n_rows > record.row_count && self.core.lane_reserved_rows.iter().any(|(f, _)| *f == fid) {
                                                    crate::logf!("CHAT: peer device {} still {} row(s) behind at tip {} but every candidate row was already re-served once — a counting divergence, not a delivery hole; not re-serving", crate::fp(&peer_pubkey.key), n_rows - record.row_count, tip);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    // Rotated lanes flush AFTER the drain loop (the loop pins `checker` = &self.core.status_checker, so no &mut self method fits anywhere in this arm — same constraint the digest branch documents above).
                    rotated_flush.extend(rotated_fids);
                    // LOCKOUT gate: a locked device is still a fold member, so knows_device would happily honour its pong — presence, addresses, relay flags, all of it. Refuse the frame at the door instead; the lockout is precisely "stop listening".
                    if self.core.is_locked_device(&peer_pubkey.key) {
                        crate::logf!(
                            "Status: frame from LOCKED-OUT device {} — refused",
                            crate::fp(&peer_pubkey.key)
                        );
                        continue;
                    }
                    // §4.2 snapshot: taken per-update so verdicts drained earlier this pass are already reflected.
                    let our_device_pk = Some(our_device_pubkey);
                    let siblings = sibling_presence_snapshot(&self.core.contacts);
                    // Find matching contact and update status
                    let mut verdict_matched = false;
                    for contact in &mut self.core.contacts {
                        if contact.knows_device(&peer_pubkey.key) {
                            verdict_matched = true;
                            // REPORTED-STOLEN intake (device-trust-and-recovery.md): the pong's sealed tail names the peer fleet's locked devices, and ONE report from a trusted fold member suffices. The authorization lives at lock CREATION, not here: writing fleet.locked demands the handle at a fresh attest, so a stock-client thief can't mint a false report — and a locked device's stale fleet key can't even read current fstate, so its reportable set is frozen at empty. The key-extraction tier defeats any threshold anyway (it can plant a fresh fold member as a second voucher — the trust doc's own observation), so requiring two only stranded the commonest fleet: two devices, one stolen, one survivor. A reporter still never counts toward refusing itself. Monotonic and persisted.
                            // Only an opened pong tail testifies: Emma's 41 refuse/unrefuse flips (2026-10-21) were pings, timeouts and inbound chats whose empty report the un-refuse below read as "their locked set no longer names it".
                            let testimony = if contact.is_sibling { None } else { locked_reports.as_ref() };
                            if let Some(locked_reports) = testimony {
                                let mut refusals_moved = false;
                                for reported in locked_reports {
                                    let pair = (peer_pubkey.key, *reported);
                                    if !contact.locked_reports_seen.contains(&pair) {
                                        contact.locked_reports_seen.push(pair);
                                    }
                                    if contact.refused_devices.contains(reported) {
                                        continue;
                                    }
                                    let reporters = contact
                                        .locked_reports_seen
                                        .iter()
                                        .filter(|(rep, dev)| {
                                            dev == reported
                                                && rep != reported
                                                && !contact.refused_devices.contains(rep)
                                        })
                                        .map(|(rep, _)| *rep)
                                        .collect::<crate::linear_map::SortedSet<_>>();
                                    if !reporters.is_empty() {
                                        contact.refused_devices.push(*reported);
                                        changed!();
                                        crate::logf!("FRIEND-REFUSE: {} device {} refused — reported stolen by {} fleet device(s)", crate::fp(&contact.handle_proof), crate::fp(reported), reporters.len());
                                        refusals_moved = true;
                                    }
                                }
                                // UN-REFUSE — the reversal half the intake never had: an UNLOCK (handle-confirmed at a fresh attest, worker-authoritative) clears the peer fleet's fleet.locked, but a friend who ingested the report kept refusing FOREVER — the 2026-08-16 field wedge: a lock-test on one device left it permanently deaf at every friend (pings silently dropped, contact stuck offline) with no path back. This pong is the SAME trusted testimony channel the refusal arrived on, so its locked set is authoritative for THIS reporter now: its stale (reporter, device) pairs retract, and a refused device is kept only while a standing reporter remains. Crucially the report ledger is RAM-ONLY while refused_devices persists — a restart ORPHANS every refusal (zero recorded reporters; the first un-refuse shipped gated on pair-removal and never fired in the field, round-2 soak) — so an orphaned refusal yields to this pong's live word directly: trusted fold member, current locked set, device absent → restored. Thief-safe: a locked/refused device's own pongs are dropped at the door (knows_device is false for it), so retraction testimony can only come from ANOTHER trusted device of that fleet — exactly who an unlock speaks thru; and a still-locked device re-refuses on the next report-carrying pong.
                                contact.locked_reports_seen.retain(|(rep, dev)| {
                                    *rep != peer_pubkey.key || locked_reports.contains(dev)
                                });
                                let keep: Vec<[u8; 32]> = contact
                                    .refused_devices
                                    .iter()
                                    .copied()
                                    .filter(|dev| {
                                        let actively_reported = contact
                                            .locked_reports_seen
                                            .iter()
                                            .any(|(rep, d)| d == dev && rep != dev);
                                        actively_reported || locked_reports.contains(dev)
                                    })
                                    .collect();
                                if keep.len() != contact.refused_devices.len() {
                                    let dropped: Vec<[u8; 32]> = contact
                                        .refused_devices
                                        .iter()
                                        .copied()
                                        .filter(|d| !keep.contains(d))
                                        .collect();
                                    contact.refused_devices = keep;
                                    changed!();
                                    for dev in &dropped {
                                        crate::logf!("FRIEND-UNREFUSE: {} device {} restored — no standing reporter and {}'s current locked set doesn't name it (unlock propagated)", crate::fp(&contact.handle_proof), crate::fp(dev), crate::fp(&peer_pubkey.key));
                                    }
                                    refusals_moved = true;
                                }
                                // OFF THE UI THREAD (the UI thread makes no vault call): a snapshot persists on the worker, in order behind any earlier one.
                                // Emma 2026-10-21: this save sat 2.1 s and 2.3 s behind 256 KiB attachment commits inside the Online arm.
                                if refusals_moved {
                                    if let Some(storage) = self.core.storage.as_ref().cloned() {
                                        let snapshot = contact.clone();
                                        queue_job(&self.core.seal_job_tx, move || {
                                            if let Err(e) = crate::storage::contacts::save_contact(&snapshot, &storage) {
                                                crate::logf!("FRIEND-REFUSE: refusal persist failed: {}", e);
                                            }
                                        });
                                    }
                                }
                            }
                            // Party-id seam: sibling offers/tokens key on the device-derived pid, not the (shared) identity seed.
                            let our_handle_hash = if contact.is_sibling {
                                crate::crypto::clutch::sibling_party_id(&our_device_pubkey)
                            } else {
                                our_handle_hash
                            };
                            // Note: ceremony_id is now computed from offer_provenances, not ping provenances. Offer provenances are collected when ClutchOfferReceived messages arrive.

                            // Relay vs direct is the FIRST question a pong answers, and now it's answered from ground truth: a pong injected off the pipe carries the RELAY_ADDR sentinel because the pipe task already verified its authenticated relay envelope (peel_relay_envelope).
                            // A relayed pong proves the peer is reachable — but ONLY via the relay — so mark the link relay-only (→ lime-yellow) and DO NOT learn its address (storing 0.0.0.0:0 as an endpoint would poison direct sends, and a relayed pong carries no reachable address anyway). A direct pong clears the flag: a real UDP path always wins over the relay.
                            let via_relay = peer_addr == Some(crate::network::status::RELAY_ADDR);
                            // An UNSPECIFIED address (0.0.0.0 / ::) is never a reachable peer endpoint — it's the relay sentinel, OR a pong whose observed_addr echo is our own not-yet-learned reflexive (a sibling on a fresh device pongs back the 0.0.0.0 it saw). Adopting it as the contact's `ip` sends the next CLUTCH offer to 0.0.0.0 (a black hole), which is exactly why a freshly-paired sibling's weave never completes — the offer is fired at nowhere. Treat it like a relayed pong: proves liveness, carries no address to learn.
                            let addr_unspecified =
                                peer_addr.map_or(false, |a| a.ip().is_unspecified());
                            let learn_addr = !via_relay && !addr_unspecified;
                            // PER-DEVICE addressing: a DIRECT pong updates the SENDING device's endpoint (public/LAN split by source privacy), and only the ACTIVE device's pong may move the contact-level `ip`/`local_*` slot. A friend's other devices each keep their own endpoint — the old any-device-writes-the-one-slot rule made three-device fleets flip-flop the slot every cycle, which broke presence (pings chased the last ponger) AND cancelled mid-flight CLUTCH offer transfers ("address changed — cancelling"). First pong with no active device adopts the sender (bootstrap); inbound DATA (chat/CLUTCH) re-elects it (the device in their hand).
                            if let Some(addr) = peer_addr.filter(|_| learn_addr) {
                                let private = is_private_addr(&addr.ip());
                                {
                                    let ep = contact.endpoint_mut(&peer_pubkey.key);
                                    ep.note(addr, crate::types::contact::AddrSource::Heard);
                                }
                                if contact.active_device.is_none() {
                                    contact.active_device = Some(peer_pubkey.key);
                                }
                                if contact.active_device == Some(peer_pubkey.key) {
                                    if private {
                                        if let std::net::IpAddr::V4(v4) = addr.ip() {
                                            if contact.local_ip != Some(v4)
                                                || contact.local_port != Some(addr.port())
                                            {
                                                contact.local_ip = Some(v4);
                                                contact.local_port = Some(addr.port());
                                            }
                                        }
                                    } else if contact.ip != Some(addr) {
                                        crate::logf!("Status: Updated {} public IP from active-device pong: {} -> {}", crate::fp(&contact.handle_proof), format!("{:?}", contact.ip), addr);
                                        contact.ip = Some(addr);
                                    }
                                }
                            }
                            // Set the relay flag from THIS pong only when it's a positive report (is_online). A TIMEOUT flows thru this same arm with is_online=false and peer_addr=None — silence must not flip the flag either way; the last real pong's verdict stands until the next.
                            // A direct pong wins: if ANY device answered directly this cycle, the identity is direct (green). Relay-only when the only answer came over the pipe (yellow).
                            if is_online {
                                if via_relay {
                                    // Don't override a direct verdict already set this cycle by a sibling device's direct pong; only claim relay if we're not already known-direct-and-online.
                                    if !contact.is_online || contact.reached_via_relay {
                                        contact.reached_via_relay = true;
                                    }
                                } else {
                                    contact.reached_via_relay = false;
                                }
                            }

                            // FOLD-FRESHNESS TRIPWIRE: the sealed tail's ftip is the friend fleet's own chain-tip claim. Newer than our adopted fold ⇒ our device-set copy has rotted (their fresh sibling is invisible to us — the Jon incident) ⇒ throttled authoritative refetch, which adopts the new set and heals every knows_device gate in the same tick. Gates: friends only (sibling/self rows never carry an adopted fold — ungated this fires forever), folded-once (bootstrap belongs to the normal first fold), not superseded/ended (their ts never advances — an ungated compare would refetch every cooldown forever). Quiesces because adoption always lands fleet_members_ts = fetched tip, even when the member set is unchanged.
                            if let Some(ftip) = fleet_tip {
                                if is_online
                                    && !contact.is_sibling
                                    && contact.fleet_folded_once
                                    && !contact.identity_superseded
                                    // A contact marked ended whose own device still signs a tip is read again whatever the tip: the chain that verifies on the same genesis lifts the mark (protocol.rs), and one that does not leaves it.
                                    && (ftip > contact.fleet_members_ts || contact.identity_ended)
                                    && stale_fold_claims
                                        .get(&contact.handle_proof)
                                        .map_or(true, |pursued| ftip > *pursued)
                                {
                                    crate::logf!(
                                        "FLEET: {} pong claims chain tip {} > our adopted fold {} (via device {}) — fold stale, refetching",
                                        crate::fp(&contact.handle_proof),
                                        ftip,
                                        contact.fleet_members_ts,
                                        crate::fp(&peer_pubkey.key)
                                    );
                                    stale_fold_hps.push((contact.handle_proof, ftip));
                                }
                            }
                            // Per-device About off the sealed tail — SIBLINGS ONLY, both directions (Nick's disclosure ruling 2026-08-31): we don't say it to friends, and we don't ADOPT it from a non-sibling either — a modified friend client volunteering an abt field changes nothing here.
                            if let Some(a) = about.as_ref().filter(|_| contact.is_sibling) {
                                if contact.device_about.as_deref() != Some(a.as_str()) {
                                    contact.device_about = Some(a.clone());
                                    changed!();
                                }
                            }
                            // PROFILE RECORDS first (FLOWS.md "Profile" P1): each is checked against this contact's identity and fold, and only one newer than the copy held moves the shown name or pin; an older or replayed copy changes nothing.
                            // Our own fields reach a sibling row thru the fleet settings, never a pong.
                            if !contact.is_sibling {
                                for rec in profile_records.iter().cloned() {
                                    let (field, rev) = (rec.field, rec.rev);
                                    if contact.offer_profile_record(rec) {
                                        crate::logf!("CONTACT: {} profile {} record adopted (revision {}, via device {})", crate::fp(&contact.handle_proof), field.label(), rev, crate::fp(&peer_pubkey.key));
                                        changed!();
                                    }
                                }
                            }
                            // MIGRATION-EXPIRES: 2027-02-01 — the bare name and pin from a build that sends no records, taken only while no record is held for the field; delete once every build in the field signs its profile.
                            // Always-granted name slot off the pong: adopt the friend's chosen display name. Persisted below via the state-save the name-change marks.
                            if let Some(name) = display_name.as_ref().filter(|_| !contact.holds_record(fgtw::profile::Field::Name)) {
                                if !contact.is_sibling && contact.published_name != *name {
                                    crate::logf!(
                                        "CONTACT: {} published name {} -> {}",
                                        crate::fp(&contact.handle_proof),
                                        format!("{:?}", contact.published_name),
                                        format!("{:?}", name)
                                    );
                                    contact.published_name = name.clone();
                                    contact.published_name_dirty = true;
                                    // Roster LWW clock: the published name is a synced identity field as of PRST4 — same rule as the pin adoption below.
                                    contact.roster_updated = vsf::eagle_time_oscillations();
                                    changed!();
                                }
                            }
                            // Always-granted AVATAR slot off the pong: adopt the friend's avatar pin (random key ‖ lookup). This is the ONLY way a friend learns the pin — it's never handle-derivable — so it arrives here, gated by the pong only answering authenticated contacts. A new/changed pin marks the contact for a fresh avatar fetch.
                            if let Some(pin) = avatar_pin.as_ref().filter(|_| !contact.holds_record(fgtw::profile::Field::AvatarPin)) {
                                if !contact.is_sibling && contact.avatar_pin != *pin {
                                    crate::logf!(
                                        "CONTACT: {} avatar pin adopted",
                                        crate::fp(&contact.handle_proof)
                                    );
                                    contact.avatar_pin = *pin;
                                    contact.avatar_pin_dirty = true;
                                    // Roster LWW clock: the pin is a synced identity field, so this adoption must win the merge on every sibling (the post-drain sweep pushes the roster).
                                    contact.roster_updated = vsf::eagle_time_oscillations();
                                    changed!();
                                }
                            }
                            // BRAID CAPABILITY (2026-09-27): this device's sealed tail said which braid it weaves — recorded per device for the ceremony's claim (Contact::braid_claimable).
                            if let Some(b) = braid {
                                contact.endpoint_mut(&peer_pubkey.key).braid = b;
                            }
                            // Per-device liveness: this pong/timeout is about the pinged DEVICE. The contact-level ring shows the IDENTITY reachable = any device online.
                            {
                                let ep = contact.endpoint_mut(&peer_pubkey.key);
                                ep.online = is_online;
                            }
                            // §4.2 takeover boot-race fix: a VERDICT landed for this contact — pong (is_online=true) or 3-consecutive-timeout (false, same arm). Until this is set, "owner absent" means nothing and takeover stays parked.
                            if contact.is_sibling && (!contact.presence_probed || contact.is_online != is_online) {
                                owner_edge = true;
                            }
                            contact.presence_probed = true;
                            // Reachability clock: only the POSITIVE report counts (a TIMEOUT arrives thru this same arm with is_online=false — silence is exactly what the clock measures).
                            if is_online {
                                contact.last_heard = Some(std::time::Instant::now());
                                // A pong is not speech: resetting the backoff here made every answer schedule the next ping a minute out, so a friend who answers was polled every minute forever (Nick 2026-11-07, "no timer unless proof").
                                // Real traffic still collapses it (a row landing, a gap, opening the conversation), and the backoff otherwise doubles to its hour.
                            }
                            let identity_online = is_online || contact.any_device_online();
                            // True only on the offline→online EDGE, not every online ping/chat. Retransmit-of-pending (below) keys off this — without the edge gate it re-fired on every received chat (now that a chat marks the sender online), resending all pending messages in a storm.
                            let came_online = identity_online && !contact.is_online;
                            if contact.is_online != identity_online {
                                contact.is_online = identity_online;
                                if !ring_carries_presence {
                                    changed!();
                                }
                                crate::logf!(
                                    "Status: {} is now {} (device {} {})",
                                    crate::fp(&contact.handle_proof),
                                    if identity_online { "ONLINE" } else { "offline" },
                                    hex::encode(&peer_pubkey.key[..4]),
                                    if is_online { "up" } else { "down" }
                                );
                            }
                            // Every return of a contact who has not added us back is a fresh chance for our knock: the one sent this session may have hit a closed pipe (2026-10-29: the MacBook's knock reached Josh's app mid-restart and was never sent again).
                            if came_online && !contact.consent_mutual && !contact.is_sibling {
                                contact.knocked_session = false;
                            }
                            if came_online && !contact.is_sibling {
                                reoffer_after.push(contact.id);
                            }
                            // This DEVICE answers: its express relay leg is tried again (crate::wave::express_park). Per device, not on the identity's online edge: a friend's phone kept the identity online while their parked desktop pong went unnoticed (review 2026-12-02).
                            if is_online {
                                crate::wave::express_unpark(&peer_pubkey.key);
                            }
                            if is_online && !contact.fleet_folded_once && !contact.is_sibling && !fold_unanswered.contains(&contact.handle_proof) {
                                fold_unanswered.push(contact.handle_proof);
                            }
                            // A sibling coming online is the fleet-history catch-up trigger: it may hold conversation rows written while we were apart. Deferred — the sweep needs &mut contacts. Also the heal edge: re-announce our STORED attention/claim so the reconnecting sibling sheds any stale holder beliefs.
                            if is_online && contact.is_sibling {
                                reachable_after.push(peer_pubkey.key);
                            }
                            if came_online {
                                addr_edge = true;
                            }
                            if came_online && contact.is_sibling {
                                fleet_sweep_due = true;
                                // Our state goes to it the moment it is back: it does the same to us, and the two converge without the slot.
                                fstate_to_siblings_after.push(peer_pubkey.key);
                                heal_due = true;
                            }
                            // Presence VOIDS a dead holder's clearer claim (the design's crash/sleep coverage, no timers): the 3-strike offline verdict for the claim-holding device clears the claim, so the next friend message dings somewhere instead of being suppressed by a ghost. DROP-SWEEP (b): rows we suppressed under the now-dead claim are orphaned — chirp them (deferred).
                            if !is_online {
                                wave_devices_offline.push(peer_pubkey.key);
                                if let Some((tok, d, cosc)) = self.core.fleet_focus_claim {
                                    if d == peer_pubkey.key {
                                        self.core.fleet_focus_claim = None;
                                        crate::logf!(
                                            "FOCUS: clearer {} went offline — claim voided",
                                            crate::fp(&peer_pubkey.key)
                                        );
                                        claim_sweeps.push((tok, cosc));
                                    }
                                }
                                // The dead device can't hold the ball either — back to bootstrap until the human's next input somewhere.
                                if self
                                    .core
                                    .fleet_attention
                                    .map_or(false, |(d, _)| d == peer_pubkey.key)
                                {
                                    attn_void = Some(peer_pubkey.key);
                                }
                            }
                            // Bootstrap un-deadlock (docs/lifecycle.md aftermath, observed): a roster-merged contact starts with ONE bootstrap device (public_identity) as its ping target — if THAT device is asleep, pings chase a corpse forever while the friend's live devices sit in the fold. On the offline edge, rotate the ACTIVE device to the next fleet member with a known endpoint and retarget the contact-level address; the sweep pings it next cycle (round-robin until one answers — a pong or inbound DATA re-elects the real active device).
                            if !identity_online && !is_online {
                                // No elected active device yet means the first-met one is the implicit active (Emma 2026-10-21 logged an empty name for it).
                                let cur = contact.active_device.or_else(|| contact.device_key());
                                // Fleet-locked devices are never rotation candidates: the 2026-09-02 battery log flapped 114× between the two powered-on-but-locked ghosts (their endpoints re-entered via phonebook adoption, now also gated) — every flap re-aimed pings + relay sends at hardware the fleet already refused.
                                let next = contact
                                    .device_endpoints
                                    .iter()
                                    .filter(|ep| {
                                        Some(ep.pubkey) != cur
                                            // Never rotate onto the device whose timeout this is.
                                            && ep.pubkey != peer_pubkey.key
                                            && (ep.public().is_some() || ep.lan().is_some())
                                            && !locked_device_set.contains(&ep.pubkey)
                                    })
                                    .map(|ep| (ep.pubkey, ep.public(), ep.lan()))
                                    .next();
                                if let Some((pk, public, lan)) = next {
                                    crate::logf!("Status: active device {} unreachable — rotating to fleet member {}", hex::encode(&cur.unwrap_or(peer_pubkey.key)[..4]), hex::encode(&pk[..4]));
                                    contact.active_device = Some(pk);
                                    if let Some(addr) = public {
                                        contact.ip = Some(addr);
                                    }
                                    if let Some(addr) = lan {
                                        if let std::net::IpAddr::V4(v4) = addr.ip() {
                                            contact.local_ip = Some(v4);
                                            contact.local_port = Some(addr.port());
                                        }
                                    }
                                    changed!();
                                }
                            }

                            // Deadlock recovery: a queued KEM with no offer means their offer never arrived (lost in transit — their KEM landed but the larger offer transfer didn't). We can't derive ceremony_id or complete our slot without it, and there's no timeout on the queue, so this hangs Pending forever (only a restart, which forces a fresh offer exchange, recovers it). Self-heal: when we see a still-queued KEM on a pong AND we've already sent our offer (so we're genuinely stuck, not mid-initial-exchange), reset clutch_offer_sent so the offer-send block below re-fires this pong — our re-sent offer prompts them to re-send theirs (the same path a restart takes). Pong cadence rate-limits the re-request to one per pong. Only the "their offer was lost" case is recoverable here; if a peer genuinely never sends an offer, nothing we do fixes it.
                            if is_online
                                && contact.clutch_state == ClutchState::Pending
                                && contact.clutch_pending_kem.is_some()
                                && contact.clutch_offer_sent
                                // Their offer really IS missing (both slots hold one otherwise): a queued KEM next to a present offer is only a duplicate parked behind an in-flight decap, and re-sending on every pong for it was a 570 KB offer storm (field 2026-09-28: Emma re-sent 65 times in two seconds).
                                && contact.clutch_slots.iter().filter(|s| s.offer.is_some()).count() < 2
                                && !contact.clutch_ceremony_in_progress
                                && !ceremony_parked_by(contact, our_device_pk, &siblings)
                            {
                                crate::logf!("CLUTCH: still waiting for offer from {} (their KEM is queued) — re-requesting by re-sending our offer", crate::fp(&contact.handle_proof));
                                contact.clutch_offer_sent = false;
                            }

                            // THE CONSENT GATE at the wire (2026-08-25): no offer — no key material at all — leaves toward a contact who hasn't added us back. The knock travels instead, fired post-drain (the presence edge is the once-per-session re-knock trigger).
                            if is_online
                                && !contact.consent_mutual
                                && !contact.is_sibling
                                && !contact.knocked_session
                            {
                                knock_after.push(contact.id.clone());
                            }
                            // Send full offer when contact comes online and keys are ready Keys are pre-generated in background when contact is added Slot-based: send if Pending, have keypairs, haven't sent yet Note: ceremony_id is now computed AFTER offers are exchanged
                            if is_online
                                && contact.consent_mutual
                                && contact.clutch_state == ClutchState::Pending
                                && !contact.clutch_offer_sent
                                && !ceremony_parked_by(contact, our_device_pk, &siblings)
                            {
                                if let Some(ref keypairs) = contact.clutch_our_keypairs {
                                    use crate::network::fgtw::protocol::build_clutch_offer_vsf;
                                    use crate::network::status::ClutchOfferRequest;

                                    let payload =
                                        clutch::ClutchOfferPayload::from_keypairs(keypairs);

                                    // This is the send that a RELAYED pong triggers — and a relayed pong never sets `contact.ip`, so gating on it here meant the exact peer whose liveness the relay just proved could never receive our offer. The RELAY sentinel + relay_to fan-out is the delivery path that pong itself arrived on.
                                    {
                                        let ip = contact
                                            .ip
                                            .unwrap_or(crate::network::status::RELAY_ADDR);
                                        // Build VSF and capture our offer_provenance
                                        let conversation_token =
                                            clutch::derive_conversation_token(&[
                                                our_handle_hash,
                                                contact.handle_hash,
                                            ]);
                                        match build_clutch_offer_vsf(
                                            &conversation_token,
                                            &payload,
                                            self.core.device_keypair
                                                .as_ref()
                                                .expect("device_keypair set in init")
                                                .public
                                                .as_bytes(),
                                            self.core.device_keypair
                                                .as_ref()
                                                .expect("device_keypair set in init")
                                                .secret
                                                .as_bytes(),
                                            contact
                                                .clutch_round_started
                                                .unwrap_or_else(vsf::eagle_time_oscillations),
                                        ) {
                                            Ok((vsf_bytes, our_offer_provenance)) => {
                                                crate::logf!(
                                                    "CLUTCH: Sending full offer to {} (prov={}...)",
                                                    crate::fp(&contact.handle_proof),
                                                    hex::encode(&our_offer_provenance[..4])
                                                );

                                                // Store our offer provenance (for ceremony_id derivation)
                                                if !contact
                                                    .offer_provenances
                                                    .contains(&our_offer_provenance)
                                                {
                                                    contact
                                                        .offer_provenances
                                                        .push(our_offer_provenance);
                                                }

                                                // Persist provenance immediately
                                                if let Some(storage) = self.core.storage.as_ref() {
                                                    if let Err(e) =
                                                        crate::storage::contacts::save_clutch_slots(
                                                            &contact.clutch_slots,
                                                            &contact.offer_provenances,
                                                            contact.ceremony_id,
                                                            &contact.handle_hash,
                                                            storage,
                                                        )
                                                    {
                                                        crate::logf!("Failed to persist CLUTCH provenance: {}", e);
                                                    }
                                                }

                                                let (primary, alt) =
                                                    contact.race_addrs().unwrap_or((ip, None));
                                                checker.send_offer(ClutchOfferRequest {
                                                    peer_addr: primary,
                                                    alt_addr: alt,
                                                    vsf_bytes,
                                                    recipient_pubkey: contact.device_key().unwrap_or_default(), // unreachable-zero: this arm answers a frame-verified peer; Option-izing the request API is the follow-up
                                                    relay_to: contact.relay_device_list(),
                                                });
                                                contact.clutch_offer_sent = true;
                                                changed!();
                                            }
                                            Err(e) => {
                                                crate::logf!(
                                                    "CLUTCH: Failed to build offer VSF: {}",
                                                    e
                                                );
                                            }
                                        }
                                    }
                                }
                            }

                            // Queue retransmit of pending messages only on the offline→online EDGE (not every online update) — otherwise every received chat would re-trigger a full pending resend.
                            if came_online {
                                if let (Some(fid), Some((primary, alt))) =
                                    (contact.friendship_id, contact.race_addrs())
                                {
                                    // Look up sync record for this friendship's conversation_token
                                    let last_received = if let Some((_, chains)) =
                                        self.core.friendship_chains.iter().find(|(id, _)| *id == fid)
                                    {
                                        sync_records
                                            .iter()
                                            .find(|r| {
                                                r.conversation_token == chains.conversation_token
                                            })
                                            .map(|r| r.last_received_osc)
                                    } else {
                                        None
                                    };
                                    retransmit_requests.push((
                                        fid,
                                        primary,
                                        alt,
                                        contact.display_name(),
                                        contact.device_key().unwrap_or_default(), // unreachable-zero: retransmit targets a woven friend
                                        last_received,
                                    ));
                                }
                            }
                            // NO `break` here (field 2026-09-18, Nick: "Leafy Sea Dragon from Leviathan shows offline but the other way is not").
                            // Two rows know every OWN device: the self row (its fleet fold lists the whole fleet) and that device's sibling row.
                            // The first match used to end the loop, so whichever row sat first in `contacts` absorbed the verdict and the other never heard it — the Mac's sibling row stayed `is_online false` for the whole session while the self row logged "device fe46a74b up", and the Fleet page painted the Mac grey.
                            // Which row came first was load order, so the Pixel worked and the Mac did not.
                            // Every row that knows the device carries its verdict; the per-row side effects (endpoint, edge flags, retransmit) are keyed by that row and are meant to fire once per row.
                        }
                    }
                    // BREADCRUMB (the other silent drop): a signature-verified presence verdict whose device matches NO contact — today this fell off the loop with zero trace. Session-deduped; bounded because only sig-verified devices reach this arm.
                    if !verdict_matched && !self.core.unknown_verdict_logged.contains(&peer_pubkey.key) {
                        if self.core.unknown_verdict_logged.len() >= 64 {
                            self.core.unknown_verdict_logged.clear();
                        }
                        self.core.unknown_verdict_logged.insert(peer_pubkey.key);
                        crate::logf!("Status: presence verdict from device {} matched no contact (their fold ahead of ours, or a departed device) — dropped", crate::fp(&peer_pubkey.key));
                    }
                }
                // NOTE: ClutchOffer, ClutchInit, ClutchResponse, ClutchComplete handlers REMOVED Full 8-primitive CLUTCH uses ClutchOfferReceived and ClutchKemResponseReceived which are handled above (via TCP/PT transport).
                StatusUpdate::ChatMessage {
                    conversation_token,
                    lane,
                    prev_msg_hp,
                    ciphertext,
                    timestamp,
                    sender_addr,
                    sender_pubkey,
                    era,
                    raw,
                    relayed_by,
                } => {
                    if let Some(id) = self.core.rows_pending_for_token(&conversation_token) {
                        rows_held.push((id, StatusUpdate::ChatMessage { conversation_token, lane, prev_msg_hp, ciphertext, timestamp, sender_addr, sender_pubkey, era, raw, relayed_by }));
                        continue;
                    }
                    // Get our handle_hash for chain lookups
                    let our_handle_hash = match self.core.own_party_id()
                    {
                        // PARTY ID: the friendship chain + slots are keyed on party ids (from_clutch + send both use our_party_id); matching on the raw seed here dropped every incoming message/probe as "not a participant" and hung the weave.
                        Some(h) => h,
                        None => {
                            crate::log("CHAT: No user_identity_seed - cannot decrypt");
                            continue;
                        }
                    };
                    // Sibling pid candidate, resolved BEFORE the chains borrow (a &self method call inside would conflict). Sibling chains carry the device-derived pid as our participant, not the identity seed.
                    let our_sibling_pid = self.core.our_sibling_pid();

                    // Find friendship by conversation_token
                    let chains_result = self
                        .core
                        .friendship_chains
                        .iter_mut()
                        .find(|(_, c)| c.conversation_token == conversation_token);

                    if let Some((fid_ref, chains)) = chains_result {
                        // Party-id seam: our participant id is the identity PARTY id (friends) or the sibling pid (siblings) — whichever the chain actually holds. (The raw seed is never a chain participant post-pin-set.) The UNSHADOWED identity pid survives for the conversation resolution below.
                        let identity_hh = our_handle_hash;
                        // A GROUP's membership is its roster, never the chains' participant list: a joiner's chains were built from the invitation's snapshot, which does not name the joiner, so every group frame to a joiner was dropped here (Brittany 2026-10-25: "some photons don't get thru to all parties").
                        // Holding the group's keys IS membership for reading: our own standing reaches our roster only in the sponsor's records, which arrive as exactly these frames.
                        let standing_here = chains.molecule && !chains.awaiting_root();
                        let our_handle_hash = if standing_here || chains.participants().contains(&our_handle_hash) {
                            our_handle_hash
                        } else if let Some(pid) =
                            our_sibling_pid.filter(|p| chains.participants().contains(p))
                        {
                            pid
                        } else {
                            crate::log("CHAT: we are not a participant in these chains");
                            continue;
                        };
                        // For 2-party chats, infer sender as the "other" participant. A GROUP frame (docs/molecules.md §2) has no "other": the sender is whichever STANDING member's folded devices include the signer — v1 resolves thru the Contact fold (field-test members are mutual friends); the MoleculePeer fold for never-friended members layers in with eras. Post-decrypt attribution (pkg.molecule.from) must agree with this resolution or the row is refused there.
                        // A GROUP's sender is a MEMBER (molecules::group_member_of): a friend's contact, or a member we never friended, by their folded devices — `group_ci` is the contact when there is one.
                        // ONE ATTRIBUTION at any size (molecules::member_by_device): the member whose device signed — a pair's other participant, a roster conversation's standing member by their fold.
                        let (from_handle_hash, group_ci) = match super::molecules::member_by_device(&self.core.contacts, &self.core.molecule_peers, &self.core.molecule_rosters, chains, &our_handle_hash, &sender_pubkey.key) {
                            Some(m) => m,
                            None if chains.molecule => {
                                let gid = crate::types::molecule::MoleculeId(*fid_ref.as_bytes());
                                    // HELD, not dropped (Emma's phone 2026-10-25): the newest member's records reach each device by its own path, and a frame that beat them here was lost for good once another of that member's devices ACKed it for them.
                                    crate::logf!("MOLECULE: held frame — signer {}... is no standing member's device of {} yet; replayed when its roster advances", hex::encode(&sender_pubkey.key[..8]), hex::encode(&fid_ref.as_bytes()[..4]));
                                    molecule_held.push((gid, StatusUpdate::ChatMessage { conversation_token, lane, prev_msg_hp, ciphertext: ciphertext.clone(), timestamp, sender_addr, sender_pubkey: sender_pubkey.clone(), era, raw: raw.clone(), relayed_by }));
                                continue;
                            }
                            None => {
                                crate::log("CHAT: Could not determine sender (not a 2-party chat or we're not a participant)");
                                continue;
                            }
                        };

                        // Materialize the SENDER'S LANE from root ‖ label (docs/lanes.md): any device holding the root decrypts any lane — receive-anywhere, no fold lookup, no trial decryption. A blob without a root predates lanes: the flag-day re-clutch is already sweeping it.
                        // ERA ROUTING (2026-09-08): a known label routes by label; an unknown label materializes under the era the frame's tag names. A tag matching nothing we hold is a stale or unknown era — dropped here, BEFORE decrypt, never counted as fork evidence. No tag = a pre-era peer = current era, garbage still to the fork detector as before.
                        let mut slot = match chains.era_slot_for_label(&lane).or_else(|| chains.era_slot_for_tag(era)) {
                            Some(s) => s,
                            None => {
                                let ours = chains.era_tag().map(|t| format!("{t:08x}")).unwrap_or_else(|| "none".into());
                                let ret = chains.retired_era().map(|r| format!("{:08x}", r.tag)).unwrap_or_else(|| "none".into());
                                let pen = chains.pending_era().map(|p| format!("{:08x}", p.tag)).unwrap_or_else(|| "none".into());
                                crate::logf!("CHAT: frame tagged era {:08x} from {} — ours {}, retired {}, pending {} — dropped (stale/unknown era, not fork evidence)", era.unwrap_or(0), crate::fp(&sender_pubkey.key), ours, ret, pen);
                                // AN UNKNOWN ERA IS AN OBSERVATION (2026-11-13, Brittany's era split: 154 of her frames were dropped here over a day while the heal waited on a pong advert that never changed).
                                // The friend's own device writing on an era we do not hold goes to the era-mismatch heal, once per new tag; the post-loop checks the signer is the friend's device and the heal decides who acts.
                                let from_our_fleet = self.core.contacts.iter().any(|c| c.is_sibling && c.knows_device(&sender_pubkey.key));
                                if let Some(t) = era.filter(|_| !chains.molecule && !from_our_fleet) {
                                    if self.core.era_unknown_frames.insert((*fid_ref, t)) {
                                        era_heals_after.push((*fid_ref, sender_pubkey.key, t));
                                    }
                                }
                                // A GROUP frame on an era we do not hold (docs/molecules.md §10.1 Catching up): the wrap for this device is still in flight or re-serve — say so in the header until it lands.
                                // HELD, not dropped (Brittany 2026-10-25: a member's era-2 frame beat its wrap by 50 ms and waited out a retransmit): the era installing replays it.
                                if chains.molecule {
                                    let gid = crate::types::molecule::MoleculeId(*fid_ref.as_bytes());
                                    catching_up.push(gid);
                                    molecule_held.push((gid, StatusUpdate::ChatMessage { conversation_token, lane, prev_msg_hp, ciphertext: ciphertext.clone(), timestamp, sender_addr, sender_pubkey: sender_pubkey.clone(), era, raw: raw.clone(), relayed_by }));
                                }
                                continue;
                            }
                        };
                        // A MINTER whose own wraps for the pending era are still queued must not cut over yet (Emma 2026-10-24: a joiner's first frame on era 3 cut her over 0.8 s after the mint, the queued wraps then went out under era 3, and every member still on era 2 was stranded). The frame still opens on the pending era's lane; the cutover waits for the wraps to leave on the era they come from.
                        let own_wraps_queued = chains.molecule
                            && self.core.pending_molecule_posts.iter().any(|p| p.gid.0 == *fid_ref.as_bytes() && p.signal == crate::types::molecule::MoleculeSignal::Wrap);
                        if slot == crate::types::friendship::EraSlot::Pending && !own_wraps_queued {
                            // The peer's first frame on the era we hold as pending IS the cutover edge (two-phase, edge-gated). Undelivered rows re-serve on the fresh lane via the deferred flush.
                            if let Some((old_tag, new_tag, retired_pendings)) = chains.cut_over_to_pending() {
                                super::card::owe();
                                crate::logf!("ERA: cut over {:08x} → {:08x} on the peer's first frame — {} pending(s) re-serve on the fresh lane", old_tag, new_tag, retired_pendings);
                                rotated_flush.push(*fid_ref);
                                // The pending era IS the current one now: the frame that cut it over opens there (Emma and Brittany 2026-10-25: every member's first frame on a new era looked for a pending slot the cutover had just emptied, was dropped as pre-lane, and waited out a retransmit).
                                slot = crate::types::friendship::EraSlot::Current;
                            }
                        }
                        if chains.molecule && slot == crate::types::friendship::EraSlot::Retired {
                            molecule_stragglers.push((*fid_ref, from_handle_hash));
                        }
                        if chains.molecule {
                            molecule_current_from.push((crate::types::molecule::MoleculeId(*fid_ref.as_bytes()), sender_pubkey.key, timestamp));
                        }
                        if chains.ensure_lane_era(&lane, slot).is_none() {
                            crate::log("CHAT: frame for pre-lane chains (no root) — dropped; re-clutch re-mints");
                            continue;
                        }
                        if chains.molecule {
                            group_frames_after.push(super::molecules::GroupFrame { gid: crate::types::molecule::MoleculeId(*fid_ref.as_bytes()), lane, ts: timestamp, author_device: sender_pubkey.key, era, raw: raw.clone() });
                        }

                        // The sender's contact: a pair's peer always has one; a group member has one only if we friended them (group_ci), and the group path below runs without it.
                        let contact_idx: Option<usize> = match group_ci {
                            Some(ci) => Some(ci),
                            None if chains.molecule => None,
                            None => {
                                crate::logf!("CHAT: Contact not found for handle_hash {}...", hex::encode(&from_handle_hash[..8]));
                                continue;
                            }
                        };
                        // Where an ACK for this frame goes, any size (molecules::ack_target): the very device that signed it, every device of the member on the relay.
                        let (ack_dev, member_relay) = super::molecules::ack_target(&self.core.contacts, &self.core.molecule_peers, &from_handle_hash, contact_idx, &sender_pubkey.key);
                        let ack_target: Option<([u8; 32], Vec<[u8; 32]>)> = Some((ack_dev, member_relay.clone()));

                        // KNOWN∧NOT-REFUSED, the same gate ChainSyncReceived applies (knows_device already excludes refused_devices; locked_out is the sibling case). The RX worker proved only "some contact knows this signing key"; here we prove the signer is a current device of THIS conversation's peer and not one the fold has refused or the fleet has locked — so a stolen/refused device cannot inject frames that drive the fork detectors.
                        // Capability latch: a tagged frame proves the peer runs an era-aware build. Only then may the in-band ratchet (a later stage) be initiated toward them.
                        if let Some(ci) = contact_idx.filter(|&ci| era.is_some() && !self.core.contacts[ci].peer_era_capable) {
                            self.core.contacts[ci].peer_era_capable = true;
                            crate::logf!("ERA: {} is era-capable (first tagged frame)", crate::fp(&self.core.contacts[ci].handle_proof));
                            if let Some(storage) = self.core.storage.as_ref() {
                                crate::log_err!(crate::storage::contacts::save_contact(&self.core.contacts[ci], storage), "save a contact's era capability");
                            }
                        }
                        // A group member who is no contact passed this gate in group_member_of (a standing member's folded device).
                        if contact_idx.is_some_and(|ci| !self.core.contacts[ci].knows_device(&sender_pubkey.key) || self.core.contacts[ci].locked_out) {
                            crate::logf!("CHAT: dropped frame from {} — signer {}... is not a trusted device of this conversation (refused/locked/unfolded)", crate::fp(&from_handle_hash), hex::encode(&sender_pubkey.key[..8]));
                            continue;
                        }

                        // The conversation this frame lands in — resolved THRU THE CONTACT (see the braid drain's SHADOW SEAM note: chains-derived resolution minted an unpersisted shadow object when the chains carry a stale-era participant set). Field-precise (`chains` pins `friendship_chains` for this whole block, so no &mut self method fits here). A GROUP resolves by its stable id — no derivation, no shadow seam possible.
                        let conv_pos = if chains.molecule {
                            match self.core.conversations.iter().position(|v| v.id().as_bytes() == fid_ref.as_bytes()) {
                                Some(p) => p,
                                None => {
                                    let gid = crate::types::molecule::MoleculeId(*fid_ref.as_bytes());
                                    self.core.conversations.push(crate::types::Conversation::new_molecule(gid, chains.participants().iter().copied()));
                                    self.core.conversations.len() - 1
                                }
                            }
                        } else if chains.bond {
                            // A BOND's frame is checked against the bond's hidden conversation, where commit lands it — the duplicate check and the stored re-ACK used to read the PAIR conversation, so a bond row was never seen as a duplicate and its re-ACK never found.
                            match self.core.conversations.iter().position(|v| v.id() == *fid_ref) {
                                Some(p) => p,
                                None => {
                                    self.core.conversations.push(crate::types::Conversation::new_bond(crate::types::friendship::BondId(fid_ref.0), chains.participants().iter().copied()));
                                    self.core.conversations.len() - 1
                                }
                            }
                        } else {
                            // A pair always resolved its contact above.
                            let Some(ci) = contact_idx else { continue };
                            let conv_our_pid = if self.core.contacts[ci].is_sibling {
                                match our_sibling_pid {
                                    Some(p) => p,
                                    None => continue,
                                }
                            } else {
                                identity_hh
                            };
                            let derived = self.core.contacts[ci].conversation(&conv_our_pid);
                            let chains_id = crate::types::Conversation::new(
                                chains.participants().iter().copied(),
                            )
                            .id();
                            if chains_id != derived.id() {
                                crate::logf!("CHAT: SHADOW SEAM — chains derive conversation {} but the contact derives {}; rows land in the contact's (the chains carry a stale-era participant set)", hex::encode(&chains_id.as_bytes()[..4]), hex::encode(&derived.id().as_bytes()[..4]));
                            }
                            match self
                                .core
                                .conversations
                                .iter()
                                .position(|v| v.id() == derived.id())
                            {
                                Some(p) => p,
                                None => {
                                    self.core.conversations.push(derived);
                                    self.core.conversations.len() - 1
                                }
                            }
                        };

                        // Deduplication: we've already processed this exact message (UDP duplicate, or — the important case — the sender RETRANSMITTED because our ACK was lost). Don't re-process (that would double-advance), but DO re-send the ACK if this is the most recently acked message, so the lost-ACK case heals instead of the sender retrying until it gives up and its chain stays frozen.
                        // DURABLE second gate: is_duplicate lives inside the chain object, and a ceremony reset / braid-in mints a FRESH chain with last_received_times = None — so a frame arriving again post-reset (direct + relay dual-path, or an inbox-drain replay) sailed past it and was processed against the wrong chain state, forking the pair (the 2026-07-23 sibling desync). The rarangi row store keys on the same eagle_time, persists, and survives every chain reset — a stored inbound row at this timestamp means this exact frame was already processed, whatever the in-memory chain thinks.
                        // RECOVERED rows are excluded from the gate: a friend-attested backfill row was never chain-processed and carries no ack_hash, so treating it as "already processed" deadlocked the sender — recovery raced live delivery and the sender's retransmits were skipped un-ACKably forever while their chain waited (2026-07-24). The wire frame must process normally; insert_message_sorted upgrades the recovered row in place.
                        let row_dup = self.core.conversations[conv_pos]
                            .messages
                            .iter()
                            .any(|m| !m.is_outgoing && !m.recovered && m.timestamp == timestamp);
                        // TIMESTAMPS ARE NOT THE CHAIN: held messages carry composition-time stamps that can sit DAYS behind the lane's last-received time, and the timestamp verdict skipped them un-decrypted and un-ACKably — while every frame behind them gap-buffered forever (the stuck-grey four + the eternal gap, 2026-08-07). A frame whose prev links to our EXPECTED position is by definition the next message, never a duplicate; a true retransmit of a processed frame carries an older prev and still lands here.
                        let is_expected_next =
                            chains.verify_chain_link(&lane, &prev_msg_hp).is_ok();
                        if (chains.is_duplicate(&lane, timestamp) || row_dup) && !is_expected_next {
                            // Re-ACK from the stored message, looked up by its eagle_time. Unlike the old single-slot last_acked (which only remembered the MOST RECENT ack and so dropped any earlier duplicate → permanent sender stall), every received message persists its own ack_hash, so ANY duplicate self-heals a lost ACK.
                            let stored = self.core.conversations[conv_pos]
                                .messages
                                .iter()
                                .find(|m| !m.is_outgoing && m.timestamp == timestamp)
                                .and_then(|m| m.ack_hash)
                                .and_then(|ack| ack_target.as_ref().map(|(k, _)| (ack, *k)));
                            if let Some((ph, recipient_pubkey)) = stored {
                                if let Some(ref checker) = self.core.status_checker {
                                    // The ACK ALWAYS rides the relay alongside any direct leg. Gating on the sentinel missed the case that actually lagged in the field: a message received DIRECT whose reverse direction is dead — the direct ACK vanished, the sender retransmitted, and only the duplicate's re-ACK (relayed) landed. Acks are tiny and idempotent, so the duplicate delivery is free.
                                    let relay_to = ack_target.as_ref().map(|(_, r)| r.clone()).unwrap_or_default();
                                    checker.send_ack(AckRequest {
                                        peer_addr: sender_addr,
                                        recipient_pubkey,
                                        conversation_token,
                                        acked_eagle_time: timestamp,
                                        plaintext_hash: ph,
                                        relay_to,
                                    });
                                    crate::logf!("CHAT: Re-ACKed duplicate from {} (eagle_time {}) — our earlier ACK was likely lost", crate::fp(&from_handle_hash), timestamp);
                                }
                            } else if let Some((content_hash, recipient_pubkey)) = self.core.conversations[conv_pos]
                                .messages
                                .iter()
                                .find(|m| !m.is_outgoing && m.timestamp == timestamp)
                                .map(|m| *blake3::hash(m.content.as_bytes()).as_bytes())
                                .and_then(|h| ack_target.as_ref().map(|(k, _)| (h, *k)))
                            {
                                // We HOLD the row but never decrypted this braid frame ourselves — it came in by a history page or a sibling's chain adopt, neither of which stores the braid plaintext hash (that hash covers the woven strand references, unrecoverable from the row). The sender clears its pending on eagle_time and only LOGS a hash mismatch (process_ack), so refusing to ACK here just left them retransmitting forever: the 2026-09-08 "Emma never saw an ack". ACK with the content hash as the stand-in and say so.
                                if let Some(ref checker) = self.core.status_checker {
                                    let relay_to = ack_target.as_ref().map(|(_, r)| r.clone()).unwrap_or_default();
                                    checker.send_ack(AckRequest {
                                        peer_addr: sender_addr,
                                        recipient_pubkey,
                                        conversation_token,
                                        acked_eagle_time: timestamp,
                                        plaintext_hash: content_hash,
                                        relay_to,
                                    });
                                    crate::logf!("CHAT: Re-ACKed duplicate from {} (eagle_time {}) with a content-hash stand-in — the row reached us by history page or sibling adopt, not this braid frame", crate::fp(&from_handle_hash), timestamp);
                                }
                            } else {
                                crate::logf!("CHAT: Skipping duplicate from {} (eagle_time {}) — row not held here and no stored ack_hash", crate::fp(&from_handle_hash), timestamp);
                            }
                            // UNPLACEABLE, NOT DROPPED: a frame for a row we hold whose predecessor is not our head is either a retransmit of a frame already placed (behind) or a re-serve of the row at a NEW lane position that arrived before its predecessor (ahead), and the two look alike here.
                            // The re-ACK above names the frame we placed for this row, never this one, so the sender reads it as "row held, this frame not placed" and implies nothing from it (process_ack_by).
                            // Dropping the frame left an ahead re-serve's position empty for good, so every later frame gap-buffered behind it unacknowledged (Brittany 2026-11-12, 01:39): it waits here for its predecessor instead, and the lane follows it when that lands.
                            // A behind frame's predecessor is a hash the head has already passed and never meets again, so it waits harmlessly until the bounded buffer drops it.
                            chains.buffer_for_gap(prev_msg_hp, lane, timestamp, ciphertext.clone(), sender_addr, sender_pubkey.key);
                            continue;
                        }

                        // Strict in-order processing (Layer 1). The receiver decrypts at CURRENT_KEY_INDEX, which is only correct when this message is the immediate successor of the last one we processed. So verify_chain_link is now HARD: on a mismatch the message is "ahead" (its predecessor hasn't arrived yet) — buffer it on the `prev_msg_hp` it awaits and SKIP decrypt. It gets replayed when that predecessor lands (see the gap-buffer drain after a successful advance below). "Behind"/duplicate is already handled by is_duplicate above; an unrelated stale prev_msg_hp simply waits in the buffer (and the retransmit path re-sends).
                        if let Err(expected) = chains.verify_chain_link(&lane, &prev_msg_hp) {
                            crate::logf!("CHAT: Hash chain gap from {} - expected prev {}..., got {}... — buffering (ahead of us)", crate::fp(&from_handle_hash), hex::encode(&expected[..8]), hex::encode(&prev_msg_hp[..8]));
                            // HELD BY HISTORY, STILL WAITING HERE (Brittany 2026-11-13, 01:39): the row already reached us by a history page and rang, but this frame of it waits for its predecessor, and the duplicate gate skips recovered rows, so nobody ever ACKed it and the sender gave it up as undelivered.
                            // The row is held, so it is ACKed now with a stand-in hash, as the duplicate gate does; the frame still waits in the buffer below so the lane can follow when its predecessor lands.
                            // The stand-in never equals the frame's own hash, so the sender clears this one row and implies nothing about any other (process_ack_by).
                            if let Some((content_hash, recipient_pubkey)) = self.core.conversations[conv_pos]
                                .messages
                                .iter()
                                .find(|m| !m.is_outgoing && m.timestamp == timestamp)
                                .map(super::conversation::stand_in_ack_hash)
                                .and_then(|h| ack_target.as_ref().map(|(k, _)| (h, *k)))
                            {
                                if let Some(ref checker) = self.core.status_checker {
                                    let relay_to = ack_target.as_ref().map(|(_, r)| r.clone()).unwrap_or_default();
                                    checker.send_ack(AckRequest {
                                        peer_addr: sender_addr,
                                        recipient_pubkey,
                                        conversation_token,
                                        acked_eagle_time: timestamp,
                                        plaintext_hash: content_hash,
                                        relay_to,
                                    });
                                    crate::logf!("CHAT: ACKed {}'s eagle_time {} with a stand-in hash — the row came by history while this frame waits for its predecessor", crate::fp(&from_handle_hash), timestamp);
                                }
                            }
                            // A friend's frame seen arriving LIVE: if the history walk ends up delivering its row, that row rings as live (conversation.rs) — it is news, not recovery.
                            // WHY: the list must stay bounded — a frame whose row never arrives by history is never removed — so the oldest goes past 64 (a gap buffer that deep is already a lane in trouble).
                            if contact_idx.is_some_and(|ci| !self.core.contacts[ci].is_sibling) {
                                let key = (self.core.conversations[conv_pos].id(), timestamp);
                                if !self.core.live_gap_rows.contains(&key) {
                                    if self.core.live_gap_rows.len() >= 1 << 6 {
                                        self.core.live_gap_rows.remove(0);
                                    }
                                    self.core.live_gap_rows.push(key);
                                }
                            }
                            // GAPS ARE TRANSPORT, NEVER FORK EVIDENCE: a missing predecessor means a frame is in flight, lost (anti-entropy re-serves it on the next pong edge), or a stale-era straggler — none of which a re-key repairs and all of which a re-key destroys (the ≥8-streak trigger here nuked healthy weaves all week, 2026-08-03→07, and masked the actual salt bug). Fork evidence lives solely in the decrypt-fail streak: a fill that arrives and still produces garbage is the only proof both heads committed differently.
                            // A member who is no contact has no presence row to collapse: their frames wait on the retransmit and the member relay.
                            if let Some(c) = contact_idx.map(|ci| &mut self.core.contacts[ci]) {
                                // The depth still rides the log-visible counter (cleared by a successful fill) so field logs show how far behind a lane is running.
                                let key = u64::from_le_bytes(expected[..8].try_into().unwrap())
                                    ^ u64::from_le_bytes(prev_msg_hp[..8].try_into().unwrap());
                                // WHY: the streak counts buffered frames the PEER sends — its rate is theirs, not ours.
                                // PROOF: a u16 a flood can fill; saturating holds it at the top instead of wrapping to a quiet 0.
                                c.gap_streak = (key, c.gap_streak.1.saturating_add(1));
                                // A gap means the SENDER is missing our tip — and the tip travels in our ping's sync records, which an hour-deep presence backoff would sit on. A buffered frame is the loudest possible "this contact matters right now": collapse the backoff so the next sweep pings, the pong's tip re-arms their given-up retransmit, and the gap fills in seconds instead of an hour (the "some messages lag a very long time" of 2026-08-02).
                                c.ping_backoff = 0;
                                c.last_pinged = None;
                            }
                            // RECEIVER-DRIVEN GAP HEAL (2026-08-20): the backoff collapse above only works when the SENDER still holds the missing row as a pending — a row their side believes delivered (fleet-ACK'd via a sibling, or swept past ack_hash persistence) NEVER retransmits, and the in-order gate then holds every later row hostage forever. Field proof: a wave ANSWER sat buffered behind one such hole while the caller rang out (a78c6f9b), and the chronic 53-buffered/4-filled stuck-message logs are the same class. The friend provably HOLDS the missing row (it is their own outgoing), so arm the urgent friend history walk — the same arm the strand-miss path uses in conversation.rs — which re-serves the hole from their store regardless of anyone's pending list. Gated on not-already-recovering so repeat buffering of the same frame doesn't re-arm a walk already in flight. Direct field access: `chains` pins friendship_chains for this block, and conversations is a disjoint field.
                            if chains.molecule || contact_idx.is_some_and(|ci| !self.core.contacts[ci].is_sibling) {
                                // A GROUP gap walks too (docs/conversations.md Phase 2): its members serve its pages now, friend or not, so the sender's retransmit is no longer the only heal.
                                let conv = &mut self.core.conversations[conv_pos];
                                if conv.history_recovery.as_ref().map_or(true, |r| r.complete) {
                                    crate::log("CHAT: gap arms the history walk — the friend holds the missing row(s)");
                                    conv.history_recovery = Some(crate::types::HistoryRecovery {
                                        oldest_recovered_osc: i64::MAX,
                                        complete: false,
                                        in_flight: None,
                                        next_request_osc: 0,
                                        urgent: true,
                                        was_complete_before: false,
                                        decrypt_fail_streak: 0,
                    expire_streak: 0,
                    pending_alert: Vec::new(),
                                        parked_key_fp: None,
                                    });
                                }
                            }
                            // The buffered entry carries the LANE label (the field predates lanes and keeps its name) — the replay re-enters the arm with it, resolving the same lane.
                            chains.buffer_for_gap(
                                prev_msg_hp,
                                lane,
                                timestamp,
                                ciphertext.clone(),
                                sender_addr,
                                sender_pubkey.key,
                            );
                            continue;
                        }

                        crate::logf!(
                            "CHAT: Received message from {} (eagle_time {}), {} bytes ciphertext",
                            crate::fp(&from_handle_hash),
                            timestamp,
                            ciphertext.len()
                        );

                        // OFF-THREAD: the braid decrypt (memory-hard scratch + layer peel) ran inline per frame — and the gap-cascade replays a burst of them in ONE tick. The worker gets the same lane snapshot the inline path cloned; commit_braid_rx re-gates against current state and runs everything after the decrypt. Until this frame commits, the next frame's chain-link verify fails and gap-buffers — the ordering the inline path enforced, kept for free.
                        let sender_chain = match chains.chain(&lane) {
                            Some(c) => c.clone(),
                            None => {
                                crate::log("CHAT: Sender chain not found");
                                continue;
                            }
                        };
                        let their_last_plaintext = chains.last_plaintext(&lane).to_vec();
                        let tx = self.core.braid_rx_tx.clone();
                        let wake = self.core.event_proxy.clone();
                        queue_job(&self.core.braid_job_tx, move || {
                            use crate::crypto::chain::{
                                decrypt_layers, derive_salt, generate_scratch, CURRENT_KEY_INDEX,
                            };
                            let salt = derive_salt(&their_last_plaintext, &sender_chain);
                            let scratch = generate_scratch(&sender_chain, &salt);
                            let et = vsf::EagleTime::from_oscillations(timestamp);
                            // Key/salt FINGERPRINTS (BLAKE3), never the bytes — mirrors CHAIN ENCRYPT so the two still diff for a chain divergence, without putting ratchet key material in a handle-readable log.
                            let key_fp = hex::encode(
                                &blake3::hash(&sender_chain.current_key()[..]).as_bytes()[..4],
                            );
                            let salt_fp = hex::encode(&blake3::hash(&salt[..]).as_bytes()[..4]);
                            crate::logf!("CHAIN DECRYPT: lane={}..., key#{}, salt#{}, eagle_time={}, ciphertext_len={}", hex::encode(&lane[..4]), key_fp, salt_fp, timestamp, ciphertext.len());
                            let plaintext = decrypt_layers(
                                &ciphertext,
                                &sender_chain,
                                CURRENT_KEY_INDEX,
                                &scratch,
                                &et,
                            );
                            crate::log_err!(tx.send(BraidRxDecrypted {
                                conversation_token,
                                lane,
                                prev_msg_hp,
                                timestamp,
                                sender_addr,
                                sender_pubkey,
                                plaintext,
                            }), "hand a decrypted braid frame to the UI");
                            if let Some(w) = wake.as_ref() {
                                wake_ui(w);
                            }
                        });
                    } else {
                        crate::logf!(
                            "CHAT: No friendship found for conversation_token {}...",
                            hex::encode(&conversation_token[..8])
                        );
                        // A frame we can't even ROUTE is evidence, not just noise: if this token's contact claims the ceremony is Complete, the state is lying (chains wiped, claim resurrected) and nothing else will ever trigger the repair. Recorded here, judged post-drain. A GROUP token is excluded — no ceremony exists to repair; the root re-arrives by a refreshed invite, never a re-clutch.
                        let molecule_gid = self.core.molecule_rosters.iter().find(|(g, _)| g.token() == conversation_token).map(|(g, _)| *g);
                        if let Some(gid) = molecule_gid {
                            // HELD, not dropped (Nick's Mac 2026-10-25: a group booted from a sibling's roster 0.7 s before its chains synced, and the frames between were lost to it): the chains landing replay it.
                            crate::logf!("MOLECULE: frame for token {}... arrived before its chains loaded — held until they land", hex::encode(&conversation_token[..8]));
                            molecule_held.push((gid, StatusUpdate::ChatMessage { conversation_token, lane, prev_msg_hp, ciphertext: ciphertext.clone(), timestamp, sender_addr, sender_pubkey: sender_pubkey.clone(), era, raw: raw.clone(), relayed_by }));
                        } else if !rekey_probe.contains(&conversation_token) {
                            rekey_probe.push(conversation_token);
                        }
                    }
                }
                StatusUpdate::MessageAck {
                    conversation_token,
                    acked_eagle_time,
                    plaintext_hash,
                    sender_pubkey,
                    sender_addr,
                } => {
                    if let Some(id) = self.core.rows_pending_for_token(&conversation_token) {
                        rows_held.push((id, StatusUpdate::MessageAck { conversation_token, acked_eagle_time, plaintext_hash, sender_pubkey, sender_addr }));
                        continue;
                    }
                    // GROUP ACK (docs/molecules.md step 4): a group's token routes to the per-member ledger and never touches the friendship path below.
                    if let Some(gid) = self.core.friendship_chains.iter().find(|(_, c)| c.molecule && c.conversation_token == conversation_token).map(|(id, _)| crate::types::molecule::MoleculeId(*id.as_bytes())) {
                        molecule_acks.push((gid, sender_pubkey, acked_eagle_time));
                        continue;
                    }
                    // Get our handle_hash
                    let our_handle_hash = match self.core.own_party_id()
                    {
                        // PARTY ID: the friendship chain + slots are keyed on party ids (from_clutch + send both use our_party_id); matching on the raw seed here dropped every incoming message/probe as "not a participant" and hung the weave.
                        Some(h) => h,
                        None => {
                            crate::log("CHAT: No user_identity_seed - cannot process ACK");
                            continue;
                        }
                    };
                    // Sibling pid candidate, resolved BEFORE the chains borrow (see the ChatMessage arm).
                    let our_sibling_pid = self.core.our_sibling_pid();

                    // Find friendship by conversation_token
                    let chains_result = self
                        .core
                        .friendship_chains
                        .iter_mut()
                        .find(|(_, c)| c.conversation_token == conversation_token);

                    // Contact index to seal AFTER the `chains` borrow ends (seal needs &mut self).
                    let mut ack_sealed_idx: Option<usize> = None;
                    // Friendship whose chains to persist AFTER the borrow — an ACK only removes a pending, so the save is safe to coalesce off-thread (a lost removal just re-transmits; the peer dedups).
                    let mut ack_persist_fid: Option<crate::types::friendship::FriendshipId> = None;
                    if let Some((fid_ref, chains)) = chains_result {
                        let ack_fid = *fid_ref;
                        // Party-id seam: whichever of (identity seed, sibling pid) is a participant is "us". The UNSHADOWED identity pid survives for the conversation resolution below.
                        let identity_hh = our_handle_hash;
                        // A GROUP's membership is its roster, never the chains' participant list: a joiner's chains were built from the invitation's snapshot, which does not name the joiner, so every group frame to a joiner was dropped here (Brittany 2026-10-25: "some photons don't get thru to all parties").
                        // Holding the group's keys IS membership for reading: our own standing reaches our roster only in the sponsor's records, which arrive as exactly these frames.
                        let standing_here = chains.molecule && !chains.awaiting_root();
                        let our_handle_hash = if standing_here || chains.participants().contains(&our_handle_hash) {
                            our_handle_hash
                        } else if let Some(pid) =
                            our_sibling_pid.filter(|p| chains.participants().contains(p))
                        {
                            pid
                        } else {
                            crate::log("CHAT: we are not a participant in these chains (ACK)");
                            continue;
                        };
                        // ONE ATTRIBUTION at any size (molecules::member_by_device): the member whose device signed the ACK (a roster conversation's ACKs left for on_molecule_ack above).
                        let Some((from_handle_hash, member_ci)) = super::molecules::member_by_device(&self.core.contacts, &self.core.molecule_peers, &self.core.molecule_rosters, chains, &our_handle_hash, &sender_pubkey) else {
                            crate::log("CHAT: Could not determine ACK sender");
                            continue;
                        };
                        let contact_idx = match member_ci {
                            Some(idx) => idx,
                            None => {
                                crate::logf!(
                                    "CHAT: Contact not found for ACK from handle_hash {}...",
                                    hex::encode(&from_handle_hash[..8])
                                );
                                continue;
                            }
                        };
                        // The same trust the frame itself must pass: a current, unrefused device of THIS conversation's peer, never a locked one (the ACK arm used to take any signer the token named).
                        if !self.core.contacts[contact_idx].knows_device(&sender_pubkey) || self.core.contacts[contact_idx].locked_out {
                            crate::logf!("CHAT: ACK from {} dropped — signer {}... is not a trusted device of this conversation", crate::fp(&from_handle_hash), hex::encode(&sender_pubkey[..8]));
                            continue;
                        }
                        // THE DIRECT PATH'S PROOF: the receiver ACKs direct only a frame that reached it direct, so a signed ACK arriving from the validated path's own address means a message crossed that path and the peer confirmed it.
                        // Only now may the path stand in for the relay (relay_unless_direct_trusted).
                        {
                            let c = &mut self.core.contacts[contact_idx];
                            if let Some((path, _)) = c.validated_path.filter(|(p, _)| super::direct_ack_confirms(*p, sender_addr)) {
                                if c.direct_confirmed != Some(path) {
                                    c.direct_confirmed = Some(path);
                                    crate::logf!("TRAVERSE: {} confirmed a photon over the direct path {} — the relay copy stands down", crate::fp(&c.handle_proof), path);
                                }
                            }
                        }

                        crate::logf!(
                            "CHAT: ACK received from {} for eagle_time {} (hash: {}...)",
                            crate::fp(&from_handle_hash),
                            acked_eagle_time,
                            hex::encode(&plaintext_hash[..8])
                        );

                        // The conversation this ACK lands in — resolved THRU THE CONTACT (see the braid drain's SHADOW SEAM note: chains-derived resolution put delivered-flag flips on an unpersisted shadow object). Field-precise, same shape as the ChatMessage arm (`chains` pins `friendship_chains` here too).
                        let conv_pos = {
                            // A BOND's rows live in its hidden conversation: the ACK marks THAT row delivered (it used to search the pair conversation, so a bond row never turned delivered).
                            let bond_pos = chains.bond.then(|| self.core.conversations.iter().position(|v| v.id() == ack_fid)).flatten();
                            if let Some(p) = bond_pos {
                                p
                            } else {
                            let conv_our_pid = if self.core.contacts[contact_idx].is_sibling {
                                match our_sibling_pid {
                                    Some(p) => p,
                                    None => continue,
                                }
                            } else {
                                identity_hh
                            };
                            let derived = self.core.contacts[contact_idx].conversation(&conv_our_pid);
                            let chains_id = crate::types::Conversation::new(
                                chains.participants().iter().copied(),
                            )
                            .id();
                            if chains_id != derived.id() {
                                crate::logf!("CHAT: SHADOW SEAM — chains derive conversation {} but the contact derives {} (ACK path); landing in the contact's", hex::encode(&chains_id.as_bytes()[..4]), hex::encode(&derived.id().as_bytes()[..4]));
                            }
                            match self
                                .core
                                .conversations
                                .iter()
                                .position(|v| v.id() == derived.id())
                            {
                                Some(p) => p,
                                None => {
                                    self.core.conversations.push(derived);
                                    self.core.conversations.len() - 1
                                }
                            }
                            }
                        };

                        // Process ACK: advance our chain and remove pending message
                        // THE ONE LEDGER (FriendshipChains::process_ack_by): the ACK's party marks the row and every older pending; `done` = the rows it completed (the implied ones with it).
                        let ack_done = chains.process_ack_by(acked_eagle_time, Some(from_handle_hash), Some(&plaintext_hash));
                        if !ack_done.is_empty() {
                            if chains.bond {
                                bond_acks_after.push((ack_fid, acked_eagle_time));
                            }
                            crate::logf!(
                                "CHAT: Chain advanced for {} (ACK verified)",
                                crate::fp(&from_handle_hash)
                            );
                            // RESPONDER CUTOVER EDGE (era.rs, plan §2 step 4): the ACK for our RatchetResp proves the initiator decapsulated and cut over — the pending era becomes current here; undelivered rows re-serve on the fresh lane via rotated_flush.
                            if chains.pending_era().and_then(|p| p.resp_osc) == Some(acked_eagle_time) {
                                if let Some((old_tag, new_tag, retired)) = chains.cut_over_to_pending() {
                                    super::card::owe();
                                    crate::logf!("ERA: cut over {:08x} → {:08x} (era#{}) on the Resp's ACK — {} pending(s) re-serve on the fresh lane; old era retired for the straggler window", old_tag, new_tag, chains.era_index, retired);
                                    rotated_flush.push(ack_fid);
                                }
                            }

                            // Our TX chain just advanced on a matching ACK — their RX is proven. Record it so the chain-weave can seal (sealing itself happens after the `chains` borrow ends, below). This is the "our TX / their RX" half of woven.
                            if let Some(contact) = self.core.contacts.get_mut(contact_idx) {
                                contact.chain_advanced_by_ack = true;
                                // A matching ACK is DEFINITIVE proof the peer holds our ceremony proof — they cannot run the chain that produced this ACK without it. So stop resending the proof HERE, independently of whether the full weave seals. Previously the budget only cleared inside seal_chain_if_ready, which needs BOTH directions, so a ceremony that was provably complete kept rebroadcasting: 5 retransmits × 3 relay devices ≈ 15 pointless relay sends per contact (Jon, 2026-07-27).
                                contact.clutch_proof_resends_left = 0;
                            }
                            ack_sealed_idx = Some(contact_idx);

                            // First ACK confirms both sides have working chains - safe to zeroize CLUTCH keypairs — but ONLY a completed round's: an ACK of the last era arriving while a NEWER round is Pending would wipe that round's fresh keys, forcing a keygen and a new provenance per straggling ACK (field 2026-09-28: Emma re-keyed five times in 30 s, the stale provenances forked the ceremony id).
                            if let Some(contact) = self.core.contacts.get_mut(contact_idx) {
                                if contact.clutch_our_keypairs.is_some() && contact.clutch_state == ClutchState::Complete {
                                    let their_identity_seed = contact.handle_hash;
                                    crate::logf!(
                                        "CLUTCH: First ACK from {} - zeroizing ephemeral keypairs",
                                        crate::fp(&contact.handle_proof)
                                    );
                                    if let Some(ref mut keys) = contact.clutch_our_keypairs {
                                        keys.zeroize();
                                    }
                                    contact.clutch_our_keypairs = None;
                                    contact.clutch_round_started = None;
                                    for slot in &mut contact.clutch_slots {
                                        slot.offer = None;
                                        if let Some(ref mut s) = slot.kem_secrets_from_them {
                                            s.zeroize();
                                        }
                                        if let Some(ref mut s) = slot.kem_secrets_to_them {
                                            s.zeroize();
                                        }
                                        slot.kem_secrets_from_them = None;
                                        slot.kem_secrets_to_them = None;
                                    }

                                    // Delete persisted keypairs file (no longer needed)
                                    if let Some(storage) = self.core.storage.as_ref() {
                                        if let Err(e) =
                                            crate::storage::contacts::delete_clutch_keypairs(
                                                &their_identity_seed,
                                                storage,
                                            )
                                        {
                                            crate::logf!("CLUTCH: Failed to delete keypairs file for seed {}: {}", hex::encode(&blake3::hash(&their_identity_seed).as_bytes()[..4]), e);
                                        }
                                    }
                                }
                            }

                            // Persist chains OFF-thread (coalesced): an ACK only removed a pending — not a commit point, so a delayed/lost write just costs a redundant retransmit the peer dedups. Deferred past the `chains` borrow.
                            ack_persist_fid = Some(ack_fid);
                        } else {
                            // No pending message matched. Two cases: (a) a DUPLICATE ACK — dual-path racing (P3) delivers the same ACK on both the LAN and public path, so the second copy arrives after the first already advanced + cleared the pending entry; (b) a genuinely UNKNOWN ACK. Tell them apart via the outgoing message: if it exists and is already `delivered`, this is the benign duplicate — log at DEBUG so it stops reading as a failure.
                            let is_dup = self.core.conversations[conv_pos].messages.iter().any(|m| {
                                m.is_outgoing && m.delivered && m.timestamp == acked_eagle_time
                            });
                            if is_dup {
                                crate::log_at(
                                    crate::LogLevel::Debug,
                                    &format!(
                                        "CHAT: Duplicate ACK from {} (eagle_time {}) — already delivered, dual-path echo",
                                        crate::fp(&from_handle_hash),
                                        acked_eagle_time
                                    ),
                                );
                            } else {
                                crate::logf!("CHAT: ACK verification failed for {} (no matching pending message)", crate::fp(&from_handle_hash));
                            }
                        }

                        // Mark message as delivered in UI
                        let mut delivered_rows: Vec<ChatMessage> = Vec::new();
                        {
                            let conv = &mut self.core.conversations[conv_pos];
                            // Find message by matching eagle_time (exact i64 oscillations)
                            let mut found_msg = false;
                            // The ACKed row, and every row the in-order rule just completed with it: delivered, and the member holds it (their delivery-ring segment).
                            for msg in conv.messages.iter_mut().rev() {
                                if msg.is_outgoing && !msg.delivered && (msg.timestamp == acked_eagle_time || ack_done.contains(&msg.timestamp)) {
                                    msg.delivered = true;
                                    crate::types::merge_delivered_to(&mut msg.delivered_to, &[from_handle_hash]);
                                    delivered_rows.push(msg.clone());
                                    found_msg = true;
                                    changed!();
                                }
                            }

                            // Persist delivered status (async writer — the inline save was the 5.7s MessageAck stall)
                            if found_msg {
                                persist_hashes.push(from_handle_hash);
                            }
                        }
                        // Live fleet propagation of the delivered tick (the sibling merge upgrades its copy monotonically).
                        if !delivered_rows.is_empty() {
                            let conv_id = self.core.conversations[conv_pos].id();
                            self.core.push_conversation_rows_to_siblings(conv_id, &delivered_rows, None);
                        }
                    } else {
                        crate::logf!(
                            "CHAT: No friendship found for ACK conversation_token {}...",
                            hex::encode(&conversation_token[..8])
                        );
                    }

                    // Defer the chain-weave seal until after the loop (outer `checker` borrow blocks `&mut self` here). No-op later unless both directions are proven.
                    if let Some(idx) = ack_sealed_idx {
                        chain_seal_indices.push(idx);
                    }
                    // Coalesced off-thread chains persist for the ACK's pending-removal — deferred past the `checker` borrow like every other &mut-self action here.
                    if let Some(fid) = ack_persist_fid {
                        chains_persist_fids.push(fid);
                    }
                }

                // PT large transfer received (fallback - normally parsed in status.rs) This only fires if the PT data wasn't recognized as CLUTCH message
                StatusUpdate::PTReceived { peer_addr, data } => {
                    crate::logf!(
                        "PT: Received unknown {} bytes from {} (not CLUTCH)",
                        data.len(),
                        peer_addr
                    );
                }

                // PT outbound transfer completed
                StatusUpdate::PTSendComplete { peer_addr } => {
                    crate::logf!("PT: Outbound transfer to {} completed", peer_addr);
                    // A restart a sibling asked for over the fleet bridge waits for this edge: its answer has left.
                    fleet_bridge_sent_after = true;
                    // TODO: Track completion for full CLUTCH flow
                }

                // Full CLUTCH offer received (~548KB with all 8 pubkeys) Payload is already parsed and signature verified by status.rs
                StatusUpdate::ClutchOfferReceived {
                    conversation_token,
                    offer_provenance, // Unique per offer (VSF hp field)
                    sender_pubkey,
                    payload,
                    sender_addr: raw_sender_addr,
                } => {
                    use crate::crypto::clutch::{derive_conversation_token, ClutchOfferPayload};
                    use crate::network::status::ClutchOfferRequest;
                    use crate::types::ClutchState;
                    // LOCKOUT gate: a locked-out device must never re-enter thru a ceremony — accepting its offer would weave fresh chains with hardware the fleet declared stolen.
                    if self.core.is_locked_device(&sender_pubkey) {
                        crate::logf!(
                            "CLUTCH: offer from LOCKED-OUT device {} — refused",
                            crate::fp(&sender_pubkey)
                        );
                        continue;
                    }

                    crate::logf!(
                        "CLUTCH: Processing ClutchOfferReceived from {} (contacts={})",
                        raw_sender_addr,
                        self.core.contacts.len()
                    );

                    // Normalize to port 4383 (TCP source port is ephemeral)
                    let sender_addr =
                        std::net::SocketAddr::new(raw_sender_addr.ip(), crate::PHOTON_PORT);

                    // Get our handle_hash
                    let our_handle_hash = match self.core.own_party_id()
                    {
                        // PARTY ID (not raw seed): the conversation token + slots key on party ids on the SEND side; the receive path must match or every friend ceremony stalls at "unknown conversation_token".
                        Some(h) => h,
                        None => {
                            #[cfg(feature = "development")]
                            #[cfg(feature = "development")]
                            crate::log("CLUTCH: No user_identity_seed available");
                            continue;
                        }
                    };
                    let our_sibling_pid = self.core.our_sibling_pid();

                    // Find contact by conversation_token (compute token for each contact and match). Party-id seam: sibling candidates token with the device-derived pid pair; the resolved "our" id shadows the seed for the whole arm. The matched INDEX travels with the pair — the trust gate below must judge THE ROW THE TOKEN NAMED, and a re-find by handle_hash first-match could bind a different row sharing the hash (the shadow-row class again: sibling vs debris vs self, and the gate then reads the wrong row's trust).
                    let (matched_ci, their_handle_hash, our_handle_hash) =
                        match self.core.contacts.iter().enumerate().find_map(|(ci, c)| {
                            let our = if c.is_sibling {
                                our_sibling_pid?
                            } else {
                                our_handle_hash
                            };
                            (derive_conversation_token(&[our, c.handle_hash]) == conversation_token)
                                .then_some((ci, c.handle_hash, our))
                        }) {
                            Some(hit) => hit,
                            None => {
                                crate::logf!(
                                    "CLUTCH: Received offer with unknown conversation_token {}",
                                    hex::encode(&conversation_token[..8])
                                );
                                continue;
                            }
                        };
                    // Photon on the alias alone runs no friend ceremony (the keygen pick's gate, conversation.rs): a friend's offer waits for the friend CLUTCH on the alias.
                    if self.core.session.is_none() && !self.core.contacts[matched_ci].is_sibling {
                        crate::logf!("CLUTCH: offer from friend {} — no friend ceremony on the alias alone yet, dropped", crate::fp(&their_handle_hash));
                        continue;
                    }

                    crate::logf!(
                        "CLUTCH: Received full offer (VSF verified) from {} tok={}...",
                        sender_addr,
                        hex::encode(&conversation_token[..8])
                    );

                    // Gate: the sender must be a CURRENTLY-TRUSTED device of this contact (fold-respecting `knows_device`). Post-fold this widens to ANY current fleet member (a friend's 2nd device can now CLUTCH — was pinned to first-met only) AND revokes a removed device (it fails membership); pre-fold + siblings pin to the one known device exactly as before.
                    if !self.core.sender_trusted_for(&self.core.contacts[matched_ci], &sender_pubkey) {
                        crate::logf!(
                            "CLUTCH: offer from untrusted/removed device {} for {} (row: fp {} sib={} first-met {}) — dropping",
                            hex::encode(&sender_pubkey[..8]),
                            hex::encode(&their_handle_hash[..8]),
                            crate::fp(&self.core.contacts[matched_ci].handle_proof).as_str(),
                            self.core.contacts[matched_ci].is_sibling,
                            hex::encode(&self.core.contacts[matched_ci].device_key().unwrap_or_default()[..4])
                        );
                        continue;
                    }

                    // §4.2 AT THE WIRE (computed owner, 2026-09-08): a friend's offer reaches EVERY device of ours by fan-out, and every device answering minted its own ceremony instance — the friend saw three ceremony ids, matched none, and sat Pending forever (Emma, waves log). Only the fleet's owner answers; the others say so and take the result by chain-sync.
                    if !self.core.contacts[matched_ci].is_sibling {
                        let siblings = sibling_presence_snapshot(&self.core.contacts);
                        let our_pk = self.core.device_keypair.as_ref().map(|kp| *kp.public.as_bytes());
                        if ceremony_parked_by(&self.core.contacts[matched_ci], our_pk, &siblings) {
                            crate::logf!(
                                "CLUTCH §4.2: offer from {} parked — the fleet's ceremony owner {} answers; this device takes the result by chain-sync",
                                crate::fp(&self.core.contacts[matched_ci].handle_proof),
                                hex::encode(&self.core.contacts[matched_ci].ceremony_owner.unwrap_or_default()[..4])
                            );
                            continue;
                        }
                    }

                    // ERA-PRIOR CLAIM (stage 4): a claimed offer weaves from a named era. We hold that era ⇒ echo the claim (our keypairs carry it, completion weaves). Their claim is our RETIRED era ⇒ they are behind; unknown ⇒ we may be behind (StaleEraObserved asks the fleet). Either way the offer is not answered: answering would mint a channel the two sides could never agree on.
                    match payload.prior {
                        None => self.core.contacts[matched_ci].era_prior_claim = None,
                        Some((tag, idx)) => {
                            // The era a claim names is the BOND's (docs/conversations.md §7).
                            let held = self.core.bond_chains_id(&self.core.contacts[matched_ci]).and_then(|f| self.core.friendship_chains.iter().find(|(id, _)| *id == f).map(|(_, ch)| ch));
                            let verdict: Result<(), &str> = match held {
                                Some(ch) if ch.era_tag() == Some(tag) && ch.era_index == idx => Ok(()),
                                Some(ch) if ch.retired_era().is_some_and(|r| r.tag == tag) => Err("behind"),
                                Some(_) => Err("unknown"),
                                None => Err("no era"),
                            };
                            match verdict {
                                Ok(()) => {
                                    self.core.contacts[matched_ci].era_prior_claim = Some((tag, idx));
                                    crate::logf!("ERA: {} offers a weave from era#{} ({:08x}) — the era we hold; accepting the weave (AcceptWeave)", crate::fp(&self.core.contacts[matched_ci].handle_proof), idx, tag);
                                }
                                // WE HOLD NO ERA AT ALL (a wiped device, or chains lost — field 2026-09-28, Emma): refusing leaves the peer re-offering its weave forever and both sides silent. Answer it as a FRESH ceremony instead: our offer claims no prior, so both sides' completions see unequal claims and mint a fresh channel — history stays, the conversation id is the participants'.
                                Err("no era") => {
                                    self.core.contacts[matched_ci].era_prior_claim = None;
                                    crate::logf!("ERA: {} offers a weave from era#{} ({:08x}) — we hold no era for this friendship; answering as a FRESH ceremony", crate::fp(&self.core.contacts[matched_ci].handle_proof), idx, tag);
                                }
                                // A FRIEND's offer is ALWAYS answered: from our retired era (the era we moved to came from a ceremony it never finished, and a friend has no chain-sync into our fleet) or from one we do not hold, the mismatched claims make both sides derive a fresh channel (field 2026-09-28: our side superseded to era#1 while Emma's side mismatched, then refused her every offer, and she refused ours — no messages either way). Only a sibling waits for chain-sync or asks the fleet.
                                Err(why) if !self.core.contacts[matched_ci].is_sibling => {
                                    self.core.contacts[matched_ci].era_prior_claim = None;
                                    crate::logf!("ERA: {} offers a weave from era#{} ({:08x}) — {}; a friend's offer is always answered, as a FRESH ceremony", crate::fp(&self.core.contacts[matched_ci].handle_proof), idx, tag, if why == "behind" { "our RETIRED era" } else { "an era we do not hold" });
                                }
                                Err(why) => {
                                    crate::logf!("ERA: {} offers a weave from era#{} ({:08x}) — {}; offer not answered", crate::fp(&self.core.contacts[matched_ci].handle_proof), idx, tag, match why { "behind" => "that is our RETIRED era, the peer is behind (its pong shows it)", "unknown" => "an era we do not hold — asking the fleet", _ => "we hold no era for this friendship" });
                                    if why == "unknown" {
                                        if let Some(f) = self.core.bond_chains_id(&self.core.contacts[matched_ci]) {
                                            era_triggers_after.push((f, super::era::RepairTrigger::StaleEraObserved { peer_index: idx, peer_tag: tag }));
                                        }
                                    }
                                    continue;
                                }
                            }
                        }
                    }

                    // OFFER AS MUTUALITY EVIDENCE (consent gate, 2026-08-25): an old client never knocks — its opening move is still the full offer. A token-matched, trust-gated offer proves the sender holds both party ids, exactly what the knock proves, so it flips a WeAsked row Mutual (persist + roster ride) before normal processing arms the ceremony.
                    if !self.core.contacts[matched_ci].consent_mutual {
                        self.core.contacts[matched_ci].consent_mutual = true;
                        // Stamped newer so the roster push carries the consent past every sibling's merge, as the knock path does.
                        self.core.contacts[matched_ci].roster_updated = vsf::eagle_time_oscillations();
                        crate::logf!(
                            "CONSENT: mutual add confirmed with {} via their offer — arming the ceremony",
                            crate::fp(&self.core.contacts[matched_ci].handle_proof)
                        );
                        if let Some(storage) = self.core.storage.as_ref() {
                            let snapshot = self.core.contacts[matched_ci].clone();
                            if let Err(e) =
                                crate::storage::contacts::save_contact(&snapshot, storage)
                            {
                                crate::logf!("CONSENT: contact save failed: {}", e);
                            }
                        }
                        consent_roster_push = true;
                    }

                    // The payload is already parsed
                    let their_offer = payload;

                    // Find contact by handle_hash
                    let mut rekey_request: Option<(ContactId, [u8; 32])> = None;
                    // Deferred KEM encapsulation spawn (to avoid borrow conflict)
                    let mut kem_encap_spawn: Option<(
                        ContactId,
                        ClutchOfferPayload,
                        [u8; 32],
                        [u8; 32],
                        std::net::SocketAddr,
                    )> = None;

                    for (idx, contact) in self.core.contacts.iter_mut().enumerate() {
                        if contact.handle_hash == their_handle_hash {
                            // A relayed message (RELAY_ADDR sentinel) carries no reachable peer address — skip address-learning (storing the sentinel as contact.ip would poison direct sends) and mark the link relay-only, which lights the presence lime-yellow. A direct message clears the flag: direct always wins. Otherwise inbound DATA elects the sending device ACTIVE (the fleet reply-TX rule) and seeds its endpoint, so contact-level addressing follows the device actually talking to us.
                            if sender_addr == crate::network::status::RELAY_ADDR {
                                // A relayed TWIN of a frame that also came direct (senders send ceremony frames both ways) must not undo a validated direct path — that turned a LAN friend amber right after their proof landed (Emma's new device, 2026-10-21). Relay-only is for when nothing direct is proven.
                                if contact.validated_path.is_none() {
                                    contact.reached_via_relay = true;
                                }
                            } else {
                                contact.reached_via_relay = false;
                                contact.ip = Some(sender_addr);
                                contact.active_device = Some(sender_pubkey);
                                let ep = contact.endpoint_mut(&sender_pubkey);
                                ep.note(sender_addr, crate::types::contact::AddrSource::Heard);
                            }
                            // Authenticated CLUTCH traffic from them ⇒ reachable right now ⇒ show online immediately, don't wait for the next pong.
                            if !contact.is_online {
                                contact.is_online = true;
                                changed!();
                                crate::logf!(
                                    "Status: {} is now ONLINE (CLUTCH)",
                                    crate::fp(&contact.handle_proof)
                                );
                            }

                            // Simple re-key logic: if stored keys don't match received keys, re-key. Same keys = duplicate/stale (ignore). Different/no keys = accept.
                            let stored_hqc_pub = contact
                                .get_slot(&their_handle_hash)
                                .and_then(|slot| slot.offer.as_ref())
                                .map(|o| o.hqc256_public.clone());
                            // PRE-ARRIVAL snapshot for the AwaitingProof branch far below: the fallthrough between here and there STORES this arrival's offer into the slot, so a late re-read compares the offer to ITSELF (always "same keys") — which is exactly how the AwaitingProof wedge ate fresh offers forever.
                            let pre_arrival_hqc = stored_hqc_pub.clone();

                            if let Some(stored_keys) = stored_hqc_pub {
                                if stored_keys == their_offer.hqc256_public {
                                    // Same keys - check if we already sent KEM response If so, peer didn't receive it - re-send!
                                    let already_sent_kem = contact
                                        .get_slot(&our_handle_hash)
                                        .map(|s| s.kem_secrets_to_them.is_some())
                                        .unwrap_or(false);

                                    if already_sent_kem {
                                        // We already sent KEM response but peer resent offer They didn't receive it - trigger re-send
                                        crate::logf!("CLUTCH: Re-sending KEM response to {} (peer resent same offer)", crate::fp(&contact.handle_proof));
                                        // The missing half of the deadlock recovery. The peer re-sending their offer means they're stuck, and the usual cause is that OUR offer never reached them — its one send may have gone to an address not yet confirmed reachable (e.g. their LAN IPv4 before their public/IPv6 was known) and been lost. Re-sending only our KEM can't help: they can't answer an offer they never received, so they keep re-sending theirs and queuing our KEMs forever. Re-arm our offer so the online/pong handler re-transmits it via race_addrs — now to the address their packets are actually arriving from. (Their side re-sends THEIR offer via the pending-KEM branch above; this is the symmetric OUR-offer resend.)
                                        if contact.clutch_state == ClutchState::Pending {
                                            contact.clutch_offer_sent = false;
                                        }
                                        // Don't continue - fall thru to re-send KEM below
                                    } else {
                                        // Same keys but no KEM sent yet - truly duplicate, ignore
                                        crate::logf!("CLUTCH: Ignoring duplicate offer from {} (same keys, no KEM sent yet)", crate::fp(&contact.handle_proof));
                                        continue;
                                    }
                                } else {
                                    // Different keys from them - but DON'T immediately nuke! This prevents infinite re-key loops where both sides keep regenerating.
                                    //
                                    // Strategy: If we have keypairs, just update their offer and continue. We'll send our existing offer, they'll either:
                                    // - Accept it (converge) if they're mid-ceremony
                                    // - Send KEM response (complete) if they're ahead
                                    //
                                    // Guard against a FALSE re-key: a peer we already completed with re-sends its offer (retransmit, or our slots got zeroized post- completion so stored_hqc_pub no longer matches). At completion we saved their HQC pubkey PREFIX precisely to recognize this. If the incoming offer matches what we completed with, it's the SAME peer — ignore it, do NOT nuke. Only a genuinely DIFFERENT key (they truly re-keyed / lost their chains) should trigger a re-key. Without this, a Complete↔Complete pair bounced back to Pending on a stray offer ("it completed, then went back to Pending after a message").
                                    if contact.clutch_state == ClutchState::Complete {
                                        let their_prefix: [u8; 8] = their_offer.hqc256_public[..8]
                                            .try_into()
                                            .unwrap_or_default();
                                        if contact.completed_their_hqc_prefix == Some(their_prefix)
                                        {
                                            crate::logf!("CLUTCH: Ignoring offer from {} — matches the key we already completed with (no re-key)", crate::fp(&contact.handle_proof));
                                            continue;
                                        }
                                        // Post-weave cooldown (see the twin guard in the no-keypairs branch below): a different-keyed offer arriving right after we wove is a crossed pre-completion re-offer from the peer's own racing ceremony, not a deliberate reset. Ignore it briefly so we don't nuke a just-woven chain into a divergent re-key. A genuine reset persists past the window.
                                        const REKEY_COOLDOWN: std::time::Duration =
                                            std::time::Duration::from_secs(10);
                                        if contact
                                            .clutch_completed_at
                                            .is_some_and(|t| t.elapsed() < REKEY_COOLDOWN)
                                        {
                                            crate::logf!("CLUTCH: Ignoring different-keyed offer from {} — completed {}ms ago (post-completion re-key cooldown)", crate::fp(&contact.handle_proof), contact.clutch_completed_at.map(|t| t.elapsed().as_millis()).unwrap_or(0));
                                            continue;
                                        }
                                        crate::logf!("CLUTCH: Re-key from {} — we're Complete, they have new keys; running a fresh ceremony while the CURRENT chain keeps carrying traffic (era ratchet stage 1: nothing is destroyed until the new era completes)", crate::fp(&contact.handle_proof));
                                        // Only the ceremony ROUND resets. friendship_id and the chains entry stay: sends, express signals and the compose bar ride the current era until completion supersedes it (2026-09-08 — Emma's "cannot send — no friendship chain" mid-ceremony).
                                        contact.clutch_our_keypairs = None;
                                        contact.clutch_round_started = None;
                                        contact.clutch_slots.clear();
                                        contact.ceremony_id = None;
                                        contact.offer_provenances.clear();
                                        contact.prov_ours = None;
                                        contact.prov_theirs = None;
                                        contact.clutch_pending_kem = None;
                                        contact.clutch_offer_sent = false;
                                        contact.clutch_state = ClutchState::Pending;
                                        contact.completed_their_hqc_prefix = None;
                                        rekey_request =
                                            Some((contact.id.clone(), contact.handle_hash));
                                    } else if contact.get_slot(&their_handle_hash).and_then(|s| s.offer_device).is_some_and(|od| od != sender_pubkey) {
                                        // SLOTS ARE KEYED BY DEVICE (2026-09-14): a DIFFERENT device of the same identity offering different keys mid-round is a second instance — refused, the round stays with the device that claimed it. (The same device re-offering new keys below is a genuine restart and is adopted.)
                                        crate::logf!("CLUTCH: offer from device {} but this round is device {}'s — refused (one instance per round)", crate::fp(&sender_pubkey), crate::fp(&contact.get_slot(&their_handle_hash).and_then(|s| s.offer_device).unwrap_or_default()));
                                        continue;
                                    } else {
                                        // Not Complete and they minted NEW keys — their side is running a FRESH ceremony instance (their §4.2 ceremony owner changed, or they discarded and restarted). The old "keep our keys, swap their offer" splice welded half of OUR round onto half of THEIRS: the friend then held offers/completes from mixed instances and dropped the odd one out as "unknown conversation_token" forever. Adopt their new round wholesale instead — discard ours completely; the fallthrough below re-inits slots and stores their fresh offer + provenance; fresh keys of ours arrive via keygen and the drain sends our offer.
                                        // ADOPTION COOLDOWN: a peer that can't HEAR our responses (one-way reachability) re-offers with fresh keys every ~25s; unthrottled adoption re-ran keygen+encap per round (a UI-thread hitch storm, live-pair livelock 2026-07-25). Hold the recently-adopted round instead — our response to it is already in flight/on the relay, and the peer only needs one to land. A genuinely new ceremony attempt survives the ignore (it persists past the window).
                                        const ADOPTION_COOLDOWN: std::time::Duration =
                                            std::time::Duration::from_secs(60);
                                        if contact
                                            .clutch_last_adoption
                                            .is_some_and(|t| t.elapsed() < ADOPTION_COOLDOWN)
                                        {
                                            crate::logf!("CLUTCH: {} re-offered fresh keys {}s after the last adoption — holding our round (adoption cooldown; their receive path is likely down)", crate::fp(&contact.handle_proof), contact.clutch_last_adoption.map(|t| t.elapsed().as_secs()).unwrap_or(0));
                                            continue;
                                        }
                                        contact.clutch_last_adoption =
                                            Some(std::time::Instant::now());
                                        crate::logf!("CLUTCH: {} sent new keys mid-ceremony (state={}) — discarding our round and adopting theirs", crate::fp(&contact.handle_proof), format!("{:?}", contact.clutch_state));
                                        contact.discard_clutch_round();
                                        // GUARDED re-trigger: a keygen already in flight will complete this round (the drain stores + sends our offer) — spawning another here would ping-pong re-keys when both sides discard simultaneously.
                                        if !contact.clutch_keygen_in_progress {
                                            contact.clutch_keygen_in_progress = true;
                                            rekey_request =
                                                Some((contact.id.clone(), contact.handle_hash));
                                        }
                                    }
                                }
                            }
                            // No stored keys = fresh start, accept offer below

                            // Initialize slots if not already done
                            if contact.clutch_slots.is_empty() {
                                contact.init_clutch_slots(our_handle_hash);
                            }

                            // A yielded contact answers the peer's claim: their offer is the round, our yield ends here.
                            if contact.clutch_yielded {
                                crate::logf!("CLUTCH: {} claimed a round (device {}) — yield released, answering", crate::fp(&contact.handle_proof), crate::fp(&sender_pubkey));
                                contact.clutch_yielded = false;
                            }
                            // Store their offer in their slot, with its SIGNING device — the eggs bind the offer-origin device pair, never the pinned one (PartySlot::offer_device).
                            if let Some(slot) = contact.get_slot_mut(&their_handle_hash) {
                                slot.offer = Some(their_offer.clone());
                                slot.offer_device = Some(sender_pubkey);
                                crate::logf!(
                                    "CLUTCH: Stored offer from {} in slot",
                                    crate::fp(&contact.handle_proof)
                                );
                            }

                            // Store OUR offer in OUR slot too — every slot needs offer + a KEM contribution to be complete (PartySlot::is_complete). When their offer arrives first and we go straight to the KEM-response path, our own slot would otherwise keep offer=None forever, so all_slots_complete never fires and the ceremony never runs (the one-sided-nuke re-key stall: we have keys + sent a KEM, but our local offer was never recorded).
                            if contact
                                .get_slot(&our_handle_hash)
                                .map(|s| s.offer.is_none())
                                .unwrap_or(false)
                            {
                                if let Some(ref keypairs) = contact.clutch_our_keypairs {
                                    let our_offer =
                                        clutch::ClutchOfferPayload::from_keypairs(keypairs);
                                    if let Some(local_slot) = contact.get_slot_mut(&our_handle_hash)
                                    {
                                        local_slot.offer = Some(our_offer);
                                        crate::log(
                                            "CLUTCH: Stored our own offer in local slot (on offer-received)",
                                        );
                                    }
                                }
                            }

                            // Store their offer_provenance for ceremony_id derivation
                            if contact.note_offer_provenance(offer_provenance, false) {
                                crate::logf!(
                                    "CLUTCH: Stored offer_provenance from {} (now have {})",
                                    crate::fp(&contact.handle_proof),
                                    contact.offer_provenances.len()
                                );
                            }

                            // Compute ceremony_id if we have all provenances (2 for DM)
                            let required_provenances = 2;
                            if contact.ceremony_id.is_none()
                                && contact.offer_provenances.len() >= required_provenances
                            {
                                use crate::types::CeremonyId;
                                let ceremony_id = *CeremonyId::derive(
                                    &[our_handle_hash, contact.handle_hash],
                                    &contact.offer_provenances,
                                )
                                .as_bytes();
                                contact.ceremony_id = Some(ceremony_id);
                                contact.ceremony_mismatch_streak = 0; // a new ceremony id is a new round: mismatches against the old one no longer count
                                crate::logf!(
                                    "CLUTCH: Derived ceremony_id={}... from {} offer_provenances",
                                    hex::encode(&ceremony_id[..4]),
                                    contact.offer_provenances.len()
                                );

                                // A KEM response queued before ceremony_id existed can drain now — to the decap JOB, not inline (8 PQ opens off the UI thread, 2026-08-15). The drain stores the secrets and runs the completion check.
                                if contact.clutch_pending_kem.is_some()
                                    && !contact.clutch_kem_decap_in_progress
                                {
                                    if let Some(ref local_keys) = contact.clutch_our_keypairs {
                                        let pending_kem =
                                            contact.clutch_pending_kem.take().expect("checked");
                                        contact.clutch_kem_decap_in_progress = true;
                                        decap_spawns.push((
                                            contact.id.clone(),
                                            pending_kem,
                                            local_keys.clone(),
                                        ));
                                        crate::logf!("CLUTCH: Spawning decap for queued KEM from {} (ceremony_id now available)", crate::fp(&contact.handle_proof));
                                    }
                                }
                            }

                            // Persist slot state (offer, provenances, ceremony_id)
                            if let Some(storage) = self.core.storage.as_ref() {
                                if let Err(e) = crate::storage::contacts::save_clutch_slots(
                                    &contact.clutch_slots,
                                    &contact.offer_provenances,
                                    contact.ceremony_id,
                                    &contact.handle_hash,
                                    storage,
                                ) {
                                    crate::logf!(
                                        "CLUTCH: Failed to save slots for {}: {}",
                                        crate::fp(&contact.handle_proof),
                                        e
                                    );
                                }
                            }

                            // If we have keypairs, send our offer (if not sent) and KEM response
                            if let Some(ref keypairs) = contact.clutch_our_keypairs {
                                // Compute conversation_token once for this contact
                                let conv_token = derive_conversation_token(&[
                                    our_handle_hash,
                                    contact.handle_hash,
                                ]);

                                // Send our offer if not already sent
                                if !contact.clutch_offer_sent {
                                    use crate::network::fgtw::protocol::build_clutch_offer_vsf;

                                    let our_offer = ClutchOfferPayload::from_keypairs(keypairs);

                                    // Build VSF and capture our offer_provenance
                                    match build_clutch_offer_vsf(
                                        &conv_token,
                                        &our_offer,
                                        self.core.device_keypair
                                            .as_ref()
                                            .expect("device_keypair set in init")
                                            .public
                                            .as_bytes(),
                                        self.core.device_keypair
                                            .as_ref()
                                            .expect("device_keypair set in init")
                                            .secret
                                            .as_bytes(),
                                        contact
                                            .clutch_round_started
                                            .unwrap_or_else(vsf::eagle_time_oscillations),
                                    ) {
                                        Ok((vsf_bytes, our_offer_provenance)) => {
                                            // Store our offer provenance
                                            if !contact
                                                .offer_provenances
                                                .contains(&our_offer_provenance)
                                            {
                                                contact
                                                    .offer_provenances
                                                    .push(our_offer_provenance);
                                            }

                                            // The offer arrived from sender_addr, so that path is known-reachable — use it as primary and race the contact's other known address as the alternate.
                                            let alt = contact
                                                .race_addrs()
                                                .and_then(|(p, a)| a.or(Some(p)))
                                                .filter(|a| *a != sender_addr);
                                            checker.send_offer(ClutchOfferRequest {
                                                peer_addr: sender_addr,
                                                alt_addr: alt,
                                                vsf_bytes,
                                                recipient_pubkey: contact.device_key().unwrap_or_default(), // unreachable-zero: this arm answers a frame-verified peer; Option-izing the request API is the follow-up
                                                relay_to: contact.relay_device_list(),
                                            });
                                            contact.clutch_offer_sent = true;
                                            // Store local offer in local slot too
                                            if let Some(local_slot) =
                                                contact.get_slot_mut(&our_handle_hash)
                                            {
                                                local_slot.offer = Some(our_offer);
                                            }
                                            crate::logf!(
                                                "CLUTCH: Sent full offer to {} (prov={}...)",
                                                crate::fp(&contact.handle_proof),
                                                hex::encode(&our_offer_provenance[..4])
                                            );

                                            // Compute ceremony_id now that we have both provenances
                                            if contact.ceremony_id.is_none()
                                                && contact.offer_provenances.len()
                                                    >= required_provenances
                                            {
                                                use crate::types::CeremonyId;
                                                let ceremony_id = *CeremonyId::derive(
                                                    &[our_handle_hash, contact.handle_hash],
                                                    &contact.offer_provenances,
                                                )
                                                .as_bytes();
                                                contact.ceremony_id = Some(ceremony_id);
                                                contact.ceremony_mismatch_streak = 0; // a new ceremony id is a new round: mismatches against the old one no longer count
                                                crate::logf!("CLUTCH: Derived ceremony_id={}... after sending offer", hex::encode(&ceremony_id[..4]));
                                            }

                                            // Persist provenance/ceremony_id immediately
                                            if let Some(storage) = self.core.storage.as_ref() {
                                                if let Err(e) =
                                                    crate::storage::contacts::save_clutch_slots(
                                                        &contact.clutch_slots,
                                                        &contact.offer_provenances,
                                                        contact.ceremony_id,
                                                        &contact.handle_hash,
                                                        storage,
                                                    )
                                                {
                                                    crate::logf!(
                                                        "Failed to persist CLUTCH provenance: {}",
                                                        e
                                                    );
                                                }
                                            }
                                        }
                                        Err(e) => {
                                            crate::logf!(
                                                "CLUTCH: Failed to build offer VSF: {}",
                                                e
                                            );
                                        }
                                    }
                                }

                                // Send KEM response (encapsulate to remote pubkeys) Check if we haven't already sent (kem_secrets_to_them in local slot) KEM response requires ceremony_id (for wire format verification)
                                let already_sent_kem = contact
                                    .get_slot(&our_handle_hash)
                                    .map(|s| s.kem_secrets_to_them.is_some())
                                    .unwrap_or(false);

                                // Check for re-send case: we have stored payload from previous send
                                let resend_payload = contact
                                    .get_slot(&our_handle_hash)
                                    .and_then(|s| s.kem_response_for_resend.clone());

                                if let Some(kem_response) = resend_payload {
                                    // Re-send using stored payload
                                    if let Some(ceremony_id) = contact.ceremony_id {
                                        use crate::network::status::ClutchKemResponseRequest;

                                        let alt = contact
                                            .race_addrs()
                                            .and_then(|(p, a)| a.or(Some(p)))
                                            .filter(|a| *a != sender_addr);
                                        checker.send_kem_response(ClutchKemResponseRequest {
                                            peer_addr: sender_addr,
                                            alt_addr: alt,
                                            conversation_token: conv_token,
                                            ceremony_id,
                                            payload: kem_response,
                                            device_pubkey: *self
                                                .core
                                                .device_keypair
                                                .as_ref()
                                                .expect("device_keypair set in init")
                                                .public
                                                .as_bytes(),
                                            device_secret: *self
                                                .core
                                                .device_keypair
                                                .as_ref()
                                                .expect("device_keypair set in init")
                                                .secret
                                                .as_bytes(),
                                            // The device that SIGNED the offer we answer — relay routing keys on it (a relayed offer's source address is the relay itself), and the pinned device may be a sibling that parks this round (field 2026-09-28).
                                            recipient_pubkey: sender_pubkey,
                                            relay_to: {
                                                let mut r = contact.relay_device_list();
                                                r.retain(|d| *d != sender_pubkey);
                                                r.insert(0, sender_pubkey);
                                                r
                                            },
                                        });
                                        crate::logf!(
                                            "CLUTCH: Re-sent KEM response to {}",
                                            crate::fp(&contact.handle_proof)
                                        );
                                    }
                                } else if !already_sent_kem && !contact.clutch_kem_encap_in_progress
                                {
                                    if let Some(ceremony_id) = contact.ceremony_id {
                                        // Defer spawn for KEM encapsulation (to avoid borrow conflict) (PQ crypto is slow ~800ms, would block UI/network)
                                        contact.clutch_kem_encap_in_progress = true;
                                        kem_encap_spawn = Some((
                                            contact.id.clone(),
                                            their_offer.clone(),
                                            ceremony_id,
                                            conv_token,
                                            sender_addr,
                                        ));
                                        crate::logf!(
                                            "CLUTCH: Will spawn KEM encapsulation for {}",
                                            crate::fp(&contact.handle_proof)
                                        );
                                        changed!();
                                    } else {
                                        crate::logf!("CLUTCH: Deferring KEM response to {} - waiting for ceremony_id", crate::fp(&contact.handle_proof));
                                    }
                                }

                                // Check if ceremony is complete (defer to after outer loop) — once per round: a re-sent offer must not re-complete it.
                                if contact.all_slots_complete() {
                                    match contact.ceremony_completion_hold() {
                                        None => {
                                            ceremony_completions.push(idx);
                                            changed!();
                                        }
                                        Some(why) => crate::logf!("CLUTCH: slots complete for {} on a re-sent offer but {} — not completing the round again", crate::fp(&contact.handle_proof), why),
                                    }
                                }
                            } else if contact.clutch_our_keypairs.is_none() {
                                if contact.clutch_keygen_in_progress {
                                    // Keygen already running - don't spawn another
                                    crate::logf!("CLUTCH: Received offer from {} but keygen already in progress - waiting", crate::fp(&contact.handle_proof));
                                } else {
                                    // No keypairs - need to respond (whether Complete or not) If Complete: peer lost their chains, accept re-key If not Complete: restart mid-ceremony or fresh re-key
                                    if contact.clutch_state == ClutchState::Complete {
                                        // A LATE COPY, NOT A RE-KEY. Completion needs the peer's own verified proof, so the peer has the keys; its original offer arriving again (found by the local --group-wave under load: a 573 KB offer reached us 28 s after we completed, long past the cooldown below) is the same key we completed with. Taking it for a re-key reset a finished friendship to Pending, both sides restarted at once, and the history gate then refused the friend as not mutual. The branch above, where we still hold key pairs, has always ignored it.
                                        if contact.offer_repeats_completed_key(&their_offer.hqc256_public) {
                                            crate::logf!("CLUTCH: Ignoring offer from {} — matches the key we already completed with (a late copy, no re-key)", crate::fp(&contact.handle_proof));
                                            continue;
                                        }
                                        // POST-WEAVE RE-KEY COOLDOWN. Completion zeroizes our ephemeral keypairs (is_none here), so a peer's offer that was in flight just before they saw our completion lands right after we weave and would trip the re-key path below — a SPURIOUS re-key that, when both sides do it near-simultaneously, storms into divergent ceremonies (observed: two devices stuck at 5/8 and 7/8 forever). Within the cooldown, ignore the stray offer: a crossed leftover stops within ~1s (the peer completes too). A GENUINE reset peer keeps sending and re-keys once the window passes.
                                        const REKEY_COOLDOWN: std::time::Duration =
                                            std::time::Duration::from_secs(10);
                                        if contact
                                            .clutch_completed_at
                                            .is_some_and(|t| t.elapsed() < REKEY_COOLDOWN)
                                        {
                                            crate::logf!("CLUTCH: Ignoring offer from {} — completed {}ms ago (post-completion re-key cooldown; likely a crossed pre-completion offer, not a reset)", crate::fp(&contact.handle_proof), contact.clutch_completed_at.map(|t| t.elapsed().as_millis()).unwrap_or(0));
                                            continue;
                                        }
                                        // Peer is sending an offer while we think we're Complete. This means either:
                                        // 1. Same HQC prefix: peer missed our KEM response (can't re-send without keypairs)
                                        // 2. Different HQC prefix: peer lost chains, wants re-key
                                        //
                                        // Since we have NO keypairs here (we're in the is_none branch), we can't re-respond even to the same offer. Accept as re-key.
                                        //
                                        // Note: If peer keeps re-sending same offer, both sides will eventually converge on a fresh ceremony (peer will regenerate keys after timeout).
                                        crate::logf!("CLUTCH: Received offer from {} while Complete — peer lost chains, accepting re-key; the current chain keeps carrying traffic until the new era completes", crate::fp(&contact.handle_proof));
                                        // The ceremony ROUND resets; friendship_id and the chains stay live until completion supersedes them (era ratchet stage 1).
                                        contact.discard_clutch_round();
                                        // Re-initialize slots and store their offer (was stored earlier but we just cleared)
                                        contact.init_clutch_slots(our_handle_hash);
                                        if let Some(slot) = contact.get_slot_mut(&their_handle_hash)
                                        {
                                            slot.offer = Some(their_offer.clone());
                                            slot.offer_device = Some(sender_pubkey);
                                        }
                                        // Store their offer_provenance (was cleared, need to re-add)
                                        contact.note_offer_provenance(offer_provenance, false);

                                        // Persist re-key state immediately
                                        if let Some(storage) = self.core.storage.as_ref() {
                                            if let Err(e) =
                                                crate::storage::contacts::save_clutch_slots(
                                                    &contact.clutch_slots,
                                                    &contact.offer_provenances,
                                                    contact.ceremony_id,
                                                    &contact.handle_hash,
                                                    storage,
                                                )
                                            {
                                                crate::logf!(
                                                    "Failed to persist re-key CLUTCH state: {}",
                                                    e
                                                );
                                            }
                                        }

                                        // Trigger keygen for fresh re-key ceremony
                                        contact.clutch_keygen_in_progress = true;
                                        rekey_request =
                                            Some((contact.id.clone(), contact.handle_hash));
                                    } else if contact.clutch_state == ClutchState::AwaitingProof {
                                        // We're waiting for their proof, but they sent an offer. Retransmit-vs-fresh MUST be judged against the PRE-ARRIVAL keys: the fallthrough above already stored this arrival's offer in the slot, so the old slot re-read here compared the offer to ITSELF — every offer (fresh keys included) logged "Ignoring retransmit" and the reset recovery below was unreachable dead code. That plus the give-up latch (proof destroyed at the lifetime cap) was the permanent field wedge.
                                        let is_same_keys = pre_arrival_hqc
                                            .as_ref()
                                            .map(|h| *h == their_offer.hqc256_public)
                                            .unwrap_or(false);
                                        // Zombie gate: no keypairs (this branch) AND no proof left to send (gave up / budget drained / lost at resume) = this round can never conclude on our side, and the peer still offering means theirs can't either. Any offer — same keys or fresh — is the exit ramp.
                                        let unrecoverable = contact.clutch_our_eggs_proof.is_none()
                                            && contact.clutch_proof_resends_left == 0;
                                        if is_same_keys && !unrecoverable {
                                            crate::logf!("CLUTCH: Ignoring retransmit from {} (already AwaitingProof, proof still in flight)", crate::fp(&contact.handle_proof));
                                            break;
                                        }
                                        crate::logf!("CLUTCH: {} offered while we're AwaitingProof {} — discarding the wedged round and adopting their offer", crate::fp(&contact.handle_proof), if is_same_keys { "and we hold no proof to send" } else { "with fresh keys (peer reset)" });
                                        contact.discard_clutch_round();
                                        contact.clutch_proof_retry_lifetime = 0;
                                        contact.clutch_proof_gave_up = false;
                                        contact.init_clutch_slots(our_handle_hash);
                                        if let Some(slot) = contact.get_slot_mut(&their_handle_hash)
                                        {
                                            slot.offer = Some(their_offer.clone());
                                            slot.offer_device = Some(sender_pubkey);
                                        }
                                        contact.note_offer_provenance(offer_provenance, false);
                                        contact.clutch_keygen_in_progress = true;
                                        rekey_request =
                                            Some((contact.id.clone(), contact.handle_hash));
                                    } else {
                                        crate::logf!("CLUTCH: Received offer from {} but no keypairs (state={}) - triggering keygen", crate::fp(&contact.handle_proof), format!("{:?}", contact.clutch_state));
                                        contact.clutch_keygen_in_progress = true;
                                        rekey_request =
                                            Some((contact.id.clone(), contact.handle_hash));
                                    }
                                }
                            }
                            break;
                        }
                    }

                    // Spawn re-key keygen after releasing mutable borrow
                    if let Some((contact_id, their_handle_hash)) = rekey_request {
                        let progress = self.core.spawn_clutch_keygen(contact_id.clone(), our_identity_seed, their_handle_hash);
                        if let Some(c) = self.core.contacts.iter_mut().find(|c| c.id == contact_id) {
                            c.clutch_keygen_progress = Some(progress);
                        }
                    }

                    // Spawn deferred KEM encapsulation after releasing mutable borrow
                    if let Some((contact_id, offer, ceremony_id, conv_token, peer_addr)) =
                        kem_encap_spawn
                    {
                        self.core.spawn_clutch_kem_encap(
                            contact_id,
                            offer,
                            ceremony_id,
                            conv_token,
                            peer_addr,
                        );
                    }
                }

                // CLUTCH KEM response received (~31KB with 4 ciphertexts) Payload is already parsed and signature verified by status.rs
                StatusUpdate::ClutchKemResponseReceived {
                    conversation_token,
                    ceremony_id: received_ceremony_id,
                    sender_pubkey,
                    payload,
                    sender_addr: raw_sender_addr,
                } => {
                    use crate::crypto::clutch::derive_conversation_token;

                    // Normalize to port 4383 (TCP source port is ephemeral)
                    let sender_addr =
                        std::net::SocketAddr::new(raw_sender_addr.ip(), crate::PHOTON_PORT);

                    // Get our handle_hash
                    let our_handle_hash = match self.core.own_party_id()
                    {
                        // PARTY ID (not raw seed): the conversation token + slots key on party ids on the SEND side; the receive path must match or every friend ceremony stalls at "unknown conversation_token".
                        Some(h) => h,
                        None => {
                            #[cfg(feature = "development")]
                            #[cfg(feature = "development")]
                            crate::log("CLUTCH: No user_identity_seed available");
                            continue;
                        }
                    };
                    let our_sibling_pid = self.core.our_sibling_pid();

                    // Find contact by conversation_token. Party-id seam: sibling candidates token with the device-derived pid pair; the resolved "our" id shadows the seed for the whole arm.
                    let (their_handle_hash, our_handle_hash) =
                        match self.core.contacts.iter().find_map(|c| {
                            let our = if c.is_sibling {
                                our_sibling_pid?
                            } else {
                                our_handle_hash
                            };
                            (derive_conversation_token(&[our, c.handle_hash]) == conversation_token)
                                .then_some((c.handle_hash, our))
                        }) {
                            Some(pair) => pair,
                            None => {
                                crate::logf!(
                                "CLUTCH: Received KEM response with unknown conversation_token {}",
                                hex::encode(&conversation_token[..8])
                            );
                                continue;
                            }
                        };
                    // Photon on the alias alone runs no friend ceremony (the keygen pick's gate, conversation.rs): a friend's answer to an offer sent before that gate is dropped.
                    if self.core.session.is_none() && self.core.contacts.iter().any(|c| c.handle_hash == their_handle_hash && !c.is_sibling) {
                        crate::logf!("CLUTCH: KEM response from friend {} — no friend ceremony on the alias alone yet, dropped", crate::fp(&their_handle_hash));
                        continue;
                    }

                    crate::logf!(
                        "CLUTCH: Received KEM response (VSF verified) from {} tok={}...",
                        sender_addr,
                        hex::encode(&conversation_token[..8])
                    );

                    // Gate: sender must be a currently-trusted device of this contact (fold-respecting). See the offer gate for the widen/revoke rationale.
                    let sender_known = self
                        .core
                        .contacts
                        .iter()
                        .find(|c| c.handle_hash == their_handle_hash)
                        .map(|c| self.core.sender_trusted_for(c, &sender_pubkey));
                    match sender_known {
                        None => {
                            #[cfg(feature = "development")]
                            #[cfg(feature = "development")]
                            crate::log("CLUTCH: Received KEM response from unknown contact");
                            continue;
                        }
                        Some(false) => {
                            crate::logf!(
                                "CLUTCH: KEM from untrusted/removed device {} — dropping",
                                hex::encode(&sender_pubkey[..8])
                            );
                            continue;
                        }
                        Some(true) => {}
                    }

                    // The payload is already parsed
                    let their_kem = payload;

                    // Find contact by handle_hash
                    for (_idx, contact) in self.core.contacts.iter_mut().enumerate() {
                        if contact.handle_hash == their_handle_hash {
                            // A relayed message (RELAY_ADDR sentinel) carries no reachable peer address — skip address-learning (storing the sentinel as contact.ip would poison direct sends) and mark the link relay-only, which lights the presence lime-yellow. A direct message clears the flag: direct always wins. Otherwise inbound DATA elects the sending device ACTIVE (the fleet reply-TX rule) and seeds its endpoint, so contact-level addressing follows the device actually talking to us.
                            if sender_addr == crate::network::status::RELAY_ADDR {
                                // A relayed TWIN of a frame that also came direct (senders send ceremony frames both ways) must not undo a validated direct path — that turned a LAN friend amber right after their proof landed (Emma's new device, 2026-10-21). Relay-only is for when nothing direct is proven.
                                if contact.validated_path.is_none() {
                                    contact.reached_via_relay = true;
                                }
                            } else {
                                contact.reached_via_relay = false;
                                contact.ip = Some(sender_addr);
                                contact.active_device = Some(sender_pubkey);
                                let ep = contact.endpoint_mut(&sender_pubkey);
                                ep.note(sender_addr, crate::types::contact::AddrSource::Heard);
                            }
                            // Authenticated CLUTCH traffic from them ⇒ reachable right now ⇒ show online immediately, don't wait for the next pong.
                            if !contact.is_online {
                                contact.is_online = true;
                                changed!();
                                crate::logf!(
                                    "Status: {} is now ONLINE (CLUTCH)",
                                    crate::fp(&contact.handle_proof)
                                );
                            }

                            // Verify ceremony_id matches (if we have one)
                            if let Some(our_ceremony_id) = contact.ceremony_id {
                                if received_ceremony_id != our_ceremony_id {
                                    // Counted toward the breaker (break_wedged_ceremonies): a lone mismatch is a response from a round already replaced; a run of them is two sides that will never agree on their own.
                                    contact.ceremony_mismatch_streak = contact.ceremony_mismatch_streak.saturating_add(1); // WHY/PROOF: a u8 run of mismatches past 255 must stay "wedged", not wrap to fresh
                                    crate::logf!("CLUTCH: ceremony_id mismatch! Received {:02x}{:02x}..., expected {:02x}{:02x}... ({} in a row)", received_ceremony_id[0], received_ceremony_id[1], our_ceremony_id[0], our_ceremony_id[1], contact.ceremony_mismatch_streak);
                                    continue;
                                }
                                contact.ceremony_mismatch_streak = 0;
                            } else {
                                // No ceremony_id yet - check if we have keypairs and if KEM targets them This happens when keypairs are loaded from disk but offers not yet exchanged
                                if let Some(our_keys_cloned) = contact.clutch_our_keypairs.clone() {
                                    let our_hqc_prefix: [u8; 8] =
                                        our_keys_cloned.hqc256_public[..8].try_into().unwrap();
                                    let all_zeros = their_kem.target_hqc_pub_prefix == [0u8; 8];
                                    if !all_zeros
                                        && their_kem.target_hqc_pub_prefix != our_hqc_prefix
                                    {
                                        // KEM targets different keys - truly stale, discard
                                        crate::logf!("CLUTCH: KEM response from {} targets old keys (HQC {}) - discarding", crate::fp(&contact.handle_proof), hex::encode(&their_kem.target_hqc_pub_prefix));
                                        break;
                                    }
                                    // KEM targets our current keys but we don't have ceremony_id yet — which means we haven't processed THEIR offer yet (ceremony_id derives from both offers). We can't complete without their offer (no offer → can't encapsulate our KEM → our slot never completes). QUEUE the KEM and wait for their offer to arrive; the ClutchOfferReceived path drains clutch_pending_kem once both offers are in and ceremony_id is derived. Their offer is a reliable PT stream now, so it WILL arrive — no deadlock. (The old "adopt ceremony_id + decapsulate + break" shortcut left our own slot incomplete and hung CLUTCH Pending forever.)
                                    crate::logf!("CLUTCH: KEM from {} arrived before their offer/ceremony_id - queuing until offer arrives", crate::fp(&contact.handle_proof));
                                    contact.clutch_pending_kem = Some(their_kem.clone());
                                    break;
                                } else {
                                    // No keypairs at all - stale KEM encrypted to unknown keys
                                    crate::logf!("CLUTCH: KEM response from {} arrived before keygen - discarding (encrypted to old keys)", crate::fp(&contact.handle_proof));
                                    break;
                                }
                            }

                            // Initialize slots if needed
                            if contact.clutch_slots.is_empty() {
                                contact.init_clutch_slots(our_handle_hash);
                            }

                            // Verify KEM response targets our CURRENT HQC public key This prevents panics from stale KEM responses encrypted to old keys
                            if let Some(ref our_keys) = contact.clutch_our_keypairs {
                                let our_hqc_prefix: [u8; 8] =
                                    our_keys.hqc256_public[..8].try_into().unwrap();
                                let all_zeros = their_kem.target_hqc_pub_prefix == [0u8; 8];
                                if !all_zeros && their_kem.target_hqc_pub_prefix != our_hqc_prefix {
                                    crate::logf!("CLUTCH: Stale KEM response from {} - target HQC {} != our HQC {} (discarding)", crate::fp(&contact.handle_proof), hex::encode(&their_kem.target_hqc_pub_prefix), hex::encode(&our_hqc_prefix));
                                    break;
                                }
                            }

                            // SLOTS ARE KEYED BY DEVICE (2026-09-14, the competing-instance wedge): the round belongs to the device whose OFFER sits in the slot; a KEM response signed by any other device of the same identity is a second instance and is dropped, never merged into this basket. First device wins; the peer completes exactly one instance per round.
                            if let Some(od) = contact.get_slot(&their_handle_hash).and_then(|s| s.offer_device) {
                                if od != sender_pubkey {
                                    crate::logf!("CLUTCH: KEM response from device {} but this round is device {}'s — dropped (one instance per round)", crate::fp(&sender_pubkey), crate::fp(&od));
                                    break;
                                }
                            }
                            // Duplicate KEM response (peer retransmit): the slot already holds their secrets — drop before spending anything. Pre-2026-08-15 every duplicate re-ran all 8 decapsulations INLINE, so a retransmit storm compounded the very UI freeze that was stalling our reply.
                            if contact
                                .get_slot(&their_handle_hash)
                                .map(|s| s.kem_secrets_from_them.is_some())
                                .unwrap_or(false)
                            {
                                crate::logf!(
                                    "CLUTCH: duplicate KEM response from {} — slot already decapped, dropped",
                                    crate::fp(&contact.handle_proof)
                                );
                                break;
                            }

                            // Hand the KEM response to the decap job — 8 PQ opens are NOT UI-thread work (2026-08-15). The drain (check_clutch_kem_decaps) stores the secrets, backfills our offer, and fires the completion check. An in-flight decap parks the payload in clutch_pending_kem; the keygen tick re-offers it once the flag clears.
                            if let Some(ref local_keys) = contact.clutch_our_keypairs {
                                if contact.clutch_kem_decap_in_progress {
                                    contact.clutch_pending_kem = Some(their_kem.clone());
                                    crate::logf!(
                                        "CLUTCH: decap already in flight for {} — KEM response parked",
                                        crate::fp(&contact.handle_proof)
                                    );
                                } else {
                                    contact.clutch_kem_decap_in_progress = true;
                                    decap_spawns.push((
                                        contact.id.clone(),
                                        their_kem.clone(),
                                        local_keys.clone(),
                                    ));
                                    changed!();
                                }
                            } else {
                                crate::logf!(
                                    "CLUTCH: Received KEM response but no keypairs for {}",
                                    crate::fp(&contact.handle_proof)
                                );
                            }
                            break;
                        }
                    }
                }

                // CLUTCH complete proof received (~200 bytes with eggs_proof) Both parties exchange this to verify they derived identical eggs
                StatusUpdate::ClutchCompleteReceived {
                    conversation_token,
                    ceremony_id: received_ceremony_id,
                    sender_pubkey,
                    payload,
                    sender_addr: raw_sender_addr,
                } => {
                    use crate::crypto::clutch::derive_conversation_token;
                    use crate::types::ClutchState;

                    // Normalize to port 4383 (TCP source port is ephemeral)
                    let sender_addr =
                        std::net::SocketAddr::new(raw_sender_addr.ip(), crate::PHOTON_PORT);

                    crate::logf!(
                        "CLUTCH: Received complete proof (VSF verified) from {} proof={}...",
                        sender_addr,
                        hex::encode(&payload.eggs_proof[..8])
                    );

                    // Find contact by conversation_token. Party-id seam: BOTH participants token on their PARTY IDS (send derives ours via identity_party_id; matching on the raw seed here was the "unknown conversation_token" stall). Sibling candidates token with the device-derived pid pair. (Our id isn't needed downstream — completion derives it internally — so it's discarded.)
                    let our_sibling_pid = self.core.our_sibling_pid();
                    let our_handle_hash = match self.core.own_party_id()
                    {
                        Some(h) => h,
                        None => continue,
                    };
                    let (their_handle_hash, _our_handle_hash) = match self.core.contacts.iter().find_map(
                        |c| {
                            let our = if c.is_sibling {
                                our_sibling_pid?
                            } else {
                                our_handle_hash
                            };
                            (derive_conversation_token(&[our, c.handle_hash]) == conversation_token)
                                .then_some((c.handle_hash, our))
                        },
                    ) {
                        Some(pair) => pair,
                        None => {
                            crate::logf!("CLUTCH: Received complete proof with unknown conversation_token {}", hex::encode(&conversation_token[..8]));
                            continue;
                        }
                    };

                    // Gate: sender must be a currently-trusted device of this contact (fold-respecting). See the offer gate for the widen/revoke rationale.
                    let sender_known = self
                        .core
                        .contacts
                        .iter()
                        .find(|c| c.handle_hash == their_handle_hash)
                        .map(|c| self.core.sender_trusted_for(c, &sender_pubkey));
                    match sender_known {
                        None => {
                            #[cfg(feature = "development")]
                            #[cfg(feature = "development")]
                            crate::log("CLUTCH: Received proof from unknown contact");
                            continue;
                        }
                        Some(false) => {
                            crate::logf!(
                                "CLUTCH: proof from untrusted/removed device {} — dropping",
                                hex::encode(&sender_pubkey[..8])
                            );
                            continue;
                        }
                        Some(true) => {}
                    }

                    // Find contact and process proof
                    let mut newly_complete_idx: Option<usize> = None;
                    for (contact_idx, contact) in self.core.contacts.iter_mut().enumerate() {
                        if contact.handle_hash == their_handle_hash {
                            // A relayed message (RELAY_ADDR sentinel) carries no reachable peer address — skip address-learning (storing the sentinel as contact.ip would poison direct sends) and mark the link relay-only, which lights the presence lime-yellow. A direct message clears the flag: direct always wins. Otherwise inbound DATA elects the sending device ACTIVE (the fleet reply-TX rule) and seeds its endpoint, so contact-level addressing follows the device actually talking to us.
                            if sender_addr == crate::network::status::RELAY_ADDR {
                                // A relayed TWIN of a frame that also came direct (senders send ceremony frames both ways) must not undo a validated direct path — that turned a LAN friend amber right after their proof landed (Emma's new device, 2026-10-21). Relay-only is for when nothing direct is proven.
                                if contact.validated_path.is_none() {
                                    contact.reached_via_relay = true;
                                }
                            } else {
                                contact.reached_via_relay = false;
                                contact.ip = Some(sender_addr);
                                contact.active_device = Some(sender_pubkey);
                                let ep = contact.endpoint_mut(&sender_pubkey);
                                ep.note(sender_addr, crate::types::contact::AddrSource::Heard);
                            }
                            // Authenticated CLUTCH traffic from them ⇒ reachable right now ⇒ show online immediately, don't wait for the next pong.
                            if !contact.is_online {
                                contact.is_online = true;
                                changed!();
                                crate::logf!(
                                    "Status: {} is now ONLINE (CLUTCH)",
                                    crate::fp(&contact.handle_proof)
                                );
                            }
                            // We just received + VSF-verified an authenticated message from them — they're reachable NOW, so reflect online immediately instead of waiting for the next pong (fixes "CLUTCH completed but still shows offline").
                            if !contact.is_online {
                                contact.is_online = true;
                                changed!();
                                crate::logf!(
                                    "Status: {} is now ONLINE (CLUTCH complete)",
                                    crate::fp(&contact.handle_proof)
                                );
                            }

                            // ROUND SCOPING (a permanent-Pending stall): a proof is only meaningful within ITS ceremony round — the wire carries ceremony_id for exactly this, but it was parsed and discarded, so a proof from a superseded round (offer churn, address change, an unwiped peer replaying old state) got compared against OUR round and manufactured "PROOF MISMATCH" out of ordinary echo. If we know our round and theirs differs, drop it here: never stored, never compared. Their CURRENT round's proof rides the resend budget and arrives on its own.
                            if let Some(our_cid) = contact.ceremony_id {
                                if received_ceremony_id != our_cid {
                                    crate::logf!("CLUTCH: proof from {} is for round {}… ours is {}… — cross-round echo dropped", crate::fp(&contact.handle_proof), hex::encode(&received_ceremony_id[..4]), hex::encode(&our_cid[..4]));
                                    break;
                                }
                            }

                            match contact.clutch_state {
                                ClutchState::AwaitingProof => {
                                    // We have our proof - verify theirs matches
                                    if let Some(our_proof) = contact.clutch_our_eggs_proof {
                                        if payload.eggs_proof == our_proof {
                                            // SUCCESS! Both parties computed same eggs
                                            crate::logf!(
                                                "CLUTCH: Proof verified with {}! ✓ proof={}...",
                                                crate::fp(&contact.handle_proof),
                                                hex::encode(&our_proof[..8])
                                            );
                                            contact.clutch_state = ClutchState::Complete;
                                            contact.clutch_mismatch_streak = 0;
                                            contact.clutch_completed_at =
                                                Some(std::time::Instant::now()); // arm the post-completion re-key cooldown (before the ~1s-later weave)
                                                                                 // Fresh ceremony = fresh chain: void any prior weave seal so the probe refires (see the twin reset at the Early-proof-verified site for the full deadlock story).
                                            contact.chain_woven = false;
                                            contact.probe_sent = false;
                                            contact.void_weave_seal_from_previous_chain();
                                            contact.chain_advanced_by_ack = false;
                                            newly_complete_idx = Some(contact_idx);
                                            // Store their HQC pub prefix to detect stale offers after restart
                                            if let Some(their_slot) =
                                                contact.get_slot(&contact.handle_hash)
                                            {
                                                if let Some(ref their_offer) = their_slot.offer {
                                                    let prefix: [u8; 8] = their_offer.hqc256_public
                                                        [..8]
                                                        .try_into()
                                                        .unwrap_or_default();
                                                    contact.completed_their_hqc_prefix =
                                                        Some(prefix);
                                                }
                                            }
                                            // Keep our proof + resend budget: we just verified theirs, but ours may still be in flight or dropped. ping_contacts drains the budget over the next few cycles, then clears it — so neither side strands.
                                            contact.clutch_their_eggs_proof = None;
                                            changed!();

                                            // NOTE: Don't clear PT sends here - our ClutchComplete proof might still be in flight to them. Let it finish.

                                            // Save Complete state to disk immediately
                                            if let Some(storage) = self.core.storage.as_ref() {
                                                if let Err(e) =
                                                    crate::storage::contacts::save_contact(
                                                        contact, storage,
                                                    )
                                                {
                                                    crate::logf!(
                                                        "Failed to save Complete state: {}",
                                                        e
                                                    );
                                                } else {
                                                    crate::logf!(
                                                        "CLUTCH: Saved {} Complete state to disk",
                                                        crate::fp(&contact.handle_proof)
                                                    );
                                                }
                                            }
                                        } else {
                                            // Proof mismatch — NEVER panic; not an attack signal (a forged proof can't pass the read_verified gate). We NO LONGER torch here — the clutch does not rotate (see the matching handler in check_clutch_ceremonies). Torching re-keyed → new time-based provenance → new ceremony_id the peer chased, and over the relay both sides torched faster than the round-trip, staying one generation apart forever. With the clutch pinned, reaching here means a TRANSIENT (eggs computed before the full KEM exchange, or a proof crossed in flight). Keep every ceremony input; the resend redelivers and the next completion recomputes matching eggs from the stable slots.
                                            crate::logf!("CLUTCH: ⚠ PROOF MISMATCH with {} (same round) ours={}... theirs={}... — NOT re-keying (clutch pinned); awaiting their correct proof", crate::fp(&contact.handle_proof), hex::encode(&our_proof[..8]), hex::encode(&payload.eggs_proof[..8]));
                                            // One crossed-in-flight proof is a transient; a STREAK of same-round mismatches is a COMPETING INSTANCE — a third device muxing the shared slots computed different eggs under this round (the 11/12 deadlock: each side reads the other's re-sent foreign proof as "my ClutchComplete was lost" and they re-arm each other forever). §4.2 arbitration: the in-flight side YIELDS — discard this round and stand down for one TTL, so chain replication (adopt-iff-newer) or the next single-owner claimed round converges the friendship. A completed instance always outranks an in-flight one; simultaneous double-yield lands both in Pending where the ceremony-claim LWW serializes the re-run.
                                            contact.clutch_mismatch_streak += 1;
                                            const MISMATCH_YIELD_STREAK: u16 = 3;
                                            if contact.clutch_mismatch_streak >= MISMATCH_YIELD_STREAK {
                                                crate::logf!("CLUTCH: competing ceremony instance with {} (device {}, {} same-round mismatches) — YIELDED: this device answers the peer's next offer and never claims a round for this contact until then (2026-09-14: the old yield discarded and re-ran, colliding again with the instance still running)", crate::fp(&contact.handle_proof), crate::fp(&sender_pubkey), MISMATCH_YIELD_STREAK);
                                                contact.clutch_mismatch_streak = 0;
                                                contact.clutch_yielded = true;
                                                contact.discard_clutch_round();
                                                // Stand down for a JITTERED slice of the round TTL (50-100%): the yield exists to make room for adoption, not to race a fresh keygen into the same collision — and two devices yielding on identical fixed timers would re-collide on the same beat forever.
                                                contact.clutch_round_started =
                                                    Some(vsf::eagle_time_oscillations()
                                                        - super::CLUTCH_ROUND_TTL_OSC
                                                        + crate::jitter(
                                                            super::CLUTCH_ROUND_TTL_OSC,
                                                        ));
                                            }
                                            changed!();
                                        }
                                    } else {
                                        // Race condition: proof arrived before check_clutch_ceremonies processed our ceremony result. Store theirs for when we're ready.
                                        crate::logf!("CLUTCH: Storing early proof from {} (AwaitingProof but our result not processed yet)", crate::fp(&contact.handle_proof));
                                        contact.clutch_their_eggs_proof = Some(payload.eggs_proof);
                                        contact.clutch_their_proof_ceremony =
                                            Some(received_ceremony_id);
                                        changed!();
                                    }
                                }
                                ClutchState::Pending => {
                                    // We haven't computed our proof yet - store theirs for later
                                    crate::logf!("CLUTCH: Storing early proof from {} (we're still in Pending)", crate::fp(&contact.handle_proof));
                                    contact.clutch_their_eggs_proof = Some(payload.eggs_proof);
                                    contact.clutch_their_proof_ceremony =
                                        Some(received_ceremony_id);
                                    changed!();
                                }
                                ClutchState::Complete => {
                                    // We're Complete but the peer is STILL sending its proof — that means our ClutchComplete never reached them (a dropped proof strands them in AwaitingProof forever, since we'd otherwise ignore the duplicate). Treat the duplicate as an implicit re-request: re-arm our proof-resend budget so the next ping cycle re-sends our ClutchComplete. This is the recovery half of the asymmetric-completion bug (the other half is the AwaitingProof side re-sending its proof while the peer is online).
                                    if contact.chain_woven {
                                        // The chain is proven end-to-end (probe exchanged + ACKed), so a duplicate proof is just late network echo — stop rebroadcasting.
                                        crate::logf!("CLUTCH: Ignoring duplicate proof from {} — chain already woven, rebroadcast retired", crate::fp(&contact.handle_proof));
                                    } else if contact.clutch_proof_gave_up {
                                        // We already gave up on this peer (lifetime cap): a mismatched ghost re-sending its proof forever must NOT re-arm us — that's the mirror of the AwaitingProof storm and the whole reason for the cap. Swallow it silently (no relay spew back).
                                    } else if contact
                                        .clutch_our_eggs_proof
                                        .is_some_and(|ours| ours != payload.eggs_proof)
                                    {
                                        // A completed ceremony's verified proof EQUALS ours ("both parties computed same eggs") — so a duplicate carrying a DIFFERENT value is not our lost ClutchComplete, it's a COMPETING INSTANCE (a third device's eggs under the muxed slots: the 11/12 deadlock's Complete half). Re-arming answers a foreign instance forever; refuse instead. The completed instance outranks — the sender yields on its own mismatch streak and converges via replication or a fresh claimed round.
                                        crate::logf!("CLUTCH: proof from {} belongs to a competing instance (ours={}... theirs={}...) — Complete stands, not re-arming", crate::fp(&contact.handle_proof), hex::encode(&contact.clutch_our_eggs_proof.unwrap()[..8]), hex::encode(&payload.eggs_proof[..8]));
                                    } else if contact.clutch_our_eggs_proof.is_some()
                                        && contact.ceremony_id.is_some()
                                    {
                                        // Count each re-arm toward the same lifetime cap (do NOT reset it — this is not a fresh round, it's the peer re-requesting). Past the cap, latch gave-up so the ping-and-answer storm terminates.
                                        const PROOF_RETRY_LIFETIME_CAP: u16 = 40;
                                        if contact.clutch_proof_retry_lifetime
                                            >= PROOF_RETRY_LIFETIME_CAP
                                        {
                                            contact.clutch_proof_gave_up = true;
                                            contact.clutch_our_eggs_proof = None;
                                            changed!();
                                            crate::logf!("CLUTCH: giving up proof re-arm to {} — duplicate storm past the lifetime cap (peer can't place our proof); remove & re-add", crate::fp(&contact.handle_proof));
                                        } else {
                                            contact.clutch_proof_resends_left = 5;
                                            contact.clutch_proof_retry_lifetime += 1;
                                            changed!();
                                            crate::logf!("CLUTCH: Re-arming proof resend to {} — they re-sent their proof (our ClutchComplete was likely lost)", crate::fp(&contact.handle_proof));
                                        }
                                    } else {
                                        crate::logf!("CLUTCH: Duplicate proof from {} but our proof/ceremony cleared — cannot re-send", crate::fp(&contact.handle_proof));
                                    }
                                }
                            }
                            break;
                        }
                    }
                    // If this proof took the contact to Complete, fire the one hidden chain-weave probe — deferred past the outer `checker` borrow like the other helpers.
                    if let Some(idx) = newly_complete_idx {
                        chain_probe_indices.push(idx);
                        // A friendship that just completed (a first weave, or a re-key with a friend who lost theirs) is the other edge an outstanding invitation waits on: the offer sent before it was sealed under a bond the friend could not open (Jeff, 2026-11-04: re-keyed, still online all along, so the online edge never fired).
                        if let Some(id) = self.core.contacts.get(idx).filter(|c| !c.is_sibling).map(|c| c.id.clone()) {
                            if !reoffer_after.contains(&id) {
                                reoffer_after.push(id);
                            }
                        }
                    }
                }

                // LAN peer discovered via broadcast (NAT hairpinning workaround)
                // A sibling of ours answered from this LAN address while its row holds no proven path (the pong could not be matched: a ferros Photon behind its identity service's address answers pings meant for that service). The address is a candidate, pinged now; only a matched pong ever validates it.
                StatusUpdate::SiblingHeardAt { device, addr } => {
                    // An address held but never proven (an older beacon's: the Pro moved .208, .164, .181 across reboots, 2026-11-17) gives way to where the sibling answers now; a proven path is never overwritten.
                    if let (Some(idx), std::net::SocketAddr::V4(v4)) = (self.core.contacts.iter().position(|c| c.is_sibling && c.device_key() == Some(device) && c.validated_path.is_none() && c.p2p_addr.is_none()), addr) {
                        // Only a move is news: the same unproven address again is already being pinged.
                        if (self.core.contacts[idx].local_ip, self.core.contacts[idx].local_port) != (Some(*v4.ip()), Some(v4.port())) {
                            self.core.contacts[idx].local_ip = Some(*v4.ip());
                            self.core.contacts[idx].local_port = Some(v4.port());
                            if !lan_ping_indices.contains(&idx) {
                                lan_ping_indices.push(idx);
                            }
                            changed!();
                            crate::logf!("SIBLING: {} heard at {} on this LAN — pinging it there", crate::fp(&device), addr);
                        }
                    }
                }
                StatusUpdate::LanPeerDiscovered {
                    device_pubkey,
                    handle_proof,
                    lan_addr,
                    via_multicast,
                } => {
                    // The beacon's address whole (a V6 source keeps its scope id); the v4 half alone feeds the contact's hairpin slot and the Wi-Fi Direct subnet test.
                    let port = lan_addr.port();
                    let local_v4 = match lan_addr.ip() {
                        std::net::IpAddr::V4(v) => Some(v),
                        std::net::IpAddr::V6(_) => None,
                    };
                    // THE ANSWER THAT REPLACES THE CADENCE (Nick 2026-11-07, "no timer unless proof"): a device first heard on this network gets one beacon back, straight to it, so two devices find each other in one exchange and nobody beacons on a clock.
                    // Ours goes out at session start and after a network change; everything after that is an answer.
                    if let Some(dk) = device_pubkey {
                        if !self.core.lan_answered.contains(&dk) {
                            self.core.lan_answered.push(dk);
                            let to = lan_addr;
                            if !joiner_beacon_reply.contains(&to) {
                                joiner_beacon_reply.push(to);
                            }
                        }
                    }
                    // An OWN-handle beacon from another device = a machine on this network claiming to be part of (or asking to join) OUR fleet — the proximity evidence the AddDevice tap list runs on. Record it and light any matching candidate immediately; the registry entry it must match is still signature-verified, so a LAN squatter with no valid bindreq never becomes tappable.
                    let own_hp = self.core.our_handle_proof();
                    if Some(handle_proof) == own_hp {
                        if let Some(dk) = device_pubkey {
                            let now = std::time::Instant::now();
                            self.core.lan_heard
                                .retain(|(_, t)| now.duration_since(*t) < LAN_HEARD_FRESH);
                            let from = lan_addr;
                            match self.core.lan_heard_addr.iter_mut().find(|(k, _)| *k == dk) {
                                Some(e) => e.1 = from,
                                None => self.core.lan_heard_addr.push((dk, from)),
                            }
                            // A device under our handle that is none of ours is a joiner: its binding request rides PT, which opens a transfer only for a device vouched for.
                            if !self.core.contacts.iter().any(|c| c.is_sibling && c.device_key() == Some(dk)) {
                                crate::network::status::admit_lan_device(dk, crate::network::status::BIND_REQ_MAX);
                            }
                            if !self.core.contacts.iter().any(|c| c.is_sibling && c.device_key() == Some(dk)) && !self.core.lan_heard.iter().any(|(k, _)| *k == dk) {
                                let to = lan_addr;
                                if !joiner_beacon_reply.contains(&to) {
                                    joiner_beacon_reply.push(to);
                                }
                            }
                            match self.core.lan_heard.iter_mut().find(|(k, _)| *k == dk) {
                                Some(e) => e.1 = now,
                                None => {
                                    self.core.lan_heard.push((dk, now));
                                    crate::logf!(
                                        "LAN: own-handle device {} broadcasting on this network",
                                        hex::encode(&dk[..4])
                                    );
                                }
                            }
                            if !lan_heard_after.contains(&dk) {
                                lan_heard_after.push(dk);
                            }
                        }
                    }
                    // THE JOINER'S SIDE (docs/pairing-v2.md over the mesh): a beacon under the handle this device is joining is a fleet device on this network. The Join machine hands it our request once per stamp (only past the yes), and its being heard closes the window before fgtw.org's registry, the last rung.
                    if self.core.session.is_none() && self.add_join_hp == Some(handle_proof) {
                        let me = self.core.device_keypair.as_ref().map(|kp| kp.public.to_bytes());
                        if let Some(dk) = device_pubkey.filter(|dk| Some(*dk) != me) {
                            join_heard_after.push((dk, lan_addr));
                        }
                    }
                    // WOODS ADD (docs/offgrid.md open house): a pending off-grid add whose derived proof matches this beacon — the beacon IS the registry record (hp in the provenance, device key in `ke`, address in the source). Create the contact and the normal machinery takes over: ping → pong → CLUTCH over the group.
                    if let Some((handle, want_hp)) = self.pending_woods_add.as_ref() {
                        if *want_hp == handle_proof
                            && !self.core.contacts.iter().any(|c| c.handle_proof == handle_proof)
                        {
                            if let Some(dk) = device_pubkey {
                                let handle = handle.clone();
                                crate::logf!(
                                    "add-friend: {} found NEARBY (off-grid) — contact created from the beacon",
                                    handle
                                );
                                let ht = crate::types::HandleText::new(&handle);
                                let mut contact = crate::types::Contact::new(
                                    ht,
                                    handle_proof,
                                    crate::types::DevicePubkey::from_bytes(dk),
                                );
                                let addr = lan_addr;
                                if local_v4.is_some_and(crate::network::traverse::gather::is_wfd_subnet) {
                                    contact.p2p_addr = Some(addr);
                                } else if let Some(v4) = local_v4 {
                                    contact.local_ip = Some(v4);
                                    contact.local_port = Some(port);
                                }
                                self.core.contacts.push(contact);
                                if let (Some(storage), Some(c)) =
                                    (self.core.storage.as_ref(), self.core.contacts.last())
                                {
                                    if let Err(e) =
                                        crate::storage::contacts::save_contact(c, storage)
                                    {
                                        crate::logf!("add-friend: woods contact save failed: {}", e);
                                    }
                                }
                                self.core.events.push(super::app_core::CoreEvent::Toast(tr(Msg::FoundNearby(&handle)).into_owned()));
                                self.pending_woods_add = None;
                                // Found them: quiet the cleartext beacon; the group stays for the ceremony (DRAINED tears it down later).
                                crate::network::wfd::stop_open_house(true);
                                lan_ping_indices.push(self.core.contacts.len() - 1);
                                wfd_beacon_reply = Some(addr);
                                changed!();
                                continue;
                            }
                        }
                    }
                    // A multicast beacon from a Photon sibling of ours with no proven path (or a friend not yet keyed, below) is answered with ours, every time: a session-start beacon reaches only the devices up at that moment, so two Photons that started apart (the desktop reloading while the Pro's Photon beaconed, 2026-11-17) would otherwise never meet. Only that sender, only while its path is unproven, and never a unicast beacon, which is itself an answer: answering answers made the desktop and the Pro ping-pong beacons every 100 ms (2026-11-17).
                    if via_multicast
                        && ((Some(handle_proof) == self.core.our_handle_proof()
                            && device_pubkey.is_some_and(|dk| self.core.contacts.iter().any(|c| c.is_sibling && c.device_key() == Some(dk) && !c.locked_out && c.validated_path.is_none() && !self.core.sibling_awaits_list(c))))
                            // A friend we added and have not keyed with: their add may have started after ours found them, when the one direct reply went unheard. Their beacon on arming is multicast, so it is answered.
                            || self.core.contacts.iter().any(|c| !c.is_sibling && c.handle_proof == handle_proof && !c.is_mutual()))
                    {
                        let to = lan_addr;
                        if !joiner_beacon_reply.contains(&to) {
                            joiner_beacon_reply.push(to);
                        }
                    }
                    // A beacon names its device (ke), so an own-handle beacon from one of our sibling devices says which one it is: its source is that sibling's LAN address, and the sibling is pinged there straight away. This is how a ferros Photon, which reaches neither fgtw.org's phonebook nor the relay, and its siblings find each other on one network (2026-11-16: the desktop and the Pro's Photon only ever tried the relay, and neither ever heard the other).
                    if let Some(dk) = device_pubkey.filter(|_| Some(handle_proof) == self.core.our_handle_proof()) {
                        if let Some(idx) = self.core.contacts.iter().position(|c| c.is_sibling && c.device_key() == Some(dk)) {
                            let c = &mut self.core.contacts[idx];
                            // A beacon repeats the address it gave last time; only a move is a change the screen (the Fleet page's addresses) has to show.
                            let before = (c.p2p_addr, c.local_ip, c.local_port);
                            // The sibling's own address set takes the beacon's address whole (a v6 one with its scope), beside the v4 slots below.
                            let heard_here = c.device_endpoints.iter().any(|e| e.pubkey == dk && e.addrs.iter().any(|a| a.addr == crate::types::contact::canonical_addr(lan_addr)));
                            c.endpoint_mut(&dk).note(lan_addr, crate::types::contact::AddrSource::Beacon);
                            if local_v4.is_some_and(crate::network::traverse::gather::is_wfd_subnet) {
                                c.p2p_addr = Some(lan_addr);
                            } else if let Some(v4) = local_v4 {
                                c.local_ip = Some(v4);
                                c.local_port = Some(port);
                            }
                            let moved = (c.p2p_addr, c.local_ip, c.local_port) != before || !heard_here;
                            if !lan_ping_indices.contains(&idx) {
                                lan_ping_indices.push(idx);
                            }
                            if moved {
                                changed!();
                            }
                        }
                    }
                    // Find contact by handle_proof and store their LAN IP + port. Siblings AND the self-contact are skipped — an own-hp broadcast carries only (hp, port) with no device disambiguation, so it can't say WHICH of our devices it came from; sibling addresses flow via FGTW peer rows + pong source addresses instead.
                    // A source inside the Wi-Fi Direct group subnet routes to `p2p_addr`, NOT `local_ip` — a p2p address must never masquerade as an infra-LAN address (it would hit the foreign-/24 gate and vanish, or survive teardown as a black hole).
                    let is_p2p = local_v4.is_some_and(crate::network::traverse::gather::is_wfd_subnet);
                    for (idx, contact) in self.core.contacts.iter_mut().enumerate() {
                        if !contact.is_sibling
                            && contact.remote_count(&our_handle_hash) > 0
                            && contact.handle_proof == handle_proof
                        {
                            if is_p2p {
                                let addr = lan_addr;
                                if contact.p2p_addr != Some(addr) {
                                    crate::logf!(
                                        "WFD: {} on the group at {}",
                                        crate::fp(&contact.handle_proof),
                                        addr
                                    );
                                    contact.p2p_addr = Some(addr);
                                    lan_ping_indices.push(idx);
                                    changed!();
                                    // Answer-back: our reply beacon teaches THEM our group address. Gated on the learn edge (a repeat beacon changes nothing), which quenches the beacon ping-pong after one round trip each way.
                                    wfd_beacon_reply = Some(addr);
                                }
                                break;
                            }
                            // PER DEVICE (2026-11-01, Emma's desktop and phone on one LAN): the beacon names its device, and that device's own address set takes the LAN address — the contact-level slot below holds one address for the whole person, so two devices on one network overwrote each other and group links never learned either.
                            // Whether this very address was already on the device's set: a v6 beacon moves no v4 slot, so the set's edge is what pings it.
                            let heard_here = device_pubkey.filter(|dk| contact.knows_device(dk)).is_some_and(|dk| contact.device_endpoints.iter().any(|e| e.pubkey == dk && e.addrs.iter().any(|a| a.addr == crate::types::contact::canonical_addr(lan_addr))));
                            if let Some(dk) = device_pubkey.filter(|dk| contact.knows_device(dk)) {
                                contact.endpoint_mut(&dk).note(lan_addr, crate::types::contact::AddrSource::Beacon);
                            }
                            let old_local = contact.local_ip;
                            let old_port = contact.local_port;
                            if let Some(v4) = local_v4 {
                                contact.local_ip = Some(v4);
                                contact.local_port = Some(port);
                            }
                            if (contact.local_ip, contact.local_port) != (old_local, old_port) || !heard_here {
                                crate::logf!(
                                    "LAN: Discovered {} at local {}",
                                    crate::fp(&contact.handle_proof),
                                    lan_addr
                                );
                                // Ping immediately so we don't wait for next scheduled cycle
                                lan_ping_indices.push(idx);
                                changed!();
                            }
                            break;
                        }
                    }
                }
                // A peer asked for our avatar. Policy: reply ONLY if they are a MUTUAL contact — i.e. a completed CLUTCH ceremony, which is cryptographically impossible unless both added each other. A friend gets our avatar straight from us; anyone else is ignored (they fall back to FGTW, or get nothing). We reply with our OWN avatar VSF bytes.
                StatusUpdate::AvatarRequestReceived {
                    sender_pubkey,
                    sender_addr,
                } => {
                    let is_mutual = self
                        .core
                        .contacts
                        .iter()
                        .any(|c| c.knows_device(&sender_pubkey.key) && c.is_mutual());
                    if !is_mutual {
                        crate::log(
                            "Avatar: ignoring avatar request from a non-mutual peer (not Complete)",
                        );
                    } else if let (Some(session), Some(storage), Some(checker)) = (
                        self.core.session.as_ref(),
                        self.core.storage.as_ref(),
                        self.core.status_checker.as_ref(),
                    ) {
                        // Serve the PIN-keyed copy, never the vault bytes: the vault holds the avatar under a seed-derived key that no friend can ever have, so shipping it verbatim hands them a blob that verifies and then fails to decrypt. `avatar_vsf_for_friend` re-encrypts under the pin we handed them, which is byte-for-byte what the FGTW wall serves — including the preferred-name slot.
                        let our_name = self
                            .core
                            .fleet_settings
                            .as_ref()
                            .and_then(|fs| fs.effective("profile.name"))
                            .and_then(crate::storage::fleet_settings::as_text)
                            .filter(|n| !n.is_empty());
                        let served = self
                            .core.ensure_avatar_pin_readonly()
                            .ok_or_else(|| "no avatar pin yet".to_string())
                            .and_then(|pin| {
                                self.core.device_keypair
                                    .as_ref()
                                    .ok_or_else(|| "no device key".to_string())
                                    .and_then(|kp| {
                                        crate::ui::avatar::avatar_vsf_for_friend(
                                            &kp.secret,
                                            &session.identity_seed,
                                            &pin,
                                            our_name.as_deref(),
                                            storage,
                                        )
                                    })
                            });
                        match served {
                            Ok(avatar_vsf) => {
                                crate::logf!(
                                    "Avatar: sending our avatar to mutual peer ({} bytes, pin-keyed)",
                                    avatar_vsf.len()
                                );
                                checker.send_avatar_response(
                                    crate::network::status::AvatarResponseSend {
                                        peer_addr: sender_addr,
                                        recipient_pubkey: *sender_pubkey.as_bytes(),
                                        avatar_vsf,
                                    },
                                );
                            }
                            Err(e) => {
                                crate::logf!(
                                    "Avatar: mutual peer requested avatar — not serving: {}",
                                    e
                                )
                            }
                        }
                    }
                }
                // A peer sent us their avatar. Policy: install ONLY if the responder is a MUTUAL (Complete) contact — otherwise anyone could push us an arbitrary avatar. The wire layer already verified the bytes are signed by responder_pubkey; here we bind that pubkey to a friendship before trusting it. Decode + cache + install on that contact.
                StatusUpdate::AvatarReceived {
                    responder_pubkey,
                    avatar_vsf,
                    sender_addr: _,
                } => {
                    let target = self
                        .core
                        .contacts
                        .iter()
                        .position(|c| c.knows_device(&responder_pubkey.key) && c.is_mutual());
                    match target {
                        None => crate::log(
                            "Avatar: ignoring avatar from a non-mutual peer (not a Complete contact)",
                        ),
                        Some(idx) => {
                            let party_id = self.core.contacts[idx].handle_hash;
                            let owner_hp = self.core.contacts[idx].handle_proof;
                            let mut pin_key = [0u8; 32];
                            pin_key.copy_from_slice(&self.core.contacts[idx].avatar_pin[..32]);
                            // OFF-THREAD: the AVIF-in-VSF decode (dav1d) + the cache write ran inline on the render thread. Small avatars are cheap, but a large one hitches the frame — mirror the FGTW download path: a worker decodes with the PINNED key and caches (party-id scope, so a restart shows it without a round-trip), then delivers the display pixels back over avatar_dl_tx keyed by owner handle_proof, which the existing drain installs on the matching contact next tick.
                            let storage = self.core.storage.as_ref().map(std::sync::Arc::clone);
                            let tx = self.core.avatar_dl_tx.clone();
                            std::thread::spawn(move || {
                                // The direct-served VSF carries the friend's preferred name beside the pixels (same pin).
                                let name =
                                    crate::ui::avatar::avatar_name_with_key(&avatar_vsf, &pin_key);
                                let pixels = crate::ui::avatar::load_avatar_from_bytes_with_key(
                                    &avatar_vsf,
                                    &pin_key,
                                )
                                .map(|(_, vsf_rgb)| {
                                    if let Some(st) = storage.as_ref() {
                                        crate::log_err!(crate::ui::avatar::save_avatar_to_cache_from_seed(
                                            &party_id, &avatar_vsf, st,
                                        ), "cache a peer avatar");
                                    }
                                    vsf_rgb
                                });
                                if pixels.is_none() {
                                    crate::log("Avatar: failed to decode peer avatar bytes");
                                }
                                crate::log_err!(tx.send(crate::ui::avatar::AvatarDownloadResult {
                                    owner: Some(owner_hp),
                                    pixels,
                                    name,
                                }), "hand a downloaded avatar to the UI");
                            });
                        }
                    }
                }

                // A friend (post-reset / new device) is asking for conversation history. Serve one newest-first page from our rārangi rows, sealed under the friendship history key. Authorization is OURS to do (the RX worker only verified the signature): the signer must be a known device of the contact this conversation belongs to, and mutual.
                StatusUpdate::HistoryRequestReceived {
                    conversation_token,
                    before_osc,
                    limit,
                    request_id,
                    sent_osc,
                    relay_copy,
                    sender_pubkey,
                    sender_addr,
                } => {
                    let now = vsf::eagle_time_oscillations();
                    // Staleness cap: a hist_req older than ~10 min is a replay or a badly delayed duplicate — pages are useless to an attacker (sealed) but serving costs us I/O.
                    const HIST_STALE_OSC: i64 = 600 * crate::OSC_PER_SEC;
                    // WHY: `sent_osc` is the REQUESTER's stamp, any i64 the wire carries.
                    // PROOF: `now − i64::MIN` overflows; saturating makes an absurdly old stamp read as stale (dropped) rather than wrapping to a fresh-looking negative.
                    let stale = sent_osc != 0 && (now.saturating_sub(sent_osc) > HIST_STALE_OSC || crate::network::time_base::from_the_future(sent_osc)); // the window is symmetric: a request dated in the future is a replay aimed past the staleness check

                    // Per-conversation dedup (rid) + cadence cap (≥500ms between served pages).
                    let entry = self
                        .core
                        .history_serve
                        .entry(conversation_token)
                        .or_insert_with(|| (0, std::collections::VecDeque::new()));
                    let duplicate = entry.1.contains(&request_id);
                    let too_fast = now - entry.0 < crate::OSC_PER_SEC / 2; // entry.0 is our own last-served stamp (0 before the first)

                    if !stale && !duplicate && !too_fast {
                        entry.0 = now;
                        entry.1.push_back(request_id);
                        while entry.1.len() > 8 {
                            entry.1.pop_front();
                        }

                        // MEMBER route, any size (docs/conversations.md Phase 2): bind token → chains (history key) → the member whose device asked (molecules::member_by_device) — a pair's peer, who must be a mutual contact owning that device, or a standing member of a roster conversation, friended or not (their fold already holds the device). The page comes from the conversation's own table: a roster conversation's id, a pair's derived from the contact (the SHADOW SEAM rule: rows live where the contact derives them).
                        let our_pid = self.core.own_party_id();
                        let friend_route: Option<([u8; 32], [u8; 32], Option<u64>)> = our_pid.and_then(|us| {
                            let (_, chains) = self.core.friendship_chains.iter().find(|(_, c)| c.conversation_token == conversation_token && !c.bond)?;
                            let key = chains.history_key().copied()?;
                            let (_, ci) = super::molecules::member_by_device(&self.core.contacts, &self.core.molecule_peers, &self.core.molecule_rosters, chains, &us, &sender_pubkey.key)?;
                            if chains.molecule {
                                // A friend member still has to own the asking device and be mutual; a stranger passed by their fold.
                                if ci.is_some_and(|ci| !self.core.contacts[ci].knows_device(&sender_pubkey.key) || !self.core.contacts[ci].is_mutual()) {
                                    return None;
                                }
                                return Some((*chains.friendship_id.as_bytes(), key, None));
                            }
                            // Friend chains only — a sibling chain's "other" is ambiguous (both participant pids differ); sibling requests take the FLEET route below.
                            let c = self.core.contacts.get(ci?).filter(|c| !c.is_sibling && c.knows_device(&sender_pubkey.key) && c.is_mutual())?;
                            Some((*c.conversation(&us).id().as_bytes(), key, None))
                        });
                        // FLEET route (fleet history sync): the requester is one of OUR OWN devices — fold-trusted sibling — asking for any conversation we hold. Sealed under the EPOCH hist_page key (the B-arc re-seal), with the epoch on the frame; no spine yet = don't serve — the requester re-requests after our 45s-bounded bootstrap lands, exactly the chain_sync hold rule. The token resolves by DERIVATION from party ids (no chain needed), so a conversation the sibling only knows from the roster — or the self notes conversation — still serves.
                        let route = friend_route.or_else(|| {
                            let sender_is_sibling = self.core.contacts.iter().any(|c| {
                                c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)
                            });
                            if !sender_is_sibling {
                                return None;
                            }
                            // An alias sibling (a ferros Photon of ours) is answered under the pair key our sibling ceremony made with it, never the fleet's (alias_seal_key); a fleet sibling under the epoch's.
                            let (key, k) = match self.core.alias_seal_key(&sender_pubkey.key, b"hist_page") {
                                Some(a) => (a, 0),
                                None => {
                                    let (k, epoch) = self.core.fleet_epoch?;
                                    (crate::crypto::clutch::fleet_epoch_seal_key(&epoch, b"hist_page"), k)
                                }
                            };
                            // The table: a roster conversation's own id, else the conversation the token derives for a contact (notes, a pair, a conversation the sibling knows only from the roster).
                            let table = match self.core.friendship_chains.iter().find(|(_, c)| c.conversation_token == conversation_token && c.molecule) {
                                Some((fid, _)) => *fid.as_bytes(),
                                None => *self.core.conversation_for_token(&conversation_token)?.as_bytes(),
                            };
                            Some((table, key, Some(k)))
                        });

                        if let (Some((table, key, serve_ek)), Some(storage), Some(checker)) =
                            (route, self.core.storage.as_ref(), self.core.status_checker.as_ref())
                        {
                            // OFF THE RENDER THREAD. Serving a page reads and decrypts up to 50 vault rows and then seals them — measured at 2195ms inline, which is what a peer's backfill felt like from inside our own UI. Everything the work needs is copied here (ids, keys, an Arc of storage, a cloned dispatch sender) and the whole read-seal-send runs on a worker; nothing it produces touches app state, so there is no result to drain back.
                            // WHY/PROOF: `limit` is the REQUESTER's — any number off the wire; a page is served at no more than our own row cap and at least one row.
                            let page_limit = (limit as usize)
                                .clamp(1, crate::network::history_pages::MAX_PAGE_ROWS);
                            let storage = Arc::clone(storage);
                            let dispatch = checker.history_dispatch();
                            let kp = self
                                .core
                                .device_keypair
                                .as_ref()
                                .expect("device_keypair set in init");
                            let device_pubkey = *kp.public.as_bytes();
                            let device_secret = *kp.secret.as_bytes();
                            let recipient = *sender_pubkey.as_bytes();
                            let via_relay = sender_addr == crate::network::status::RELAY_ADDR;
                            queue_job(&self.core.seal_job_tx, move || {
                                use crate::network::history_pages::{
                                    seal_history_page, HistoryPagePlain, HistoryRow,
                                };
                                match crate::storage::contacts::load_message_page_in(
                                    &table,
                                    before_osc,
                                    page_limit,
                                    crate::network::history_pages::MAX_PAGE_BYTES,
                                    &storage,
                                ) {
                                    Ok((rows, more)) => {
                                        // Cursor progresses over ALL returned rows (probe rows included) so a probe-heavy stretch can't stall the walk; the probe rows themselves are filtered out of what we ship.
                                        let oldest_osc =
                                            rows.first().map(|m| m.timestamp).unwrap_or(before_osc);
                                        // A friend's page never carries control rows — they are machinery, not the conversation.
                                        let hist_rows: Vec<HistoryRow> = rows
                                            .iter()
                                            .filter(|m| !m.is_control())
                                            .map(HistoryRow::from_message)
                                            .collect();
                                        let page = HistoryPagePlain {
                                            rows: hist_rows,
                                            oldest_osc,
                                            more,
                                        };
                                        match seal_history_page(&page, &key).and_then(|sealed| {
                                            let skf = u32::from_le_bytes(blake3::hash(&key).as_bytes()[..4].try_into().unwrap()) as u64;
                                            crate::network::fgtw::protocol::build_history_page_vsf(
                                                &conversation_token,
                                                &request_id,
                                                serve_ek,
                                                Some(skf),
                                                sealed,
                                                &device_pubkey,
                                                &device_secret,
                                            )
                                        }) {
                                            Ok(vsf_bytes) => {
                                                crate::logf!(
                                                    "HISTORY: serving page ({} rows, more={}) for token {} to {}",
                                                    page.rows.len(),
                                                    page.more,
                                                    crate::fp(&conversation_token),
                                                    sender_addr
                                                );
                                                crate::log_err!(dispatch.send(
                                                    crate::network::status::HistorySendRequest {
                                                        peer_addr: sender_addr,
                                                        alt_addr: None,
                                                        recipient_pubkey: recipient,
                                                        // THE RELAY ONLY WHEN NEEDED (Nick 2026-10-21: "shouldn't be using the relay unless it's absolutely necessary"): the asker knows whether our answers reach it, so it asks for the relay copy after one went unanswered (one-directional reverse paths: 2322 re-requests in one field session) or when no direct path is trusted.
                                                        // A request that came thru the relay is answered thru it, and an asker from before the flag keeps the copy it always got.
                                                        relay_to: if relay_copy.unwrap_or(true) || via_relay { vec![recipient] } else { Vec::new() },
                                                        vsf_bytes,
                                                        tag: None,
                                                    },
                                                ), "queue an attachment send");
                                            }
                                            Err(e) => {
                                                crate::logf!("HISTORY: page build failed: {}", e)
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        crate::logf!("HISTORY: page read failed: {}", e)
                                    }
                                }
                            });
                        } else {
                            // WHICH gate refused (2026-09-01: 528 collapsed rejections in Emma's log couldn't say) — walk the same conditions and name the first failure + the asking device, so a field log convicts the era-split/consent lesion directly.
                            let why = {
                                let by_token = self
                                    .core
                                    .friendship_chains
                                    .iter()
                                    .find(|(_, c)| c.conversation_token == conversation_token);
                                match by_token {
                                    None => format!("no chain for token {} (asked by device {})", hex::encode(&conversation_token[..4]), crate::fp(&sender_pubkey.key)),
                                    Some((_, c)) if c.history_key().is_none() => {
                                        "chain has no history key".to_string()
                                    }
                                    Some(_) => {
                                        let holder = self.core.contacts.iter().find(|c| {
                                            !c.is_sibling && c.knows_device(&sender_pubkey.key)
                                        });
                                        match holder {
                                            None => format!(
                                                "device {} unknown to every friend contact (stale fold / era split)",
                                                crate::fp(&sender_pubkey.key)
                                            ),
                                            Some(c) if !c.is_mutual() => format!(
                                                "device {} belongs to {} but the contact is NOT mutual",
                                                crate::fp(&sender_pubkey.key),
                                                crate::fp(&c.handle_proof)
                                            ),
                                            Some(c) => format!(
                                                "device {} known to {} but not bound to this token's chain",
                                                crate::fp(&sender_pubkey.key),
                                                crate::fp(&c.handle_proof)
                                            ),
                                        }
                                    }
                                }
                            };
                            crate::logf!("HISTORY: request rejected — {}", why);
                        }
                    }
                }

                // Sibling fork repair: a chain_reset frame arrived. Trust gates: outer signature already verified in the RX worker; here the sender must be a known SIBLING device and the sealed nonce must open under OUR fleet key (only fleet members can mint one). Application + echo are deferred past the drain (the repair rebuilds chains and sends frames — both blocked by live borrows here).
                StatusUpdate::PongSealMissing { device } => {
                    // EDGE, not a clock (2026-09-08, the tripwire sweep): the RX worker already sends this ONCE per device (pong_open_failed, cleared only when a tail opens), so the old 10s cooldown guarded exactly one thing — several unkeyed devices reporting in the same drain burst. A per-drain dedup covers that: mark, reseed once after the loop.
                    crate::logf!(
                        "Status: pong-seal reseed requested (tail from {} unopenable)",
                        crate::fp(&device.key)
                    );
                    seal_reseed_requested = true;
                }
                // Attachment blob arrived: authorize the sender (known device), pick the wire key by relationship (sibling → fleet, friend → history), open, verify the content hash, seal to the local blob store. The pill flips from "fetching" to present on the next frame (wrap cache dropped).
                StatusUpdate::AttachBlobReceived {
                    conversation_token,
                    content_hash,
                    sealed,
                    sender_pubkey,
                    sender_addr,
                } => {
                    let known = self.core.attach_peer_known(&sender_pubkey.key, &conversation_token);
                    let wire_key = self.core.attach_wire_key(&sender_pubkey.key, &conversation_token);
                    let seed = self.core.messenger_root();
                    // The sender is not quiet: every ask aimed at it waits on (attach_fetch_retry_tick).
                    if known {
                        self.core.attach_heard.insert(sender_pubkey.key, std::time::Instant::now());
                    }
                    if !known {
                        crate::log("ATTACH: blob from unknown device — dropped");
                    } else if let (Some(wire_key), Some(seed)) = (wire_key, seed) {
                        // OFF-THREAD: an attachment blob is arbitrary-size, and the AEAD open + blake3-over-the-whole-blob + disk store all ran inline on the render thread. A worker does the three, then posts back so the drain (which holds the keypair + checker) sends the attach_have confirm and clears the compose wrap. A hash mismatch or store failure logs and posts nothing.
                        let tx = self.core.attach_installed_tx.clone();
                        // The row's filename, for the re-sniff's extension tiebreak (TIFF-shaped RAWs, zip vs apk).
                        let sniff_name: String = self
                            .core
                            .conversations
                            .iter()
                            .flat_map(|c| c.messages.iter())
                            .find_map(|m| m.file.as_ref().filter(|f| f.addr() == content_hash).map(|f| f.name.clone()))
                            .unwrap_or_default();
                        queue_job(&self.core.attach_job_tx, move || {
                            match kete::decrypt_bytes(&sealed, &wire_key) {
                                // Raw bytes that hash to the name, or a WRAPPER whose header hb it is (storage/wrapped.rs) — either binding is cryptographic.
                                Ok(plain) if crate::storage::blob_binds(&plain, &content_hash) => {
                                    match crate::storage::blob_store(&seed, &content_hash, &plain) {
                                        Ok(()) => {
                                            // A wrapper lands under its hb, and everything downstream (progress, attach_have, the re-sniff) speaks that same address; the sniff reads the unwrapped original, never the VSF header.
                                            if !crate::storage::wrapper_landed_ok(&content_hash) {
                                                return;
                                            }
                                            let sniffed = crate::storage::blob_load(&seed, &content_hash).map(|raw| crate::types::sniff(&raw, &sniff_name));
                                            crate::log_err!(tx.send(AttachInstalled {
                                                sniffed,
                                                manifest: None,
                                                chunk: None,
                                                conversation_token,
                                                content_hash,
                                                sender_pubkey,
                                                sender_addr,
                                                len: plain.len(),
                                            }), "hand an installed attachment to the UI");
                                        }
                                        Err(e) => crate::logf!("ATTACH: blob store failed: {}", e),
                                    }
                                }
                                Ok(_) => crate::log("ATTACH: blob hash mismatch — dropped"),
                                Err(e) => crate::logf!("ATTACH: blob seal open failed: {}", e),
                            }
                        });
                    } else {
                        if wire_key.is_some() {
                            crate::log("ATTACH: a blob arrived before the session — dropped");
                        } else {
                            self.core.say_key_miss_once("a blob", &sender_pubkey.key, &conversation_token);
                        }
                    }
                }
                // CHUNKED ATTACHMENTS (Phase 1): the manifest lands first (small — opened inline), then chunks are verified + stored off-thread; the install drain counts them and fires attach_have when the last one lands.
                StatusUpdate::AttachManifestReceived {
                    conversation_token,
                    content_hash,
                    sealed,
                    sender_pubkey,
                    sender_addr: raw_sender_addr,
                } => {
                    let known = self.core.attach_peer_known(&sender_pubkey.key, &conversation_token);
                    let wire_key = self.core.attach_wire_key(&sender_pubkey.key, &conversation_token);
                    let seed = self.core.messenger_root();
                    if known {
                        self.core.attach_heard.insert(sender_pubkey.key, std::time::Instant::now());
                    }
                    if !known {
                        crate::log("ATTACH: manifest from unknown device — dropped");
                    } else if crate::storage::blob_present(&content_hash) {
                        // A second holder answering an ask we already have whole (the fan-out days), or a late copy: nothing to store, nothing to announce — the progress bar must not reopen on a finished blob.
                        crate::log("ATTACH: manifest for a blob already held here — ignored");
                    } else if let (Some(wire_key), Some(seed)) = (wire_key, seed) {
                        // OFF THE UI THREAD (2026-09-14, Nick's desktop launch hang: 128 manifests arrived in a burst and every store waited on the vault mutex behind the chunk worker's 200-5000 ms fsyncs — 49 s of UI stalls). The seal open, the store and the held-count all ride the seal worker; the drain seeds the progress bar.
                        let tx = self.core.attach_installed_tx.clone();
                        let sender_addr = raw_sender_addr;
                        let sniff_name: String = self
                            .core
                            .conversations
                            .iter()
                            .flat_map(|c| c.messages.iter())
                            .find_map(|m| m.file.as_ref().filter(|f| f.addr() == content_hash).map(|f| f.name.clone()))
                            .unwrap_or_default();
                        // A WRAPPER this device asked for (a row names it as its `fw`): its first chunk is a VSF header, never sniffed.
                        let is_wrapper_fetch = self.core.conversations.iter().flat_map(|c| c.messages.iter()).any(|m| m.file.as_ref().is_some_and(|f| f.wrap == Some(content_hash)));
                        queue_job(&self.core.attach_job_tx, move || {
                            match kete::decrypt_bytes(&sealed, &wire_key).ok().and_then(|p| crate::storage::BlobManifest::from_bytes(&p)) {
                                Some(m) if m.size <= super::attachments::MAX_ATTACH as u64 && m.chunk_size as usize == crate::storage::BLOB_CHUNK_SIZE => {
                                    let total = m.chunks.len() as u32;
                                    match crate::storage::blob_manifest_store(&seed, &content_hash, &m) {
                                        Ok(()) => {
                                            let held = crate::storage::blob_chunks_held(&content_hash).map_or(0, |h| h.iter().filter(|x| **x).count()) as u32;
                                            crate::logf!("ATTACH: manifest stored — {} chunk(s), {} bytes, {} already held", total, m.size, held);
                                            // Every chunk overtook the manifest (all stored at their own hashes): the blob is whole the moment the manifest lands — install it now, there is no last chunk left to do it.
                                            if held >= total && total > 0 {
                                                crate::storage::blob_presence_forget(&content_hash);
                                                if crate::storage::blob_present_probe_now(&content_hash) {
                                                    // A whole blob, checked before it counts as landed; a WRAPPER's kind lives in its head (its first chunk is a VSF header, not the file), a raw blob's is sniffed from its first chunk.
                                                    if !crate::storage::wrapper_landed_ok(&content_hash) {
                                                        return;
                                                    }
                                                    let sniffed = if is_wrapper_fetch { None } else { crate::storage::blob_chunk_load(&m.chunks[0]).map(|first| crate::types::sniff(&first, &sniff_name)) };
                                                    crate::log_err!(tx.send(AttachInstalled {
                                                        sniffed,
                                                        manifest: None,
                                                        chunk: Some((total - 1, total, true)),
                                                        conversation_token,
                                                        content_hash,
                                                        sender_pubkey,
                                                        sender_addr,
                                                        len: m.size as usize,
                                                    }), "hand an installed attachment to the UI");
                                                    return;
                                                }
                                            }
                                            crate::log_err!(tx.send(AttachInstalled {
                                                sniffed: None,
                                                manifest: Some((held, total)),
                                                chunk: None,
                                                conversation_token,
                                                content_hash,
                                                sender_pubkey,
                                                sender_addr,
                                                len: 0,
                                            }), "hand an installed attachment to the UI");
                                        }
                                        Err(e) => crate::logf!("ATTACH: manifest store failed: {}", e),
                                    }
                                }
                                Some(_) => crate::log("ATTACH: manifest refused — size or chunk geometry out of bounds"),
                                None => crate::log("ATTACH: manifest seal open / decode failed — dropped"),
                            }
                        });
                    } else {
                        if wire_key.is_some() {
                            crate::log("ATTACH: a manifest arrived before the session — dropped");
                        } else {
                            self.core.say_key_miss_once("a manifest", &sender_pubkey.key, &conversation_token);
                        }
                    }
                }
                StatusUpdate::AttachChunkReceived {
                    conversation_token,
                    content_hash,
                    index,
                    sealed,
                    sender_pubkey,
                    sender_addr,
                } => {
                    let known = self.core.attach_peer_known(&sender_pubkey.key, &conversation_token);
                    let wire_key = self.core.attach_wire_key(&sender_pubkey.key, &conversation_token);
                    let seed = self.core.messenger_root();
                    if known {
                        self.core.attach_heard.insert(sender_pubkey.key, std::time::Instant::now());
                    }
                    if !known {
                        crate::log("ATTACH: chunk from unknown device — dropped");
                    } else if crate::storage::blob_present(&content_hash) {
                        // The blob is whole already — a late or duplicate chunk is dropped before the seal open and the store (it used to be re-stored and re-counted: 28 "complete" lines for three pigeons).
                    } else if let (Some(wire_key), Some(seed)) = (wire_key, seed) {
                        let tx = self.core.attach_installed_tx.clone();
                        let sniff_name: String = self
                            .core
                            .conversations
                            .iter()
                            .flat_map(|c| c.messages.iter())
                            .find_map(|m| m.file.as_ref().filter(|f| f.addr() == content_hash).map(|f| f.name.clone()))
                            .unwrap_or_default();
                        // A chunk of a WRAPPER this device asked for (a row names it as its `fw`).
                        let is_wrapper_fetch = self.core.conversations.iter().flat_map(|c| c.messages.iter()).any(|m| m.file.as_ref().is_some_and(|f| f.wrap == Some(content_hash)));
                        // Gathered, not stored one by one: the attach worker's drain lands every chunk that arrived meanwhile under one vault commit (see ChunkIntake).
                        intake_chunk(
                            &self.core.attach_chunk_intake,
                            &self.core.attach_job_tx,
                            PendingChunk { conversation_token, content_hash, index, sealed, sender_pubkey, sender_addr, wire_key, seed, sniff_name, is_wrapper_fetch, tx },
                        );
                    } else {
                        if wire_key.is_some() {
                            crate::log("ATTACH: a chunk arrived before the session — dropped");
                        } else {
                            self.core.say_key_miss_once("a chunk", &sender_pubkey.key, &conversation_token);
                        }
                    }
                }
                // A bridge pigeon chunk: into its spool (a 256 KB pwrite — brief), and once the spool is whole, the decrypt-walk + landing run on the seal worker.
                // Field-level borrows only (this handler holds `checker` borrowed from status_checker throughout), which is why this is inline rather than a &mut self method.
                StatusUpdate::PigeonChunkReceived { content_hash, index, sealed, size, sealed_name, sender_pubkey } => {
                    pigeon_chunks_after.push((content_hash, index, sealed, size, sealed_name, sender_pubkey.key));
                }
                StatusUpdate::PigeonWantReceived { content_hash, want, sender_pubkey } => {
                    pigeon_wants_after.push((content_hash, want, sender_pubkey.key));
                }
                StatusUpdate::FleetBridgeReceived { doc, sender_pubkey } => {
                    fleet_bridge_after.push((doc, sender_pubkey.key));
                }
                StatusUpdate::FleetBridgePlain { doc, from } => {
                    fleet_bridge_plain_after.push((doc, from));
                }
                // Throttled PT transfer progress — drives the pill progress bars.
                StatusUpdate::AttachProgress(snap) => {
                    self.core.attach_progress = snap;
                    if matches!(self.state, AppState::Conversation) {
                        changed!();
                    }
                }
                // A bridge host's word on a pigeon we dropped — moves the row's bar.
                StatusUpdate::PigeonAckReceived { content_hash, got, of, sender_pubkey } => {
                    pigeon_acks_after.push((content_hash, got, of, sender_pubkey.key));
                }
                // Blob-landed confirmation from the receiver: the sender's pill flips to delivered.
                StatusUpdate::AttachHaveReceived {
                    content_hash,
                    sender_pubkey,
                } => {
                    if self
                        .core
                        .contacts
                        .iter()
                        .any(|c| c.knows_device(&sender_pubkey.key))
                    {
                        self.core.attach_confirmed.insert(content_hash);
                        self.core.attach_send_total.remove(&content_hash);
                        self.msg_wrap = None;
                        changed!();
                    }
                }
                StatusUpdate::AttachNoneReceived { content_hash, sender_pubkey } => {
                    fetch_none_after.push((content_hash, sender_pubkey.key));
                }
                StatusUpdate::PeerUnreachable { addr, device } => {
                    // The transport's death edge for an address ends any trust in it as a message path: the relay copy rides again from the next send (the 21:05 photon of 2026-11-12 went to an address PT had declared dead 86 minutes earlier).
                    if let Some(dead) = addr.map(crate::network::udp::canon_socketaddr) {
                        for c in self.core.contacts.iter_mut() {
                            if c.direct_confirmed.is_some_and(|d| crate::network::udp::canon_socketaddr(d) == dead) {
                                c.direct_confirmed = None;
                                crate::logf!("TRAVERSE: {} direct path {} stopped answering — relay copies resume", crate::fp(&c.handle_proof), dead);
                            }
                        }
                    }
                    fetch_unreachable_after.push((addr, device));
                }
                // An unknown device answered for a device we know: whoever owns `pinged` has a fleet our fold has not caught up with — refresh that one fold, once per responder (the edge that would have healed Emma's new device in seconds instead of hours, 2026-10-21).
                StatusUpdate::ForeignResponder { responder, pinged } => {
                    // The address we hold for `pinged` is another device's: a file ask aimed there will be answered by the wrong device or not at all, so it ends now and the tick asks the next (2026-11-01: an ask for Emma's offline phone sat four hours while her other devices answered its pings).
                    wrong_responders_after.push((pinged.key, responder.key));
                    if !self.core.contacts.iter().any(|c| c.knows_device(&responder.key)) && self.core.stale_fold_refreshed.insert(responder.key) {
                        if let Some(c) = self.core.contacts.iter().find(|c| c.knows_device(&pinged.key)) {
                            crate::logf!(
                                "FLEET: device {} answered for {}'s device {} but no fold knows it — refreshing {}'s fleet",
                                crate::fp(&responder.key),
                                c.display_name(),
                                crate::fp(&pinged.key),
                                c.display_name()
                            );
                            stale_folds_after.push(c.handle_proof);
                        }
                    } else if let Some(c) = self.core.contacts.iter().find(|c| !c.is_sibling && c.knows_device(&pinged.key) && c.knows_device(&responder.key)) {
                        // A KNOWN device of the same friend keeps answering for the one we pinged: the pinged key may be one their fleet has released, which only a fresh fold drops (Brittany 2026-11-12: 865 pongs for c9b5f417 answered by 9ffdecc9, never re-read because both were known).
                        // The edge is the first such answer for this pinged device since a fold last changed; the fold drain clears it.
                        if self.core.cross_answer_refreshed.insert(pinged.key) {
                            crate::logf!(
                                "FLEET: {}'s device {} answered for their device {} — refreshing {}'s fleet in case that key was released",
                                c.display_name(),
                                crate::fp(&responder.key),
                                crate::fp(&pinged.key),
                                c.display_name()
                            );
                            stale_folds_after.push(c.handle_proof);
                        }
                    }
                }
                // Departure have-set exchange (holdings.rs): only a live member of OUR fleet may ask what we hold, or answer our ask.
                StatusUpdate::HoldingsReceived {
                    kind,
                    nonce,
                    sealed,
                    sender_pubkey,
                    sender_addr,
                } => {
                    if !self.core.contacts.iter().any(|c| {
                        c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)
                    }) {
                        continue;
                    }
                    holdings_after.push((kind, nonce, sealed, sender_pubkey.key, sender_addr));
                }
                // A peer wants a blob we may hold: authorize, seal under the requester-relationship key, answer over PT (relay reply when the request came thru the pipe).
                StatusUpdate::AttachReqReceived {
                    conversation_token,
                    content_hash,
                    want,
                    frame_hash,
                    sender_pubkey,
                    sender_addr,
                } => {
                    let known = self.core.attach_peer_known(&sender_pubkey.key, &conversation_token);
                    let seed = self.core.messenger_root();
                    // THE RELAY COPY ONLY WHERE THE DIRECT LEG IS UNPROVEN (field 2026-09-17, Nick: "re-uploads/replications of pigeons"): every served chunk went out twice — PT direct AND a Cloudflare relay copy, unconditionally — so a 142 MB pigeon cost 284 MB and every relay byte. A requester we hold a punch-validated path to gets the direct leg alone (PT is reliable on it); a relay-injected request, or a requester with no validated path, still gets the relay copy — that is the one-directional-reverse-path case the copy existed for.
                    let relay_needed = crate::network::traverse::gather::is_bogus_addr(&sender_addr)
                        || !self.core.contacts.iter().any(|c| c.knows_device(&sender_pubkey.key) && c.validated_path.is_some());
                    // ONE ASK, ONE ANSWER, WITH NO WINDOW (Nick 2026-10-21; it was "the same request within 10 s", which also dropped a real re-ask after a fast failure and re-served a relay copy landing late): the direct and relay copies of one ask are the same signed bytes, so a frame already seen is a copy; a whole-blob ask racing a serve of the same blob to the same device is answered by that serve, until its job ends (the second serve of 262 chunks three seconds after the first was the log's biggest re-upload).
                    const ASKS_SEEN_CAP: usize = 512;
                    let copy = self.core.attach_asks_seen.contains(&frame_hash);
                    let served_key = (sender_pubkey.key, content_hash);
                    let racing = !copy && want.is_none() && self.core.attach_serving.lock().is_ok_and(|s| s.contains(&served_key));
                    if known && !copy {
                        self.core.attach_asks_seen.push_back(frame_hash);
                        if self.core.attach_asks_seen.len() > ASKS_SEEN_CAP {
                            self.core.attach_asks_seen.pop_front();
                        }
                    }
                    if !known {
                        crate::log("ATTACH: request from unknown device — ignored");
                    } else if copy {
                        crate::log("ATTACH: a second copy of an ask already answered (direct + relay) — dropped");
                    } else if racing {
                        crate::log("ATTACH: a serve of this blob to that device is still running — it answers this ask");
                    } else if let (Some(seed), Some(wire_key), Some(kp)) = (
                        seed,
                        self.core.attach_wire_key(&sender_pubkey.key, &conversation_token),
                        self.core.device_keypair.as_ref(),
                    ) {
                        // OFF-THREAD: serving a blob is a vault read + a kete seal over an ARBITRARY-size file — both ran inline on the render thread. Authorization stays here; the worker loads, seals, builds, and dispatches.
                        let kp_pub = *kp.public.as_bytes();
                        let kp_sec = *kp.secret.as_bytes();
                        let dispatch = checker.history_dispatch();
                        // A whole-blob serve holds its place in `attach_serving` until its job ends, however it returns.
                        let serving = want.is_none().then(|| {
                            if let Ok(mut s) = self.core.attach_serving.lock() {
                                s.insert(served_key);
                            }
                            super::AttachServing { set: self.core.attach_serving.clone(), key: served_key }
                        });
                        queue_job(&self.core.attach_job_tx, move || {
                            // Held to the end of the job: its Drop frees this serve's slot.
                            let _serving = serving;
                            // CHUNKED (Phase 1): a manifest here means the blob is served as manifest + chunks — all of them, or only the requester's WANT bitmap (a resume, which already holds the manifest).
                            // A whole-value blob past the chunk size (a recording kept before 2026-09-11) is re-stored chunked on its first request, so it too travels a piece at a time.
                            // Every load here is the WIRE load: the bytes stored under the name, a wrapper as the wrapper, so what goes out binds to the name the requester asked by.
                            if crate::storage::blob_manifest(&content_hash).is_none() {
                                if let Some(plain) = crate::storage::blob_load_wire(&seed, &content_hash) {
                                    if plain.len() > crate::storage::BLOB_CHUNK_SIZE {
                                        match crate::storage::blob_store_any(&seed, &content_hash, &plain) {
                                            Ok(_) => crate::logf!("ATTACH: chunked a {} byte whole blob for serving", plain.len()),
                                            Err(e) => crate::logf!("ATTACH: could not chunk the whole blob: {}", e),
                                        }
                                    }
                                }
                            }
                            if let Some(m) = crate::storage::blob_manifest(&content_hash) {
                                let mut sent = 0usize;
                                if want.is_none() {
                                    if let Ok(vsf_bytes) = kete::encrypt_bytes(&m.to_bytes(), &wire_key).and_then(|sealed| {
                                        crate::network::fgtw::protocol::build_attach_manifest_vsf(&conversation_token, &content_hash, sealed, &kp_pub, &kp_sec)
                                    }) {
                                        crate::log_err!(dispatch.send(crate::network::status::HistorySendRequest {
                                            peer_addr: sender_addr,
                                            alt_addr: None,
                                            recipient_pubkey: sender_pubkey.key,
                                            vsf_bytes,
                                            // The relay only when needed (Nick 2026-10-21), the same rule as the chunks below.
                                            relay_to: if relay_needed { vec![sender_pubkey.key] } else { Vec::new() },
                                            tag: None,
                                        }), "queue an attachment serve");
                                    }
                                }
                                for (i, h) in m.chunks.iter().enumerate() {
                                    if want.as_deref().is_some_and(|w| !crate::storage::BlobManifest::wanted(w, i)) {
                                        continue;
                                    }
                                    let Some(plain) = crate::storage::blob_chunk_load(h) else {
                                        continue; // a chunk we lack — the requester asks the rest of the fleet too
                                    };
                                    if let Ok(vsf_bytes) = kete::encrypt_bytes(&plain, &wire_key).and_then(|sealed| {
                                        crate::network::fgtw::protocol::build_attach_chunk_vsf(&conversation_token, &content_hash, i as u32, sealed, &kp_pub, &kp_sec)
                                    }) {
                                        crate::log_err!(dispatch.send(crate::network::status::HistorySendRequest {
                                            peer_addr: sender_addr,
                                            alt_addr: None,
                                            recipient_pubkey: sender_pubkey.key,
                                            vsf_bytes,
                                            relay_to: if relay_needed { vec![sender_pubkey.key] } else { Vec::new() },
                                            tag: None,
                                        }), "queue an attachment serve");
                                        sent += 1;
                                    }
                                }
                                crate::logf!("ATTACH: served chunked request — {} of {} chunk(s){}{}", sent, m.chunks.len(), if want.is_some() { " (resume)" } else { " + manifest" }, if relay_needed { " (direct + relay copy)" } else { " (direct only)" });
                                // A resume we hold none of the wanted chunks for would otherwise get silence: answer "not held" so the asker moves on.
                                if sent == 0 && want.is_some() {
                                    if let Ok(vsf_bytes) = crate::network::fgtw::protocol::build_attach_none_vsf(&conversation_token, &content_hash, &kp_pub, &kp_sec) {
                                        crate::log_err!(dispatch.send(crate::network::status::HistorySendRequest {
                                            peer_addr: sender_addr,
                                            alt_addr: None,
                                            recipient_pubkey: sender_pubkey.key,
                                            vsf_bytes,
                                            // The one answer the asker's fetch waits on rides the relay too, whatever the path: a few hundred bytes, and a lost direct copy stranded the fetch (2026-10-28, right after a restart).
                                            relay_to: vec![sender_pubkey.key],
                                            tag: None,
                                        }), "queue an attachment serve");
                                    }
                                }
                                return;
                            }
                            let Some(plain) = crate::storage::blob_load_wire(&seed, &content_hash)
                            else {
                                // EVERY ASK GETS AN ANSWER (Nick 2026-10-21: "I don't like timers"): "not held" is the edge the asker moves on at, where it used to wait out a silence.
                                crate::log("ATTACH: requested blob not held here — answering so");
                                if let Ok(vsf_bytes) = crate::network::fgtw::protocol::build_attach_none_vsf(&conversation_token, &content_hash, &kp_pub, &kp_sec) {
                                    crate::log_err!(dispatch.send(crate::network::status::HistorySendRequest {
                                        peer_addr: sender_addr,
                                        alt_addr: None,
                                        recipient_pubkey: sender_pubkey.key,
                                        vsf_bytes,
                                        // The one answer the asker's fetch waits on rides the relay too, whatever the path: a few hundred bytes, and a lost direct copy stranded the fetch (2026-10-28, right after a restart).
                                        relay_to: vec![sender_pubkey.key],
                                        tag: None,
                                    }), "queue an attachment serve");
                                }
                                return;
                            };
                            match kete::encrypt_bytes(&plain, &wire_key).and_then(|sealed| {
                                crate::network::fgtw::protocol::build_attach_blob_vsf(
                                    &conversation_token,
                                    &content_hash,
                                    sealed,
                                    &kp_pub,
                                    &kp_sec,
                                )
                            }) {
                                Ok(vsf_bytes) => {
                                    // A relay-injected request has no routable src addr — the always-carried relay copy answers back thru the pipe.
                                    crate::log_err!(dispatch.send(crate::network::status::HistorySendRequest {
                                            peer_addr: sender_addr,
                                            alt_addr: None,
                                            recipient_pubkey: sender_pubkey.key,
                                            vsf_bytes,
                                            relay_to: if relay_needed { vec![sender_pubkey.key] } else { Vec::new() }, // the relay copy only where the direct leg is unproven (see relay_needed above),
                                            tag: None,
                                        }), "queue a history page reply");
                                    crate::log("ATTACH: served blob request");
                                }
                                Err(e) => {
                                    crate::logf!("ATTACH: serve frame build failed: {}", e)
                                }
                            }
                        });
                    }
                }
                StatusUpdate::ChainSyncReceived {
                    conversation_token,
                    epoch_k,
                    sealed,
                    sender_pubkey,
                } => {
                    // Trust gate: only a fold-verified sibling device may replace chain state. Re-checked at the drain — lockout can land between dispatch and the worker finishing.
                    if !self.core.contacts.iter().any(|c| {
                        c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)
                    }) {
                        crate::log(
                            "CHAIN-SYNC: frame from a non-sibling or unknown device — dropped",
                        );
                        continue;
                    }
                    // An ALIAS sibling's frame (a ferros Photon's, or the fleet's to one) opens under the pair key our sibling ceremony made with it (alias_seal_key, 2026-11-18), whatever epoch it names; it never asks for spine state, which an alias sibling neither holds nor serves.
                    let alias_key = self.core.alias_seal_key(&sender_pubkey.key, b"chain_sync");
                    // The B3 re-seal: a fleet sibling's blob opens under the chain_sync key of the epoch it names — current, or prev across a checkpoint crossing. A frame ahead of our spine means we lag; ask the sender to serve its state and drop (the chain re-pushes on its next advance).
                    let epoch = match (self.core.fleet_epoch, self.core.fleet_epoch_prev) {
                        (Some((k, e)), _) if k == epoch_k => Some(e),
                        (_, Some((k, e))) if k == epoch_k => Some(e),
                        _ => None,
                    };
                    let keys: Vec<[u8; 32]> = alias_key.into_iter().chain(epoch.map(|e| crate::crypto::clutch::fleet_epoch_seal_key(&e, b"chain_sync"))).collect();
                    // No key to open it: from an alias sibling whose pair secret is not read here yet (or on the alias alone, where every sibling is one) it is dropped, never a spine request; its next push, or our owed serve, lands once the pair is read.
                    if keys.is_empty() && (self.core.alias_alone() || self.core.alias_sibling_root(&sender_pubkey.key, &self.core.fleet_members_held()).is_some()) {
                        crate::logf!("CHAIN-SYNC: frame from alias sibling {} before its pair secret is read here — dropped", crate::fp(&sender_pubkey.key));
                        continue;
                    }
                    if keys.is_empty() {
                        let our_k = self.core.fleet_epoch.map(|(k, _)| k).unwrap_or(0);
                        crate::logf!("CKPT: chain_sync sealed at k={} but our spine is at k={} — requesting state from {}", epoch_k, our_k, crate::fp(&sender_pubkey.key));
                        if let Some(kp) = self.core.device_keypair.as_ref() {
                            if let Ok(frame) = crate::network::fgtw::protocol::build_ckpt_req_vsf(
                                our_k,
                                kp.public.as_bytes(),
                                kp.secret.as_bytes(),
                            ) {
                                self.core.dispatch_frame_to_siblings(frame);
                            }
                        }
                        continue;
                    }
                    // OFF-THREAD: the kete open + VSF decode ran inline — 17KB+ per lane, and a fresh sibling join repushes EVERY friendship at once (an adopt storm on the render thread). The worker opens and decodes; the adopt (cheap position compares) runs in drain_chain_syncs.
                    let tx = self.core.chain_sync_opened_tx.clone();
                    let wake = self.core.event_proxy.clone();
                    queue_job(&self.core.seal_job_tx, move || {
                        let Some(plain) = super::sync::open_chain_sync(&sealed, &keys) else {
                            crate::log("CHAIN-SYNC: blob failed to open under the pair key or the epoch chain_sync key — dropped (stale epoch?)");
                            return;
                        };
                        let incoming =
                            match crate::storage::friendship::chains_from_vsf_bytes(&plain) {
                                Ok(c) => c,
                                Err(e) => {
                                    crate::logf!("CHAIN-SYNC: decode failed: {} — dropped", e);
                                    return;
                                }
                            };
                        if incoming.conversation_token != conversation_token {
                            crate::log("CHAIN-SYNC: inner token mismatch — dropped");
                            return;
                        }
                        crate::log_err!(tx.send(ChainSyncOpened {
                            conversation_token,
                            sender_pubkey,
                            incoming,
                        }), "hand an opened chain sync to the UI");
                        if let Some(w) = wake.as_ref() {
                            wake_ui(w);
                        }
                    });
                }

                // A checkpoint minter's root hand-off: open-success under the k−1 ckpt_root key is member-grade authentication (only fleet devices past epoch k−1 hold it); the chain's public commitment is MEANT to be reconciled at refold (not built — TICKETS, fleet epoch spine residue) as defence-in-depth, never as the liveness gate.
                StatusUpdate::CkptRootReceived {
                    k,
                    fanout_epoch,
                    sealed,
                    sender_pubkey,
                } => {
                    if !self.core.contacts.iter().any(|c| {
                        c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)
                    }) {
                        crate::log(
                            "CKPT: root frame from a non-sibling or unknown device — dropped",
                        );
                        continue;
                    }
                    let (Some((our_k, our_epoch)), Some(fleet_key)) =
                        (self.core.fleet_epoch, self.core.fleet_key_cached())
                    else {
                        continue;
                    };
                    if k != our_k + 1 {
                        if k > our_k + 1 {
                            // More than one checkpoint ahead — sequential root-opening can't bridge it; jump via state serve.
                            if let Some(kp) = self.core.device_keypair.as_ref() {
                                if let Ok(frame) =
                                    crate::network::fgtw::protocol::build_ckpt_req_vsf(
                                        our_k,
                                        kp.public.as_bytes(),
                                        kp.secret.as_bytes(),
                                    )
                                {
                                    self.core.dispatch_frame_to_siblings(frame);
                                }
                            }
                        }
                        continue;
                    }
                    let open_key =
                        crate::crypto::clutch::fleet_epoch_seal_key(&our_epoch, b"ckpt_root");
                    let Ok(root_bytes) = kete::decrypt_bytes(&sealed, &open_key) else {
                        crate::logf!("CKPT: root for k={} failed to open under our k={} key — spines diverged, requesting state", k, our_k);
                        if let Some(kp) = self.core.device_keypair.as_ref() {
                            if let Ok(frame) = crate::network::fgtw::protocol::build_ckpt_req_vsf(
                                our_k,
                                kp.public.as_bytes(),
                                kp.secret.as_bytes(),
                            ) {
                                self.core.dispatch_frame_to_siblings(frame);
                            }
                        }
                        continue;
                    };
                    let Ok(root) = <[u8; 32]>::try_from(root_bytes.as_slice()) else {
                        crate::log("CKPT: root frame carried a malformed root — dropped");
                        continue;
                    };
                    // Divergence diagnostic, not a gate: a differing local root means we hold a different settled set — repair is convergence (the history sweep), never a wedge.
                    let local_root = self.core.settled_root_now();
                    if local_root != root {
                        crate::logf!("CKPT DIVERGENCE: minter's settled root for k={} differs from ours — adopting theirs, the history sweep reconciles rows", k);
                    }
                    let epoch = crate::crypto::clutch::advance_fleet_epoch(
                        &our_epoch,
                        &root,
                        &fleet_key,
                        fanout_epoch,
                        k,
                    );
                    self.core.fleet_epoch_prev = Some((our_k, our_epoch));
                    self.core.fleet_epoch = Some((k, epoch));
                    self.core.fleet_epoch_store();
                    // Pong tails ride the epoch key — flip on the same edge as the spine.
                    self.core.reseed_pong_seal_keys();
                    crate::logf!(
                        "CKPT: advanced to k={} from {}'s root hand-off",
                        k,
                        crate::fp(&sender_pubkey.key)
                    );
                }

                StatusUpdate::FriendKnockReceived {
                    conversation_token,
                    sender_pubkey,
                    sender_addr: _,
                } => {
                    // THE MUTUALITY EDGE (consent gate, 2026-08-25): a knock resolvable against OUR roster means the knocker is someone WE added — both humans have now entered each other's handles, and the ceremony may finally arm. An unmatched token is a stranger: drop silently, remember nothing (they get no storage, no reply, no evidence they were heard). The knock's whole job ends here; the ceremony pipeline from keygen onward is unchanged.
                    let our_pid = self.core.own_party_id();
                    let matched = our_pid.and_then(|us| {
                        self.core.contacts.iter().position(|c| {
                            !c.is_sibling
                                && crate::crypto::clutch::derive_conversation_token(&[
                                    us,
                                    c.handle_hash,
                                ]) == conversation_token
                        })
                    });
                    let Some(ci) = matched else {
                        // A stranger's knock is unresolvable by construction — silence on the wire, but the TOKEN is kept: if we add them later, that add completes the mutuality the other way round (see stranger_knocks).
                        if !self.core.stranger_knocks.contains(&conversation_token) {
                            if self.core.stranger_knocks.len() >= 32 {
                                self.core.stranger_knocks.remove(0);
                            }
                            self.core.stranger_knocks.push(conversation_token);
                        }
                        continue;
                    };
                    if !self.core.sender_trusted_for(&self.core.contacts[ci], &sender_pubkey.key) {
                        continue; // matched row but an unknown/refused device — same silence
                    }
                    // THE KNOCK-BACK HEAL (Nick 2026-10-01, "make get dev auto-heal"): a knock from someone we ALREADY hold mutual consent with means their side never got our offer (it left before they had added us, or was dropped as a stranger's) — they re-knock on every new session while their consent is still false, so answer by re-firing our offer on the next pong edge. Edge-driven, idempotent, nothing re-blasted at anyone who did not knock.
                    if self.core.contacts[ci].consent_mutual
                        && self.core.contacts[ci].clutch_state == ClutchState::Pending
                        && self.core.contacts[ci].clutch_our_keypairs.is_some()
                        && self.core.contacts[ci].clutch_offer_sent
                    {
                        self.core.contacts[ci].clutch_offer_sent = false;
                        crate::logf!(
                            "CONSENT: {} knocked while we already hold mutual consent — they lack our offer, re-firing it",
                            crate::fp(&self.core.contacts[ci].handle_proof)
                        );
                    }
                    // A knock from a friend we hold COMPLETE: only a side that lost its friendship knocks (a reinstall, a wipe), and it waits on an add we cannot type — knock back after the drain (field 2026-11-04, Jeff).
                    if self.core.contacts[ci].consent_mutual && self.core.contacts[ci].clutch_state == ClutchState::Complete && !knock_back_after.contains(&ci) {
                        crate::logf!(
                            "CONSENT: {} knocked though we hold the friendship complete — their side lost it; knocking back so they can offer the re-key",
                            crate::fp(&self.core.contacts[ci].handle_proof)
                        );
                        knock_back_after.push(ci);
                    }
                    // The roster entry is stamped newer before the save, so the push carries the consent past every sibling's LWW merge — the ceremony owner learns it even when this knock reached only us.
                    if !self.core.contacts[ci].consent_mutual {
                        self.core.contacts[ci].roster_updated = vsf::eagle_time_oscillations();
                        knock_consent.push(self.core.contacts[ci].id.clone());
                        consent_roster_push = true;
                    }
                }
                // A sibling's active-clearer claim/retraction (notification design 2026-07-23): newest osc wins, so a device the user just sat down at displaces the old holder; a retraction only clears the claim it matches. Fold-trust gated like every sibling frame.
                StatusUpdate::FocusClaimReceived {
                    conversation_token,
                    osc,
                    active,
                    sender_pubkey,
                } => {
                    let is_sib = self.core.contacts.iter().any(|c| {
                        c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)
                    });
                    if is_sib {
                        let newer = self.core.fleet_focus_claim.map_or(true, |(_, _, cur)| osc > cur);
                        if active && newer {
                            self.core.fleet_focus_claim =
                                Some((conversation_token, sender_pubkey.key, osc));
                            crate::logf!(
                                "FOCUS: sibling {} claims the clearer role for tok {}…",
                                crate::fp(&sender_pubkey.key),
                                hex::encode(&conversation_token[..4])
                            );
                            // A claim IS attention (the open was human input THERE) — one frame moves both slots, mirroring the sender's local adopt.
                            let a_newer = attn_adopt
                                .or(self.core.fleet_attention)
                                .map_or(true, |(d, cur)| {
                                    osc > cur || (osc == cur && sender_pubkey.key > d)
                                });
                            if a_newer {
                                attn_adopt = Some((sender_pubkey.key, osc));
                            }
                            // The claim is the open edge THERE: the human is reading this conversation on that device, and nothing else would ever clear the unread this device raised for it.
                            claim_reads.push(conversation_token);
                        } else if !active {
                            if let Some((t, d, cur)) = self.core.fleet_focus_claim {
                                if t == conversation_token && d == sender_pubkey.key && osc >= cur {
                                    self.core.fleet_focus_claim = None;
                                    crate::logf!(
                                        "FOCUS: sibling {} retracted its clearer claim",
                                        crate::fp(&sender_pubkey.key)
                                    );
                                    // DROP-SWEEP (a): the retraction is the ball-drop edge — anything THIS device suppressed while honoring that claim is still undischarged; one summary chirp covers the crossing window (message in flight vs retraction in flight). Bounded below by the claim's own osc — suppression can only have happened while it stood.
                                    claim_sweeps.push((conversation_token, cur));
                                }
                            }
                        }
                    }
                }

                // A sibling announcing the human's newest input is THERE — fleet attention moves (2026-08-18). LWW by osc with device-byte tie-break, same fold-trust gate as the focus arm. If the move displaces a device that holds the active-clearer claim, the claim goes dishonored at the ding gate the same instant — sweep the rows we suppressed while it stood.
                StatusUpdate::AttentionReceived { osc, sender_pubkey } => {
                    let is_sib = self.core.contacts.iter().any(|c| {
                        c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)
                    });
                    if is_sib {
                        let effective = attn_adopt.or(self.core.fleet_attention);
                        let newer = effective.map_or(true, |(d, cur)| {
                            osc > cur || (osc == cur && sender_pubkey.key > d)
                        });
                        if newer {
                            crate::logf!(
                                "ATTN: sibling {} holds the ball (osc {})",
                                crate::fp(&sender_pubkey.key),
                                osc
                            );
                            // DROP-SWEEP (c): the claim holder just lost attention — its claim no longer suppresses anyone; rows we muted while it stood are orphaned.
                            if let Some((tok, cd, cosc)) = self.core.fleet_focus_claim {
                                if cd != sender_pubkey.key {
                                    claim_sweeps.push((tok, cosc));
                                }
                            }
                            attn_adopt = Some((sender_pubkey.key, osc));
                        }
                    }
                }

                // A sibling's catch-up ask: serve our whole spine state fleet-key-sealed if we are ahead — the fgtw-independent jump path.
                StatusUpdate::ChainPullReceived {
                    conversation_token,
                    sender_pubkey,
                    held_era,
                    held_tag,
                    ask,
                } => {
                    // Sibling authorization, exactly the ckpt_req gate; the serve/miss work mutates watermarks so it defers past the checker borrow.
                    if self.core.contacts.iter().any(|c| {
                        c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)
                    }) {
                        chain_pull_reqs_after.push((conversation_token, sender_pubkey.key, held_era, held_tag, ask));
                    }
                }
                StatusUpdate::ChainPullMissReceived {
                    conversation_token,
                    sender_pubkey,
                } => {
                    if self.core.contacts.iter().any(|c| {
                        c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)
                    }) {
                        chain_pull_misses_after.push((conversation_token, sender_pubkey.key));
                    }
                }
                // The chain is public, but a 10–50 KB answer to any asker is amplification bait: answer only a device some contact's fold knows (a friend's or a sibling's).
                StatusUpdate::FleetChainAsked { handle_proof, sender_pubkey, sender_addr } => {
                    if self.core.contacts.iter().any(|c| c.knows_device(&sender_pubkey.key)) {
                        fleet_asks_after.push((handle_proof, sender_pubkey.key, sender_addr));
                    }
                }
                // Only a live device of OUR fleet gets our fan-out: it wraps the fleet key, and only a member's wrap opens.
                StatusUpdate::FanoutAsked { handle_proof, held_revision, sender_pubkey, sender_addr } => {
                    if self.core.our_handle_proof() == Some(handle_proof) && self.core.contacts.iter().any(|c| c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)) {
                        fanout_asks_after.push((handle_proof, held_revision, sender_pubkey.key, sender_addr));
                    }
                }
                // DEVICES FIRST on this link (ferros, 2026-11-10): a fleet_req for OUR identity heard on the beacon port. A device our fold knows gets the chain over PT at its frame port; any other device here gets our beacon, a few bytes it could hear by listening; another identity's ask gets nothing.
                StatusUpdate::LanFleetAsked { handle_proof, sender_pubkey, src } => {
                    if self.core.our_handle_proof() == Some(handle_proof) {
                        if self.core.contacts.iter().any(|c| c.knows_device(&sender_pubkey.key)) {
                            fleet_asks_after.push((handle_proof, sender_pubkey.key, crate::network::udp::with_port(src, crate::PHOTON_PORT)));
                        } else if let (Some(checker), Some(hq)) = (self.core.status_checker.as_ref(), self.core.handle_query.as_ref()) {
                            crate::logf!("LAN: a device we do not know ({}) asked for our fleet at {} — answering with our beacon", crate::fp(&sender_pubkey.key), src);
                            checker.send_lan_unicast(handle_proof, hq.port(), crate::network::udp::with_port(src, crate::MULTICAST_PORT));
                        }
                    }
                }
                // A chain handed to us: adopted after the drain by the same rule a seed copy is (fold, slot, genesis pin, monotonic tip) — the carrier earns no trust, so no sender gate here beyond caring about the handle (ours, a contact's, or the fleet this device is joining).
                StatusUpdate::FleetChainReceived { handle_proof, chain, sender_pubkey, .. } => {
                    let ours = self.core.our_handle_proof() == Some(handle_proof) || self.add_join_hp == Some(handle_proof);
                    if ours || self.core.contacts.iter().any(|c| c.handle_proof == handle_proof) || self.core.molecule_party_for_proof(&handle_proof).is_some() {
                        fleet_chains_after.push((handle_proof, chain, sender_pubkey.key));
                    }
                }
                // A contact's rotation: the carrier earns no trust; it is checked against the chain we hold for that contact after the drain.
                StatusUpdate::RotationReceived { handle_proof, rotation, sender_pubkey } => {
                    if self.core.contacts.iter().any(|c| c.handle_proof == handle_proof && !c.is_sibling) {
                        rotations_after.push((handle_proof, rotation, sender_pubkey.key));
                    }
                }
                StatusUpdate::AddressPushed { record } => addresses_after.push(record),
                // A sponsor picked this joining device: parked for the join thread, which lights green only if the sender folds as a member of the fleet we are joining.
                StatusUpdate::BindSelectReceived { handle_proof, joiner, sender_pubkey } => {
                    let ours = self.core.device_keypair.as_ref().map(|k| *k.public.as_bytes()) == Some(joiner);
                    if self.core.session.is_none() && self.add_join_hp == Some(handle_proof) && ours {
                        if let Ok(mut slot) = self.add_join_select.lock() {
                            *slot = Some(*sender_pubkey.as_bytes());
                        }
                        if let Some(poke) = self.add_join_poke.as_ref() {
                            crate::log_err!(poke.send(()), "the select poke to the join thread");
                        }
                    }
                }
                StatusUpdate::StrangerFrame { sender_pubkey } => {
                    if !self.core.stranger_seen.contains(&sender_pubkey.key) && !strangers_after.contains(&sender_pubkey.key) {
                        strangers_after.push(sender_pubkey.key);
                    }
                }
                // A joining device's request: the Add machine checks it is for OUR fleet and fresh, and keeps it so the candidate is on the AddDevice screen the moment the human opens it — the request arrives whenever the joiner hears us beacon, not when the screen happens to be up.
                // The human at that screen is still the gate, the words the selector; nothing binds without them.
                StatusUpdate::BindReqFrame { bytes, from, sender_pubkey } => {
                    bind_reqs_after.push((bytes, from, sender_pubkey.key));
                }
                // A fan-out for our fleet (a sibling's grow or rotation), or for the fleet this device is joining (the sponsor's grow — its key).
                StatusUpdate::FleetStatePushed { handle_proof, sealed, sender_pubkey } => {
                    // Only a live device of OUR fleet hands us our state; anything else is dropped unopened.
                    let ours = self.core.our_handle_proof() == Some(handle_proof) && self.core.contacts.iter().any(|c| c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key));
                    if ours {
                        fstate_pushes_after.push((sealed, sender_pubkey.key));
                    }
                }
                // The alias's device list from any device of this person: the document proves itself against the chain (take_alias_list), so the sender need not be known yet.
                StatusUpdate::AliasListPushed { handle_proof, doc, sender_pubkey } => {
                    if self.core.our_handle_proof() == Some(handle_proof) || self.core.photon_keys.as_ref().is_some_and(|k| k.handle_proof == handle_proof) {
                        alias_lists_after.push((doc, sender_pubkey.key));
                    }
                }
                // The identity space from a live member of OUR fleet (it is sealed under the fleet key only a member holds).
                StatusUpdate::SpacePushed { handle_proof, sealed, sender_pubkey } => {
                    if self.core.our_handle_proof() == Some(handle_proof) && self.core.contacts.iter().any(|c| c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)) {
                        spaces_after.push((sealed, sender_pubkey.key));
                    }
                }
                // A device of ours asks for the space: answered to it alone, sealed under the fleet key, which only a member opens (space_push sends to members only). The asker's digest is not compared; a copy it already holds merges to nothing there.
                StatusUpdate::SpaceWanted { handle_proof, sender_pubkey } => {
                    if self.core.our_handle_proof() == Some(handle_proof) && self.core.contacts.iter().any(|c| c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)) {
                        self.core.space_push(Some(sender_pubkey.key), "it asked for it");
                    }
                }
                // A friend's avatar among our own devices: only a live sibling of ours asks or answers.
                StatusUpdate::AvatarWanted { handle_proof, who, sender_pubkey } => {
                    if self.core.our_handle_proof() == Some(handle_proof) && self.core.contacts.iter().any(|c| c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)) {
                        avatar_wants_after.push((who, sender_pubkey.key));
                    }
                }
                StatusUpdate::AvatarGiven { handle_proof, who, sealed, sender_pubkey } => {
                    if self.core.our_handle_proof() == Some(handle_proof) && self.core.contacts.iter().any(|c| c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)) {
                        avatar_gives_after.push((who, sealed, sender_pubkey.key));
                    }
                }
                // A sibling's address book: only a live device of ours hands us one; anything else is dropped unopened.
                StatusUpdate::AddrBookReceived { sealed, sender_pubkey } => {
                    if self.core.contacts.iter().any(|c| c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)) {
                        addr_books_after.push((sealed, sender_pubkey.key));
                    }
                }
                StatusUpdate::ReleaseTold { manifest, sender_pubkey } => {
                    releases_told_after.push((manifest, sender_pubkey.key));
                }
                StatusUpdate::ReleaseClaimed { device, claim } => {
                    release_claims_after.push((device, claim));
                }
                // Carried documents: whose device sent each is checked where it is handled (card.rs), against the contact that knows the device.
                StatusUpdate::CardClaimed { device, content, stamp } => card_claims_after.push((device, content, stamp)),
                StatusUpdate::CardWanted { who, sender_pubkey, .. } => card_wants_after.push((who, sender_pubkey.key)),
                StatusUpdate::CardGiven { doc, sender_pubkey, .. } => card_gives_after.push((doc, sender_pubkey.key)),
                StatusUpdate::FanoutReceived { handle_proof, blob, sender_pubkey, .. } => {
                    let joining = self.core.session.is_none() && self.add_join_hp == Some(handle_proof);
                    let ours = self.core.our_handle_proof() == Some(handle_proof) && self.core.contacts.iter().any(|c| c.is_sibling && c.knows_device(&sender_pubkey.key));
                    if joining || ours {
                        fanouts_after.push((handle_proof, blob, sender_pubkey.key));
                    }
                }
                StatusUpdate::DepartFrame { bytes, from, sender_pubkey } => {
                    // Sibling gate: only a live member of OUR fleet may ask to leave it or deny a request (the machine checks the fold again).
                    if self.core.contacts.iter().any(|c| c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)) {
                        depart_frames_after.push((bytes, from));
                    }
                }
                StatusUpdate::CkptReqReceived {
                    have_k,
                    sender_pubkey,
                    sender_addr,
                } => {
                    if !self.core.contacts.iter().any(|c| {
                        c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)
                    }) {
                        continue;
                    }
                    let (Some((our_k, our_epoch)), Some(fleet_key), Some(kp), Some(checker)) = (
                        self.core.fleet_epoch,
                        self.core.fleet_key_cached(),
                        self.core.device_keypair.as_ref(),
                        self.core.status_checker.as_ref(),
                    ) else {
                        continue;
                    };
                    if our_k <= have_k {
                        continue;
                    }
                    let state = crate::network::fgtw::fleet::ckpt_state_bytes(
                        our_k,
                        &our_epoch,
                        self.core.fleet_epoch_prev,
                    );
                    let custody_sealed = {
                        // The same custody sealing the slot uses — one key derivation, one ciphertext shape, whichever bearer serves it.
                        let mut h = blake3::Hasher::new();
                        h.update(b"PHOTON_FLEET_EPOCH_CUSTODY_v\x01");
                        h.update(&fleet_key);
                        kete::encrypt_bytes(&state, h.finalize().as_bytes())
                    };
                    let Ok(sealed) = custody_sealed else {
                        continue;
                    };
                    if let Ok(frame) = crate::network::fgtw::protocol::build_ckpt_state_vsf(
                        our_k,
                        sealed,
                        kp.public.as_bytes(),
                        kp.secret.as_bytes(),
                    ) {
                        crate::log_err!(checker.history_dispatch().send(
                            crate::network::status::HistorySendRequest {
                                peer_addr: sender_addr,
                                alt_addr: None,
                                recipient_pubkey: sender_pubkey.key,
                                relay_to: vec![sender_pubkey.key],
                                vsf_bytes: frame,
                                tag: None,
                            },
                        ), "queue a history send");
                        crate::logf!(
                            "CKPT: served spine state k={} to {} (they were at k={})",
                            our_k,
                            crate::fp(&sender_pubkey.key),
                            have_k
                        );
                    }
                }

                // A sibling's spine state: adopt if ahead. Fleet-key seal = the custody trust boundary, sibling-signed outer = the transport gate.
                StatusUpdate::CkptStateReceived {
                    k,
                    sealed,
                    sender_pubkey,
                } => {
                    if !self.core.contacts.iter().any(|c| {
                        c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)
                    }) {
                        continue;
                    }
                    let Some(fleet_key) = self.core.fleet_key_cached() else {
                        continue;
                    };
                    let our_k = self.core.fleet_epoch.map(|(x, _)| x).unwrap_or(0);
                    if k <= our_k {
                        continue;
                    }
                    let custody_key = {
                        let mut h = blake3::Hasher::new();
                        h.update(b"PHOTON_FLEET_EPOCH_CUSTODY_v\x01");
                        h.update(&fleet_key);
                        *h.finalize().as_bytes()
                    };
                    let Ok(plain) = kete::decrypt_bytes(&sealed, &custody_key) else {
                        crate::log(
                            "CKPT: state frame failed to open under the custody key — dropped",
                        );
                        continue;
                    };
                    let Some((sk, epoch, prev)) =
                        crate::network::fgtw::fleet::ckpt_state_decode(&plain)
                    else {
                        crate::log("CKPT: state frame malformed — dropped");
                        continue;
                    };
                    if sk <= our_k {
                        continue;
                    }
                    self.core.fleet_epoch_prev = prev;
                    self.core.fleet_epoch = Some((sk, epoch));
                    self.core.fleet_epoch_store();
                    // Pong tails ride the epoch key — flip on the same edge as the spine.
                    self.core.reseed_pong_seal_keys();
                    crate::logf!(
                        "CKPT: adopted spine state k={} from {}",
                        sk,
                        crate::fp(&sender_pubkey.key)
                    );
                }

                StatusUpdate::ChainResetReceived {
                    conversation_token,
                    sealed,
                    sender_pubkey,
                    sender_addr: _,
                } => {
                    let Some(idx) = self.core.contacts.iter().position(|c| {
                        c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)
                    }) else {
                        crate::log(
                            "CHAIN-RESET: frame from a non-sibling or unknown device — dropped",
                        );
                        continue;
                    };
                    let Some(fleet_key) = self.core.fleet_key_cached() else {
                        crate::log("CHAIN-RESET: no fleet key in hand — dropped (will heal on a later frame)");
                        continue;
                    };
                    let nonce: [u8; 32] = match kete::decrypt_bytes(&sealed, &fleet_key)
                        .ok()
                        .and_then(|p| p.try_into().ok())
                    {
                        Some(n) => n,
                        None => {
                            crate::log("CHAIN-RESET: sealed nonce failed to open under the fleet key — dropped");
                            continue;
                        }
                    };
                    // Token sanity: the frame must name OUR sibling 1:1 with this device, not some other conversation.
                    let expected_token = self.core.device_keypair.as_ref().map(|kp| {
                        let our_pid = crate::crypto::clutch::sibling_party_id(kp.public.as_bytes());
                        crate::crypto::clutch::derive_conversation_token(&[
                            our_pid,
                            self.core.contacts[idx].handle_hash,
                        ])
                    });
                    if expected_token != Some(conversation_token) {
                        crate::log("CHAIN-RESET: token mismatch — dropped");
                        continue;
                    }
                    if self.core.contacts[idx].last_chain_reset_nonce == Some(nonce) {
                        // The echo of a reset we already applied (or a retransmit) — converged, stop the ping-pong.
                        continue;
                    }
                    chain_reset_apply.push((idx, nonce, true));
                }

                // A history page arrived. Route by SENDER: a page from one of our own fleet devices opens under the FLEET key and merges VERBATIM (the sibling's view IS our view — same identity, no direction flip); a page from the friend opens under the friendship history key with direction flipped to our perspective. Friend pages must match an in-flight request; sibling pages that don't are the LIVE PUSH — a conversation advancing on another of our devices.
                StatusUpdate::HistoryPageReceived {
                    conversation_token,
                    request_id,
                    epoch_k,
                    sealer_key_fp,
                    sealed,
                    sender_pubkey,
                    sender_addr,
                } => {
                    // A page that came straight to us proves the direct path answers: this device's asks stop wanting the relay copy.
                    if sender_addr != crate::network::status::RELAY_ADDR && self.core.hist_relay_wanted.remove(&sender_pubkey.key) {
                        crate::logf!("HISTORY: a page from {} arrived direct — its answers ride the direct path only again", crate::fp(&sender_pubkey.key));
                    }
                    let from_sibling = self.core.contacts.iter().any(|c| {
                        c.is_sibling && !c.locked_out && c.knows_device(&sender_pubkey.key)
                    });
                    // An alias sibling's page (a ferros Photon's, or the fleet's to one) seals under the pair key our sibling ceremony made, never the fleet's (alias_seal_key).
                    let alias_key = if from_sibling { self.core.alias_seal_key(&sender_pubkey.key, b"hist_page") } else { None };
                    let (key, contact_idx) = if let Some(k) = alias_key {
                        (Some(k), self.core.contact_idx_for_conversation_token(&conversation_token))
                    } else if from_sibling {
                        // Fleet-route pages seal under the EPOCH hist_page key (the B-arc re-seal): `ek` names the sealing epoch; we open at our k or k−1 across a checkpoint crossing. Behind the sender → request spine state (the chain_sync catch-up move) and drop; the request re-fires and self-heals. `ek` absent from a sibling = a pre-epoch build — flag-day drop, loudly.
                        let key = match (epoch_k, self.core.fleet_epoch, self.core.fleet_epoch_prev) {
                            (Some(ek), Some((k, e)), _) if ek == k => Some(
                                crate::crypto::clutch::fleet_epoch_seal_key(&e, b"hist_page"),
                            ),
                            (Some(ek), _, Some((pk, pe))) if ek == pk => Some(
                                crate::crypto::clutch::fleet_epoch_seal_key(&pe, b"hist_page"),
                            ),
                            (Some(ek), cur, _) => {
                                let our_k = cur.map(|(k, _)| k).unwrap_or(0);
                                crate::logf!("HISTORY: fleet page sealed at k={} but our spine is at k={} — requesting state from the fleet", ek, our_k);
                                if let Some(kp) = self.core.device_keypair.as_ref() {
                                    if let Ok(frame) =
                                        crate::network::fgtw::protocol::build_ckpt_req_vsf(
                                            our_k,
                                            kp.public.as_bytes(),
                                            kp.secret.as_bytes(),
                                        )
                                    {
                                        self.core.dispatch_frame_to_siblings(frame);
                                    }
                                }
                                None
                            }
                            (None, _, _) => {
                                crate::logf!("HISTORY: sibling page from {} carries no epoch — pre-epoch build, dropped (flag-day)", crate::fp(&sender_pubkey.key));
                                None
                            }
                        };
                        (
                            key,
                            self.core.contact_idx_for_conversation_token(&conversation_token),
                        )
                    } else {
                        // Participants are PARTY IDS (chains key on them since the pin-set migration) — resolve "other" against OUR party id, never the raw seed.
                        let our_pid = self.core.own_party_id();
                        let key_and_other = self
                            .core
                            .friendship_chains
                            .iter()
                            .find(|(_, c)| c.conversation_token == conversation_token)
                            .and_then(|(_, c)| {
                                let key = c.history_key().copied()?;
                                let other = c
                                    .participants()
                                    .iter()
                                    .find(|p| Some(**p) != our_pid)
                                    .copied()?;
                                Some((key, other))
                            });
                        (
                            key_and_other.map(|(k, _)| k),
                            key_and_other.and_then(|(_, other)| {
                                self.core.contacts.iter().position(|c| c.handle_hash == other)
                            }),
                        )
                    };

                    // A GROUP page from a sibling has no contact behind its token by construction; drain_history_pages merges it into the group (docs/molecules.md step 6).
                    // Gating it on a contact dropped every fleet copy of every group row (field 2026-10-25: a sibling's checkpoint moved the lane past a live frame, and the page that carried the row died here, so the row never landed on that device).
                    // …and a page from a MEMBER of the group, friend or not (docs/conversations.md Phase 2: history recovery reaches molecules), merged from their side in drain_history_pages.
                    let group = self.core.molecule_rosters.iter().find(|(g, _)| g.token() == conversation_token).map(|(g, _)| *g);
                    // THE SELF ATOM ON DEMAND (2026-11-02, Nick's reset Pixel: "my Self atom disappeared" — 80 sibling pages for it dropped as "token resolves to no contact"): a device founds the self atom only when it holds a row, and a device that holds none never got one, because the pages that carry them were dropped for want of the atom. A sibling's page for its token proves the fleet holds rows: the atom is founded after this pass (the same atom every device derives from the identity seed), and the sibling's next re-serve lands.
                    if from_sibling && group.is_none() {
                        if let Some(us) = self.core.own_party_id() {
                            let self_gid = crate::types::molecule::MoleculeId(*crate::types::Conversation::new([us]).id().as_bytes());
                            if self_gid.token() == conversation_token {
                                self_atom_wanted_after = true;
                            }
                        }
                    }
                    let molecule_page = group.is_some_and(|gid| from_sibling || super::molecules::group_member_of(&self.core.contacts, &self.core.molecule_peers, &self.core.molecule_rosters, &gid, &sender_pubkey.key).is_some());
                    let routable = contact_idx.is_some() || molecule_page;
                    if key.is_none() || !routable {
                        // Torch the drop: a page dying here is indistinguishable from "sync doesn't work" in the field ("fleet sync with self is not working", 2026-07-26 — every drop in this arm was silent).
                        crate::logf!(
                            "HISTORY: page from {} for token {} DROPPED — {} (from_sibling={})",
                            crate::fp(&sender_pubkey.key),
                            crate::fp(&conversation_token),
                            if key.is_none() {
                                "no key (fleet key missing, or no chain/history_key for this token)"
                            } else {
                                "token resolves to no contact"
                            },
                            from_sibling
                        );
                    }
                    if let (Some(key), true) = (key, routable) {
                        // OFF-THREAD: opening the sealed page (kete over up to MAX_PAGE_BYTES) ran inline here — 210-485ms per page in the field (2026-08-08), the largest single status-arm stall. The worker only decrypts and posts back; EVERY gate that reads mutable state (in-flight rid match, sibling trust, contact indexes) lives in drain_history_pages, evaluated against current state instead of a dispatch-time snapshot.
                        let tx = self.core.hist_opened_tx.clone();
                        let wake = self.core.event_proxy.clone();
                        let open_key_fp: [u8; 4] =
                            blake3::hash(&key).as_bytes()[..4].try_into().unwrap();
                        let sealer_fp_str = sealer_key_fp
                            .map(|f| format!("{:08x}", f as u32))
                            .unwrap_or_else(|| "-".into());
                        queue_job(&self.core.seal_job_tx, move || {
                            match crate::network::history_pages::open_history_page(&sealed, &key) {
                                Ok(page) => {
                                    crate::log_err!(tx.send(HistPageOpened {
                                        conversation_token,
                                        request_id,
                                        sender_pubkey,
                                        page: Some(page),
                                        open_key_fp,
                                    }), "hand an opened history page to the UI");
                                    if let Some(w) = wake.as_ref() {
                                        wake_ui(w);
                                    }
                                }
                                Err(e) => {
                                    // Named failure: the anonymous form of this line stalled the 2026-08-21 era-wedge diagnosis (161 drops, zero attribution). The failure ALSO rides the channel so the drain can count it toward the divergence park — silently re-requesting the same undecryptable page re-downloads 17KB per cycle forever.
                                    // The whole era-divergence diagnosis in one line: OUR key fp vs the SEALER's declared fp (wire skf). Matching fps + still failing = corruption; differing fps = the two fleets provably derive different history keys for the same token — the 2026-08-21 wedge, finally attributed.
                                    crate::logf!(
                                        "HISTORY: page open failed ({}) from {} token {} ours key#{} theirs key#{} — dropped",
                                        e,
                                        crate::fp(&sender_pubkey.key),
                                        hex::encode(&conversation_token[..4]),
                                        hex::encode(open_key_fp),
                                        sealer_fp_str
                                    );
                                    crate::log_err!(tx.send(HistPageOpened {
                                        conversation_token,
                                        request_id,
                                        sender_pubkey,
                                        page: None,
                                        open_key_fp,
                                    }), "hand an opened history page to the UI");
                                    if let Some(w) = wake.as_ref() {
                                        wake_ui(w);
                                    }
                                }
                            }
                        });
                    }
                }

                StatusUpdate::BlindFrameReceived {
                    kind,
                    conversation_token,
                    request_id,
                    blob,
                    found,
                    sent_osc,
                    sender_pubkey,
                    sender_addr,
                } => {
                    use crate::network::fgtw::protocol::BlindFrameKind;

                    // Staleness: an old frame is a replay/duplicate — drop before any state change.
                    let now = vsf::eagle_time_oscillations();
                    const BLIND_STALE_OSC: i64 = 600 * crate::OSC_PER_SEC;
                    // WHY/PROOF: `sent_osc` is the peer's stamp — as for hist_req above, an absurd stamp must read as stale, not wrap to fresh.
                    if sent_osc != 0 && (now.saturating_sub(sent_osc) > BLIND_STALE_OSC || crate::network::time_base::from_the_future(sent_osc)) { // symmetric window, as for hist_req
                        continue;
                    }
                    let Some(our_friend_pid) = self.core.own_party_id() else {
                        continue;
                    };

                    match kind {
                        // A friend's device deposits its blind with us (or asks for it back) — or a FLEET SIBLING asks for S over its own token. Authorization for all: the token must resolve to a contact AND the signer must be a device we trust for it AND the relationship must be mutual (for a sibling that means the exact device + Complete ceremony).
                        BlindFrameKind::Put | BlindFrameKind::Get => {
                            let our_sibling_pid = self.core.our_sibling_pid();
                            // Friend tokens derive from the identity PARTY IDS (never the raw seed — the peer derives with pids, so a seed here rejects every legitimate frame as unknown-token).
                            
                            let cidx = self.core.contacts.iter().position(|c| {
                                let our = if c.is_sibling {
                                    match our_sibling_pid {
                                        Some(p) => p,
                                        None => return false,
                                    }
                                } else {
                                    our_friend_pid
                                };
                                c.is_mutual()
                                    && c.knows_device(&sender_pubkey.key)
                                    && crate::crypto::clutch::derive_conversation_token(&[
                                        our,
                                        c.handle_hash,
                                    ]) == conversation_token
                            });
                            let Some(idx) = cidx else {
                                crate::log("BLIND: put/get REJECTED (unknown token or unauthorized device)");
                                continue;
                            };

                            if kind == BlindFrameKind::Put && self.core.contacts[idx].is_sibling {
                                // Siblings never deposit OTP blinds (they serve S directly) — a put on a sibling token is a protocol violation.
                                crate::log("BLIND: put on a sibling token REJECTED");
                                continue;
                            }
                            if kind == BlindFrameKind::Get && self.core.contacts[idx].is_sibling {
                                // Sibling S-transfer: serve S sealed under the sibling chains' history key — only when OUR S is Live (a provisional S has no durable recovery anchor yet; the sibling keeps probing and adopts once we're Live, or generates if everyone misses).
                                let blob_opt: Option<Vec<u8>> =
                                    self.core.private_s.live().and_then(|(s, _)| {
                                        let fid = self.core.contacts[idx].friendship_id?;
                                        let (_, chains) = self
                                            .core
                                            .friendship_chains
                                            .iter()
                                            .find(|(id, _)| *id == fid)?;
                                        let key = chains.history_key().copied()?;
                                        crate::crypto::blind::seal_sibling_s(s, &key).ok()
                                    });
                                if let (Some(kp), Some(checker)) =
                                    (self.core.device_keypair.as_ref(), self.core.status_checker.as_ref())
                                {
                                    match crate::network::fgtw::protocol::build_blind_srv_vsf(
                                        &conversation_token,
                                        &request_id,
                                        blob_opt.as_deref(),
                                        kp.public.as_bytes(),
                                        kp.secret.as_bytes(),
                                    ) {
                                        Ok(vsf_bytes) => {
                                            let (primary, alt) = self.core.contacts[idx]
                                                .race_addrs()
                                                .unwrap_or((sender_addr, None));
                                            checker.send_history(
                                                crate::network::status::HistorySendRequest {
                                                    peer_addr: primary,
                                                    alt_addr: alt,
                                                    recipient_pubkey: sender_pubkey.key,
                                                    relay_to: self.core.contacts[idx]
                                                        .relay_device_list(), // BLIND frames always ride the relay — a validated path can be one-directional, and a lost answer stalls S-recovery silently (see drive_blind_ops)
                                                    vsf_bytes,
                                                    tag: None,
                                                },
                                            );
                                            crate::logf!(
                                                "BLIND: served {} to sibling device {}",
                                                if blob_opt.is_some() {
                                                    "sealed S"
                                                } else {
                                                    "found=0 (no live S)"
                                                },
                                                hex::encode(&sender_pubkey.key[..4])
                                            );
                                        }
                                        Err(e) => {
                                            crate::logf!("BLIND: sibling srv build failed: {}", e)
                                        }
                                    }
                                }
                                continue;
                            }

                            if kind == BlindFrameKind::Put {
                                if blob.len() != crate::crypto::blind::BLIND_BLOB_LEN {
                                    crate::log("BLIND: put REJECTED (bad blob length)");
                                    continue;
                                }
                                // BYTE-IDENTICAL redeposit: the stored copy is ALREADY durable (its commit gated the original ack) — pure lost-ack heal, re-ack with ZERO vault writes. Also the war-stability signal: a repeating value means the depositor settled, reset the flip detector.
                                let current = self.core.contacts[idx]
                                    .deposited_blinds
                                    .iter()
                                    .find(|(d, _, _)| *d == sender_pubkey.key)
                                    .map(|(_, b, _)| b.clone());
                                let flip_key = (self.core.contacts[idx].handle_proof, sender_pubkey.key);
                                if current.as_ref() == Some(&blob) {
                                    self.core.blind_flip.remove(&flip_key);
                                    if let (Some(kp), Some(checker)) =
                                        (self.core.device_keypair.as_ref(), self.core.status_checker.as_ref())
                                    {
                                        if let Ok(vsf_bytes) =
                                            crate::network::fgtw::protocol::build_blind_ack_vsf(
                                                &conversation_token,
                                                &request_id,
                                                kp.public.as_bytes(),
                                                kp.secret.as_bytes(),
                                            )
                                        {
                                            let (primary, alt) = self.core.contacts[idx]
                                                .race_addrs()
                                                .unwrap_or((sender_addr, None));
                                            crate::log_err!(checker.history_dispatch().send(
                                                crate::network::status::HistorySendRequest {
                                                    peer_addr: primary,
                                                    alt_addr: alt,
                                                    recipient_pubkey: sender_pubkey.key,
                                                    relay_to: self.core.contacts[idx]
                                                        .relay_device_list(),
                                                    vsf_bytes,
                                                    tag: None,
                                                },
                                            ), "queue a history send");
                                        }
                                    }
                                    continue;
                                }
                                // FLIP-FLOP WAR BRAKE: a REPLACING deposit whose bytes equal the value it replaced LAST TIME is the A-B-A signature of two installs sharing one device key, each overwriting the other forever (field 2026-08-21: 400 rounds in one log, every round a ~1.5s durable commit — the vault spent the afternoon on one contact). At 3 consecutive flips, commits decimate 8:1 — dropped rounds are UNACKED (no durability lie; the depositor just retries), a genuine re-key still lands within 8 rounds, and the byte-identical arm above resets the detector the moment the value stabilizes.
                                if let Some(cur) = current.as_ref() {
                                    let cur_hash = *blake3::hash(cur).as_bytes();
                                    let incoming_hash = *blake3::hash(&blob).as_bytes();
                                    let (prev_hash, flips) = self
                                        .core
                                        .blind_flip
                                        .get(&flip_key)
                                        .copied()
                                        .unwrap_or(([0u8; 32], 0));
                                    let flips = if prev_hash == incoming_hash {
                                        flips + 1
                                    } else {
                                        0
                                    };
                                    self.core.blind_flip.insert(flip_key, (cur_hash, flips));
                                    if flips >= 3 && flips % 8 != 0 {
                                        if flips == 3 {
                                            crate::logf!("BLIND: deposit WAR from {} device {} — alternating values (two installs on one device key?); decimating commits 8:1 until it stabilizes", crate::fp(&flip_key.0), crate::fp(&sender_pubkey.key));
                                        }
                                        continue;
                                    }
                                }
                                // Upsert by depositor device — a redeposit (re-key, S regen) replaces. Idempotent, so a duplicate put just re-acks (lost-ack heal).
                                let c = &mut self.core.contacts[idx];
                                if let Some(entry) = c
                                    .deposited_blinds
                                    .iter_mut()
                                    .find(|(d, _, _)| *d == sender_pubkey.key)
                                {
                                    entry.1 = blob.clone();
                                    entry.2 = now;
                                } else {
                                    c.deposited_blinds
                                        .push((sender_pubkey.key, blob.clone(), now));
                                }
                                // DISK COMMIT BEFORE THE ACK — the ack is the depositor's Provisional→Live edge, so it must attest durable storage, not RAM — but OFF the UI thread: this save is a dual-ring fsync that clocked 400-625ms per deposit in the field (2026-08-18 'massive lag', each friend-fleet deposit = one render-thread stall). Durable-then-signal, the chains-writer pattern: snapshot the contact, a worker persists it, and ONLY the worker sends the ack after the write lands. A crash between RAM-upsert and the worker write loses nothing — no ack left, the depositor retries, the upsert is idempotent.
                                let (Some(storage), Some(kp), Some(checker)) = (
                                    self.core.storage.as_ref().cloned(),
                                    self.core.device_keypair.clone(),
                                    self.core.status_checker.as_ref(),
                                ) else {
                                    continue;
                                };
                                let snapshot = self.core.contacts[idx].clone();
                                let (primary, alt) = self.core.contacts[idx]
                                    .race_addrs()
                                    .unwrap_or((sender_addr, None));
                                let relay_to = self.core.contacts[idx].relay_device_list(); // BLIND frames always ride the relay — a validated path can be one-directional, and a lost answer stalls S-recovery silently (see drive_blind_ops)
                                let dispatch = checker.history_dispatch();
                                queue_job(&self.core.seal_job_tx, move || {
                                    if let Err(e) = crate::storage::contacts::save_contact_state(
                                        &snapshot, &storage,
                                    ) {
                                        crate::logf!("BLIND: deposit persist failed: {}", e);
                                        return;
                                    }
                                    match crate::network::fgtw::protocol::build_blind_ack_vsf(
                                        &conversation_token,
                                        &request_id,
                                        kp.public.as_bytes(),
                                        kp.secret.as_bytes(),
                                    ) {
                                        Ok(vsf_bytes) => {
                                            crate::log_err!(dispatch.send(
                                                crate::network::status::HistorySendRequest {
                                                    peer_addr: primary,
                                                    alt_addr: alt,
                                                    recipient_pubkey: sender_pubkey.key,
                                                    relay_to,
                                                    vsf_bytes,
                                                    tag: None,
                                                },
                                            ), "queue a history send");
                                            crate::logf!("BLIND: stored deposit from {} device {} — acked (disk-committed, off-thread)", crate::fp(&snapshot.handle_proof), hex::encode(&sender_pubkey.key[..4]));
                                        }
                                        Err(e) => {
                                            crate::logf!("BLIND: ack build failed: {}", e)
                                        }
                                    }
                                });
                            } else {
                                // Get: serve THE SIGNER's deposit back (or an explicit miss — the probe-before-generate signal).
                                let blob_opt = self.core.contacts[idx]
                                    .deposited_blinds
                                    .iter()
                                    .find(|(d, _, _)| *d == sender_pubkey.key)
                                    .map(|(_, b, _)| b.clone());
                                if let (Some(kp), Some(checker)) =
                                    (self.core.device_keypair.as_ref(), self.core.status_checker.as_ref())
                                {
                                    match crate::network::fgtw::protocol::build_blind_srv_vsf(
                                        &conversation_token,
                                        &request_id,
                                        blob_opt.as_deref(),
                                        kp.public.as_bytes(),
                                        kp.secret.as_bytes(),
                                    ) {
                                        Ok(vsf_bytes) => {
                                            let (primary, alt) = self.core.contacts[idx]
                                                .race_addrs()
                                                .unwrap_or((sender_addr, None));
                                            checker.send_history(
                                                crate::network::status::HistorySendRequest {
                                                    peer_addr: primary,
                                                    alt_addr: alt,
                                                    recipient_pubkey: sender_pubkey.key,
                                                    relay_to: self.core.contacts[idx]
                                                        .relay_device_list(), // BLIND frames always ride the relay — a validated path can be one-directional, and a lost answer stalls S-recovery silently (see drive_blind_ops)
                                                    vsf_bytes,
                                                    tag: None,
                                                },
                                            );
                                            crate::logf!(
                                                "BLIND: served {} to {} device {}",
                                                if blob_opt.is_some() {
                                                    "deposit"
                                                } else {
                                                    "found=0 (no deposit)"
                                                },
                                                crate::fp(&self.core.contacts[idx].handle_proof),
                                                hex::encode(&sender_pubkey.key[..4])
                                            );
                                        }
                                        Err(e) => crate::logf!("BLIND: srv build failed: {}", e),
                                    }
                                }
                            }
                        }

                        // Our deposit is disk-confirmed at the friend: rid must match our in-flight put.
                        BlindFrameKind::Ack => {
                            let Some(idx) = self.core.contacts.iter().position(|c| {
                                c.blind_in_flight
                                    .map_or(false, |(r, _, is_get)| r == request_id && !is_get)
                            }) else {
                                continue; // not ours / already resolved — duplicate ack, harmless
                            };
                            self.core.contacts[idx].blind_in_flight = None;
                            self.core.contacts[idx].blind_deposited = true;
                            // OFF-THREAD, snapshot pattern: this inline save was the `BlindFrameReceived 890ms (UI thread)` arm in the 2026-08-21 hang capture — a full vault write on the render thread for a flag only WE read (no ack depends on it, unlike the deposit path above; a crash before the write just re-runs the confirm, idempotent).
                            if let Some(storage) = self.core.storage.as_ref().cloned() {
                                let snapshot = self.core.contacts[idx].clone();
                                queue_job(&self.core.seal_job_tx, move || {
                                    if let Err(e) = crate::storage::contacts::save_contact_state(
                                        &snapshot, &storage,
                                    ) {
                                        crate::logf!("BLIND: deposited-flag persist failed: {}", e);
                                    }
                                });
                            }
                            crate::logf!(
                                "BLIND: deposit confirmed at {}",
                                crate::fp(&self.core.contacts[idx].handle_proof)
                            );
                            // First confirmation flips Provisional → Live: from here S may author tags, because at least one friend durably holds the recovery blind.
                            if matches!(
                                self.core.private_s,
                                crate::crypto::blind::PrivateS::Provisional(_)
                            ) {
                                if let crate::crypto::blind::PrivateS::Provisional(s) =
                                    std::mem::take(&mut self.core.private_s)
                                {
                                    let sid = crate::crypto::blind::s_id(&s);
                                    crate::logf!("S: live (s_id={})", hex::encode(sid));
                                    self.core.private_s =
                                        crate::crypto::blind::PrivateS::Live { s, s_id: sid };
                                }
                            }
                        }

                        // Answer to OUR probe: rid must match the in-flight get.
                        BlindFrameKind::Srv => {
                            let Some(idx) = self.core.contacts.iter().position(|c| {
                                c.blind_in_flight
                                    .map_or(false, |(r, _, is_get)| r == request_id && is_get)
                            }) else {
                                continue; // unsolicited/expired — drop
                            };
                            self.core.contacts[idx].blind_in_flight = None;

                            if found && self.core.contacts[idx].is_sibling {
                                // Sibling served S sealed under the sibling chains' history key. Adopt it; on a live-vs-live epoch clash both sides converge on the LOWER s_id deterministically (split-brain healing: only possible when two fresh devices genesised with zero shared friends).
                                let opened = {
                                    let fid = self.core.contacts[idx].friendship_id;
                                    fid.and_then(|fid| {
                                        self.core.friendship_chains
                                            .iter()
                                            .find(|(id, _)| *id == fid)
                                            .and_then(|(_, chains)| chains.history_key().copied())
                                    })
                                    .and_then(|key| {
                                        crate::crypto::blind::open_sibling_s(&blob, &key)
                                    })
                                };
                                match opened {
                                    Some(s) => {
                                        let sid = crate::crypto::blind::s_id(&s);
                                        match &self.core.private_s {
                                            crate::crypto::blind::PrivateS::Live {
                                                s_id, ..
                                            } if *s_id != sid => {
                                                if sid < *s_id {
                                                    crate::logf!("S: CRITICAL — divergent epochs across the fleet; ADOPTING the lower ({} < {}) and redepositing everywhere", hex::encode(sid), hex::encode(s_id));
                                                    self.core.private_s =
                                                        crate::crypto::blind::PrivateS::Live {
                                                            s,
                                                            s_id: sid,
                                                        };
                                                    for c in self.core.contacts.iter_mut() {
                                                        if !c.is_sibling {
                                                            c.blind_deposited = false;
                                                        }
                                                    }
                                                } else {
                                                    crate::logf!("S: CRITICAL — divergent epochs across the fleet; keeping the lower ({} < {}), sibling converges on its next probe", hex::encode(s_id), hex::encode(sid));
                                                }
                                            }
                                            crate::crypto::blind::PrivateS::Live { .. } => {
                                                crate::log(
                                                    "S: sibling cross-check OK (same epoch)",
                                                );
                                            }
                                            _ => {
                                                crate::logf!("S: adopted from fleet sibling (check OK, s_id={})", hex::encode(sid));
                                                self.core.private_s =
                                                    crate::crypto::blind::PrivateS::Live {
                                                        s,
                                                        s_id: sid,
                                                    };
                                            }
                                        }
                                    }
                                    None => {
                                        crate::log(
                                            "BLIND: CRITICAL — sibling-served S failed AEAD/check; treating as miss",
                                        );
                                        self.core.contacts[idx].blind_probe_missed = true;
                                        check_s_genesis = true;
                                    }
                                }
                                continue;
                            }

                            if found && blob.len() == crate::crypto::blind::BLIND_BLOB_LEN {
                                let Some(kp) = self.core.device_keypair.as_ref() else {
                                    continue;
                                };
                                let device_secret = *kp.secret.as_bytes();
                                let pad = crate::crypto::blind::derive_blind_pad(
                                    &device_secret,
                                    &self.core.contacts[idx].handle_hash,
                                );
                                match crate::crypto::blind::open_blind_blob(&blob, &pad) {
                                    Some(s) => {
                                        let sid = crate::crypto::blind::s_id(&s);
                                        match &self.core.private_s {
                                            crate::crypto::blind::PrivateS::Live {
                                                s_id, ..
                                            } if *s_id != sid => {
                                                // Split-brain: a friend holds a DIFFERENT epoch than the S we're running. Keep ours (it has live confirmations); the redeposit driver will overwrite theirs.
                                                crate::logf!("BLIND: CRITICAL — divergent S epoch from {} (theirs {}, ours {}); keeping ours + redepositing", crate::fp(&self.core.contacts[idx].handle_proof), hex::encode(sid), hex::encode(s_id));
                                                self.core.contacts[idx].blind_deposited = false;
                                            }
                                            crate::crypto::blind::PrivateS::Live { .. } => {
                                                crate::log("BLIND: cross-check OK (same S epoch)");
                                            }
                                            _ => {
                                                crate::logf!("S: reconstituted from friend blind (check OK, s_id={})", hex::encode(sid));
                                                self.core.private_s =
                                                    crate::crypto::blind::PrivateS::Live {
                                                        s,
                                                        s_id: sid,
                                                    };
                                                // A served deposit IS a confirmed deposit at this friend. Persist OFF-THREAD (snapshot pattern) — the sibling inline save was the 890ms UI-thread arm; this is the same flag on the reconstitute path.
                                                self.core.contacts[idx].blind_deposited = true;
                                                if let Some(storage) =
                                                    self.core.storage.as_ref().cloned()
                                                {
                                                    let snapshot = self.core.contacts[idx].clone();
                                                    queue_job(&self.core.seal_job_tx, move || {
                                                        crate::log_err!(crate::storage::contacts::save_contact_state(
                                                            &snapshot, &storage,
                                                        ), "save contact state");
                                                    });
                                                }
                                            }
                                        }
                                    }
                                    None => {
                                        // Tampered blob or a foreign device's deposit under our key — treat as a miss for THIS friend, loudly (a valid deposit at another friend must still win over genesis).
                                        crate::logf!("BLIND: CRITICAL — served blob failed the check from {} (tampered?); treating as miss", crate::fp(&self.core.contacts[idx].handle_proof));
                                        self.core.contacts[idx].blind_probe_missed = true;
                                        check_s_genesis = true;
                                    }
                                }
                            } else {
                                crate::logf!(
                                    "BLIND: no deposit at {} (found=0)",
                                    crate::fp(&self.core.contacts[idx].handle_proof)
                                );
                                self.core.contacts[idx].blind_probe_missed = true;
                                check_s_genesis = true;
                            }
                        }
                    }
                }

                StatusUpdate::ReflexiveLearned { addr } => {
                    // Our own public address, learned via peer-echoed reflection on the live UDP data socket. Store it for candidate gathering and the announce to publish (so our `PeerRecord.ip` is the real data-socket address, not fgtw.org's cone-only TLS view).
                    // PUBLIC BEATS PRIVATE, here too (field 2026-09-14: the phone re-seeded a global v6 from FGTW and 0.8 s later a same-LAN pong's echo of 192.168.1.170 replaced it — the fgtw slot keeps v4 and v6 apart, this single field did not).
                    let demotes = crate::network::traverse::is_lan_scope(&addr) && self.core.our_reflexive.is_some_and(|held| !crate::network::traverse::is_lan_scope(&held));
                    if demotes {
                        crate::logf!("TRAVERSE: LAN echo {} does not unseat our public reflexive", addr);
                    } else if self.core.our_reflexive != Some(addr) {
                        // The other family's public address is still ours: it moves to the second slot rather than being forgotten.
                        if let Some(held) = self.core.our_reflexive.filter(|h| h.is_ipv4() != addr.is_ipv4() && !crate::network::traverse::is_lan_scope(h)) {
                            self.core.our_reflexive_other = Some(held);
                        }
                        self.core.our_reflexive = Some(addr);
                        crate::logf!("TRAVERSE: our reflexive address = {}", addr);
                        // The re-publish happens in tick, not here: this arm sits inside a borrow of `status_checker`, and publishing also needs `handle_proof`, which can arrive AFTER the first reflexive echo. Comparing against `self_record_published_for` there makes it idempotent and self-retrying instead of a one-shot that could fire too early.
                    }
                    // A UDP-observed mapping is now in hand — stop carrying Reflects beside pings (the bootstrap is self-extinguishing; the LAN-change edge below re-arms it).
                    checker.set_reflect_needed(false);
                }

                StatusUpdate::OurLanAddrObserved { ip } => {
                    // Our own LAN address, from our looped-back beacon's source — the interface the beacon actually left on, not the one that routes to the internet. On change, clear `self_record_published_for` so the same tick edge that handles a reflexive change re-signs and re-publishes the record WITH the LAN entry (same idempotent re-publish path, same reason it isn't done inline here).
                    //
                    // STICKY across interfaces: a multi-homed device loops a beacon back on EVERY interface each round, so a naive `our_lan_ip != Some(ip)` flipped the published address between them every beacon — and each flip re-signed, re-published, and re-persisted the record on a loop (a measured 0.5–4.4s phonebook-persist freeze, repeating). Track the observed set with last-seen times, keep the current address while it's still observed, and only re-pick when it ages out. The record's single LAN slot then holds one stable address instead of thrashing.
                    let now = std::time::Instant::now();
                    self.core.our_lan_ips.insert(ip, now);
                    // Age out an interface that stopped beaconing (unplugged / roamed off). Generous TTL — a couple of missed beacon rounds must not drop a live interface.
                    const OWN_LAN_TTL: std::time::Duration = std::time::Duration::from_secs(120);
                    self.core.our_lan_ips
                        .retain(|_, seen| now.duration_since(*seen) < OWN_LAN_TTL);
                    let keep_current = self
                        .core
                        .our_lan_ip
                        .is_some_and(|cur| self.core.our_lan_ips.contains_key(&cur));
                    // Deterministic tie-break (lowest address) only when we must actually choose — so two devices, or the same device twice, never disagree on which of several live addresses to publish.
                    let chosen = if keep_current {
                        self.core.our_lan_ip
                    } else {
                        self.core.our_lan_ips.keys().copied().min()
                    };
                    if self.core.our_lan_ip != chosen {
                        let moved = self.core.our_lan_ip.is_some();
                        self.core.our_lan_ip = chosen;
                        if let Some(chosen_ip) = chosen {
                            crate::logf!(
                                "TRAVERSE: our LAN address = {} (from our own looped-back beacon)",
                                chosen_ip
                            );
                        }
                        self.core.self_record_published_for = None;
                        // A MOVE (not the first learn): the reflexive we hold describes the network we left. Forget it here and in the receive loop, so nothing republishes a dead public address; the next pong from any peer relearns it.
                        if moved {
                            self.core.our_reflexive = None;
                            self.core.our_reflexive_other = None;
                            crate::network::traverse::request_reflexive_reset();
                            // A new network: the fleet-history sweep runs again on it (its one edge besides session start).
                            self.core.last_fleet_sweep = None;
                            // And the LAN beacon goes again, answering anew whoever is here.
                            self.core.last_lan_beacon = None;
                            self.core.lan_answered.clear();
                        }
                        // A move — or the FIRST learn after a network change wiped everything (18:51: the flip cleared our_lan_ip, so the new interface's address read as a first learn, not a move, and the reseed edge never fired) — re-asks FGTW while we hold nothing public.
                        if moved || self.core.our_reflexive.is_none() {
                            reseed_after = true;
                        }
                        // Interface change = our NAT mapping likely changed too — re-arm the reflect-beside-pings bootstrap so the published record re-learns the TRUE mapping.
                        checker.set_reflect_needed(true);
                    }
                }

                StatusUpdate::PathValidated {
                    peer_pubkey,
                    remote,
                } => {
                    // A hole-punch (or keepalive) round-tripped. Record/refresh it on the matching contact (any device in the friend's fleet) so `race_addrs` prefers this direct path, keeping the public/LAN as the alternate. First-wins on the address (we stop full-punching once a path is set, so among a single cycle's candidates the first to round-trip — ≈ the lowest-latency path — wins); the timestamp is refreshed on every ack for that same path (keepalive liveness). Any validation clears the graceful-failure counter.
                    let now = std::time::Instant::now();
                    let mut refire: Option<usize> = None;
                    // Never validate the unspecified sentinel (0.0.0.0 / ::) — that's the RELAY_ADDR a relayed message carries, and a punch to it round-trips locally. Validating it poisons addressing: sends go nowhere and relay_to empties out because validated_path looks Some (a peer's proof vanished exactly this way). Bail before touching any state.
                    if remote.ip().is_unspecified() {
                        continue;
                    }
                    // EVERY row that knows the device takes the ack, not the first one (field 2026-09-18, Nick: the Mac "shows online now but thru a relay altho the other direction shows direct").
                    // An OWN device is known by two rows — the self row thru its fleet fold and the device's sibling row — and a first-match `find` handed the Mac's punch ack to whichever sat first in `contacts`: the self row took it, the Mac's sibling row kept `validated_path None`, and the Fleet page painted Relay while PT was already retargeting its queue onto the proven v6 path.
                    // Same defect the presence arm had (its `break`); the per-row bookkeeping below is meant to run once per row.
                    for (idx, contact) in self
                        .core
                        .contacts
                        .iter_mut()
                        .enumerate()
                        .filter(|(_, c)| c.knows_device(&peer_pubkey.key))
                    {
                        contact.punch_unvalidated_cycles = 0;
                        // A direct path just proved out — this contact is no longer relay-only, so drop the lime-yellow and show normal green.
                        contact.reached_via_relay = false;
                        // Reachability clock: a signed punch ack = the guard's eyes are open.
                        contact.last_heard = Some(now);
                        // The same-LAN judgment, made ONCE here at the edge (get_local_ip binds a socket — never per frame): private address on OUR subnet (or WFD group) = LAN; private-but-foreign (carrier CGNAT 10.x, colliding home /24s) = a real direct path that is NOT "same room" (the 2026-08-30 cyan lie: a Verizon-CGNAT path to a peer hundreds of miles away rang LAN). Canonical form first — punch acks arrive v4-mapped (::ffff:a.b.c.d).
                        let canon = crate::network::udp::canon_socketaddr(remote);
                        // Our LAN identity is judged TOWARD this peer: the default-route probe picks cellular on a dual-radio phone and voids the same-subnet check (WAN badge on a pure-LAN wave, field 2026-09-08).
                        let our_v4 = crate::network::udp::get_local_ip().or_else(|| match canon.ip() {
                            std::net::IpAddr::V4(p) => crate::network::udp::get_local_ip_toward(p),
                            _ => None,
                        });
                        let remote_is_lan = crate::ui::photon_app::is_private_addr(&canon.ip())
                            && !crate::network::traverse::gather::is_foreign_peer_lan(&canon, our_v4);
                        match contact.validated_path {
                            None => {
                                crate::logf!(
                                    "TRAVERSE: path validated to {} = {}",
                                    crate::fp(&contact.handle_proof).as_str(),
                                    remote
                                );
                                contact.validated_path = Some((remote, now));
                                addr_edge = true;
                                contact.validated_path_lan = remote_is_lan;
                                // A freshly validated path has carried no message yet: the relay copy rides until one is confirmed across it.
                                contact.direct_confirmed = None;
                                // Path-up EDGE doubles as the parked ceremony's second chance: the one offer send may have raced only dead records (carrier-NAT LAN + a stale registry address) before this path proved out — and the pong-driven re-send never fires for a peer whose pongs don't flow. Only when the peer's own offer hasn't arrived either (a present offer means the exchange is moving; duplicates would just burn a half-MB transfer).
                                if !contact.is_sibling
                                    && contact.clutch_state == crate::types::ClutchState::Pending
                                    && contact.clutch_offer_sent
                                    && contact
                                        .get_slot(&contact.handle_hash)
                                        .map_or(true, |s| s.offer.is_none())
                                {
                                    refire = Some(idx);
                                }
                            }
                            Some((existing, _)) if existing == remote => {
                                // Keepalive ack for the current path — refresh liveness (the LAN judgment stands; same address, same verdict).
                                contact.validated_path = Some((remote, now));
                            }
                            Some((existing, _))
                                if remote_is_lan && !is_private_addr(&existing.ip()) =>
                            {
                                // A LAN path acked while we're pinned to a public/cell one — UPGRADE. First-wins normally holds, but a genuinely-OUR-subnet path is categorically better than a carrier one: it never rotates (the cell IPv6 privacy address churns — five in one field log — and each rotation strands the pinned path until TTL), no NAT, lowest latency. Two devices on one LAN must ride the LAN, not race a dying cell mapping. Gated on the same-LAN judgment, not bare is_private (a foreign CGNAT 10.x acking must NOT displace a working public path — 2026-08-30). (Only LAN-supplants-public; a second public path never displaces the first-won.)
                                crate::logf!(
                                    "TRAVERSE: {} LAN path {} supplants pinned public {}",
                                    crate::fp(&contact.handle_proof).as_str(),
                                    remote,
                                    existing
                                );
                                contact.validated_path = Some((remote, now));
                                contact.validated_path_lan = true;
                                contact.direct_confirmed = None;
                            }
                            Some(_) => { /* a different candidate acked; keep the first-won path */
                            }
                        }
                    }
                    if let Some(idx) = refire {
                        offer_refire_indices.push(idx);
                    }
                }
                StatusUpdate::WfdCredReceived { .. } => {
                    // RETIRED (universal-token mode, 2026-09-01): per-pair provisioned credentials are gone — discovery rides blake3("Photon WiFi direct v0") and cleartext open-house creds; auth is the chain layer. An old build's cred frame is harmless noise.
                    crate::log("WFD: per-pair cred frame from an old build — retired, dropped");
                }
                StatusUpdate::WfdFriendNearby { device_pubkey } => {
                    // FRIEND-HEARD edge: a provisioned friend's token is in the air and we hold no path to them — form the group (the bearer decides create-vs-connect from the credential's designated GO).
                    crate::logf!(
                        "WFD: provisioned friend device {} heard nearby",
                        crate::fp(&device_pubkey)
                    );
                    if let Some(kp) = self.core.device_keypair.as_ref() {
                        let our_dev = *kp.public.as_bytes();
                        if let Some(c) = self
                            .core
                            .contacts
                            .iter()
                            .find(|c| !c.is_sibling && c.knows_device(&device_pubkey))
                        {
                            if c.validated_path.is_none() {
                                if let Some(cred) = c.wfd_cred.as_ref() {
                                    crate::network::wfd::friend_heard(&our_dev, cred);
                                }
                            }
                        }
                    }
                }
                StatusUpdate::WfdGroupUp {
                    is_go,
                    our_ip,
                    go_ip,
                } => {
                    crate::logf!(
                        "WFD: group up — we are {} (our {} / GO {})",
                        if is_go { "GO" } else { "client" },
                        our_ip,
                        go_ip
                    );
                    crate::network::wfd::group_up();
                    crate::network::wfd::note_group(Some((is_go, our_ip, go_ip)));
                    // The joiner beacons the GO unicast with the existing pt_disc shape; the GO learns the joiner from that frame's source and beacons back (both land in the LanPeerDiscovered arm, which routes 192.168.49/24 sources into p2p_addr).
                    if !is_go {
                        if let (Some(session), Some(hq), Some(checker)) = (
                            self.core.session.as_ref(),
                            self.core.handle_query.as_ref(),
                            self.core.status_checker.as_ref(),
                        ) {
                            checker.send_lan_unicast(
                                session.handle_proof,
                                hq.port(),
                                std::net::SocketAddr::new(
                                    std::net::IpAddr::V4(go_ip),
                                    crate::PHOTON_PORT,
                                ),
                            );
                        }
                    }
                }
                StatusUpdate::WfdGroupDown => {
                    crate::network::wfd::iface_lost();
                    crate::network::wfd::note_group(None);
                    // Clear every p2p address AND any validated path inside the group subnet so sends fall back immediately instead of black-holing (same lesson as is_bogus_addr).
                    let mut cleared = 0;
                    for c in self.core.contacts.iter_mut() {
                        if c.p2p_addr.take().is_some() {
                            cleared += 1;
                        }
                        if let Some((addr, _)) = c.validated_path {
                            if let std::net::IpAddr::V4(v4) = addr.ip() {
                                if crate::network::traverse::gather::is_wfd_subnet(v4) {
                                    c.validated_path = None;
                                }
                            }
                        }
                    }
                    if cleared > 0 {
                        crate::logf!("WFD: group down — cleared {} p2p address(es)", cleared);
                    }
                }
            }
        }
        close_arm_timer!();
        // Budget-deferred synthetic replays go back on the FRONT so strict ordering holds across ticks (anything newly minted this pass queues behind them).
        if !replay_queue.is_empty() {
            replay_queue.extend(std::mem::take(&mut self.core.chat_replay_queue));
            self.core.chat_replay_queue = replay_queue;
        }
        // The pass profile — logged for any heavy pass so the field log names the CUMULATIVE eaters, not just single >100ms offenders.
        let pass_ms = pass_start.elapsed().as_millis();
        self.tick_prof_add("status: contact pass", pass_start.elapsed().as_secs_f32() * 1000.0);
        if pass_ms > 200 {
            let mut top: Vec<(&'static str, (u32, u128))> = pass_profile.into_iter().collect();
            top.sort_by_key(|&(_, (_, ms))| std::cmp::Reverse(ms));
            let summary = top
                .iter()
                .take(3)
                .map(|(label, (n, ms))| format!("{label} {ms}ms x{n}"))
                .collect::<Vec<_>>()
                .join(", ");
            crate::logf!(
                "PERF: status pass {}ms over {} update(s) — top arms: {}",
                pass_ms as u64,
                pass_updates,
                summary
            );
        }
        // The post-loop deferred section (ceremony completions, pings, seals, persists, adoptions) — the second untimed region the 2026-08-15 stalls could hide in.
        let deferred_t = std::time::Instant::now();

        // Async-persist every conversation an arm touched (deduped — one snapshot per conversation per drain).
        persist_hashes.dedup();
        for hh in persist_hashes {
            if let Some(idx) = self.core.contacts.iter().position(|c| c.handle_hash == hh) {
                self.core.persist_messages_async(idx);
            }
        }

        // Rotated-lane flush (after releasing the checker borrow): persist the rotation — a crash before the write just re-detects and re-rotates, the wedge evidence is durable on the peer — then re-serve every undelivered row thru the normal send path on the fresh lane. chain_transmit rebuilds fresh frames at the rows' ORIGINAL eagle_times; the in-flight window paces the burst and the ACK edges keep flushing the rest.
        for (bond, acked) in bond_acks_after {
            self.on_bond_ack(bond, acked);
        }
        for fid in rotated_flush {
            self.core.persist_chains_async(&fid);
            // A MOLECULE has no contact to hold its friendship id: its held rows and parked posts go thru the group's own cutover edge, which a member's first frame on the new era reaches only here (a wrap acknowledged over a friendship never does).
            if self.core.conversations.iter().any(|v| v.id() == fid && v.is_molecule()) {
                self.after_molecule_cutover(crate::types::molecule::MoleculeId(fid.0));
                continue;
            }
            if let Some(ci) = self
                .core
                .contacts
                .iter()
                .position(|c| c.friendship_id == Some(fid))
            {
                self.core.resend_held_messages(ci);
            }
        }

        // Sender-side re-serve execution (checker borrow released): rebuild each missing row's wire frame at its ORIGINAL eagle_time. chain_transmit's already-in-flight guard keeps this idempotent, and its in-flight window paces the burst — a refused row just waits for the next tip observation.
        for (ci, cap_key, rows) in reserve_jobs {
            let mut served = 0usize;
            let fid = cap_key.0;
            for (ts, content, reference) in rows {
                // A re-serve never takes the LAST in-flight slot: that one belongs to whatever the human types next. Four re-served rows parked in the window made a fresh message wait a full ACK round-trip (~1s, field 2026-09-08) before it could even encrypt.
                let in_flight = self
                    .core
                    .friendship_chains
                    .iter()
                    .find(|(id, _)| *id == fid)
                    .map_or(0, |(_, c)| c.pending_messages.len());
                if in_flight + 1 >= crate::types::friendship::IN_FLIGHT_WINDOW {
                    crate::logf!("CHAT: re-serve stops at {} in flight — leaving the last window slot for a live send", in_flight);
                    break;
                }
                let bw = self.core.bridge_wire_for_row(ci, ts);
                if self.core.chain_transmit(ci, &content, ts, reference, bw.as_ref()) {
                    served += 1;
                    self.core.lane_reserved_rows.insert((fid, ts));
                }
            }
            // Charge the cap for what actually LEFT — attempts the serial-send gate swallowed cost nothing, so the deficit keeps draining across pongs instead of parking two rows in. A ZERO-served burst still charges 1: chain_transmit refusing every row (no chain / no address / stale-era token lane) repeated forever otherwise — the tip-0 're-serving 8' spam every ~45s, 2026-09-01 — and a lane that cannot transmit at all is exactly what the park exists for.
            if let Some(e) = self.core.lane_reserve_bursts.get_mut(&cap_key) {
                // WHY/PROOF: a u8 burst charge that a long deficit can push past 255 — saturating keeps the cap engaged instead of wrapping it open.
                e.3 = e.3.saturating_add((served as u8).max(1));
            }
            if served > 0 {
                crate::logf!(
                    "CHAT: re-served {} row(s) to {} from the durable store",
                    served,
                    crate::fp(&self.core.contacts[ci].handle_proof)
                );
            }
        }

        // COMPLETE-WITHOUT-CHAINS SELF-HEAL (field 2026-08-26, Emma's device after the pre-fix crypto wipe): the wipe cleared her friendship chains, the RAM resurrection restored a contact CLAIMING Complete — so every inbound frame dropped "No friendship found" forever and nothing ever triggered a repair, because the state said there was nothing to fix. The evidence is the frame we couldn't route: a probed token whose contact claims Complete while its chains are ABSENT gets the same reset the offer-while-Complete re-key path runs, and the fresh offer walks the peer thru the normal accepting-re-key flow. Evidence-driven (never fires on healthy or mid-ceremony state), once per contact per session via the keygen-in-progress latch.
        for token in rekey_probe {
            let our_pid = self.core.own_party_id();
            let Some(us) = our_pid else { break };
            let Some(ci) = self.core.contacts.iter().position(|c| {
                !c.is_sibling
                    && crate::crypto::clutch::derive_conversation_token(&[us, c.handle_hash])
                        == token
            }) else {
                continue;
            };
            // TOKEN-matched, not fid-matched (2026-09-01, Emma's era-split residue): her contact held A chain — the stale-era one — so the fid check said "chains present" and the heal never fired, while every current-era frame bounced off "no chain for token" forever. The evidence that matters is a chain FOR THIS TOKEN.
            let chains_present = self
                .core
                .friendship_chains
                .iter()
                .any(|(_, c)| c.conversation_token == token);
            if self.core.contacts[ci].clutch_state != crate::types::ClutchState::Complete
                || chains_present
                || self.core.contacts[ci].clutch_keygen_in_progress
            {
                continue;
            }
            // ASK THE FLEET FIRST (field 2026-08-31, Nick's device add): on a freshly-added device this exact state — roster says Complete, chains not yet replicated — is EXPECTED for every friend, and friend traffic reliably beats the sibling join-edge re-push. Declaring wipe debris here mass-re-keyed the whole roster, and the fresh chains then clobbered the fleet's established ones via adopt-iff-newer. So with any live sibling, fire ONE chain_pull (per token per session) and hold; a sibling holding the chains re-pushes (watermark clear), and the re-key runs only on the true-negative edge — every live sibling answered miss (drained in ChainPullMissReceived). No siblings = the original Emma single-device wipe, heal immediately.
            let have_live_sibling = self
                .core
                .contacts
                .iter()
                .any(|c| c.is_sibling && !c.locked_out);
            if have_live_sibling {
                if self.core.chain_pull_sent.insert(token) {
                    crate::logf!(
                        "CLUTCH: {} claims Complete but holds NO chains — asking the fleet (chain_pull) before any re-key",
                        crate::fp(&self.core.contacts[ci].handle_proof)
                    );
                    if let Some(kp) = self.core.device_keypair.as_ref() {
                        if let Ok(frame) = crate::network::fgtw::protocol::build_chain_pull_vsf(&token, kp.public.as_bytes(), kp.secret.as_bytes(), None, None) {
                            self.core.dispatch_frame_to_siblings(frame);
                        }
                    }
                }
                continue;
            }
            crate::logf!(
                "CLUTCH: {} claims Complete but holds NO chains and there are no siblings to ask (wipe debris) — discarding the lie and re-keying",
                crate::fp(&self.core.contacts[ci].handle_proof)
            );
            self.core.rekey_without_chains(ci);
        }

        // chain_pull serves (deferred past the checker borrow): a sibling asked for chains it lacks. Holding them = clear this friendship's push watermarks so drive_chain_replication re-pushes every lane checkpoint fleet-wide (the asker adopts, everyone else no-ops). Not holding them = answer miss.
        for (token, sender_key, held_era, held_tag, ask) in chain_pull_reqs_after {
            // A sibling that does not own the ceremony handed us what it saw (bonds.rs `on_owner_ask`); the serve or miss below answers its pull as before.
            if ask != crate::network::fgtw::protocol::OwnerAsk::default() {
                self.core.on_owner_ask(token, sender_key, held_tag, ask);
            }
            // SAME ERA = MISS (2026-09-10): fresh ceremonies all mint index 0, so "era_index >= held" served the asker its OWN era back and the pull never concluded ("era_pull in flight" for the rest of the session on Nick's phone). The asker's tag settles it: same index and same tag is the era it already holds.
            let same_era_as_asker = held_era.is_some_and(|h| {
                self.core.friendship_chains.iter().any(|(_, c)| c.conversation_token == token && c.era_index == h && held_tag.is_some_and(|t| c.era_tag() == Some(t)))
            });
            if same_era_as_asker {
                crate::logf!("CHAIN-PULL: era_pull from {} names the era we hold too (#{} {:08x}) — miss", crate::fp(&sender_key), held_era.unwrap_or(0), held_tag.unwrap_or(0));
                if let Some(kp) = self.core.device_keypair.as_ref() {
                    if let Ok(frame) = crate::network::fgtw::protocol::build_chain_pull_miss_vsf(&token, kp.public.as_bytes(), kp.secret.as_bytes()) {
                        self.core.dispatch_frame_to_siblings(frame);
                    }
                }
                continue;
            }
            // TOKEN-matched (same 2026-09-01 rule as the heal): serve iff we hold a chain FOR THIS TOKEN — a stale-era chain under the same contact must answer miss, or the asking sibling re-keys against a chain we can't actually give it. An era_pull (held_era set) additionally requires OURS to be a newer era than the one they hold: same era = miss, so a fleet at one era never re-pushes to itself.
            // A DIFFERENT ERA IS AN ANSWER (2026-11-01): a fresh ceremony restarts the index at 0, so "ours ≥ theirs" answered miss to a stale phone while we held the very era its friend was on — the phone concluded nobody had it and re-keyed. When the asker names its tag, any other era we hold is served, and the asker's adopt decides (the friend's advertisement first, conversation.rs drain_chain_syncs).
            let have_fid = self
                .core
                .friendship_chains
                .iter()
                .find(|(_, c)| {
                    c.conversation_token == token
                        && match (held_era, held_tag) {
                            (Some(_), Some(t)) => c.era_tag() != Some(t),
                            (Some(h), None) => c.era_index >= h,
                            (None, _) => true,
                        }
                })
                .map(|(id, _)| *id);
            if let Some(fid) = have_fid {
                let fb = *fid.as_bytes();
                if held_era.is_some() {
                    self.core.era_serves.insert(fb);
                }
                self.core.chain_pushed_osc.remove(&fb);
                self.core.lane_pushed_pos.retain(|k, _| k[..32] != fb);
                crate::logf!(
                    "CHAIN-PULL: sibling {} lacks chains for a friendship we hold — watermarks cleared, full re-push next tick",
                    crate::fp(&sender_key)
                );
            } else if let Some(kp) = self.core.device_keypair.as_ref() {
                if let Ok(frame) = crate::network::fgtw::protocol::build_chain_pull_miss_vsf(
                    &token,
                    kp.public.as_bytes(),
                    kp.secret.as_bytes(),
                ) {
                    self.core.dispatch_frame_to_siblings(frame);
                }
            }
        }
        // chain_pull miss verdicts (deferred): re-key ONLY when every live sibling contact has answered miss AND the evidence still stands. Offline siblings never answer, so the hold persists until one wakes — correct, its chains would have been clobbered by a premature re-key.
        // Era observations, decided outside the chains borrow.
        if owner_edge {
            self.core.recompute_ceremony_owners("presence verdict");
            // A sibling that went dark no longer counts toward an open era_pull's quorum: check them again on this edge.
            self.core.conclude_era_pulls();
        }
        // THE ERA-MISMATCH HEAL first (bonds.rs): a friend's device advertising an era our chains never held is healed by the lower party, no handshake to wait on; what it takes, the ordinary repair below leaves alone.
        let mut healed: Vec<crate::types::friendship::FriendshipId> = Vec::new();
        for (fid, device, tag) in era_heals_after {
            // A GROUP's era advert has its own heal (molecules.rs): the bond heal below only knows a contact's friendship or bond.
            if self.core.friendship_chains.iter().any(|(id, c)| *id == fid && c.molecule) {
                self.core.heal_group_era_fork(fid, device, tag);
                healed.push(fid);
                continue;
            }
            let friends_device = self.core.contacts.iter().any(|c| !c.is_sibling && c.knows_device(&device) && (c.friendship_id == Some(fid) || self.core.bond_chains_id(c) == Some(fid)));
            if friends_device && self.core.heal_era_mismatch(fid, tag) {
                healed.push(fid);
            }
        }
        let era_triggers_after: Vec<_> = era_triggers_after.into_iter().filter(|(fid, _)| !healed.contains(fid)).collect();
        for (fid, trigger) in era_triggers_after {
            // Era observations name a BOND (docs/conversations.md §7) — a conversation record's era is a mint's business, never the ratchet's.
            if let Some(ci) = self.core.contacts.iter().position(|c| !c.is_sibling && self.core.bond_chains_id(c) == Some(fid)) {
                self.core.repair_dispatch(ci, trigger);
            }
        }
        for (hash, got, of, from) in pigeon_acks_after {
            self.core.on_pigeon_ack(hash, got, of, from);
        }
        for (hash, index, sealed, size, sealed_name, from) in pigeon_chunks_after {
            self.core.on_pigeon_chunk(hash, index, sealed, size, sealed_name, from);
        }
        for (hash, want, from) in pigeon_wants_after {
            self.core.on_pigeon_want(hash, want, from);
        }
        for (doc, from) in fleet_bridge_after {
            self.core.on_fleet_bridge(doc, from);
        }
        for (doc, from) in fleet_bridge_plain_after {
            self.core.on_fleet_bridge_plain(doc, from);
        }
        if fleet_bridge_sent_after {
            self.core.fleet_bridge_sent();
        }
        for (token, sender_key) in chain_pull_misses_after {
            // A miss answering an era_pull means "no sibling holds a newer era" — a repair-decision input, never the wipe-debris re-key below.
            if self.core.era_pull_sent.contains_key(&token) {
                self.core.era_pull_miss_from(token, sender_key);
                continue;
            }
            // Only meaningful if WE asked (the miss broadcast reaches every sibling; non-askers drop here).
            if !self.core.chain_pull_sent.contains(&token) {
                continue;
            }
            let misses = self.core.chain_pull_misses.entry(token).or_default();
            if !misses.contains(&sender_key) {
                misses.push(sender_key);
            }
            let all_missed = {
                self.core.contacts
                    .iter()
                    .filter(|c| c.is_sibling && !c.locked_out)
                    .all(|c| misses.iter().any(|d| c.knows_device(d)))
            };
            if !all_missed {
                continue;
            }
            let us = self.core.own_party_id();
            let Some(ci) = us.and_then(|us| {
                self.core.contacts.iter().position(|c| {
                    !c.is_sibling
                        && crate::crypto::clutch::derive_conversation_token(&[us, c.handle_hash])
                            == token
                })
            }) else {
                continue;
            };
            // Re-verify the evidence still stands — a chain_sync may have raced the misses in.
            // TOKEN-matched, not fid-matched (2026-09-01, Emma's era-split residue): her contact held A chain — the stale-era one — so the fid check said "chains present" and the heal never fired, while every current-era frame bounced off "no chain for token" forever. The evidence that matters is a chain FOR THIS TOKEN.
            let chains_present = self
                .core
                .friendship_chains
                .iter()
                .any(|(_, c)| c.conversation_token == token);
            if self.core.contacts[ci].clutch_state != crate::types::ClutchState::Complete
                || chains_present
                || self.core.contacts[ci].clutch_keygen_in_progress
            {
                self.core.chain_pull_misses.remove(&token);
                continue;
            }
            crate::logf!(
                "CLUTCH: {} — every live sibling answered chain_pull_miss; the fleet holds no chains (wipe debris confirmed) — re-keying",
                crate::fp(&self.core.contacts[ci].handle_proof)
            );
            self.core.chain_pull_misses.remove(&token);
            self.core.rekey_without_chains(ci);
        }

        // The self atom a sibling's page asked for (see THE SELF ATOM ON DEMAND): founded now, empty, exactly as every device of ours derives it — the sibling's next re-serve fills it.
        if self_atom_wanted_after {
            if let Some(us) = self.core.own_party_id() {
                if self.core.found_self_atom(crate::types::Conversation::new([us])).is_some() {
                    crate::log("MOLECULE: a sibling holds rows of the conversation with only us in it — its atom is founded here to take them");
                }
            }
        }
        for (pinged, responder) in wrong_responders_after {
            self.core.fetch_wrong_responder(&pinged, &responder);
        }
        if !stale_folds_after.is_empty() {
            stale_folds_after.sort_unstable();
            stale_folds_after.dedup();
            self.core.spawn_contact_fleet_refresh(stale_folds_after);
        }
        // THE STALE-FOLD EDGE FROM THE DEAF SIDE (field 2026-11-04): an unknown key that announces a signed transfer at us, once per key per session, re-asks the seed for every contact whose mesh ask we never heard back on — the ask went to a key that no longer exists, and nothing else would ever fall to the seed.
        for stranger in strangers_after {
            if self.core.stranger_seen.len() >= 64 {
                self.core.stranger_seen.remove(0);
            }
            self.core.stranger_seen.push(stranger);
            // The contact whose phonebook entries already name this key (an address record is signed by the device, so a stranger cannot plant one): its fold is the stale one, so its fleet is read again, from its own devices first and the seed after (field 2026-11-05, Daniel: phonebook adopted his new key at 21:35, the fold never followed, and the stranger gate refused his ceremony offer for an hour).
            let owners: Vec<[u8; 32]> = self
                .core
                .contacts
                .iter()
                .filter(|c| !c.is_sibling && c.device_endpoints.iter().any(|e| e.pubkey == stranger))
                .map(|c| c.handle_proof)
                .collect();
            if !owners.is_empty() {
                crate::logf!("FLEET: a signed frame from device {}, which the phonebook names for {} contact(s) whose fold does not — re-reading their fleet", crate::fp(&stranger), owners.len());
                self.core.spawn_contact_fleet_refresh(owners);
            }
            if !self.core.fleet_asked.is_empty() {
                crate::logf!("FLEET: a signed frame from unknown device {} — asking the seed for the {} contact(s) whose chain the mesh never sent", crate::fp(&stranger), self.core.fleet_asked.len());
                let standing = self.core.fleet_asked.clone();
                self.core.spawn_contact_fleet_refresh(standing);
            }
        }

        for (hash, from) in fetch_none_after {
            self.core.fetch_answered_none(&hash, &from);
        }
        for dev in fetch_pongs_after {
            self.core.fetch_pong_from(&dev);
        }
        for (addr, device) in fetch_unreachable_after {
            self.core.fetch_peer_unreachable(addr, device);
        }

        for (kind, nonce, sealed, sender, addr) in holdings_after {
            if kind != crate::network::fgtw::protocol::HoldingsKind::Missing {
                self.core.holdings_serve(kind, nonce, sealed, sender, addr);
            } else if self.core.space_answer(nonce, &sealed, sender) {
                changed!();
            } else if self.holdings_answer(nonce, sealed, sender) {
                self.core.mark_dirty();
                changed!();
            }
        }

        // Membership chains over the mesh (deferred): answer asks from the chain we hold; adopt chains handed to us.
        for (hp, asker, addr) in fleet_asks_after {
            self.core.answer_fleet_ask(hp, asker, addr);
        }
        for (hp, held, asker, addr) in fanout_asks_after {
            self.core.answer_fanout_ask(hp, held, asker, addr);
        }
        for (hp, chain, sender) in fleet_chains_after {
            if self.adopt_peer_chain(hp, &chain, sender) {
                changed!();
            }
        }
        for (hp, rotation, sender) in rotations_after {
            if self.core.take_rotation(hp, &rotation, sender) {
                changed!();
            }
        }
        for record in addresses_after {
            self.core.pass_address_on(record);
        }
        for (dk, addr) in join_heard_after {
            self.join_heard(dk, addr);
            changed!();
        }
        // The Add machine lives the whole session and every own-handle beacon is a step: the screen moves only when what its page draws (`add_view`) moved.
        for (bytes, from, sender) in bind_reqs_after {
            let before = self.add_view.clone();
            // Nearby only when its device beaconed on this network: a request handed over the internet (or the relay) is held as fgtw.org's copy would be, picked by Bluetooth, NFC or its words, never by a touch.
            let near = from != crate::network::status::RELAY_ADDR && self.core.lan_heard.iter().any(|(k, _)| *k == sender);
            crate::logf!("ADD-DEVICE: a binding request from {} ({})", crate::fp(&sender), if near { "on this network" } else { "from another network" });
            self.add_step(fgtw::flow::Event::Frame { bytes: &bytes, from: near.then_some(from) });
            if self.add_view != before {
                changed!();
            }
        }
        for device in lan_heard_after {
            let before = self.add_view.clone();
            self.add_step(fgtw::flow::Event::LanHeard { device });
            if self.add_view != before {
                changed!();
            }
        }
        for dev in fstate_to_siblings_after {
            self.core.fleet_state_push(Some(dev));
            // An alias sibling back online is owed every friendship's chains too: lanes that moved while it was away reached it only if they moved again since.
            self.core.owe_alias_chains(dev);
            // …and our address book, which it cannot ask fgtw.org for.
            self.core.addr_book_push(Some(dev), "it came online");
            // …the alias's device list and the identity space as we hold them, fgtw.org's slots being the mirror (owner 2026-11-29).
            self.core.alias_list_push(Some(dev), "it came online");
            self.core.space_push(Some(dev), "it came online");
        }
        for dev in reachable_after {
            if self.depart_asking() || self.depart_asked().is_some() {
                self.depart_step(fgtw::flow::Event::Reachable { from: dev });
            }
            // The Add machine hands a grown fan-out the device has not taken (fgtw::flow::deliver).
            self.add_step(fgtw::flow::Event::Reachable { from: dev });
        }
        // A sibling's state, opened under the fleet key we hold and merged exactly as a slot read would be; one we cannot open waits for the key sync, and the next push or online edge carries it again.
        for (who, sender) in avatar_wants_after {
            self.core.answer_avatar_want(who, sender);
        }
        for (device, content, stamp) in card_claims_after {
            self.core.card_claimed(device, content, stamp);
        }
        for (who, sender) in card_wants_after {
            self.core.card_wanted(who, sender);
        }
        for (doc, sender) in card_gives_after {
            self.core.card_given(doc, sender);
        }
        for (who, sealed, sender) in avatar_gives_after {
            self.core.take_avatar_give(who, sealed, sender);
        }
        for (sealed, sender) in addr_books_after {
            if self.take_addr_book(&sealed, sender) {
                changed!();
            }
        }
        // Releases peer to peer (network/peer_release.rs): a device that went offline is a fresh link when it is back, a manifest handed to us is verified off this thread, and a pong claiming less than we hold is answered with ours.
        for dev in &wave_devices_offline {
            self.core.peer_release.forget(dev);
        }
        for (manifest, sender) in releases_told_after {
            self.core.release_told(manifest, sender);
        }
        for (device, claim) in release_claims_after {
            self.core.release_claimed(device, claim);
        }
        if addr_edge {
            self.core.attach_address_edge("a device came online or a direct path proved out");
        }
        for (doc, sender) in alias_lists_after {
            self.take_alias_list(&doc, sender);
        }
        for (sealed, sender) in spaces_after {
            self.core.take_space_push(sealed, sender);
        }
        for (sealed, sender) in fstate_pushes_after {
            // An alias sibling's state is sealed under the pair secret our sibling ceremony made with it (a ferros Photon holds no fleet key); a member sibling's under the fleet key.
            let fleet = self.core.fleet_members_held();
            let key = if self.core.alias_sibling_root(&sender, &fleet).is_some() {
                let pair = self.core.alias_seal_key(&sender, b"fstate");
                if pair.is_none() {
                    crate::logf!("FLEET: state from alias sibling {} arrived before our pair secret with it; its next push carries it again", crate::fp(&sender));
                }
                pair
            } else {
                self.core.fleet_key_cached()
            };
            let Some(key) = key else {
                crate::logf!("FLEET: state from sibling {} arrived before our fleet key — the next push or online edge carries it again", crate::fp(&sender));
                continue;
            };
            match crate::network::fgtw::fleet::open_fstate(&sealed, &key) {
                Ok(state) => {
                    crate::logf!("FLEET: state from sibling {} — {} roster entr(ies), {} global setting(s)", crate::fp(&sender), state.roster.len(), state.global_settings.len());
                    if self.adopt_fleet_state(state, Some(sender)) {
                        changed!();
                    }
                }
                Err(e) => {
                    // A sibling seals under a key we do not hold: it minted, or we did. Its pushes never carry the key, so waiting on them waited forever (the 3a's mint, 2026-11-22: Leviathan and the Pro stayed on the old key for hours); the fan-out names the live key, and the sync adopts it when it is newer and wrapped to us.
                    // Peers first: the sibling that sealed it holds the fan-out it sealed under, and is asked for it; fgtw.org's published one is the last rung, asked on the next failure under the same key, and after that nothing more until our key moves.
                    let held = fgtw::fanout::fleet_key_fingerprint(&key);
                    match self.core.fleet_key_sync_for {
                        Some((h, true)) if h == held => {}
                        Some((h, false)) if h == held => {
                            self.core.fleet_key_sync_for = Some((held, true));
                            crate::logf!("FLEET: state from sibling {} still does not open under our key ({}); syncing the key from fgtw.org's fan-out", crate::fp(&sender), e);
                            self.core.spawn_fleet_key_sync();
                        }
                        _ => {
                            let asked = self.core.our_handle_proof().is_some_and(|hp| self.core.ask_sibling_for_fanout(hp, sender));
                            self.core.fleet_key_sync_for = Some((held, !asked));
                            if !asked {
                                crate::logf!("FLEET: state from sibling {} did not open under our key ({}); no fan-out held to compare, so syncing the key from fgtw.org's", crate::fp(&sender), e);
                                self.core.spawn_fleet_key_sync();
                            }
                        }
                    }
                }
            }
        }
        for (hp, blob, sender) in fanouts_after {
            if self.on_fanout(hp, &blob, sender) {
                changed!();
            }
        }

        // Departure frames (deferred): the Depart machine (fgtw::flow) opens each, checks its signer against the fold and the request against the fleet-wide denied list, and asks this person (an OS notification and a toast) only for a request it accepts. Denies first, so a request and its deny landing in one drain end denied.
        if !depart_frames_after.is_empty() {
            let denied = self.core.depart_denied_union();
            self.depart_step(fgtw::flow::Event::DeniedKnown { denied: &denied });
            depart_frames_after.sort_by_key(|(bytes, _)| fgtw::protocol::parse_depart_deny(bytes).is_err());
            for (bytes, from) in depart_frames_after {
                self.depart_step(fgtw::flow::Event::Frame { bytes: &bytes, from: Some(from) });
            }
            changed!();
        }

        // Wi-Fi Direct beacon answer-back (the group-up pt_disc exchange's second leg).
        if let (Some(target), Some(hp), Some(hq), Some(checker)) = (
            wfd_beacon_reply,
            self.core.our_handle_proof(),
            self.core.handle_query.as_ref(),
            self.core.status_checker.as_ref(),
        ) {
            checker.send_lan_unicast(hp, hq.port(), target);
        }
        // Beacons answered directly: a device first heard on this network, or a device of ours we have not bound (see the LanPeerDiscovered arm).
        if let (Some(hp), Some(hq), Some(checker)) = (self.core.our_handle_proof(), self.core.handle_query.as_ref(), self.core.status_checker.as_ref()) {
            for target in joiner_beacon_reply {
                crate::logf!("LAN: answering a device first heard on this network, directly at {}", target);
                checker.send_lan_unicast(hp, hq.port(), target);
            }
        }

        if seal_reseed_requested {
            self.core.reseed_contact_pubkeys();
        }
        // Tripwire refetches collected on pong edges — EDGES, no wall clock (Nick 2026-09-08): the pursuit map records the claim we acted on; while a pursuit stands, only a strictly NEWER claim re-fires. The pursuit ends on the result edge (or the fetch-error sentinel) in the fold drain — if the adoption still trails, the next pong re-fires, paced by the ping cadence that delivered it. Bounded by construction: keys only ever come from matched contacts.
        if !stale_fold_hps.is_empty() {
            stale_fold_hps.sort_unstable();
            stale_fold_hps.dedup_by_key(|(hp, _)| *hp);
            let due: Vec<[u8; 32]> = stale_fold_hps
                .iter()
                .filter(|(hp, ftip)| {
                    self.core.fleet_tip_pursuit.get(hp).map_or(true, |p| ftip > p)
                })
                .map(|(hp, _)| *hp)
                .collect();
            if !due.is_empty() {
                for (hp, ftip) in &stale_fold_hps {
                    if due.contains(hp) {
                        self.core.fleet_tip_pursuit.insert(*hp, *ftip);
                    }
                }
                self.core.spawn_contact_fleet_refresh(due);
            }
        }

        // A contact answered, but our ask for its chain over the mesh never was (2026-10-29: Josh asked Nick's desktop directly through a NAT that never let it in, so his app knew one of Nick's devices and ignored the rest): the seed folds it now. Dropped from the standing set once sent, so a failed seed fetch waits for the next refresh edge rather than repeating on every pong.
        let seed_due: Vec<[u8; 32]> = fold_unanswered.into_iter().filter(|hp| self.core.fleet_asked.contains(hp)).collect();
        if !seed_due.is_empty() {
            for hp in &seed_due {
                crate::logf!("FLEET: {} answered but never sent its chain over the mesh — asking the seed", crate::fp(hp));
            }
            self.core.spawn_contact_fleet_refresh(seed_due.clone());
            self.core.fleet_asked.retain(|h| !seed_due.contains(h));
        }

        // BRAID MIGRATION — REMOVED (field 2026-09-28): it armed a heavy weave whenever the FRIEND's devices all showed v2, but the friend claims v2 only when OURS all do, so with any older or refused device of ours the weave could never reach v2 and re-armed on every restart; its churn tripped the ceremony breaker and stranded Emma's chains. v2 now arrives with any natural ceremony (both offers claim it once both fleets are ready). A migration trigger comes back only when it can see BOTH fleets are v2.

        // Consent knocks collected on pong edges (after releasing the checker borrow), plus the roster ride for any Mutual flip this drain confirmed — siblings learn the flip so whichever device is in hand completes the handshake.
        for ci in knock_back_after {
            self.core.send_friend_knock_back(ci);
        }
        let friend_came_online = !reoffer_after.is_empty();
        let came_online_ids = reoffer_after.clone();
        for id in reoffer_after {
            if let Some(ci) = self.core.contacts.iter().position(|c| c.id == id) {
                self.core.reoffer_pending_bonds(ci);
                self.core.heal_rootless_groups(ci);
            }
        }
        // A friend back online is the edge a lockout re-key waits for (era.rs): one goes, never a storm.
        if friend_came_online {
            self.core.lockout_rekey_skip.retain(|id| !came_online_ids.contains(id));
            self.lockout_rekey_step("a friend came online");
        }
        for id in knock_consent {
            if let Some(ci) = self.core.contacts.iter().position(|c| c.id == id) {
                self.core.consent_confirmed(ci, "their knock");
            }
        }
        for id in knock_after {
            if let Some(ci) = self.core.contacts.iter().position(|c| c.id == id) {
                self.core.send_friend_knock(ci);
            }
        }
        if consent_roster_push {
            self.core.spawn_roster_push();
        }

        // Parked-ceremony offer re-fires collected on path-up edges (after releasing the checker borrow).
        for idx in offer_refire_indices {
            crate::logf!("CLUTCH: {} direct path came up while the ceremony is parked — re-firing our offer on it", crate::fp(&self.core.contacts[idx].handle_proof));
            self.core.contacts[idx].clutch_offer_sent = false;
            self.core.resend_clutch_offer(idx);
        }

        // Spawn deferred KEM decapsulations (after releasing checker borrow)
        for (contact_id, kem, keypairs) in decap_spawns {
            self.core.spawn_clutch_kem_decap(contact_id, kem, keypairs);
        }

        // Process deferred ceremony completions (after releasing checker borrow)
        for idx in ceremony_completions {
            self.core.complete_clutch_ceremony_by_idx(idx);
            changed!();
        }

        // Deferred probe-before-generate verdict (a blind_srv miss landed while S was None).
        if reseed_after {
            self.core.reseed_reflexive_from_fgtw();
            self.core.start_portmap();
        }
        if check_s_genesis {
            self.core.maybe_generate_s();
        }

        // Ping contacts immediately when a new LAN address is discovered Fixes timing gap: startup ping fires before first LAN discovery arrives
        for idx in lan_ping_indices {
            self.core.ping_contact(idx);
        }

        // Chain-weave probe (deferred past the checker borrow): fire the one hidden probe for any contact that just reached CLUTCH Complete, then seal any contact whose chain is now proven both ways (their probe seen + our TX ACK-advanced). Order: probe first, then seal, so a probe+ACK that both landed in this same drain still seals in the same pass.
        for idx in chain_probe_indices {
            self.core.maybe_send_chain_probe(idx);
        }
        for idx in chain_seal_indices {
            self.core.seal_chain_if_ready(idx);
            // ACK-ADVANCE FLUSH: the serial-send gate holds every message behind the one in flight, so the ACK that just advanced the lane is the edge that releases the next held row at the fresh chain position. No-op when nothing is held.
            self.core.resend_held_messages(idx);
        }
        // Coalesced off-thread chains persists (ACK pending-removals, chain-sync adopts) — the safe-to-delay saves, now that the checker borrow has ended.
        for fid in chains_persist_fids {
            self.core.persist_chains_async(&fid);
        }
        for (gid, device, ts) in molecule_acks {
            if self.on_molecule_ack(gid, device, ts) {
                changed!();
            }
        }
        catching_up.sort_unstable_by_key(|g| g.0);
        catching_up.dedup();
        for (gid, update) in molecule_held {
            self.core.hold_molecule_frame(gid, update);
        }
        self.core.hold_frames_for_rows(rows_held);
        for dev in wave_devices_offline {
            self.on_group_wave_device_offline(dev);
        }
        for frame in group_frames_after {
            self.core.store_group_frame(frame);
        }
        for (gid, peer, era, heads) in group_heads_after {
            self.core.relay_group_frames(gid, peer, era, &heads);
        }
        for (fid, party) in molecule_stragglers {
            self.core.deliver_era_to_straggler(fid, party);
        }
        // CATCHING UP, DERIVED (settle_catching_up): the devices seen on our era first, then every group this batch touched settles from what it still holds.
        let mut touched = catching_up.clone();
        for (gid, dev, ts) in molecule_current_from {
            self.core.note_device_on_held_era(gid, dev, ts);
            touched.push(gid);
        }
        touched.sort_unstable_by_key(|g| g.0);
        touched.dedup();
        if self.core.settle_catching_up(&touched) {
            changed!();
        }
        for gid in catching_up {
            // Our own devices may already hold the era we cannot open: ask them first, once per held era — only while a frame still waits on it.
            if self.core.molecule_locals.iter().any(|(g, l)| *g == gid && l.phase == crate::storage::molecule::MoleculePhase::CatchingUp) {
                self.core.pull_era_from_fleet(crate::types::FriendshipId::from_bytes(gid.0));
            }
        }
        // Sibling fork repair (deferred past the checker borrow): apply inbound resets first (each echoes once so the initiator converges), then fire any detector-initiated resets (mint nonce + apply + send).
        for (idx, nonce, echo) in chain_reset_apply {
            self.core.apply_sibling_chain_reset(idx, nonce, echo);
            changed!();
        }
        if fleet_sweep_due {
            self.core.kick_fleet_history_sweep("sibling online");
            self.core.reserve_fleet_forwards();
            self.core.reshare_fleet_leaves();
            self.core.reshare_fleet_invites();
        }
        // Fleet-attention state changes (deferred past the checker borrow): void the dead holder first, then adopt the drain's LWW winner, then run the sweeps against the settled slots, then heal.
        if let Some(dead) = attn_void {
            if self.core.fleet_attention.map_or(false, |(d, _)| d == dead) {
                self.core.set_fleet_attention(None);
                crate::logf!(
                    "ATTN: holder {} went offline — ball voided",
                    crate::fp(&dead)
                );
            }
        }
        if let Some(v) = attn_adopt {
            self.core.set_fleet_attention(Some(v));
        }
        for (tok, min_osc) in claim_sweeps {
            self.core.sweep_undischarged(tok, min_osc);
        }
        for tok in claim_reads {
            if let Some(id) = self.core.conversation_for_token(&tok) {
                self.core.clear_unread_of(id);
            }
        }
        if heal_due {
            self.core.reannounce_attention_state();
        }

        // Retransmit pending messages to contacts that just came online Use last_received_ef6 from pong to only retransmit messages they don't have
        for (fid, peer_addr, alt_addr, handle, recipient_pubkey, last_received_ef6) in
            retransmit_requests
        {
            if let Some((_, chains)) = self.core.friendship_chains.iter().find(|(id, _)| *id == fid) {
                let pending = chains.pending_messages();
                if !pending.is_empty() {
                    // Filter to only messages newer than what peer has received
                    let to_retransmit: Vec<_> = pending
                        .iter()
                        .filter(|msg| {
                            if let Some(their_last) = last_received_ef6 {
                                msg.eagle_time > their_last
                            } else {
                                // No sync info from peer - retransmit all
                                true
                            }
                        })
                        .collect();

                    if !to_retransmit.is_empty() {
                        crate::logf!("CHAT: Retransmitting {} of {} pending message(s) to {} (came online, last_received={})", to_retransmit.len(), pending.len(), handle, format!("{:?}", last_received_ef6));
                        let conversation_token = chains.conversation_token;
                        let our_lane = chains.our_label().copied().unwrap_or([0u8; 32]);
                        // Came online via relay (no direct path) → retransmit over the pipe too.
                        let relay_to = self
                            .core
                            .contacts
                            .iter()
                            .find(|c| c.friendship_id == Some(fid))
                            .filter(|c| c.validated_path.is_none())
                            .map(|c| c.relay_device_list())
                            .unwrap_or_default();
                        for msg in to_retransmit {
                            if let Some(ref checker) = self.core.status_checker {
                                checker.send_message(crate::network::status::MessageRequest {
                                    peer_addr,
                                    alt_addr,
                                    recipient_pubkey,
                                    conversation_token,
                                    lane: our_lane,
                                    prev_msg_hp: msg.prev_msg_hp,
                                    ciphertext: msg.ciphertext.clone(),
                                    eagle_time: msg.eagle_time,
                                    relay_to: relay_to.clone(),
                                    era: self.core.friendship_chains.iter().find(|(id, _)| *id == fid).and_then(|(_, c)| c.era_tag()),
                                });
                                crate::logf!(
                                    "CHAT: Retransmitted msg with eagle_time {} to {}",
                                    msg.eagle_time,
                                    handle
                                );
                            }
                        }
                    } else if !pending.is_empty() {
                        crate::logf!("CHAT: {} pending messages but peer already has them (last_received={})", pending.len(), format!("{:?}", last_received_ef6));
                    }
                }
            }
        }

        // Reliability: per-message retransmit with exponential backoff. The came-online loop above only fires on the offline→online EDGE, so a message (or its ACK) dropped while the peer was already online would otherwise never be resent — the exact desync seen live (msg 1 ACKed, msg 2 garbage because the sender's chain never advanced on a lost ACK). This sweep runs every tick and resends any unacked pending whose backoff deadline has passed, until an ACK clears it or it exhausts its attempts.
        self.core.retransmit_due_messages();

        // History recovery: fire the next backfill page request for any contact mid-recovery (newest-first cursor; urgent jumps the trickle interval; in-flight expiry re-requests lost pages).
        self.core.drive_history_recovery();

        // Bridge stream-loss watch: a host that went dark mid-command gets its streamed row stamped closed (idempotent — the stamp ends the in-flight state it keys on).
        self.core.bridge_watch_stream_loss();

        // Private-identity-secret S: probe/reconstitute/deposit blinds toward whichever friends need an op (no-op at steady state).
        self.core.drive_blind_ops();

        // Automatic update poll (release channel, ~6–8h jittered, updates.auto-gated): any build — dev included — installs a newer release thru the stamp window; a newer dev is never automatic.
        self.drive_auto_update();

        // NOTE: Proactive CLUTCH initiation is now handled via background keygen:
        // 1. spawn_clutch_keygen() is called when contact is added (background thread)
        // 2. check_clutch_keygens() processes results, stores keypairs + ceremony_id
        // 3. Offers are sent from check_clutch_keygens or the KeysGenerated handler above
        // This avoids UI freeze from synchronous McEliece keygen (~100ms) and handle_proof (~1s)

        // Persist any published-name adoptions from this drain (deferred: saving inside the loop would fight the contacts borrow). The name lives in the per-contact STATE entry, not the index. OFF-THREAD, snapshot pattern — these fired inline on the UI thread at ~900ms per vault write in the 2026-08-21 field capture; the batch of snapshots rides ONE worker job (and the librarian's group commit makes the burst one flush).
        let name_adopted = self.core.contacts.iter().any(|c| c.published_name_dirty);
        if name_adopted {
            if let Some(storage) = self.core.storage.as_ref().cloned() {
                let snapshots: Vec<crate::types::Contact> = self
                    .core
                    .contacts
                    .iter_mut()
                    .filter(|c| c.published_name_dirty)
                    .map(|c| {
                        c.published_name_dirty = false;
                        c.clone()
                    })
                    .collect();
                queue_job(&self.core.seal_job_tx, move || {
                    for snapshot in &snapshots {
                        if let Err(e) =
                            crate::storage::contacts::save_contact_state(snapshot, &storage)
                        {
                            crate::logf!("CONTACT: published-name persist failed: {}", e);
                        }
                    }
                });
            }
        }

        // Persist + fetch any avatar-pin adoptions from this drain: the pin lives in the contact-list INDEX (save_contact_list rewrites it), and a fresh pin means a fresh avatar to pull.
        let avatar_adopted: Vec<usize> = self
            .core
            .contacts
            .iter()
            .enumerate()
            .filter(|(_, c)| c.avatar_pin_dirty)
            .map(|(i, _)| i)
            .collect();
        let avatar_changed = !avatar_adopted.is_empty();
        if avatar_changed {
            for c in self.core.contacts.iter_mut() {
                c.avatar_pin_dirty = false;
            }
            // A fresh pin means a fresh avatar to pull — the sweep's remembered probes are stale.
            self.avatar_probe_cache.clear();
            // OFF-THREAD (snapshot): the index rewrite is a full vault write — ~900ms inline on the UI thread in the 2026-08-21 field capture, and pin adoptions arrive with every fstate merge cycle.
            if let Some(storage) = self.core.storage.as_ref().cloned() {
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
                queue_job(&self.core.seal_job_tx, move || {
                    if let Err(e) = crate::storage::contacts::save_contact_list(&index, &storage) {
                        crate::logf!("CONTACT: avatar-pin persist failed: {}", e);
                    }
                });
            }
            for i in avatar_adopted {
                // A rotated pin names a NEW avatar: drop the once-per-session latch first, or the fetch dedups itself into a no-op and the new picture never arrives until a restart (one device picked, the peer kept the old face — 2026-08-02).
                if let Some(hp) = self.core.contacts.get(i).map(|c| c.handle_proof) {
                    self.core.avatar_dl_started.remove(&hp);
                    self.core.avatar_local_started.remove(&hp);
                }
                // NEVER EVICT BEFORE A REPLACEMENT (2026-11-17, every device and every identity losing faces one restart at a time): the held copy stays in the vault and on screen; the fetch tries the new source first (fresh) and only a replacement that decodes overwrites it. The peer ask is re-armed too, so the friend's own device is asked for the new picture.
                if let Some(dk) = self.core.contacts.get(i).and_then(|c| c.device_key()) {
                    self.core.avatar_req_pending.remove(&dk);
                }
                self.core.spawn_avatar_download_with(i, true);
            }
        }
        // A fresh pin or published name is roster state (PRST4) — push so offline-at-the-time siblings still converge (merge-idempotent, so a field that ARRIVED via roster merge just round-trips a no-op).
        if name_adopted || avatar_changed {
            self.core.spawn_roster_push();
        }

        // RE-PROBE ON PRESENCE: the weave probe fired only on ceremony edges, so a completed-but-unwoven chain whose one-shot never dispatched — the pre-relay-fallback address bail, or a restart before the ACK landed — had NO edge left to fire it and both sides sat at "testing the secure channel" forever (live pair, 2026-08-06). Any drain pass with the contact online re-arms it; the maybe_ gate (Complete, !probe_sent, has remote) keeps it one frame per session until the seal re-arm cycles it, and the seal call right after catches the half-proven shapes the moment the missing half lands.
        let reprobe: Vec<usize> = self
            .core
            .contacts
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                !c.is_sibling
                    && c.is_online
                    && c.clutch_state == crate::types::ClutchState::Complete
                    && !c.chain_woven
                    && !c.probe_sent
            })
            .map(|(i, _)| i)
            .collect();
        for idx in reprobe {
            self.core.maybe_send_chain_probe(idx);
            self.core.seal_chain_if_ready(idx);
        }

        // Content marks the scene dirty HERE, not via the caller's return: the Android foreground SERVICE also runs this drain headless (nativeServiceTick → advance_protocol) and drops the returned bool — so a presence flip or name/pin adoption that landed while backgrounded painted nothing on resume (the field "online ring is stale until you click thru", 2026-08-08). scene_dirty is app state, so marking it at the mutation site survives the headless window and the first visible frame repaints.
        for at in &changed {
            self.core.note_ask(*at);
        }
        self.core.scene_dirty |= !changed.is_empty();
        {
            let el = deferred_t.elapsed();
            let ms = el.as_millis();
            if ms > 100 {
                crate::logf!("PERF: status deferred took {}ms (UI thread)", ms as u64);
            }
            self.tick_prof_add("status: deferred", el.as_secs_f32() * 1000.0);
            self.tick_prof_add("status: pre-loop", preloop_ms_f);
        }
        !changed.is_empty()
    }
}
