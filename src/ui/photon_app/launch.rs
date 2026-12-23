//! The launch/attest flow — handle submit, the attest query, query/search result handling, and launch-screen focus helpers.

use super::*;

impl PhotonApp {
    /// Send the current textbox contents as an attestation query and transition Launch → Attesting. Called from Enter in the textbox path and from clicking the Attest button — same submit path. No-op if the textbox is empty, HandleQuery wasn't constructed (init failure path), or the launch sub-state forbids submission (`LaunchState::Attesting` — query already in flight; second submit would double-spend the ~5s memory-hard proof).
    pub(super) fn submit_handle(&mut self) {
        if let AppState::Launch(s) = &self.state {
            if !s.can_edit_handle() {
                return;
            }
        }
        let handle: String = match self.textbox.as_ref() {
            Some(tb) => tb.chars.iter().collect(),
            None => return,
        };
        self.submit_handle_text(handle);
    }

    /// The submit path proper, over the handle as a string. The GUI hands it the textbox contents; the headless daemon (headless_api.rs) hands it the typed command, and with no textbox to hold it parks it in `headless_handle` until the probe answers.
    pub(super) fn submit_handle_text(&mut self, handle: String) {
        if let AppState::Launch(s) = &self.state {
            if !s.can_edit_handle() {
                return;
            }
        }
        // A handle typed again on the join screen is a fresh look-up, never a send (owner, 2026-11-22: it used to re-submit the join with no press): the join ends here, and the probe below asks the question again if the identity has a fleet.
        if self.launch_add_mode {
            self.launch_add_mode = false;
            self.end_join_flow();
            self.add_join_status.clear();
        }
        if handle.is_empty() {
            return;
        }
        if self.textbox.is_none() {
            self.headless_handle = Some(handle.clone());
        }
        // ONE IDENTITY PER DEVICE (docs/lifecycle.md D2) is decided in the probe worker now, AFTER the memory-hard proof — the cheap pre-proof compare that used to live here made the binding marker a fast offline handle oracle (2026-08-23 ticket). The wrong-handle refusal arrives as ProbeOutcome::DeviceBusy below; the right handle pays nothing it wasn't already paying to resume.
        // A press FROM the Confirm interstitial is the deliberate second act: the handle typed a SECOND time (the box cleared for it — minting is the one moment it is entered twice, never masked: a handle is not a password) must canonicalize to the first, and only then do the roots the probe already derived claim it — no second proof, no permanence warning re-shown. GUARD: the stashed roots fire ONLY for the handle they were derived from, so stale roots can never attest a different identity than the one on screen.
        // A mismatch says so plainly and goes back to the first entry, its text on screen to fix.
        if matches!(self.state, AppState::Launch(LaunchState::Confirm)) {
            if let Some(btn) = self.attest_btn.as_mut() {
                btn.set_label(tr(Msg::Attest));
            }
            let matches_probe = self.probed_handle.as_deref()
                == Some(crate::types::Handle::canonical(&handle).as_str());
            let session = self.probed_session.take();
            self.probed_handle = None;
            let first = self.mint_first_entry.take();
            if matches_probe {
                if let Some(session) = session {
                    self.fire_attest_query_with_roots(session);
                    return;
                }
            } else {
                crate::log("attest: the retyped handle does not match the first entry — back to it");
                self.launch_refill = first;
                self.enter(LaunchState::Error(tr(fgtw::text::Msg::HandlesDontMatch).into_owned()));
                let field = self.textbox.as_ref().map(|t| t.hit_id());
                self.change_focus(field);
                return;
            }
        }
        // First press: PROBE the handle against the network before deciding anything. The ~1s proof runs here (once); the branch (permanence warning / add-this-device / resume / taken) is chosen in `on_query_result` from the probe outcome, so "forever" is never shown for a handle that already has a fleet.
        if let Some(hq) = self.core.handle_query.as_ref() {
            hq.probe(handle);
            self.enter(LaunchState::Attesting);
            self.change_focus(None);
        }
    }

    pub(super) fn fire_attest_query_with_roots(&mut self, session: tohu::SessionIdentity) {
        // Kept for the "not in the fleet" answer, which asks the join question with them; cleared when the attest succeeds.
        self.attest_roots = Some(session);
        if let Some(hq) = self.core.handle_query.as_ref() {
            hq.query_first_attest_with_roots(session);
            self.enter(LaunchState::Attesting);
            self.change_focus(None);
        }
    }

    // (fire_attest_query — the string-based attest that BYPASSED the permanence interstitial — is deliberately gone: every launch-screen claim now flows probe → Confirm → roots-verified fire, so no path can attest a string the user didn't just confirm.)

    /// Handle a [`QueryResult`] arriving from HandleQuery's background worker. On success, stashes the proof, loads the device avatar + contacts, and transitions to the Ready screen; on rejection/error, drops to `LaunchState::Error` and refocuses the handle field.
    pub(super) fn on_query_result(&mut self, result: QueryResult) {
        use num_bigint::BigUint;
        // Resume painted Ready optimistically from local state, so a result arriving while we're already past Launch is a background refresh (presence / contacts / cloud-merge), NOT a first attest. This gates the bailouts below: a transient network error must not knock a valid local session off Ready.
        let in_app = !matches!(self.state, AppState::Launch(_));
        match result {
            QueryResult::Probe { outcome, session } => {
                use crate::network::handle_query::ProbeOutcome;
                // A headless login's handle leaves RAM here unless the Fresh branch below carries it on to the Confirm retype.
                let typed = self.headless_handle.take();
                // The attest three-way branch, chosen from the network probe (see submit_handle). A probe result arriving while already in-app is stale (we navigated on) — ignore it.
                if in_app {
                    return;
                }
                match outcome {
                    ProbeOutcome::Fresh => {
                        // Genuine fresh claim — NOW show the permanence warning, stashing the probed roots (and the canonical handle they belong to) so the confirm press claims without re-deriving the proof.
                        // MINTING RETYPE: the box clears for the handle a second time (a typo in the first is never simply copied), and the confirm press compares the two; the first entry is kept to come back on a mismatch or a cancel.
                        let first: String = match self.textbox.as_ref() {
                    Some(tb) => tb.chars.iter().collect(),
                    None => typed.unwrap_or_default(),
                };
                        self.probed_session = Some(session);
                        self.probed_handle = Some(crate::types::Handle::canonical(&first));
                        self.mint_first_entry = Some(first);
                        if let Some(tb) = self.textbox.as_mut() {
                            tb.clear();
                        }
                        self.enter(LaunchState::Confirm);
                        // The box is still disabled from the probe (the busy freeze of the last tick), and a disabled box takes no focus: the focus would be recorded and never reach the widget, so it showed no blinkey for the second entry (owner, 2026-12-22). Thaw it before the focus lands.
                        self.sync_busy_freeze();
                        let field = self.textbox.as_ref().map(|t| t.hit_id());
                        self.change_focus(field);
                        if let Some(btn) = self.attest_btn.as_mut() {
                            btn.set_label(tr(Msg::YesForever));
                        }
                    }
                    ProbeOutcome::Member => {
                        // Already in the fleet — just attest (resume). No warning; the announce passes the membership gate.
                        self.fire_attest_query_with_roots(session);
                    }
                    ProbeOutcome::JoinOurs => {
                        // A fleet exists whose genesis binds to this handle's identity: EITHER the user's own other device OR a collider who typed the same name; the derivation makes them indistinguishable (docs/lifecycle.md D1).
                        // The Join machine (fgtw::flow::join) decides from here: busy refuses, otherwise it asks "are you sure?" (the KnownHandle screen) and NOTHING leaves this device until the yes.
                        self.join_look(session);
                    }
                    ProbeOutcome::Taken => {
                        self.enter(LaunchState::Error(
                            tr(Msg::HandleTaken).into_owned(),
                        ));
                        self.refocus_handle_select_all();
                    }
                    ProbeOutcome::DeviceBusy => {
                        // The post-proof marker refusal (docs/lifecycle.md D2) — same message the old cheap gate showed, now ~1s later and oracle-free.
                        self.enter(LaunchState::Error(
                            tr(Msg::IdentityResumeHint).into_owned(),
                        ));
                        self.refocus_handle_select_all();
                    }
                }
            }
            QueryResult::Success(data) => {
                self.attest_roots = None;
                // The handle string's job ends at the proof: clear the widget buffer NOW so the secret can't linger a whole session and re-surface on any later drop back to the attest screen (the Shred field case — but this kills the CLASS, not the one path). Every teardown asks for a re-type by design.
                if let Some(tb) = self.textbox.as_mut() {
                    tb.clear();
                }
                if let Some(hq) = self.core.handle_query.as_ref() {
                    hq.set_handle_proof(data.handle_proof);
                }
                // Our own avatar's fgtw.org sync (newest wins, ours published) is owed, run by the tick once no sibling can hand it over (owner 2026-11-29: the seed is the last rung).
                self.core.needs_avatar_sync = true;
                // Live fleet propagation: subscribe to hub events for this identity (idempotent across resumes/re-attests in one run).
                self.core.spawn_fleet_event_sub();
                // Pubkey emitted as voca-encoded camelCase so a user reading the log can double-click + paste the value as a single word (matches `Development:` key lines from handle_query.rs). The handle is deliberately NOT logged — Photon never surfaces the plaintext handle.
                crate::logf!(
                    "attestation success: pubkey = {}",
                    voca::encode(BigUint::from_bytes_be(&data.handle_proof))
                );
                // Adopt the session roots the worker just derived + persisted (register-shaped, no handle string). Shared across the user's TOKEN apps, gone at logout; a close/reopen resumes from these without re-typing or recomputing the proof. Fall back to the roots carried in the attest result if the tohu READ-BACK comes up empty (a persist failure must not leave THIS RUN sessionless — that made the avatar picker report "not attested" seconds after a successful attest). vault_seed == identity_seed mirrors the worker's derivation (handle_query FirstAttest).
                self.core.session = tohu::session().or(Some(tohu::SessionIdentity {
                    identity_seed: data.identity_seed,
                    vault_seed: crate::storage::vault_key_root(&data.identity_seed),
                    handle_proof: data.handle_proof,
                }));
                // Blob name key (keyed filenames — the possession-oracle close) as soon as the attested seed exists.
                if let Some(s) = &self.core.session {
                    crate::storage::blob_init_names(&s.identity_seed);
                }
                // An armed lock-out fires HERE and only here — the handle just proved itself. A different identity attesting (thief typing their own name) discards the arm instead: their lock was never this fleet's to execute.
                if let Some((pk, armer_hp, name)) = self.core.pending_lock.take() {
                    if data.handle_proof == armer_hp && self.core.is_alias_only_device(&pk) {
                        // A Photon on the alias alone (a ferros one) is no member: the chain records its lock with LockListed and the list drops it (alias.rs).
                        crate::logf!("FLEET: {} lock out confirmed by the handle", name);
                        self.lock_out_alias_device(pk);
                    } else if data.handle_proof == armer_hp {
                        self.revoke_device(pk);
                        crate::logf!(
                            "FLEET: {} locked out — handle confirmed, key rotating away",
                            name
                        );
                        self.core.say(tr(Msg::RevokedNotice(&name)).into_owned());
                    } else {
                        crate::logf!(
                            "FLEET: armed lock-out of {} DISCARDED — a different identity attested",
                            name
                        );
                    }
                }
                // The armed UNLOCK fires under the same proof: the handle just re-proved the owner. A different identity attesting discards it identically.
                if let Some((pk, armer_hp, name)) = self.core.pending_unlock.take() {
                    if data.handle_proof == armer_hp {
                        crate::logf!("FLEET: {} unlock confirmed — clearing the worker verdict + fleet marker", name);
                        self.reinstate_fleet_device(pk, &name);
                    } else {
                        crate::logf!(
                            "FLEET: armed unlock of {} DISCARDED — a different identity attested",
                            name
                        );
                    }
                }
                // Durable reconcile: re-push every locally-locked device to the worker now we're freshly online, so a lock whose immediate push failed (offline at lock time, stale-chain race) still reaches the worker before the stolen device could be wiped+reattested. Idempotent puts, and usually a no-op empty loop (most fleets lock nothing).
                self.core.reconcile_worker_locks();
                self.core.reconcile_worker_unlocks();
                // Bind the device to this identity (docs/lifecycle.md D2): the v1 marker digests the MEMORY-HARD proof, so the busy check can never verify a cheap guess (the 2026-08-23 oracle fix). Idempotent on resume — which is also the self-heal that upgrades any legacy pid marker in the field. Cleared only by a wipe.
                crate::storage::device_binding::bind(&data.handle_proof);
                // UNATTENDED MODE: if the operator has opted this box into auto-attest-on-reboot, refresh the reboot capsule now that we hold a live session, so the NEXT reboot resumes without a handle. No-op (and the capsule is cleared) when the toggle is off — see refresh_reboot_capsule.
                self.refresh_reboot_capsule();
                // Declare this device's key bundle to the chain. Every attest, off-thread, idempotent — the first run of a build that knows the new schemes is what lifts a device to three eggs, and the last device to do so lifts the whole fleet's floor.
                self.spawn_declare_device(&data.handle_proof);
                self.core.spawn_scheme_refresh(&data.handle_proof);
                // Photon's alias (PHOTON.md steps 1-2): the person key settled, the binding signed, this device in the alias's list. After the attest, when the chain is held and the fleet key in the vault.
                self.core.spawn_alias_settle("attest");
                self.core.pending_broadcast_signal = 1;
                // Re-anchor the sticky-freshness timer off this fresh post so the periodic ensure doesn't immediately double-fire (and so a re-attest after a logout re-schedules cleanly rather than riding a stale pre-logout deadline).
                self.core.next_session_broadcast = Some(
                    Instant::now()
                        + std::time::Duration::from_secs(crate::jitter(3600).max(60) as u64),
                );
                self.core.vault_degraded = data.vault_degraded;
                // The worker already loaded this device's avatar (keyed on identity_seed) into `data.avatar_pixels`; colour-convert it to BT.2020 γ=2.0 for the Ready screen. `None` = storage-miss → grey placeholder.
                if let Some(vsf_rgb) = &data.avatar_pixels {
                    self.device_avatar_pixels =
                        Some(crate::ui::colour_convert::vsf_rgb_to_bt2020(vsf_rgb));
                    self.own_avatar_row = None;
                    self.device_avatar_scaled = None;
                    self.device_avatar_scaled_diameter = 0;
                }
                // Initialize local encrypted storage from the session's vault_seed + device secret. open_session_vault: on a resume this returns the SAME engine the resume path already opened (and the attest worker holds) — a second independent engine on the live vault is the corruption class, not a refresh.
                if let Some(session) = &self.core.session {
                    if let Some(kp) = &self.core.device_keypair {
                        let device_secret = *kp.secret.as_bytes();
                        match crate::storage::open_session_vault(
                            session.identity_seed,
                            crate::storage::session_key_root(session),
                            device_secret,
                        ) {
                            Ok(s) => {
                                // The rows are in hand: the values still under an older key re-seal under the domain key from here, never in the attest.
                                crate::storage::spawn_domain_key_conversion(s.clone());
                                self.core.storage = Some(s);
                            }
                            Err(e) => {
                                crate::logf!("STORAGE: init failed: {}", e);
                                // Hard vault-open failure → surface the red banner (overrides any `false` from `data.vault_degraded` set just above — a local open failure is worse).
                                self.core.vault_degraded = true;
                            }
                        }
                    }
                }
                // The settings are in the vault and are read from it here, as a resume reads them: a typed attest used to wait for a sibling's or the seed's state to arrive before anything loaded them, so offline the base, the language and the zoom stood at their defaults (field 2026-12-09: "it went back to dozenal when I do not have network access").
                self.core.ensure_fleet_settings();
                // If we just joined a fleet, the vault is now open — persist the fleet key we recovered from the fan-out during pairing so this device shares the fleet's private state.
                if let Some(k) = self.core.pending_fleet_key.take() {
                    // A fresh fleet key is an epoch-worthy edge: the next checkpoint folds it (rotation = the PCS boundary).
                    self.core.ckpt_mint_due = true;
                    self.core.fleet_key_store(&k);
                    self.add_fleet_key_edge();
                    crate::log("FLEET: stored fleet key recovered during pairing");
                }
                // Establish (genesis founder) or refresh (existing device, picks up a rotation) the fleet key from the fan-out and cache it, so the roster/state seal uses the current key.
                self.core.spawn_fleet_key_sync();
                // Sync the fleet's shared contact roster. The pull is DEFERRED to tick (via the flag) because the fleet key is written by the async sync above — pulling here would race it and read an empty/stale key. On the INITIAL attest also push our existing set so a fleet formed before roster-sync existed seeds FGTW for newly-joined devices. Pulled contacts merge in as Pending stubs and re-CLUTCH on this device's own key (drained in tick).
                self.core.needs_initial_roster_pull = true;
                // ~8 attempts × the pull's ~150ms round-trip ≈ 1.2s — enough to outlast the fan-out key sync writing the current (post-rotation) key, after which the retry decrypts the roster cleanly.
                self.core.roster_pull_retries_left = 8;
                if !in_app {
                    self.core.spawn_roster_push();
                }
                // Merge incoming contacts with any already loaded locally — union by handle_proof so contacts added on another device (via FGTW/cloud) appear without losing locally-added ones. Siblings are excluded from domination: they carry OUR handle_proof and must not suppress a merged self-contact.
                let mut added = 0usize;
                let mut merged_ids: Vec<(ContactId, [u8; 32])> = Vec::new();
                for incoming in &data.contacts {
                    // OLD-SELF IMPORT — MIGRATION-EXPIRES: 2027-02-01 (Nick 2026-10-27: "that import of old will be english only and version out in 12 versions, no reason to keep old non atoms around in the code"); grep the tag to find every piece.
                    // The retired self row never comes back from the cloud: the conversation with only us in it is an atom.
                    if !incoming.is_sibling && self.core.own_party_id() == Some(incoming.handle_hash) {
                        continue;
                    }
                    let dominated = self
                        .core
                        .contacts
                        .iter()
                        .any(|c| !c.is_sibling && c.handle_proof == incoming.handle_proof);
                    if !dominated {
                        merged_ids.push((incoming.id.clone(), incoming.handle_hash));
                        self.core.contacts.push(incoming.clone());
                        added += 1;
                    }
                }
                if added > 0 {
                    crate::logf!(
                        "UI: merged {} new contact(s) from FGTW (total: {})",
                        added,
                        self.core.contacts.len()
                    );
                    // Register the merged contacts' pubkeys so the checker answers their pings, and kick CLUTCH keygen for any that arrived Pending without keypairs. The resume path (load_all_contacts) already does this for locally-stored contacts, but cloud/FGTW-merged contacts land here AFTER that ran — without this they sit Pending forever with no keypairs, no offer, no connection (exactly what broke after a []n nuke wiped the local vault and contacts came back only via cloud).
                    self.core.reseed_contact_pubkeys();
                    // Kick at most ONE keygen now; the rest are serialized by spawn_next_pending_keygen (called each tick) so we never run two McEliece keygens at once — two in parallel on launch starved the UI thread (the "first launch hangs" symptom). The Pending + keyless contacts are picked up one at a time as each keygen completes.
                    self.spawn_next_pending_keygen();
                }
                // Merge the friendship chains the worker loaded from disk into the live map. Without this, resumed contacts have no chains in self.core.friendship_chains and sending fails with "friendship chains missing" — even tho storage loaded them fine. Only add ids we don't already hold; an in-session chain (built at ceremony completion) is fresher than a disk copy, so never clobber it.
                let mut merged_chains = 0usize;
                for (fid, chains) in data.friendships {
                    if !self.core.friendship_chains.iter().any(|(id, _)| *id == fid) {
                        self.core.friendship_chains.push((fid, chains));
                        merged_chains += 1;
                    }
                }
                if merged_chains > 0 {
                    crate::logf!(
                        "UI: merged {} friendship chain(s) from disk (total: {})",
                        merged_chains,
                        self.core.friendship_chains.len()
                    );
                    self.core.update_sync_records();
                }
                // Same flag-day edge as the resume path: contacts whose pre-v8 chains the worker's loader rejected re-clutch here.
                self.core.reclutch_chainless_contacts("attest load");
                // Conversations the load worker read from disk: adopt any we don't hold. Never clobber — an in-session conversation (rows landed while the worker ran) is fresher than its disk copy.
                let mut merged_convs = 0usize;
                // A resume's load read no rows (handle_query.rs): a conversation it adds comes rows_pending, for the rows worker.
                let mut rows_owed: Vec<crate::types::ConversationId> = Vec::new();
                for conv in data.conversations {
                    if !self.core.conversations.iter().any(|v| v.id() == conv.id()) {
                        if conv.rows_pending {
                            rows_owed.push(conv.id());
                        }
                        self.core.conversations.push(conv);
                        merged_convs += 1;
                    }
                }
                self.load_rows_too(rows_owed);
                if merged_convs > 0 {
                    crate::logf!(
                        "UI: merged {} conversation(s) from disk (total: {})",
                        merged_convs,
                        self.core.conversations.len()
                    );
                }
                // Group rosters the load worker read thru the group index (their chains and conversations rode the two merges above). Never clobber: an in-session roster has seen merge edges the disk copy may lack.
                for (gid, roster, local) in data.groups {
                    if !self.core.molecule_locals.iter().any(|(g, _)| *g == gid) {
                        self.core.molecule_locals.push((gid, local));
                    }
                    if !self.core.molecule_rosters.iter().any(|(g, _)| *g == gid) {
                        self.core.molecule_rosters.push((gid, roster));
                    }
                }
                // The members of those groups we never friended: their devices live in RAM only, so every load folds them again (molecules.rs fold_molecule_members).
                self.core.fold_molecule_members("attest load");
                // OLD-SELF IMPORT — MIGRATION-EXPIRES: 2027-02-01 (Nick 2026-10-27: "that import of old will be english only and version out in 12 versions, no reason to keep old non atoms around in the code"); grep the tag to find every piece.
                // The old self conversation the worker handed over (it holds a photon and is no atom yet): founded in place as one, after the atoms (found_self_atom).
                if let Some(us) = self.core.own_party_id() {
                    let nid = crate::types::Conversation::new([us]).id();
                    if let Some(pos) = self.core.conversations.iter().position(|v| v.id() == nid && !v.is_molecule()) {
                        let legacy = self.core.conversations.remove(pos);
                        if legacy.messages.iter().any(|m| !m.is_control()) {
                            self.core.found_self_atom(legacy);
                        }
                    }
                }
                // The booted ledger rides in with the contacts, so the first roster merge already knows who must stay gone.
                for b in data.booted {
                    crate::storage::booted::note_boot(&mut self.core.booted, b);
                }
                for offer in data.bond_offers {
                    if !self.core.bond_offers.iter().any(|o| o.molecule_id == offer.molecule_id) {
                        self.core.bond_offers.push(offer);
                    }
                }
                // Seed `our_reflexive` from FGTW's signed observation if we have nothing better yet. This is what lets `publish_self_peer_record` sign a record on a FIRST launch: until now it needed a peer-echoed pong, but a pong needs a reachable path, which needs an address a peer could learn, which needs a published record -- a cycle nothing could enter, which is why `PHONEBOOK:` never appeared in a log and gossip carried zero records.
                //
                // Deliberately does NOT overwrite an address we already hold: a peer echo comes off the live UDP data socket and is quorum-corroborated, while the seed sees a TLS flow and is only exactly right for a cone NAT. Seed first, correct later.
                if self.core.our_reflexive.is_none() {
                    if let Some(addr) = data.observed_addr {
                        self.core.our_reflexive = Some(addr);
                        crate::logf!("TRAVERSE: reflexive address seeded from the FGTW ack = {} (a peer echo will refine it)", addr);
                    }
                }
                if data.seed_identity_count > 0 {
                    self.core.seed_identity_count = data.seed_identity_count;
                }
                // Fleet weave: load persisted siblings if this attest path didn't come thru the resume loader (e.g. JOIN-flow first attest, or []u→re-attest), then re-fold OUR OWN chain — the members drain routes our hp to reconcile_fleet_siblings, which creates Pending sibling contacts for any member device we don't hold yet. Fires on every background refresh too, giving a ~30s catch-up cadence for fleet changes we missed.
                if let Some(storage) = self.core.storage.as_ref().cloned() {
                    if !self.core.contacts.iter().any(|c| c.is_sibling) {
                        let siblings = crate::storage::contacts::load_all_siblings(
                            data.handle_proof,
                            &storage,
                        );
                        if !siblings.is_empty() {
                            crate::logf!(
                                "SIBLING: loaded {} sibling(s) from local vault on attest",
                                siblings.len()
                            );
                            let fids: Vec<crate::types::FriendshipId> =
                                siblings.iter().filter_map(|c| c.friendship_id).collect();
                            for (fid, chains) in
                                crate::storage::friendship::load_all_friendships(&fids, &storage)
                            {
                                if !self.core.friendship_chains.iter().any(|(id, _)| *id == fid) {
                                    self.core.friendship_chains.push((fid, chains));
                                }
                            }
                            self.core.contacts.extend(siblings);
                            self.core.reseed_contact_pubkeys();
                        }
                    }
                    self.core.fleet_chain_load();
                    self.core.spawn_contact_fleet_refresh(vec![data.handle_proof]);
                }
                // Notes-to-self is not created here either — see the resume path. Adding yourself is a deliberate act.
                self.hints_dismissed = false;
                // Only flip to Ready on the INITIAL attest (we were still on the Launch screen). This Success branch also fires on every recurring background resume refresh — if the user has already navigated in-app (Ready, or inside a Conversation), forcing Ready here would yank them out of an open chat back to the contact list each sweep.
                // The phase is Attested from here whatever the screen; only a person still on the launch screen is moved to the contacts.
                self.attested_now();
            }
            QueryResult::AlreadyAttested(peer) => {
                let msg = tr(Msg::HandleAttestedElsewhere(&voca::encode(BigUint::from_bytes_be(peer.device_pubkey.as_bytes())))).into_owned();
                crate::log_at(
                    crate::LogLevel::Error,
                    &format!("attestation rejected: {msg}"),
                );
                // AlreadyAttested is now sent ONLY on a CHAIN-PROVEN takeover: the worker fold-verified a fleet chain whose genesis identity is not ours (handle_query.rs verdict). This is the genuine takeover case, so clearing the contested roots is correct — an indeterminate result (fold/parse/transport error) arrives as QueryResult::Error below, which does NOT clear the session. Clear so the next launch can't auto-resume into the same rejection, and bail to the attest screen (even from an optimistic Ready).
                tohu::clear_session();
                self.core.session = None;
                self.enter(LaunchState::Error(msg));
                self.refocus_handle_select_all();
            }
            QueryResult::Locked => {
                // The worker refused this device's announce as fleet-locked (treat-as-stolen). Terminal brick: clear the session so nothing auto-resumes, drop to the dead-end Locked screen, and DON'T bind or persist anything — because the worker is the authority, this same verdict returns on every attest even after a local wipe, until the fleet owner unlocks the device.
                crate::log_at(
                    crate::LogLevel::Error,
                    "attestation refused: this device is fleet-locked",
                );
                tohu::clear_session();
                self.core.session = None;
                self.core.private_s = crate::crypto::blind::PrivateS::None;
                self.core.pending_broadcast_signal = -1;
                // The fleet key's RAM copy goes with the session: a locked device signs nothing with it, and it was left standing here until 2026-12-08.
                if let Ok(mut g) = self.core.fleet_key_ram.lock() {
                    *g = None;
                }
                self.enter(LaunchState::Locked);
                // A locked device must not keep the handle in its field: the retained text would auto-populate the attest screen the retry pill returns to.
                self.clear_handle_for_reproof();
            }
            QueryResult::Error(e) => {
                crate::log_at(crate::LogLevel::Error, &format!("attestation error: {e}"));
                if in_app {
                    // Transient network failure on a resume refresh — the local session is still valid. Stay on Ready; the next presence cycle retries. Do NOT drop the user back to the attest screen.
                    crate::log("UI: background refresh failed (network); staying on local session");
                } else if e.contains("not in the fleet") && !self.launch_add_mode {
                    // Safety net for a probe→announce race (device removed from the fleet in the gap): the announce says "not in the fleet". It used to start the join with no press; now it is the way to the question, the Join machine made with the roots this attest was fired with, and nothing goes out before the yes (owner, 2026-11-22).
                    match self.attest_roots.take() {
                        Some(session) => self.join_look(session),
                        None => {
                            self.enter(LaunchState::Error(e));
                            self.refocus_handle_select_all();
                        }
                    }
                } else if e.contains("device_owned") || e.contains("another identity's fleet") {
                    // JOINER-SIDE HONESTY (the 2026-09-04 retire/Release incident): the new user staring at branded hardware gets the truth — who can free it and where — instead of a mystery brick. The fgtw fallback string stays for logs; the screen speaks the catalog.
                    crate::logf!("attest: refused — hardware branded to another identity ({})", e);
                    self.enter(LaunchState::Error(tr(fgtw::text::Msg::DeviceBrandedHint).into_owned()));
                    self.refocus_handle_select_all();
                } else {
                    self.enter(LaunchState::Error(e));
                    self.refocus_handle_select_all();
                }
            }
        }
    }

    /// On an attestation error, return the user to an editable handle field with the whole handle selected. The submit path dropped focus into the frozen Attesting state; coming back to `Error` (which `can_edit_handle()` allows) we refocus the textbox and select-all so the most common fix — the handle is claimed, retype a different one — is one keystroke: the first character typed replaces the selection. On Android, `change_focus` into a textbox also re-raises the soft keyboard via the pending-keyboard signal.
    /// Wipe + refocus the handle field — for every teardown whose POINT is re-proving the handle (the lock/unlock arms, the Security self-lock, a Locked verdict, a de-attest). The convenience retention elsewhere (attest errors keep the text selected for a quick retype) is exactly wrong here: a retained handle turns "re-prove the owner" into "press the button" (field report 2026-08-15 — the unlock confirmation auto-populated).
    pub(super) fn clear_handle_for_reproof(&mut self) {
        if let Some(tb) = self.textbox.as_mut() {
            tb.clear();
        }
        self.refocus_handle_select_all();
    }

    pub(super) fn refocus_handle_select_all(&mut self) {
        let Some(id) = self.textbox.as_ref().map(|t| t.hit_id()) else {
            return;
        };
        self.change_focus(Some(id));
        if let Some(tb) = self.textbox.as_mut() {
            tb.select_all();
        }
    }

    /// Refocus the contacts textbox and select all text — used on search failure so the user can immediately retype.
    pub(super) fn refocus_contacts_select_all(&mut self) {
        let Some(id) = self.contacts_textbox.as_ref().map(|t| t.hit_id()) else {
            return;
        };
        self.change_focus(Some(id));
        if let Some(tb) = self.contacts_textbox.as_mut() {
            tb.select_all();
        }
    }

    /// Handle a [`SearchResult`] from `HandleQuery::search`. On `Found`, build a `Contact` from the peer and append to `self.core.contacts` (skip if a contact with the same handle already exists; should be rare given `submit_add_friend` pre-checks, but the search races against attestation worker's contact load). Ends the in-flight hourglass and sets the result text shown below the search box: green "added {h}", red "not found" / "error: …".
    pub(super) fn on_search_result(&mut self, result: crate::ui::state::SearchResult) {
        use crate::ui::state::SearchResult;
        // Search resolved — drop the hourglass regardless of which branch we take below.
        self.core.add_in_flight = false;
        match result {
            SearchResult::Found(peer) => {
                // peer.handle is the user's TYPED search input riding along locally — the first-met seam. Dedup by the party id it derives, never by a stored string.
                let handle = peer.handle.as_str().to_string();
                let typed_pid = crate::crypto::clutch::identity_party_id(
                    &crate::types::Handle::to_identity_seed(&handle),
                );
                let already = self.core.contacts.iter().any(|c| c.handle_hash == typed_pid);
                if already {
                    crate::logf!(
                        "search-result: '{}' already in contacts — skipping add",
                        handle
                    );
                    self.search_status = Some((
                        tr(Msg::AlreadyAdded(&handle)).into_owned(),
                        (*theme::SEARCH_FOUND_COLOUR),
                    ));
                    return;
                }
                let mut contact = crate::types::Contact::new(
                    peer.handle.clone(),
                    peer.handle_proof,
                    peer.device_pubkey.clone(),
                )
                .with_ip(peer.ip)
                .with_local_ip(peer.local_ip, peer.lan_port);
                // §4.2 one-ceremony claim: the ADDING device owns this friendship's CLUTCH. The claim rides the roster entry this add is about to push, so siblings park instead of racing their own rounds at the friend.
                contact.ceremony_owner =
                    self.core.device_keypair.as_ref().map(|kp| *kp.public.as_bytes());
                // Self-contact: same identity, no key exchange needed.
                let is_self = self.core.own_party_id()
                    == Some(contact.handle_hash);
                if is_self {
                    contact.clutch_state = crate::types::ClutchState::Complete;
                }
                let their_handle_proof = contact.handle_proof;
                // Adding someone we once booted is the deliberate re-add: lift the boot, or the ledger would tombstone them again on the next push.
                self.core.forget_booted(&their_handle_proof);
                // A contact newly met is handed every card field marked for new contacts (card.rs; fgtw::card::meet).
                if !is_self {
                    self.core.set_card(vec![crate::network::fgtw::card::Change::Meet { contact: their_handle_proof }]);
                }
                // THE CONSENT GATE (2026-08-25): adding is a LOCAL act awaiting reciprocation — no keygen, no 548KB offer, no key material toward someone who hasn't added us back. A few-hundred-byte KNOCK announces the intent; the ceremony arms only on the mutuality edge (their knock or offer token-matching this row). Self stays immediate (consent with yourself is a given).
                if !is_self {
                    contact.consent_mutual = false;
                }
                crate::logf!(
                    "search-result: added contact '{}' (total: {})",
                    crate::fp(&contact.handle_proof).as_str(),
                    self.core.contacts.len() + 1
                );
                self.core.contacts.push(contact);
                // Register the new contact (and its fleet, once refreshed) so the checker answers pings/knocks/offers from any of its devices — receiving from someone WE added is always legitimate.
                self.core.reseed_contact_pubkeys();
                self.core.spawn_contact_fleet_refresh(vec![their_handle_proof]);
                if !is_self {
                    let ci = self.core.contacts.len() - 1;
                    self.core.send_friend_knock(ci);
                    // THEIR KNOCK CAME FIRST (Jeff's log 2026-10-01): they added us before we added them, so their knock arrived as a stranger's and only its token survived. This add is the mutuality edge in that order — our knock just went out so their side flips too, and consent here lets the keygen queue arm the ceremony.
                    if let Some(us) = self.core.own_party_id() {
                        let token = crate::crypto::clutch::derive_conversation_token(&[us, self.core.contacts[ci].handle_hash]);
                        if let Some(pos) = self.core.stranger_knocks.iter().position(|t| *t == token) {
                            self.core.stranger_knocks.remove(pos);
                            self.core.contacts[ci].consent_mutual = true;
                            crate::logf!("CONSENT: {} knocked before we added them — mutual add confirmed by this add, arming the ceremony", crate::fp(&self.core.contacts[ci].handle_proof));
                        }
                    }
                }
                if let Some(storage) = self.core.storage.as_ref() {
                    if let Some(c) = self.core.contacts.last() {
                        if let Err(e) = crate::storage::contacts::save_contact(c, storage) {
                            crate::logf!("Failed to save contact: {}", e);
                        }
                    }
                }
                self.search_status =
                    Some((tr(Msg::AddedHandle(&handle)).into_owned(), (*theme::SEARCH_FOUND_COLOUR)));
                if let Some(tb) = self.contacts_textbox.as_mut() {
                    tb.clear();
                }
                // Propagate the new friend to the rest of the fleet's devices.
                self.core.spawn_roster_push();
            }
            SearchResult::NotFound => {
                crate::log("search-result: handle not found on FGTW");
                self.search_status = Some((tr(Msg::NotFound).into_owned(), (*theme::SEARCH_FAIL_COLOUR)));
                self.refocus_contacts_select_all();
            }
            SearchResult::Error(e) => {
                crate::logf!("search-result: error '{}'", e);
                self.search_status = Some((tr(Msg::SearchError(&e)).into_owned(), (*theme::SEARCH_FAIL_COLOUR)));
                self.refocus_contacts_select_all();
            }
        }
    }
}
