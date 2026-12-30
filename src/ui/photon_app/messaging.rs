//! The message send path — compose submit, chain transmit, persistence, held/pending resend, and the chain probe/seal that retires a completed ceremony.

use super::*;

impl PhotonApp {
    /// The web addresses in the compose box that are NOT yet links, as char ranges. Nothing is coloured or tagged here — this only decides whether the link button shows and what it acts on. CONSENT (Nick 2026-09-09): text becomes a link on the button press alone, never by detection.
    pub(super) fn compose_bare_urls(&self) -> Vec<(usize, usize)> {
        let Some(tb) = self.message_textbox.as_ref() else { return Vec::new() };
        let text: String = tb.chars.iter().collect();
        // Byte offset → char index (the detector speaks bytes, the box speaks chars).
        let mut char_at_byte = vec![0usize; text.len() + 1];
        for (ci, (b, _)) in text.char_indices().enumerate() {
            char_at_byte[b] = ci;
        }
        char_at_byte[text.len()] = tb.chars.len();
        let tagged: Vec<(usize, usize)> = tb.spans().iter().filter(|s| s.dest.is_some()).map(|s| (s.start, s.end)).collect();
        crate::types::detect_url_marks(&text)
            .into_iter()
            .map(|m| (char_at_byte[m.start], char_at_byte[m.start + m.len]))
            .filter(|(s, e)| !tagged.iter().any(|(ts, te)| ts < e && s < te))
            .collect()
    }

    /// Does the link button show? A bare web address in the box and no label edit in progress (the button's job is done while one is).
    pub(super) fn compose_link_available(&self) -> bool {
        self.message_textbox.as_ref().is_some_and(|tb| !tb.relabel_pending()) && !self.compose_bare_urls().is_empty()
    }

    /// THE LINK BUTTON: the address under the caret (else the last one) becomes a tagged link whose text is the LITERAL TRIM — scheme off, trailing slash off — so "https://passless.org/photon/" shows as "passless.org/photon" and opens the full address. The label comes back selected in purple: typing replaces it, space / right arrow / a click accept it, backspace on the selection puts the plain address back.
    pub(super) fn compose_link_click(&mut self, text: &mut fluor::text::TextRenderer) {
        let bare = self.compose_bare_urls();
        let Some(tb) = self.message_textbox.as_mut() else { return };
        let cursor = tb.cursor;
        let Some(&(start, end)) = bare.iter().find(|(s, e)| *s <= cursor && cursor <= *e).or_else(|| bare.last()) else { return };
        let url: String = tb.chars[start..end].iter().collect();
        let label = url.trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/').to_string();
        if label.is_empty() {
            return;
        }
        tb.relabel_span(start, end, &label, url.clone(), *theme::LINK_PURPLE, text);
        crate::logf!("COMPOSE: link button — {} shown as {}", url, label);
        self.core.mark_dirty();
    }

    /// The compose box's tagged links as wire marks (byte offsets over the box's text), taken at submit before the box clears.
    fn take_compose_tagged_marks(&mut self) -> Vec<crate::types::MessageMark> {
        let Some(tb) = self.message_textbox.as_ref() else { return Vec::new() };
        // WHY/PROOF: `idx` comes from a tagged mark's recorded char span, which the human's later edits can leave past the end of the text.
        let byte_at_char = |idx: usize| -> usize { tb.chars[..idx.min(tb.chars.len())].iter().map(|c| c.len_utf8()).sum() };
        tb.spans()
            .iter()
            .filter_map(|s| {
                let dest = s.dest.clone()?;
                let start = byte_at_char(s.start);
                let end = byte_at_char(s.end);
                (end > start).then(|| crate::types::MessageMark { kind: crate::types::MARK_KIND_LINK, start, len: end - start, dest })
            })
            .collect()
    }

}

impl super::app_core::Core {
    /// A message's marks at send: the tagged links stashed from the compose box (if this send is the compose send) plus every detected bare URL that does not overlap one, validated against the text.
    pub(super) fn marks_for_send(text: &str, tagged: Vec<crate::types::MessageMark>) -> Vec<crate::types::MessageMark> {
        let mut marks = tagged;
        for m in crate::types::detect_url_marks(text) {
            if marks.iter().any(|t| t.start < m.start + m.len && m.start < t.start + t.len) {
                continue;
            }
            marks.push(m);
        }
        marks.sort_by_key(|m| m.start);
        crate::types::valid_marks(text, &marks)
    }
}

impl PhotonApp {

    pub(super) fn submit_message(&mut self) {
        // ONE COMPOSE BOX for every conversation, any size (docs/conversations.md Phase 2).
        let Some(id) = self.core.active_conversation else {
            return;
        };
        // A conversation with one of our own devices IS the bridge terminal.
        let sibling = self.core.pair_contact_of(id).filter(|&ci| self.core.contacts[ci].is_sibling);
        // Pull the compose text and send it VERBATIM. Any non-empty content sends, whitespace included (a lone space, all spaces, a newline are all valid messages). No trim, no whitespace judgment.
        let text: String = match self.message_textbox.as_ref() {
            Some(tb) => tb.chars.iter().collect(),
            None => return,
        };
        // THE PROMPT GATE (Nick 2026-08-26): a terminal doesn't take the next command until the prompt returns. While a bridge command is in flight (no final yet), refuse the send and KEEP the typed text — type-ahead composes, Enter waits. The gate can't wedge: the final clears it, and when a final can never come the stream-loss stamp or Stop's no-op answer does (both stamp bridge_exit). Stop itself is a control row, never gated.
        if let Some(ci) = sibling.filter(|_| !text.is_empty()) {
            if let Some(t) = self.core.bridge_inflight_target(ci) {
                // NAME THE HOSTAGE (field 2026-08-28, the gate that held after a displayed final): which command row holds the prompt, and what evidence exists about its final — an anonymous refusal made this class undiagnosable from logs.
                let (has_out_row, out_exit) = self
                    .core.conv_of(ci)
                    .and_then(|conv| {
                        conv.messages
                            .iter()
                            .find(|m| {
                                m.reference
                                    == Some((crate::types::RefKind::BridgeOut, t))
                            })
                            .map(|m| (true, m.bridge_exit))
                    })
                    .unwrap_or((false, None));
                let exit_s = out_exit.map(|e| e.to_string()).unwrap_or_else(|| "-".into());
                crate::logf!(
                    "BRIDGE: send held — command eagle_time {} is delivered with no final (output row: {}, exit: {}); Stop to interrupt",
                    t,
                    if has_out_row { "present" } else { "none" },
                    exit_s
                );
                self.core.mark_dirty();
                return;
            }
        }
        if text.is_empty() {
            // Empty while a reply/edit/react is armed = cancel the arm, nothing sends (an "empty edit" is a delete's job, and probing from an armed state would be a surprise ping).
            if self.compose_reply_to.take().is_some()
                | self.compose_edit_of.take().is_some()
                | self.compose_react_to.take().is_some()
            {
                self.core.mark_dirty();
                return;
            }
            // Empty send = liveness probe of everyone in it we hold a contact for: optimistically mark each offline and ping them; a returning pong flips is_online back true (check_status_updates), so an empty send confirms who is actually reachable right now instead of doing nothing.
            let us = self.core.our_pid_in(id);
            let members: Vec<usize> = self.core.members_of(id).iter().filter(|p| Some(**p) != us).filter_map(|p| self.core.contacts.iter().position(|c| c.handle_hash == *p)).collect();
            for ci in members {
                self.core.contacts[ci].is_online = false;
                self.core.ping_contact(ci);
            }
            return;
        }
        // An armed custom reaction takes the typed text (capped short — it's a reaction, not a message) as the glyph.
        if let Some(target) = self.compose_react_to.take() {
            let glyph: String = text.chars().take(8).collect();
            if self.core.send_row(id, &glyph, Some((crate::types::RefKind::React, target)), None, Vec::new()) {
                self.core.stamp_react_used(&glyph);
            }
            if let Some(tb) = self.message_textbox.as_mut() {
                tb.clear();
            }
            self.pending_input_reset = true;
            self.core.mark_dirty();
            return;
        }
        // An armed edit/reply rides as the TYPED reference; the text goes as-is — the row then takes every path (chain, ACK, fleet sync, pages, digest) as an ordinary message and the reference resolves at render.
        let reference = self
            .compose_edit_of
            .take()
            .map(|t| (crate::types::RefKind::Edit, t))
            .or_else(|| {
                self.compose_reply_to
                    .take()
                    .map(|t| (crate::types::RefKind::Reply, t))
            })
            .or_else(|| {
                // A sibling conversation IS the bridge terminal, and a command is marked by TYPE, never sniffed from content (the 2026-08-23 rule): the host runs exactly the rows carrying BridgeCmd.
                sibling.map(|_| (crate::types::RefKind::BridgeCmd, 0))
            });
        // Tagged links leave with the text: captured from the box BEFORE it clears and handed to the send as its marks.
        let tagged = self.take_compose_tagged_marks();
        // A command that says sudo leaves once this device has signed its root grant (about a second, off this thread); every other row leaves now.
        let root_row = sibling.filter(|_| matches!(reference, Some((crate::types::RefKind::BridgeCmd, _))) && text.contains("sudo"));
        match root_row {
            Some(ci) => self.core.send_row_root_signed(id, ci, &text, tagged),
            None => {
                self.core.send_row(id, &text, reference, None, tagged);
            }
        }
        if let Some(tb) = self.message_textbox.as_mut() {
            tb.clear();
        }
        // Tell the Android host to restart IME input — a predictive keyboard still holds the just-sent text as a composing buffer and would re-materialise it on the next keystroke without this.
        self.pending_input_reset = true;
    }

}

impl super::app_core::Core {
    /// Encrypt + send + persist one chat message to `contact_idx` over the friendship chain, appending an outgoing bubble only when `!suppress_bubble`. Returns `true` if the message was dispatched to the network (so callers like the chain-weave probe only latch `probe_sent` on an actual send, and retry next cycle if the contact had no address yet). This is the reusable core factored out of the old open-contact send: it works for ANY contact index (not just `active_contact`), so the hidden chain-weave probe can ride the exact same ratchet path with its UI suppressed. Chain math (`prepare_send`, salt/advance) is untouched — the probe is a normal message whose only difference is a reserved marker content and a hidden bubble.
    pub(super) fn send_chain_message(
        &mut self,
        contact_idx: usize,
        text: &str,
        suppress_bubble: bool,
        reference: Option<(crate::types::RefKind, i64)>,
        bridge: Option<crate::network::message_package::BridgeWire>,
    ) -> bool {
        let ci = contact_idx;
        // A suppressed send (the hidden chain-weave probe) shows no UI — wire half only.
        if suppress_bubble {
            return self.chain_transmit(ci, text, crate::network::time_base::stamp_osc(), reference, bridge.as_ref());
        }
        // The contact's conversation (a pair, our notes, a fleet sibling's), materialized on first touch, then the one send.
        let Some(id) = self.conv_mut_of(ci).map(|v| v.id()) else {
            return false;
        };
        self.send_row(id, text, reference, bridge, Vec::new())
    }

    /// Our own party in a conversation: the identity party for a roster conversation and for anyone we befriended, the device-derived pid in our own fleet's conversations.
    pub(super) fn our_pid_in(&self, id: crate::types::ConversationId) -> Option<crate::types::conversation::PartyId> {
        if self.roster_id_of(id).is_some() {
            return self.own_party_id();
        }
        let ci = self.pair_contact_of(id)?;
        self.our_party_id(&self.contacts[ci])
    }

    /// THE ONE SEND, any size (docs/conversations.md Phase 2): the row lands at once (its bubble shows before anything else happens), and its wire half rides the next frame (`drain_pending_sends`). A conversation with nobody else in it is delivered by its durable write, which is what delivery to an empty set means. `bridge` stamps a fleet terminal row's own wire truth on it.
    pub(super) fn send_row(&mut self, id: crate::types::ConversationId, text: &str, reference: Option<(crate::types::RefKind, i64)>, bridge: Option<crate::network::message_package::BridgeWire>, tagged: Vec<crate::types::MessageMark>) -> bool {
        // A derived conversation materializes on its first touch.
        if self.conv_by_id(id).is_none() {
            if let Some(ci) = self.pair_contact_of(id) {
                // Called for its side effect: materializing the conversation; the borrow it hands back is not needed here.
                self.conv_mut_of(ci);
            }
        }
        let Some(us) = self.our_pid_in(id) else {
            return false;
        };
        let remotes = self.members_of(id).iter().filter(|p| **p != us).count();
        // A reaction/edit targets an EXISTING row — inserting its referencing row must not yank the view to the bottom (the target the user is looking at may be far up the stream).
        let quiet = matches!(reference, Some((crate::types::RefKind::Edit | crate::types::RefKind::React, _)));
        // CORRECTED time, not the system clock: this stamp is the row's identity AND its sort key on every device that will ever hold it (see network::time_base).
        let ts = crate::network::time_base::stamp_osc();
        let mut msg = ChatMessage::new_with_timestamp(text.to_string(), true, ts);
        msg.marks = Self::marks_for_send(text, tagged);
        msg.reference = reference;
        // A minted group's rows name their author, as its frames do (MoleculeWire.from).
        if self.roster_id_of(id).is_some() {
            msg.author = Some(us);
        }
        // A staged attachment's typed extras land on the row BEFORE the transmit reads it (attach_send_now stages them).
        if let Some((a, p, f)) = self.attach_stage.take() {
            msg.attach = Some(a);
            msg.preview = p;
            msg.file = Some(f);
        }
        // The row carries its OWN wire truth (the stop-hang conviction, 2026-08-30): a re-serve rebuilds frames from this row, and a BridgeOut final rebuilt without its seq/exit delivers text the client's gate can never release on. Stamp them here so bridge_wire_for_row can resurrect the wire at any re-serve site.
        if let Some(bw) = bridge.as_ref() {
            msg.bridge_seq = bw.seq.unwrap_or(0);
            msg.bridge_exit = bw.exit;
        }
        let Some(conv) = self.conv_by_id_mut(id) else {
            return false;
        };
        conv.insert_message_sorted(msg);
        if !quiet {
            conv.scroll_offset = 0.0;
        }
        if remotes == 0 {
            // WRITE-CONFIRM-THEN-SEND (2026-08-21 erasure ticket): with nobody else in the conversation the VAULT is the recipient, so the disk write IS the delivery — the row is born faint like every other send and the writer's durable verdict (drain_persist_done) flips it bright and releases the sibling push.
            self.persist_conversation_signalled(id, vec![ts]);
            return true;
        }
        self.persist_conversation_async(id);
        // The wire half is DEFERRED to the next tick: the bubble above can only reach the screen when this handler returns, so running the transmit inline — crypto, chains persist, dispatch — held the frame hostage for its whole duration.
        self.pending_sends.push(super::PendingSend { conv: id, text: text.to_string(), ts, reference, bridge, control: None, queued: self.tick_serial });
        true
    }

    /// Send a hidden CONTROL row (probe, delete, wave, era): no bubble, no row on this side — the wire half only, the control typed on the package. `eagle_time` is the frame's stamp (a wave signal's is its offer_osc).
    pub(super) fn send_control(&mut self, ci: usize, control: crate::types::RowControl, eagle_time: i64) -> bool {
        self.chain_transmit_with(ci, "", eagle_time, None, None, None, None, Some(&control))
    }

    /// Persist a contact's conversation WITHOUT blocking the UI thread — the no-signal wrapper for saves nothing waits on.
    pub(super) fn persist_messages_async(&mut self, ci: usize) {
        self.persist_messages_signalled(ci, Vec::new());
    }

    /// Persist a conversation by ID WITHOUT blocking the UI thread — any conversation at any size (docs/conversations.md), the no-signal form.
    pub(super) fn persist_conversation_async(&mut self, conv_id: crate::types::ConversationId) {
        self.persist_conversation_signalled(conv_id, Vec::new());
    }

    /// A contact's conversation, by the id it resolves to — the contact-index door into [`Self::persist_conversation_signalled`]. A contact whose conversation does not resolve answers its signal rows loudly.
    pub(super) fn persist_messages_signalled(&mut self, ci: usize, signal_rows: Vec<i64>) {
        let Some(conv_id) = self.contacts.get(ci).and_then(|c| self.our_party_id(c).map(|us| c.conversation(&us).id())) else {
            crate::logf!("STORAGE: message persist SKIPPED — no conversation object resolves for contact index {} (rows live in RAM only until this is fixed)", ci);
            if !signal_rows.is_empty() {
                crate::log_err!(self.persist_done.0.send(MessagesDurableVerdict { conv_id: crate::types::friendship::FriendshipId([0u8; 32]), rows: signal_rows, err: Some("no conversation object resolves".to_string()) }), "hand a message persist verdict to the UI");
            }
            return;
        };
        self.persist_conversation_signalled(conv_id, signal_rows);
    }

    /// Persist a conversation's message table WITHOUT blocking the UI thread. Snapshots the conversation and hands it to one background writer that coalesces bursts (latest snapshot per conversation id wins — an older snapshot can never clobber a newer one because the drain keeps only the last). The write itself is the same `save_messages` full-table rewrite; only the thread changed. `signal_rows` names rows whose bright flip + sibling push WAIT on this write (the zero-remote path): their verdict rides back over `persist_done`, and every early exit below answers it immediately — a row waiting on a write that never starts must fail LOUDLY, not sit faint forever.
    pub(super) fn persist_conversation_signalled(&mut self, conv_id: crate::types::ConversationId, signal_rows: Vec<i64>) {
        // BRIDGE rows are EPHEMERAL — the terminal keeps NO history at rest. Safe because sibling frames are anchor-only (see the braid selection in send_chain_message): nothing weaves against a bridge row, so not persisting it can't produce a strand miss (the earlier ephemeral attempt DID break the braid precisely because frames still wove strands — field 2026-08-22, one reply resent 12× and never ACKed). Chain durability is untouched: lane positions, pending, and last_received_times live in friendship_chains (persisted separately), so retransmit/ACK/dedup and the is_new_row replay guard all still hold; only the display rows are transient.
        let is_sibling_conv = self.contacts.iter().any(|c| c.is_sibling && self.our_party_id(c).is_some_and(|us| c.conversation(&us).id() == conv_id));
        if is_sibling_conv {
            // Only the zero-remote branch passes signal rows and a self contact is never a sibling — this line firing means a caller broke that invariant, and its rows will sit faint.
            if !signal_rows.is_empty() {
                crate::logf!("STORAGE: signalled persist on a SIBLING conversation ({} row(s)) — bridge rows are ephemeral by policy; rows stay faint", signal_rows.len());
            }
            return;
        }
        // ROWS STILL LOADING after Ready (rows_load.rs): the write waits for the load edge, where RAM holds every stored row again; written now it would trip the hydration gate below and refuse the signalled rows.
        if self.rows_loading() && self.conversations.iter().any(|v| v.id() == conv_id && v.rows_pending) {
            return self.hold_persist_for_rows(conv_id, signal_rows);
        }
        // LATE HYDRATION RESCUE: an un-hydrated conversation (the boot loader hit a load error, or the vault opened after materialize) re-attempts the load here and merges the disk rows UNDER the RAM rows via the (timestamp, content) collapse — a transient vault error costs one retry, not a whole session of refused persists whose RAM rows would then die at relaunch.
        if self.conversations.iter().any(|v| v.id() == conv_id && !v.hydrated) {
            if let Some(storage) = self.storage.as_ref().cloned() {
                if let Some(conv) = self.conversations.iter_mut().find(|v| v.id() == conv_id) {
                    let mut fresh = if conv.is_molecule() {
                        crate::types::Conversation::new_molecule(crate::types::molecule::MoleculeId(*conv_id.as_bytes()), conv.participants().iter().copied())
                    } else {
                        crate::types::Conversation::new(conv.participants().iter().copied())
                    };
                    if crate::storage::contacts::load_messages(&mut fresh, &storage).is_ok() {
                        let disk_rows = fresh.messages.len();
                        for m in conv.messages.drain(..) {
                            fresh.insert_message_sorted(m);
                        }
                        conv.messages = std::mem::take(&mut fresh.messages);
                        conv.hydrated = true;
                        crate::logf!("STORAGE: late hydration merged {} disk row(s) under the RAM rows for conversation {}", disk_rows, hex::encode(&conv_id.as_bytes()[..4]));
                    }
                }
            }
        }
        // EVERY exit below is LOUD (field 2026-08-21: a run's later sends vanished at relaunch while earlier ones persisted — three silent failure modes on the one path whose failure IS data loss, and the log couldn't say which fired).
        let Some(conv) = self.conversations.iter().find(|v| v.id() == conv_id).cloned() else {
            crate::logf!("STORAGE: message persist SKIPPED — no conversation {} (rows live in RAM only)", hex::encode(&conv_id.as_bytes()[..4]));
            if !signal_rows.is_empty() {
                crate::log_err!(self.persist_done.0.send(MessagesDurableVerdict { conv_id, rows: signal_rows, err: Some("no conversation object resolves".to_string()) }), "hand a message persist verdict to the UI");
            }
            return;
        };
        self.persist_conversation_snapshot(conv, signal_rows);
    }

    /// The writer half of every message persist: the hydration gate, the storage handle, the coalescing background writer, the durable verdict.
    fn persist_conversation_snapshot(&mut self, conv: crate::types::Conversation, signal_rows: Vec<i64>) {
        // HYDRATION GATE (the 2026-08-21 relaunch erasure): a conversation that never successfully loaded its durable table holds a partial (often empty) row set, and persisting that snapshot re-puts only what RAM has — which the legacy sweep then treated as the whole table. Refuse until load_messages has succeeded for this conversation; the rows stay in RAM and the next hydrated persist carries them.
        if !conv.hydrated {
            crate::logf!("STORAGE: message persist REFUSED for conversation {} — never hydrated from the vault (a write now could shadow durable rows); rows stay in RAM", hex::encode(&conv.id().as_bytes()[..4]));
            if !signal_rows.is_empty() {
                crate::log_err!(self.persist_done.0.send(MessagesDurableVerdict {
                    conv_id: conv.id(),
                    rows: signal_rows,
                    err: Some("conversation not hydrated".to_string()),
                }), "hand a message persist verdict to the UI");
            }
            return;
        }
        let Some(storage) = self.storage.as_ref().cloned() else {
            crate::log("STORAGE: message persist SKIPPED — no storage (vault not open)");
            if !signal_rows.is_empty() {
                crate::log_err!(self.persist_done.0.send(MessagesDurableVerdict {
                    conv_id: conv.id(),
                    rows: signal_rows,
                    err: Some("vault not open".to_string()),
                }), "hand a message persist verdict to the UI");
            }
            return;
        };
        // Storage rides WITH each snapshot (not captured once): logout/login swaps the vault, and a worker holding the first session's Arc would write a dead vault forever.
        type PersistItem = (
            crate::types::Conversation,
            std::sync::Arc<crate::storage::FlatStorage>,
            Vec<i64>,
        );
        let done_tx = self.persist_done.0.clone();
        // The verdict must WAKE the loop, not just queue: on an idle app nothing else pumps events, so a posted verdict sat undrained until an unrelated ping or keystroke — the field's "self-notes stick or take forever to go bright" (2026-08-25). The bridge executor learned this edge first; same law here.
        let wake = self.event_proxy.clone();
        let pending = self.durable_pending.clone();
        let tx = self.persist_tx.get_or_insert_with(|| {
            let (tx, rx) = std::sync::mpsc::channel::<PersistItem>();
            std::thread::spawn(move || {
                while let Ok(first) = rx.recv() {
                    // Coalesce the burst: keep the newest snapshot per conversation — and CARRY the superseded snapshot's signal rows onto its replacement (the newer snapshot contains those rows too, so its durable write answers for them; same law as the chains writer).
                    let mut consumed = 1usize;
                    let mut latest: Vec<PersistItem> = vec![first];
                    while let Ok(next) = rx.try_recv() {
                        consumed += 1;
                        let mut carried: Vec<i64> = Vec::new();
                        latest.retain_mut(|(v, _, rows)| {
                            if v.id() == next.0.id() {
                                carried.append(rows);
                                false
                            } else {
                                true
                            }
                        });
                        let (v, st, mut rows) = next;
                        carried.append(&mut rows);
                        latest.push((v, st, carried));
                    }
                    for (v, st, rows) in latest {
                        // No catch_unwind here: every build is panic = "abort" (Cargo.toml), so a panic in a persist ends the process after the log flush rather than being swallowed, and the guard that once sat here was dead code everywhere but the maintainer's desk (security audit UPW-010).
                        // A persist that panics is a bug in the vault or the snapshot, to be found in the log, never a snapshot to drop quietly while the writer carries on.
                        let err = match crate::storage::contacts::save_messages(&v, &st) {
                            Ok(_) => {
                                if crate::storage::clear_vault_sick() {
                                    crate::log("STORAGE: recovered — a message persist succeeded after an earlier failure");
                                }
                                None
                            }
                            Err(e) => {
                                let m = format!("{e}");
                                crate::logf!("STORAGE: async message persist failed: {}", m);
                                crate::storage::flag_vault_sick();
                                Some(m)
                            }
                        };
                        if !rows.is_empty() {
                            crate::log_err!(done_tx.send(MessagesDurableVerdict {
                                conv_id: v.id(),
                                rows,
                                err,
                            }), "hand a message persist verdict to the UI");
                            if let Some(w) = wake.as_ref() {
                                wake_ui(w);
                            }
                        }
                    }
                    // Quit-drain accounting: every consumed item's write has landed (or errored LOUDLY thru the verdict) — release the quit edge. Decrement AFTER the writes, never on dequeue: the whole point is that the process may not exit while a snapshot is queued OR mid-write (the 2026-09-02 vanish was exactly a quit racing this thread).
                    let (n, cv) = &*pending;
                    let mut n = n.lock().unwrap();
                    *n -= consumed; // every consumed item was counted in when it was queued
                    cv.notify_all();
                }
            });
            tx
        });
        if tx
            .send((conv.clone(), storage.clone(), signal_rows.clone()))
            .is_err()
        {
            // The writer thread is dead. Respawn and retry once — the fresh channel's receiver is alive by construction, so the retry cannot loop.
            crate::log("STORAGE: message persist writer was DEAD — respawning and retrying");
            self.persist_tx = None;
            self.persist_conversation_snapshot(conv, signal_rows);
        } else {
            // Enqueue accounting for the quit drain (increment only on a SENT item — the respawn path above re-enters and counts its own retry).
            *self.durable_pending.0.lock().unwrap() += 1;
        }
    }

    /// Block the quit edge until every queued message/chains durable write has landed. The 2026-09-02 vanish: a deliberate quit exits the process with a snapshot still in the writer queue — the typed row was never written and dies silently (the field's "important message wiped twice"). This is an EDGE wait (condvar signalled by the writers), not a timer: a healthy vault drains in milliseconds; a wedged vault holds the quit visibly (with a log saying what it waits for), which is the honest alternative to eating rows.
    pub(super) fn drain_durable_writers(&self) {
        let (lock, cv) = &*self.durable_pending;
        let mut n = lock.lock().unwrap();
        if *n == 0 {
            return;
        }
        crate::logf!(
            "EXIT: draining {} queued durable write(s) before exit — quitting now would lose them",
            *n
        );
        while *n > 0 {
            n = cv.wait(n).unwrap();
        }
        crate::log("EXIT: durable writers drained — rows are on disk, safe to exit");
    }

    /// Apply the message writer's durable verdicts — the zero-remote commit point. The disk confirmed → the named rows flip bright, their sibling push releases, and the bright state re-persists (the ACK arm's exact discipline). The disk refused → the rows stay faint and the failure surfaces as a TOAST, not a log line (2026-08-21 erasure ticket: the silent version of this failure was indistinguishable from success until relaunch ate the rows; the faint row + resend pill are the honest state and the retry).
    pub(super) fn drain_persist_done(&mut self) {
        while let Ok(verdict) = self.persist_done.1.try_recv() {
            if let Some(err) = verdict.err {
                crate::logf!("STORAGE CRITICAL: durable write refused for {} self row(s) — staying faint, sibling push withheld: {}", verdict.rows.len(), err);
                self.say(tr(Msg::MessageNotSaved).into_owned());
                self.mark_dirty();
                continue;
            }
            let Some(conv) = self
                .conversations
                .iter_mut()
                .find(|v| v.id() == verdict.conv_id)
            else {
                continue;
            };
            let mut bright: Vec<ChatMessage> = Vec::new();
            for ts in &verdict.rows {
                if let Some(m) = conv.messages.iter_mut().find(|m| m.timestamp == *ts) {
                    if !m.delivered {
                        m.delivered = true;
                        bright.push(m.clone());
                    }
                }
            }
            if bright.is_empty() {
                continue;
            }
            self.mark_dirty();
            // The sibling push releases HERE, after durability — a copy this device never durably owned must never replicate out (the fleet-amplification half of the erasure). By conversation id: our notes atom has no contact behind it.
            self.push_conversation_rows_to_siblings(verdict.conv_id, &bright, None);
            // Record the bright state — un-signalled: nothing waits on the flag write, and a lost one re-converges at the next ACK-shaped persist.
            self.persist_conversation_async(verdict.conv_id);
        }
    }

    /// Persist a friendship's chains OFF the UI thread with no gated signal — the safe-to-delay saves (ACK pending-removal, chain-sync adopt), where a lost write just re-converges idempotently.
    pub(super) fn persist_chains_async(&mut self, fid: &crate::types::friendship::FriendshipId) {
        let Some((_, chains)) = self.friendship_chains.iter().find(|(id, _)| id == fid) else {
            return;
        };
        let chains = chains.clone();
        self.persist_chains_then(chains, Vec::new());
    }

    /// Persist a chains snapshot OFF the UI thread, coalescing a burst to the newest snapshot per friendship id, then fire the attached signals — the commit-point path (receive's ACK, send's transmit) with persist-before-signal intact. A write failure withholds every attached signal, loudly: no ACK for an unwritten receive (the sender retransmits), no transmit for an unwritten send (the reload re-sends from the persisted tip).
    pub(super) fn persist_chains_then(
        &mut self,
        chains: crate::types::friendship::FriendshipChains,
        actions: Vec<ChainsPostDurable>,
    ) {
        let Some(storage) = self.storage.as_ref().cloned() else {
            return;
        };
        type ChainsItem = (
            crate::types::friendship::FriendshipChains,
            std::sync::Arc<crate::storage::FlatStorage>,
            Vec<ChainsPostDurable>,
        );
        let pending = self.durable_pending.clone();
        let tx = self.chains_persist_tx.get_or_insert_with(|| {
            let (tx, rx) = std::sync::mpsc::channel::<ChainsItem>();
            std::thread::spawn(move || {
                while let Ok(first) = rx.recv() {
                    // Coalesce the burst: keep the newest snapshot per friendship id — and CARRY the superseded snapshot's signals into its replacement. The newest snapshot contains every advance the older one did, so firing them after the newer write keeps persist-before-signal true for all of them.
                    let mut consumed = 1usize;
                    let mut latest: Vec<ChainsItem> = vec![first];
                    while let Ok(next) = rx.try_recv() {
                        consumed += 1;
                        let mut carried: Vec<ChainsPostDurable> = Vec::new();
                        latest.retain_mut(|(c, _, acts)| {
                            if c.id() == next.0.id() {
                                carried.append(acts);
                                false
                            } else {
                                true
                            }
                        });
                        let (c, st, mut acts) = next;
                        carried.append(&mut acts);
                        latest.push((c, st, carried));
                    }
                    for (c, st, acts) in latest {
                        match crate::storage::friendship::save_friendship_chains(&c, &st) {
                            Ok(()) => {
                                if crate::storage::clear_vault_sick() {
                                    crate::log("STORAGE: recovered — a chains persist succeeded after an earlier failure");
                                }
                                for a in acts {
                                    a.fire();
                                }
                            }
                            Err(e) => {
                                crate::logf!("STORAGE CRITICAL: chains persist failed — withholding {} gated signal(s) (ACK/transmit): {}", acts.len(), e);
                                crate::storage::flag_vault_sick();
                            }
                        }
                    }
                    // Quit-drain accounting — same law as the message writer: decrement after the writes land, then release the quit edge.
                    let (n, cv) = &*pending;
                    let mut n = n.lock().unwrap();
                    *n -= consumed; // every consumed item was counted in when it was queued
                    cv.notify_all();
                }
            });
            tx
        });
        if tx.send((chains, storage, actions)).is_ok() {
            // Enqueue accounting for the quit drain: a queued chains commit (lane advance / ACK gate) must not die with a quitting process any more than a message row may.
            *self.durable_pending.0.lock().unwrap() += 1;
        }
    }

    /// Persist a conversation's durable bits (unread + history cursor) OFF the UI thread, coalesced to the newest record per conversation. Same worker discipline as the message/chains writers: storage rides with each item so a vault swap can't strand the thread on a dead session.
    pub(super) fn persist_conv_state_async(&mut self, conv_pos: usize) {
        let Some(conv) = self.conversations.get(conv_pos) else {
            return;
        };
        let (addr, buf) = crate::storage::contacts::conversation_state_record(conv);
        let Some(storage) = self.storage.as_ref().cloned() else {
            return;
        };
        type ConvStateItem = (
            [u8; 32],
            [u8; 13],
            std::sync::Arc<crate::storage::FlatStorage>,
        );
        let tx = self.conv_state_persist_tx.get_or_insert_with(|| {
            let (tx, rx) = std::sync::mpsc::channel::<ConvStateItem>();
            std::thread::spawn(move || {
                while let Ok(first) = rx.recv() {
                    // Coalesce the burst: keep the newest record per address.
                    let mut latest: Vec<ConvStateItem> = vec![first];
                    while let Ok(next) = rx.try_recv() {
                        latest.retain(|(a, _, _)| *a != next.0);
                        latest.push(next);
                    }
                    for (a, b, st) in latest {
                        if let Err(e) = st.write_addr(&a, &b) {
                            crate::logf!("STORAGE: async conv-state persist failed: {}", e);
                            crate::storage::flag_vault_sick();
                        } else if crate::storage::clear_vault_sick() {
                            crate::log("STORAGE: recovered — a conv-state persist succeeded after an earlier failure");
                        }
                    }
                }
            });
            tx
        });
        crate::log_err!(tx.send((addr, buf, storage)), "queue a conv-state persist on its writer");
    }

    /// Commit finished send encrypts: CAS-advance the lane (prepare_send_commit), then ride the durable-transmit writer — the frame leaves only after the chains land on disk (the C2 law). A CAS miss (an era adopt landed mid-encrypt) voids the ciphertext and re-fires the held row at the fresh position. Always clears the per-friendship encrypt gate, success or not.
    pub(super) fn drain_braid_tx(&mut self) {
        while let Ok(done) = self.braid_tx_rx.try_recv() {
            self.send_encrypt_busy.remove(done.friendship_id.as_bytes());
            let contact_idx = self
                .contacts
                .iter()
                .position(|c| c.friendship_id == Some(done.friendship_id));
            let Some(wire) = done.result else {
                crate::log("CHAT: braid encrypt failed off-thread (lane vanished mid-flight) — row stays held for the sweep");
                continue;
            };
            let committed = self
                .friendship_chains
                .iter_mut()
                .find(|(id, _)| *id == done.friendship_id)
                .map(|(_, chains)| {
                    chains.prepare_send_commit(
                        &wire.lane,
                        &wire.expected_key,
                        wire.ciphertext.clone(),
                        wire.prev_msg_hp,
                        wire.msg_hp,
                        wire.plaintext_hash,
                        done.salt_text.clone(),
                        done.eagle_time,
                        done.woven_strands.clone(),
                    )
                })
                .unwrap_or(false);
            if !committed {
                crate::log("CHAT: send commit CAS voided — the lane moved while encrypting (era adopt); the held-row sweep re-encrypts at the fresh position");
                if let Some(ci) = contact_idx {
                    self.resend_held_messages(ci);
                }
                continue;
            }
            // The pending just recorded learns WHO it has to reach — the one ACK ledger's target set, at any size (a pair's one other party, a group's every member but us).
            let targets: Vec<[u8; 32]> = done.routes.iter().filter_map(|r| r.party).collect();
            if let Some((_, chains)) = self.friendship_chains.iter_mut().find(|(id, _)| *id == done.friendship_id) {
                chains.set_pending_targets(done.eagle_time, targets);
            }
            // WAVE basket capture (docs/waves.md): the offer's send COMMIT is where the ORIGIN sees the lane key its offer sealed under — the basket's doomed egg (the answering side captures the same value at decrypt, pre-advance). Matched by the frame's typed control kind.
            {
                if let Some(sig @ crate::wave::signal::WaveSignal::Offer { wave_id, .. }) =
                    done.control.as_ref().and_then(|c| c.wave()).copied()
                {
                    let mut captured = false;
                    // A GROUP wave's offer commits on the group's chains: the same egg, captured the same way (docs/group-waves.md); no express copy, the group's lane is its only signal path.
                    let group_captured = self.capture_group_offer_key(&wave_id, wire.expected_key);
                    if let Some(wave) = self.active_wave.as_mut() {
                        if wave.wave_id == wave_id && wave.offer_lane_key.is_none() {
                            wave.offer_lane_key = Some(wire.expected_key);
                            captured = true;
                            crate::log(
                                "WAVE: offer lane key captured at commit — basket egg secured",
                            );
                        }
                    }
                    // Only a call THIS device dialed can be missing its capture — a re-served history row that happens to be an old offer commits here too (Esme's phone, 2026-09-10) and is not that.
                    if !captured && !group_captured && self.dialed_wave_ids.contains(&wave_id) {
                        crate::logf!("WAVE: offer {} committed with no matching outgoing wave — lane key NOT captured, the express offer will never fire", hex::encode(&wave_id[..4]));
                    }
                    // The offer's EXPRESS copy fires HERE, not at send: only the commit knows the lane key, and the express payload carries it as the answering side's basket egg (signal.rs). ts = the row's own eagle stamp, so offer_osc and the stale-offer gate agree on both ends whichever copy lands first.
                    if captured {
                        if let Some(ci) = contact_idx {
                            self.send_express_signal(
                                ci,
                                &sig,
                                done.eagle_time,
                                Some(wire.expected_key),
                            );
                        }
                    }
                }
            }
            // Durable-then-transmit: snapshot now WITH the pending recorded; the transmit fires from the writer after the write lands.
            let snapshot = self
                .friendship_chains
                .iter()
                .find(|(id, _)| *id == done.friendship_id)
                .map(|(_, c)| c.clone());
            let dispatch = self.status_checker.as_ref().map(|c| c.message_dispatch());
            match (snapshot, dispatch) {
                (Some(snapshot), Some(dispatch)) => {
                    // ONE ciphertext, every route (a friendship has exactly one; a group one per standing member's device) — all of them ride the same durable chains write.
                    let actions: Vec<ChainsPostDurable> = done
                        .routes
                        .iter()
                        .map(|r| {
                            ChainsPostDurable::Message(
                                dispatch.clone(),
                                crate::network::status::MessageRequest {
                                    peer_addr: r.peer_addr,
                                    alt_addr: r.alt_addr,
                                    recipient_pubkey: r.recipient_pubkey,
                                    conversation_token: done.conversation_token,
                                    lane: wire.lane,
                                    prev_msg_hp: wire.prev_msg_hp,
                                    ciphertext: wire.ciphertext.clone(),
                                    eagle_time: done.eagle_time,
                                    relay_to: r.relay_to.clone(),
                                    era: wire.era,
                                },
                            )
                        })
                        .collect();
                    let n = actions.len();
                    self.persist_chains_then(snapshot, actions);
                    crate::logf!(
                        "CHAT: message ({} chars) committed — transmit to {} route(s) rides the durable chains write",
                        done.text_len,
                        n
                    );
                }
                (Some(snapshot), None) => {
                    // No checker (shutdown race): the advance still persists; the retransmit sweep re-serves the pending next session.
                    self.persist_chains_then(snapshot, Vec::new());
                }
                _ => {}
            }
            // The encrypt gate just opened — release the next held row (window permitting) on this commit edge. The just-committed row is pending now, so the sweep's idempotency gate skips it.
            if let Some(ci) = contact_idx {
                self.resend_held_messages(ci);
            }
        }
    }

    /// Run the deferred WIRE half of queued sends — one tick after their bubbles rendered. Failure handling matches the old inline path: no local chain but a sibling exists → fleet-forward (the sibling's merge drain transmits on the braid); no chain and no sibling → the send has nowhere to go, take the bubble back out.
    pub(super) fn drain_pending_sends(&mut self) -> bool {
        if self.pending_sends.is_empty() {
            return false;
        }
        // FRAME FENCE: only take entries queued on an EARLIER tick. The drain runs in the same tick pass that renders, so an entry queued by this pass's input handler would still hold the frame hostage thru the whole wire half -- exactly the void this deferral exists to kill (field-observed surviving the first version of it).
        let serial = self.tick_serial;
        // WHY/PROOF: a PARKED send is queued at u64::MAX, our own sentinel — a plain `+ 1` wraps it to 0, which is below every serial, and the parked send would fire.
        let (sends, keep): (Vec<super::PendingSend>, Vec<super::PendingSend>) = std::mem::take(&mut self.pending_sends).into_iter().partition(|p| p.queued.saturating_add(1) < serial);
        self.pending_sends = keep;
        if sends.is_empty() {
            return false;
        }
        for mut p in sends {
            if self.conversation_transmit(p.conv, &p.text, p.ts, p.reference, p.bridge.as_ref(), None, None, p.control.as_ref()) {
                // Our own row exists ONLY on this device until a sibling hears about it. THE STORED ROW, not a rebuild (field 2026-10-07, the blank twin of a PDF): it carries the attach meta, the file and the micro preview.
                if let Some(row) = self.conv_by_id(p.conv).and_then(|v| v.messages.iter().find(|m| m.is_outgoing && m.timestamp == p.ts && m.content == p.text).cloned()) {
                    self.push_conversation_rows_to_siblings(p.conv, std::slice::from_ref(&row), None);
                }
                continue;
            }
            if let Some(gid) = self.roster_id_of(p.conv) {
                // A minted group we cannot send in yet (Joining, no root) or any more (Left) PARKS the row until the edge that changes that (`unpark_molecule_posts`); a left group whose root is gone drops it — nothing will ever carry it.
                let phase = self.molecule_locals.iter().find(|(g, _)| *g == gid).map(|(_, l)| l.phase).unwrap_or_default();
                let keyed = self.friendship_chains.iter().any(|(id, c)| *id == p.conv && c.lane_capable() && !c.awaiting_root());
                // …and a row whose every member waits for a pending era parks for its cutover too.
                let minting = self.friendship_chains.iter().any(|(id, c)| *id == p.conv && c.pending_era().is_some());
                if phase == crate::storage::molecule::MoleculePhase::Left && !keyed {
                    crate::logf!("MOLECULE: dropped a held row in {} — we left and hold no root", hex::encode(&gid.0[..4]));
                    continue;
                }
                // On the alias alone a keyed group still sends nothing itself (transmit_core): the row parks, as it did while this device held no root, instead of retrying every frame.
                // …and a row the lane's in-flight window refused parks for the ACK that frees a slot (`on_molecule_ack`, a departure's retarget, a cutover). Until 2026-12-07 it was re-queued for the next frame, so a group lane whose four rows in flight were never ACKed retried every held row on every other tick for good: 2,500 log lines a second and a redraw each time on the owner's desktop, which also rotated its whole log away in 34 s.
                let window_full = self.friendship_chains.iter().any(|(id, c)| *id == p.conv && c.pending_messages.len() >= crate::types::friendship::IN_FLIGHT_WINDOW);
                p.queued = if phase == crate::storage::molecule::MoleculePhase::Joining || !keyed || minting || window_full || self.alias_alone() { u64::MAX } else { serial };
                self.pending_sends.push(p);
                continue;
            }
            // A derived conversation: the bubble STAYS (withdrawing it deleted what the user typed, and the commonest reason to land here is a re-key in flight, which resolves in seconds). The row is persisted and undelivered, renders dim, survives a relaunch, and the held-message flush (resend_held_messages) sends it once a lane and a send slot exist.
            let friend = self.pair_contact_of(p.conv).is_some_and(|ci| !self.contacts[ci].is_sibling);
            if friend && self.contacts.iter().any(|c| c.is_sibling) {
                crate::log("CHAT: no local chain — fleet-forwarded; a lane-capable sibling transmits it on its own lane (delivered tick follows its ACK)");
                if let Some(row) = self.conv_by_id(p.conv).and_then(|v| v.messages.iter().find(|m| m.is_outgoing && m.timestamp == p.ts && m.content == p.text).cloned()) {
                    self.push_conversation_rows_to_siblings(p.conv, std::slice::from_ref(&row), None);
                }
            } else {
                self.persist_conversation_async(p.conv);
                crate::logf!("CHAT: no chain yet for this conversation — message held undelivered, will send when the ceremony completes ({} queued)", self.conv_by_id(p.conv).map(|v| v.messages.iter().filter(|m| m.is_outgoing && !m.delivered).count()).unwrap_or(0));
            }
        }
        true
    }

    /// Resurrect the BridgeWire a re-serve must carry for a bridge output/control row — from the row's own stamped seq/exit (see the stamp in send_chain_message). Host/cwd stay None (the locus strip just doesn't refresh); a None here means the row is not a bridge frame or carries nothing to resurrect. Without this, every rebuilt final arrived wireless: the client painted the text but bridge_exit never stamped, the prompt gate held, and Stop hung the session (field thru 2026-08-30).
    pub(super) fn bridge_wire_for_row(
        &self,
        ci: usize,
        ts: i64,
    ) -> Option<crate::network::message_package::BridgeWire> {
        let conv = self.conv_of(ci)?;
        let m = conv.messages.iter().find(|m| m.is_outgoing && m.timestamp == ts)?;
        match m.reference {
            Some((crate::types::RefKind::BridgeOut, _)) => {
                Some(crate::network::message_package::BridgeWire {
                    host: None,
                    cwd: None,
                    seq: (m.bridge_seq > 0).then_some(m.bridge_seq),
                    exit: m.bridge_exit,
                    sig: None,
                    // Every v82+ host frame is a delta; resurrecting without the flag would make a re-served exit frame REPLACE the client's appended transcript with just the last chunk.
                    delta: true,
                    pigeon: None,
                    root: None,
                })
            }
            _ => None,
        }
    }

    /// The held-row flush for contact `ci`'s conversation (a pair, our notes, a fleet sibling's) — the contact-keyed door onto [`Self::resend_held_rows`].
    pub(super) fn resend_held_messages(&mut self, ci: usize) {
        if let Some(id) = self.conv_of(ci).map(|v| v.id()) {
            self.resend_held_rows(id);
        }
    }

    /// THE HELD-ROW FLUSH, any size (docs/conversations.md Phase 2): every outgoing row the conversation still holds as undelivered — held because no chain existed yet (a re-key in flight), or because a cutover cleared its pendings — goes back thru the one send queue at its ORIGINAL stamp, so the row identity is unchanged and every member dedups what it already has. A row already pending on the lane or already queued is left alone; one that still cannot go simply stays held for the next edge.
    /// Never re-served bare: an era-ratchet row (its KEM material lived only in the original package) and a group control row (offer / join / wrap — its roster blob or sealed secret rode the original package only; the sponsor re-offers on the next roster edge, a joiner taps Join again).
    pub(super) fn resend_held_rows(&mut self, id: crate::types::ConversationId) {
        // The undelivered rows are in the stored rows, which may still be loading after Ready (rows_load.rs): the flush is owed until they land.
        if self.rows_loading() && self.conversations.iter().any(|v| v.id() == id && v.rows_pending) {
            return self.owe_resend_for_rows(id);
        }
        let Some(conv) = self.conv_by_id(id) else {
            return;
        };
        // A reaction RETRACT is a legal empty-content row — its reference makes it sendable; a plain empty row stays filtered (the liveness-probe artifact class).
        let held: Vec<(String, i64, Option<(crate::types::RefKind, i64)>, Option<crate::types::RowControl>)> = conv
            .messages
            .iter()
            .filter(|m| m.is_outgoing && !m.delivered && (!m.content.is_empty() || m.reference.is_some() || m.file.is_some() || m.control.is_some()) && !matches!(m.control, Some(crate::types::RowControl::Era(_)) | Some(crate::types::RowControl::Molecule(_))))
            .map(|m| (m.content.clone(), m.timestamp, m.reference, m.control.clone()))
            .collect();
        if held.is_empty() {
            return;
        }
        let pending: Vec<i64> = self.friendship_chains.iter().find(|(fid, _)| *fid == id).map(|(_, c)| c.pending_messages.iter().map(|m| m.eagle_time).collect()).unwrap_or_default();
        let sibling = self.pair_contact_of(id).filter(|&ci| self.contacts[ci].is_sibling);
        let mut n = 0usize;
        for (text, ts, reference, control) in held {
            if pending.contains(&ts) || self.pending_sends.iter().any(|p| p.conv == id && p.ts == ts) {
                continue;
            }
            let bridge = sibling.and_then(|ci| self.bridge_wire_for_row(ci, ts));
            self.pending_sends.push(super::PendingSend { conv: id, text, ts, reference, bridge, control, queued: self.tick_serial });
            n += 1;
        }
        if n > 0 {
            crate::logf!("CHAT: {} held row(s) re-queued for conversation {}", n, hex::encode(&id.as_bytes()[..4]));
        }
    }

    /// The WIRE half of a chain send — weave selection, braid advance (prepare_send), chains persist, PT dispatch — with NO row bookkeeping: callers own the bubble. `send_chain_message` inserts its fresh bubble after; the fleet-forward drain transmits rows a sibling already merged (with their ORIGINAL timestamps, so the row identity — and therefore delivered-upgrades and digests — stays one fleet-wide). Returns false quietly when this device holds no usable chain (not Complete, no friendship chain, no party id, no address).
    pub(super) fn chain_transmit(
        &mut self,
        ci: usize,
        text: &str,
        eagle_time: i64,
        reference: Option<(crate::types::RefKind, i64)>,
        bridge: Option<&crate::network::message_package::BridgeWire>,
    ) -> bool {
        self.chain_transmit_with(ci, text, eagle_time, reference, bridge, None, None, None)
    }

    /// The full transmit: an era-ratchet row (crypto/era.rs) also carries its KEM material as typed package fields, and a GROUP frame (types/group.rs) its attribution + weave authors + roster-codec blob — the pending ledger persists the built ciphertext, so retransmits keep all of it without row custody.
    pub(super) fn chain_transmit_with(
        &mut self,
        ci: usize,
        text: &str,
        eagle_time: i64,
        reference: Option<(crate::types::RefKind, i64)>,
        bridge: Option<&crate::network::message_package::BridgeWire>,
        era_kem: Option<&crate::crypto::era::EraKemWire>,
        molecule: Option<&crate::network::message_package::MoleculeWire>,
        control: Option<&crate::types::RowControl>,
    ) -> bool {
        let Some(conv_id) = self.contacts.get(ci).and_then(|c| self.our_party_id(c).map(|us| c.conversation(&us).id())) else {
            crate::log("CHAT: cannot send — no conversation resolves for this contact (no session, or a sibling without a fleet pid)");
            return false;
        };
        self.conversation_transmit(conv_id, text, eagle_time, reference, bridge, era_kem, molecule, control)
    }

    /// EVERYONE IN A CONVERSATION, any size (docs/conversations.md Phase 2): a minted group's roster standing set, or a derived conversation's own participants (a pair, our notes, a fleet sibling's) — exactly the standing set a `Derived` genesis seats, so no record has to exist for it. Our own party is in it.
    pub(super) fn members_of(&self, id: crate::types::ConversationId) -> Vec<crate::types::conversation::PartyId> {
        if let Some(gid) = self.roster_id_of(id) {
            return self.molecule_rosters.iter().find(|(g, _)| *g == gid).map(|(_, r)| r.standing()).unwrap_or_default();
        }
        self.conv_by_id(id).map(|v| v.participants().to_vec()).unwrap_or_default()
    }

    /// The route to one member of a conversation, any size: anyone we hold a contact for (a friend, our own sibling) by [`Self::route_to_contact`]; a member we never friended by their fold, at the phonebook's addresses for their first device, every folded device a relay copy, the relay alone when no address is known.
    pub(super) fn route_for_member(&self, party: &crate::types::conversation::PartyId) -> Option<Route> {
        if let Some(c) = self.contacts.iter().find(|c| c.handle_hash == *party && !c.locked_out) {
            return Self::route_to_contact(c);
        }
        let peer = self.molecule_peers.iter().find(|p| p.party == *party)?;
        let first = *peer.devices.first()?;
        let addrs = self.device_addresses(&first);
        Some(Route { peer_addr: addrs.first().copied().unwrap_or(crate::network::status::RELAY_ADDR), alt_addr: addrs.get(1).copied(), recipient_pubkey: first, relay_to: peer.devices.clone(), party: Some(*party) })
    }

    /// Every member's route but ours, any size. Empty = nobody reachable yet (the retransmit sweep re-resolves on every pass).
    pub(super) fn routes_for_conversation(&self, id: crate::types::ConversationId, us: &crate::types::conversation::PartyId) -> Vec<Route> {
        self.members_of(id).iter().filter(|p| *p != us).filter_map(|p| self.route_for_member(p)).collect()
    }

    /// A member of a group we hold whose route has no address (`RELAY_ADDR`: a member who is no friend of ours has an address only once a record of its device reaches our peer store): ask the friends we can reach for their phonebooks, now, and not at the next timer.
    /// The records a friend holds ride its answer (signed, verified on merge), so the next pass of the retransmit sweep finds the member's address. Peers first, as the stalled-contact pulse does (protocol.rs): no fgtw.org here. Without this a row to such a member went to nowhere until the phonebook exchange's own timer (about two minutes) came round, while its eight attempts take about ninety seconds (local --group-wave: bob's row to carol, 2 of 8 runs).
    /// At most once per `MEMBER_BOOK_ASK_EVERY`: each ask is a handful of small datagrams, one per address held for a friend.
    pub(super) fn ask_peers_for_member_addresses(&mut self, routes: &[Route]) {
        let now = std::time::Instant::now();
        if !any_route_without_address(routes) || !member_book_ask_due(self.member_book_asked_at, now) {
            return;
        }
        let mut targets: Vec<std::net::SocketAddr> = Vec::new();
        for c in self.contacts.iter().filter(|c| self.has_remote(c)) {
            let Some((addr, alt)) = c.race_addrs() else { continue };
            for a in std::iter::once(addr).chain(alt) {
                if !targets.contains(&a) {
                    targets.push(a);
                }
            }
        }
        let Some(checker) = self.status_checker.as_ref() else { return };
        if targets.is_empty() {
            return;
        }
        self.member_book_asked_at = Some(now);
        crate::logf!("MOLECULE: a member has no address — asking {} friend address(es) for their phonebooks", targets.len());
        for addr in targets {
            checker.send_phonebook_request(addr);
        }
    }

    /// THE ONE TRANSMIT, any size (docs/conversations.md Phase 2): the conversation's own chains, every member's route, one braid encrypt on our lane. What still differs by kind is only the key policy: a minted group sends once its phase allows and its root is held, and its frames carry their author (`MoleculeWire.from`) and stay anchor-only until the strand pull; a derived conversation sends once its chains are keyed (or the old pair shape, CLUTCH Complete), and weaves — except our own fleet's, which is anchor-only.
    pub(super) fn conversation_transmit(
        &mut self,
        id: crate::types::ConversationId,
        text: &str,
        eagle_time: i64,
        reference: Option<(crate::types::RefKind, i64)>,
        bridge: Option<&crate::network::message_package::BridgeWire>,
        era_kem: Option<&crate::crypto::era::EraKemWire>,
        molecule: Option<&crate::network::message_package::MoleculeWire>,
        control: Option<&crate::types::RowControl>,
    ) -> bool {
        if let Some(gid) = self.roster_id_of(id) {
            let fid = crate::types::FriendshipId::from_bytes(gid.0);
            let phase = self.molecule_locals.iter().find(|(g, _)| *g == gid).map(|(_, l)| l.phase).unwrap_or_default();
            // OUR LEAVE RECORD is the one row a Left group still sends (the root lives until its first ACK): refusing it kept every leave on the leaver's device alone, and the refused post retried every tick (Brittany and Emma 2026-10-24, fifteen refusals a second).
            let leave_row = phase == crate::storage::molecule::MoleculePhase::Left && matches!(control, Some(crate::types::RowControl::Molecule(crate::types::molecule::MoleculeSignal::Records)));
            if matches!(phase, crate::storage::molecule::MoleculePhase::Joining | crate::storage::molecule::MoleculePhase::Left) && !leave_row {
                crate::logf!("MOLECULE: cannot send in {} — phase {}", hex::encode(&gid.0[..4]), format!("{:?}", phase));
                return false;
            }
            if !self.friendship_chains.iter().any(|(fid2, c)| *fid2 == fid && c.lane_capable()) {
                crate::logf!("MOLECULE: cannot send in {} — no root held", hex::encode(&gid.0[..4]));
                return false;
            }
            let Some(our_pid) = self.own_party_id() else {
                return false;
            };
            let routes = self.routes_for_conversation(id, &our_pid);
            self.ask_peers_for_member_addresses(&routes);
            // BETWEEN A MINT AND ITS CUTOVER (Petunia 2026-10-27: a row sent 0.4 s before the cutover reached the joiner on the era from before it joined, which it can never open, and held it forever): a member the pending era was made for waits for the cutover — its missing ACK re-sends the row on the fresh lane.
            // A WRAP never waits: the cutover itself waits for our wraps to leave, so holding one would hold the cutover forever.
            let wrap_row = matches!(control, Some(crate::types::RowControl::Molecule(crate::types::molecule::MoleculeSignal::Wrap)));
            let pending = !wrap_row && self.friendship_chains.iter().any(|(fid2, c)| *fid2 == fid && c.pending_era().is_some());
            let all = routes.len();
            let routes: Vec<Route> = routes.into_iter().filter(|r| !pending || !r.party.is_some_and(|p| self.molecule_era_joiners.contains(&(gid, p)))).collect();
            if all > 0 && routes.is_empty() {
                crate::logf!("MOLECULE: {} — every member we would reach waits for the pending era; the row goes at the cutover", hex::encode(&gid.0[..4]));
                return false;
            }
            if routes.is_empty() {
                crate::logf!("MOLECULE: {} has no reachable member right now — the row is held for the sweep", hex::encode(&gid.0[..4]));
                return false;
            }
            // A chat row carries its author; a caller's wire (a control post's blob or wrap) already does.
            let own_wire;
            let wire = match molecule {
                Some(w) => w,
                None => {
                    own_wire = crate::network::message_package::MoleculeWire { from: our_pid, woven_authors: Vec::new(), blob: None, wrap: None, deliver: None, answer: None };
                    &own_wire
                }
            };
            return self.transmit_core(fid, fid, routes, true, text, eagle_time, reference, bridge, era_kem, Some(wire), control);
        }
        // A DERIVED conversation (a pair, our fleet's): its chains are the contact's, keyed once the conversation holds a lane root — or, for the old pair shape, once CLUTCH completed.
        let Some(ci) = self.pair_contact_of(id) else {
            crate::logf!("CHAT: cannot send — conversation {} resolves to no member we can key", hex::encode(&id.as_bytes()[..4]));
            return false;
        };
        let (friendship_id, _route, _) = match self.route_for_contact(ci) {
            Ok(v) => v,
            Err(why) => {
                // Silent falses in a send path hid a whole afternoon's diagnosis (2026-09-08) — every exit says why.
                crate::logf!("CHAT: cannot send — {}", why);
                return false;
            }
        };
        let Some(us) = self.contacts.get(ci).and_then(|c| self.our_party_id(c)) else {
            return false;
        };
        let routes = self.routes_for_conversation(id, &us);
        if routes.is_empty() {
            crate::log("CHAT: cannot send — no member of this conversation is reachable");
            return false;
        }
        let anchor_only = self.contacts.get(ci).map_or(false, |c| c.is_sibling);
        self.transmit_core(friendship_id, id, routes, anchor_only, text, eagle_time, reference, bridge, era_kem, molecule, control)
    }

    /// Transmit a CONTROL row on the BOND with contact `ci` (docs/conversations.md §7): an invitation, a join, a join's era, a decline — never chat. The bond's own chains, token and hidden conversation; the route is the contact's, exactly as a pair send. Anchor-only: a bond's rows are control rows, nothing to weave against.
    pub(super) fn bond_transmit_with(
        &mut self,
        ci: usize,
        eagle_time: i64,
        era_kem: Option<&crate::crypto::era::EraKemWire>,
        molecule: Option<&crate::network::message_package::MoleculeWire>,
        control: &crate::types::RowControl,
    ) -> bool {
        let Some(bfid) = self.bond_fid_of(ci) else {
            crate::logf!("BOND: cannot send — no bond with {} yet (it splits once their conversation holds a woven era)", self.contacts.get(ci).map(|c| crate::fp(&c.handle_proof)).unwrap_or_default());
            return false;
        };
        // The bond's route is the contact's own: `route_for_contact` is the CONVERSATION's door and refuses a friend whose conversation chain id is unset — which every friend's ceremony leaves it, since a friend's ceremony yields the bond (ceremony.rs).
        // So every control row on such a bond died here: the chain probe retried six times a minute for hours ("BOND: cannot send — no friendship chain", 2,254 times on the desktop, 2026-11-07), and an invitation or a join to that friend would have died the same way.
        let Some(route) = self.contacts.get(ci).and_then(Self::route_to_contact) else {
            crate::logf!("BOND: cannot send — no address or relay route to {}", self.contacts.get(ci).map(|c| crate::fp(&c.handle_proof)).unwrap_or_default());
            return false;
        };
        self.transmit_core(bfid, bfid, vec![route], true, "", eagle_time, None, None, era_kem, molecule, Some(control))
    }

    /// The recipient half of a friendship send, split from the crypto (docs/molecules.md step 4): the one route a contact resolves to, plus the ids the core needs. Every refusal names its reason.
    pub(super) fn route_for_contact(&self, ci: usize) -> Result<(crate::types::FriendshipId, Route, crate::types::ConversationId), &'static str> {
        let Some(contact) = self.contacts.get(ci) else {
            return Err("contact index out of range");
        };
        let Some(fid) = contact.friendship_id else {
            return Err("no friendship chain");
        };
        // Contact must be CLUTCH-Complete with a friendship chain — OR hold the sibling-replicated chains with a live lane root. Local Complete is only the ceremony OWNER's shape (§4.2 parks every other device at Pending forever), and gating on it alone made every non-owner device unable to send.
        let lane_capable = !contact.is_sibling && self.friendship_chains.iter().any(|(id, c)| *id == fid && c.lane_capable());
        if contact.clutch_state != crate::types::ClutchState::Complete && !lane_capable {
            return Err("CLUTCH not complete");
        }
        // Party id per contact: identity seed for friends, device-derived pid for fleet siblings — the chain index in prepare_send must match what from_clutch was keyed with.
        let Some(our_pid) = self.our_party_id(contact) else {
            return Err("no party id (no session, or a sibling without a fleet pid)");
        };
        if contact.device_key().is_none() {
            return Err("no device key for contact");
        }
        let Some(route) = Self::route_to_contact(contact) else {
            return Err("no known address for contact");
        };
        let conv_id = contact.conversation(&our_pid).id();
        Ok((fid, route, conv_id))
    }

    /// The ONE route to a person we hold a contact for, at any size (a pair's peer, a molecule's friend, our own sibling): their active device at its raced addresses, every device of theirs as a relay copy.
    /// No direct path → also relay this message over the pipe. CHAT joins the ACKs' rule: ALWAYS carry the relay copy. The direct-trust heuristic starved every shape of one-way reachability the field produced (a validated path to the wrong device, an AP that began isolating clients, a peer whose reflexive went stale) — the relay copy is cheap and the receiver dedups.
    /// NO direct address is not NO send: the weave probe fired the moment a ceremony completed over the relay, hit this bail (the peer's addresses hadn't validated yet), and died silently — the probe never retransmits, so "testing the seam" never happened. The relay sentinel keeps the send alive. Parked on "pending relay": the relay carries it alone until a direct path validates (Contact::direct_parked). None = no device key, or neither an address nor a relay device.
    /// DIRECT FIRST (Nick 2026-11-07, "keep fgtw.org but set the priority straight"): the relay copy rides only while no trusted direct path is held; with one, a send that goes unanswered falls to the relay on the transport's own retry ladder (PT `should_relay_fallback`).
    /// The always-copy rule answered failures that are gone or caught elsewhere: a path validated to the wrong device (a probe's answer now credits the device that signed it), a stale reflexive (the TTL), an isolating AP (the ladder's fallback).
    pub(super) fn route_to_contact(contact: &crate::types::Contact) -> Option<Route> {
        let relay_to = relay_unless_direct_trusted(contact, crate::network::udp::get_local_ip());
        // The wire recipient is a DEVICE key; never fabricate one for a keyless row.
        let recipient_pubkey = contact.device_key()?;
        let direct = if contact.direct_parked() && !relay_to.is_empty() { None } else { contact.race_addrs() };
        let (peer_addr, alt_addr) = match direct {
            Some(pair) => pair,
            None if !relay_to.is_empty() => (crate::network::status::RELAY_ADDR, None),
            None => return None,
        };
        Some(Route { peer_addr, alt_addr, recipient_pubkey, relay_to, party: Some(contact.handle_hash) })
    }

    /// A GROUP send (docs/molecules.md step 4): the same braid encrypt on OUR lane in the group's chains, the one ciphertext fanned to every standing member's device. Refuses while we hold no root (Joining) or have left.
    pub(super) fn molecule_transmit(
        &mut self,
        gid: crate::types::molecule::MoleculeId,
        text: &str,
        eagle_time: i64,
        reference: Option<(crate::types::RefKind, i64)>,
        era_kem: Option<&crate::crypto::era::EraKemWire>,
        molecule: Option<&crate::network::message_package::MoleculeWire>,
        control: Option<&crate::types::RowControl>,
    ) -> bool {
        self.conversation_transmit(crate::types::FriendshipId::from_bytes(gid.0), text, eagle_time, reference, None, era_kem, molecule, control)
    }

    /// The crypto half every send shares (docs/molecules.md step 4): the row's marks/attach, the in-flight and idempotency gates, the weave, the package, the off-thread braid encrypt — keyed on the conversation id, source-blind.
    #[allow(clippy::too_many_arguments)]
    fn transmit_core(
        &mut self,
        friendship_id: crate::types::FriendshipId,
        conv_id: crate::types::ConversationId,
        routes: Vec<Route>,
        anchor_only: bool,
        text: &str,
        eagle_time: i64,
        reference: Option<(crate::types::RefKind, i64)>,
        bridge: Option<&crate::network::message_package::BridgeWire>,
        era_kem: Option<&crate::crypto::era::EraKemWire>,
        molecule: Option<&crate::network::message_package::MoleculeWire>,
        control: Option<&crate::types::RowControl>,
    ) -> bool {
        // PHOTON ON THE ALIAS ALONE SENDS A FRIEND NOTHING ITSELF (2026-11-18): it now holds every friendship's chains, and a friend's device drops a sender outside the fleet until contacts accept photons from the alias's device list.
        // A frame for anyone but our own siblings is refused here, the one door every chain send passes: a pair row then goes thru an alias sibling (drain_pending_sends' forward), a group row parks, and a control row (a probe, a wave signal, an era row, a bond's) is simply not sent.
        let ours = routes.iter().all(|r| self.contacts.iter().any(|c| c.is_sibling && c.knows_device(&r.recipient_pubkey)));
        if !super::alias::alias_may_send(self.alias_alone(), ours) {
            crate::logf!("CHAT: conversation {} — Photon on the alias alone sends a friend nothing itself; a sibling carries it", hex::encode(&conv_id.as_bytes()[..4]));
            return false;
        }
        let conv = self.conversations.iter().find(|v| v.id() == conv_id);
        // Read before any chains borrow: the row's own marks (a tagged phrase carries a destination the text cannot rebuild — a re-serve reads the row, 2026-09-09).
        let row_marks: Vec<crate::types::MessageMark> = conv
            .and_then(|c| c.messages.iter().find(|m| m.is_outgoing && m.timestamp == eagle_time))
            .map(|m| m.marks.clone())
            .unwrap_or_default();
        // The row's typed attachment extras ride the package the same way (a re-serve rebuilds them from the row too).
        let row_attach: Option<crate::network::message_package::AttachWire> = conv
            .and_then(|c| c.messages.iter().find(|m| m.is_outgoing && m.timestamp == eagle_time))
            // A headed row's attach / preview are its head's runtime hydration — never on the wire (flag day 2026-10-07).
            .filter(|m| m.carries_inline_attach())
            .and_then(|m| m.attach.map(|a| crate::network::message_package::AttachWire {
                kind: a.kind as u8,
                w: a.dims.map_or(0, |d| d.0),
                h: a.dims.map_or(0, |d| d.1),
                preview_hash: a.preview_hash,
                preview: m.preview.clone(),
            }));
        // The attachment's identity (hash, name, size, role) rides typed from the row, like its extras.
        let row_file: Option<crate::types::AttachRef> = conv
            .and_then(|c| c.messages.iter().find(|m| m.is_outgoing && m.timestamp == eagle_time))
            .and_then(|m| m.file.clone());
        // A re-serve rebuilds a stored control row's frame from the row itself (every re-serve path passes text only), so the typed kind can never be lost on a retransmit.
        let control_owned: Option<crate::types::RowControl> = control.cloned().or_else(|| {
            conv.and_then(|c| c.messages.iter().find(|m| m.is_outgoing && m.timestamp == eagle_time))
                .and_then(|m| m.control.clone())
        });
        let control = control_owned.as_ref();
        // IN-FLIGHT WINDOW: advance-on-send gives each message its own position, so pipelining is safe — but keep a bounded window so a burst can't outrun the receiver's gap buffer (and stays well under the count that tripped older receivers' fork detector). While the lane already holds the window's worth of un-ACKed sends, the row stays held and the ACK-advance flush sends the next as a slot frees.
        // CONTROL FRAMES BYPASS THE WINDOW. Wave signals (offer/answer/decline/hangup), chain probes, and delete markers are rare, never bursty, and TIME-CRITICAL — pacing them behind bulk chat wedged a live wave's answer the moment the lane hit its cap: "answer send failed" was every time preceded by "lane at the in-flight window", so a congested conversation made an incoming wave literally unanswerable (decline worked only because it ignores the send result; field 2026-08-19, Emma↔Nick). The window is UI-level flow control for data, not a crypto invariant — a couple of extra control pendings stay far under the fork threshold and still ride advance-on-send + retransmit + relay like any frame.
        let is_control = control.is_some();
        if !is_control
            && self
                .friendship_chains
                .iter()
                .find(|(id, _)| *id == friendship_id)
                .map_or(false, |(_, c)| {
                    c.pending_messages.len() >= crate::types::friendship::IN_FLIGHT_WINDOW
                })
        {
            crate::logf!(
                "CHAT: lane at the in-flight window ({}) — holding this message for an ACK slot",
                crate::types::friendship::IN_FLIGHT_WINDOW
            );
            return false;
        }

        // IDEMPOTENT PER MESSAGE: if this eagle_time is ALREADY pending, it was sent once and is in flight — the retransmit sweep resends its FROZEN ciphertext. Re-encrypting here would mint a fresh random pad (a different plaintext_hash) AND, under advance-on-send, ratchet the lane a SECOND time — double-advancing the position and forking it, so the peer's ACK (bound to the first hash) can never clear the pending and the message retransmits forever (field, 2026-08-08: Emma re-ACKing one message every ~2s, Nick never once logging "ACK verified"). resend_held_messages re-invokes this for every undelivered row, so the guard lives here, not only at that caller.
        if self
            .friendship_chains
            .iter()
            .find(|(id, _)| *id == friendship_id)
            .map_or(false, |(_, c)| {
                c.pending_messages
                    .iter()
                    .any(|m| m.eagle_time == eagle_time)
            })
        {
            crate::logf!("CHAT: message at eagle_time {} already in flight — leaving it to the retransmit sweep, not re-encrypting", eagle_time);
            return true;
        }

        // The braid: choose up to TWO distinct prior PEER messages to weave into this chain step. Eligible = incoming messages (is_outgoing == false) in the last ≤256 of this conversation — any stored incoming row is one the receive path already ACKed, so the sender knows the peer holds it (both-held → identical strands → lockstep). The weave ingredient is the message's x-text (`content`), recoverable identically on both sides from the message DB. Each chosen message's eagle_time goes on the wire so the receiver resolves the SAME content. 0 eligible → weave nothing (anchor). 1 → single strand. ≥2 → two distinct (a true braid). Pick with gen_range (bounded, bias-free) — NEVER modulo. Strands are sorted by eagle_time so both peers frame derive_fresh_link identically regardless of pick order.
        // BRIDGE lanes are ANCHOR-ONLY: a sibling command/output frame weaves ZERO strands and requires none on receive. The braid's extra entropy is a friend-conversation property; a fleet-internal bridge is already fleet-key secured and still ratchets via the incorporated hp each step, so dropping the weave costs no real secrecy. The payoff is what Nick wants: with no strand dependency the terminal rows can be EPHEMERAL (wiped on open, never persisted) without ever producing a "braid strand miss" that holds a reply forever (field 2026-08-22). Anchor is an already-supported case (0 eligible → weave nothing) — this just forces it for siblings.
        // The braid this step weaves: the current era's version (we only ever send on the current era). v2 turns each strand into its 32-byte strand value; the receiver maps the same rows the same way from the times on the wire.
        let braid = self
            .friendship_chains
            .iter()
            .find(|(id, _)| *id == friendship_id)
            .map_or(crate::crypto::chain::BRAID_V1, |(_, c)| c.braid);
        let (woven_strands, woven_times): (Vec<Vec<u8>>, Vec<i64>) = {
            let mut chosen: Vec<(i64, Vec<u8>)> = Vec::new();
            if let Some(conv) = conv.filter(|_| !anchor_only) {
                let window: Vec<&crate::types::ChatMessage> = conv
                    .messages
                    .iter()
                    .rev()
                    // Probe rows are excluded from weave eligibility: they persist locally for re-ACK durability, but the PEER stores no outgoing row for its probe, so a woven probe ref would be unresolvable on their side — a guaranteed strand miss and chain fork.
                    .filter(|m| !m.is_outgoing && !m.is_control())
                    .take(256)
                    .collect();
                use rand::Rng;
                let mut rng = rand::thread_rng();
                if window.len() == 1 {
                    let m = window[0];
                    chosen.push((m.timestamp, m.ident_bytes()));
                } else if window.len() >= 2 {
                    let i = rng.gen_range(0..window.len());
                    let mut j = rng.gen_range(0..window.len() - 1);
                    if j >= i {
                        j += 1; // map [0, len-1) → [0, len)\{i} so j is distinct from i, uniformly
                    }
                    for &idx in &[i, j] {
                        let m = window[idx];
                        chosen.push((m.timestamp, m.ident_bytes()));
                    }
                }
            }
            chosen.sort_by_key(|(t, _)| *t);
            let times = chosen.iter().map(|(t, _)| *t).collect();
            let strands = chosen.into_iter().map(|(t, c)| crate::crypto::chain::strand_bytes(braid, t, c)).collect();
            (strands, times)
        };
        // THE WEAVE, NAMED (2026-11-13, Brittany's 22:10 lane: same era both sides, garbage after the first row, suspected woven rows resolving differently): the receiver logs the same line, so a divergence names the row whose strand differs.
        // Fingerprints only: the first 4 bytes of BLAKE3 over each strand, never the strand, a key or any content.
        crate::logf!("CHAIN WEAVE (send): {} eagle_time {} wove {}", hex::encode(&friendship_id.as_bytes()[..4]), eagle_time, weave_fingerprints(&woven_times, &woven_strands));

        // Build the MESSAGE PACKAGE the receiver parses: a complete framed VSF document (AGENT.md "COMPLETE VSF FILES ONLY") — body, incorporated hp, woven strand times, the typed reference, and a random pad, every one a named schema field. Describing something new about a message is adding a field, never an encoding trick.
        // ENCRYPT-IN-FLIGHT GATE: one braid encrypt per friendship at a time — a second dispatch would mint a second frame at the SAME lane position, and the commit CAS would void it. Returning false keeps the row held-undelivered (the bubble stays); the commit edge re-fires it thru resend_held_messages.
        if self.send_encrypt_busy.contains(friendship_id.as_bytes()) {
            crate::log("CHAT: braid encrypt already in flight for this friendship — row held for the commit edge");
            return false;
        }

        // Build the wire payload + snapshot the chains, then hand the memory-hard braid encrypt to a worker — the scratch ran inline here, on the Enter keypress. The commit (CAS + advance + pending + durable transmit) runs in drain_braid_tx when the worker posts back.
        let (snapshot, payload, salt_text, conversation_token) = {
            let Some((_, chains)) = self
                .friendship_chains
                .iter_mut()
                .find(|(id, _)| *id == friendship_id)
            else {
                crate::log("CHAT: friendship chains missing for open contact");
                return false;
            };
            // Mint-our-lane stays inline: once per era, and the encrypt snapshot must carry the minted label.
            if chains.mint_our_lane().is_none() {
                crate::log("CHAT: prepare_send failed (no lane root — pre-lanes chains)");
                return false;
            }
            let incorporated_hp = chains
                .last_incorporated_hp()
                .map(|h| *h)
                .unwrap_or([0u8; 32]);
            // Short random pad (median ~53B) for traffic-analysis size jitter; the schema parses by NAME, the stronger form of what the old field-order shuffle enforced.
            let pad_len = rand::random::<u8>()
                .min(rand::random::<u8>())
                .min(rand::random::<u8>()) as usize;
            let pad: Vec<u8> = (0..pad_len).map(|_| rand::random()).collect();
            // THE ROW'S marks when it has any (a tagged phrase carries a destination the text alone cannot rebuild — so a re-serve reads the row, 2026-09-09), else the detector — the pure function of the text every re-serve site agrees on.
            let marks = if row_marks.is_empty() { crate::types::detect_url_marks(text) } else { row_marks };
            let wire_marks: Vec<(u8, usize, usize, String)> = marks
                .into_iter()
                .map(|m| (m.kind, m.start, m.len, m.dest))
                .collect();
            let payload = match crate::network::message_package::build_message_package_era(
                text,
                &incorporated_hp,
                &woven_times,
                reference.map(|(k, t)| (k as u8, t)),
                bridge,
                &wire_marks,
                &pad,
                era_kem,
                row_attach.as_ref(),
                molecule,
                control,
                row_file.as_ref(),
            ) {
                Ok(p) => p,
                Err(e) => {
                    crate::logf!("CHAT: message package build failed: {}", e);
                    return false;
                }
            };
            // Chain ingredient = the bare x-text only (the hp/hR pad are siblings of x in the field, not part of it, and are never chain-key material). The full `payload` is what's encrypted onto the wire; `text` is what salts/advances the chain.
            // A typed row's ingredient is its canonical field identity (`ident_typed`) — the receiver rebuilds the same bytes from the fields it parses, so both sides salt alike; a text row's is its text, exactly as before.
            let salt_text = crate::types::row_control::ident_typed(text, control, row_file.as_ref());
            let token = chains.conversation_token;
            (chains.clone(), payload, salt_text, token)
        };
        self.send_encrypt_busy.insert(*friendship_id.as_bytes());
        let tx = self.braid_tx_tx.clone();
        let wake = self.event_proxy.clone();
        let text_len = text.len();
        let control_owned = control.cloned();
        queue_job(&self.braid_job_tx, move || {
            let era = snapshot.era_tag();
            let result = snapshot.prepare_send_encrypt(&payload, eagle_time).map(
                |(ciphertext, prev_msg_hp, msg_hp, plaintext_hash, lane, expected_key)| {
                    BraidTxWire {
                        ciphertext,
                        prev_msg_hp,
                        msg_hp,
                        plaintext_hash,
                        lane,
                        expected_key,
                        era,
                    }
                },
            );
            crate::log_err!(tx.send(BraidTxEncrypted {
                friendship_id,
                conversation_token,
                eagle_time,
                salt_text,
                woven_strands,
                routes,
                text_len,
                control: control_owned,
                result,
            }), "hand an encrypted send to the UI");
            if let Some(w) = wake.as_ref() {
                wake_ui(w);
            }
        });

        true
    }

    /// Just after a contact's CLUTCH reaches `Complete`, fire the one hidden chain-weave probe: a `RowControl::Probe` frame, sent once (guarded by `probe_sent`) with its UI bubble suppressed. When it lands the peer advances+ACKs the chain like any message, which is what proves the ratchet works end-to-end without the user seeing a decoy message. No-op if the contact isn't Complete, has no friendship chain yet, or already probed. Skips self-contacts (no peer to answer). Consolidates the transition-site logic so every `= ClutchState::Complete` path only needs one call.
    pub(super) fn maybe_send_chain_probe(&mut self, contact_idx: usize) {
        let should_send = match self.contacts.get(contact_idx) {
            Some(c) => {
                c.clutch_state == crate::types::ClutchState::Complete
                    && self.bond_chains_id(c).is_some_and(|fid| self.friendship_chains.iter().any(|(id, _)| *id == fid))
                    && !c.probe_sent
                    // A LANE AT ITS WINDOW needs no probe: an un-ACKed message already in flight proves what the probe would, and it advances the chain. Without this the send window and the presence re-probe sweep spun against each other — probe attempted, held, never latched, re-attempted every frame (196 attempts in 3.4s on a phone, 2026-08-07). The probe fires later, from the same sweep, once a slot frees.
                    // The probe proves the CLUTCH channel, which is the BOND (docs/conversations.md §7).
                    && self.bond_chains_id(c).is_none_or(|fid| {
                        self.friendship_chains
                            .iter()
                            .find(|(id, _)| *id == fid)
                            .is_none_or(|(_, ch)| {
                                ch.pending_messages.len()
                                    < crate::types::friendship::IN_FLIGHT_WINDOW
                            })
                    })
                    // A weave probe proves a chain reaches someone; with no remote participants there is no chain and nobody to answer it.
                    && self.our_party_id(c).is_some_and(|us| c.remote_count(&us) > 0)
            }
            None => false,
        };
        if !should_send {
            return;
        }
        crate::log("CHAIN-PROBE: sending hidden chain-weave probe");
        // Latch `probe_sent` only on an actual dispatch — if the contact had no address yet the send is a no-op and we retry on the next Complete transition / re-arm cycle rather than stalling.
        if self.bond_transmit_with(contact_idx, crate::network::time_base::stamp_osc(), None, None, &crate::types::RowControl::Probe) {
            if let Some(c) = self.contacts.get_mut(contact_idx) {
                c.probe_sent = true;
            }
        }
    }

    /// Mark the chain end-to-end proven (`chain_woven = true`) once BOTH directions are validated: we've seen the peer's probe (their TX / our RX proven, `their_probe_seen`) AND our own chain has advanced via an ACK at least once (`chain_advanced_by_ack`, our TX / their RX proven). On seal, kill the ceremony proof rebroadcast (`clutch_proof_resends_left = 0`) so the completed CLUTCH stops re-announcing, flip the status line from "weaving the chain" to "secured", and persist. Idempotent — safe to call from either the probe-receive path or the ACK path. The chain math itself is never touched here.
    pub(super) fn seal_chain_if_ready(&mut self, contact_idx: usize) {
        let Some(c) = self.contacts.get_mut(contact_idx) else {
            return;
        };
        if c.chain_woven {
            return;
        }
        if !(c.their_probe_seen && c.chain_advanced_by_ack) {
            // Not sealed yet. If OUR half is the missing one, our probe may simply have been lost — one best-effort frame, and losing it deadlocks the pair forever (each side ends up holding a different half). This runs on the EDGE of a proof arriving, never on a timer, and is bounded so an unreachable peer doesn't re-probe endlessly.
            if c.their_probe_seen
                && !c.chain_advanced_by_ack
                && c.probe_sent
                && c.probe_resends_left > 0
            {
                c.probe_resends_left -= 1;
                c.probe_sent = false;
                let left = c.probe_resends_left;
                crate::logf!(
                    "CHAIN-PROBE: their probe landed but ours was never acked — re-arming our probe ({} left)",
                    left
                );
                self.maybe_send_chain_probe(contact_idx);
            }
            return;
        }
        c.chain_woven = true;
        c.clutch_completed_at = Some(std::time::Instant::now()); // refresh the re-key cooldown thru the weave (armed at completion; this extends it)
        c.clutch_proof_resends_left = 0;
        // §4.2 owner backfill: a weave sealed HERE makes this device the friendship's chain holder — stamp the claim if none exists (pre-§4.2 ceremonies never claimed), so siblings' rosters learn a REAL owner device and their status lines can name where to send from instead of guessing.
        if !c.is_sibling && c.ceremony_owner.is_none() {
            if let Some(our_device) = self.device_keypair.as_ref().map(|kp| *kp.public.as_bytes()) {
                let c = &mut self.contacts[contact_idx];
                c.ceremony_owner = Some(our_device);
                c.roster_updated = vsf::eagle_time_oscillations();
            }
        }
        let Some(c) = self.contacts.get_mut(contact_idx) else {
            return;
        };
        crate::log(
            "CHAIN-PROBE: chain woven — end-to-end verified, ceremony rebroadcast cancelled",
        );
        // A fresh weave re-opens the blind conversation with this friend: re-probe for a deposit (reset side) and allow a fresh put (their reset wiped nothing of ours, but a re-key on OUR side after []n starts from scratch).
        c.blind_probe_missed = false;
        c.blind_in_flight = None;
        // Kick off friend-history recovery on the woven-chain EDGE (this fn fires exactly once per seal; vault loads latch chain_woven without passing here, so restarts resume via the persisted cursor instead of re-kicking). Always request the head page — if we already hold the history, merging dedups and the early-stop rule completes after one page. Siblings are excluded: friend-history recovery resolves "the other participant ≠ our seed", which is ambiguous on a sibling chain — fleet history sync is its own later phase.
        let is_sibling = c.is_sibling;
        if !is_sibling {
            if let Some(conv) = self.conv_mut_of(contact_idx) {
                let was_complete_before = conv
                    .history_recovery
                    .as_ref()
                    .map(|r| r.complete)
                    .unwrap_or(false);
                conv.history_recovery = Some(crate::types::HistoryRecovery {
                    oldest_recovered_osc: i64::MAX,
                    complete: false,
                    in_flight: None,
                    next_request_osc: 0,
                    urgent: true, // head page jumps the trickle interval — conversation usable ASAP
                    was_complete_before,
                    decrypt_fail_streak: 0,
                    expire_streak: 0,
                    pending_alert: Vec::new(),
                    parked_key_fp: None,
                });
                crate::log("HISTORY: recovery kicked off (head page next tick)");
            }
        }
        if let Some(storage) = self.storage.as_ref() {
            if let Err(e) =
                crate::storage::contacts::save_contact(&self.contacts[contact_idx], storage)
            {
                crate::logf!("CHAIN-PROBE: failed to persist woven contact: {}", e);
            }
        }
        // §4.2: the seal is the moment `woven` becomes true in OUR roster entry — push it so parked siblings flip from "weaving on <device>…" to "secured on <device>". Bump the LWW clock so the woven entry actually wins the merge.
        if !is_sibling {
            if let Some(c) = self.contacts.get_mut(contact_idx) {
                c.roster_updated = vsf::eagle_time_oscillations();
            }
            self.spawn_roster_push();
        }
        // Last, past every contact borrow: flush anything the user typed while the chain was missing (a re-key in flight). Those rows were HELD, not withdrawn, so they go out now with their ORIGINAL timestamps — the row identity stays one fleet-wide and the friend dedups a resend.
        self.resend_held_messages(contact_idx);
    }
}

/// The woven rows of one braid step, for the log: each woven eagle time beside the first 4 bytes of BLAKE3 over its strand.
/// Both sides print it for the same frame, so a lane that diverges names the row whose strand resolved differently; never a strand, a key or any content.
pub(super) fn weave_fingerprints(times: &[i64], strands: &[Vec<u8>]) -> String {
    if times.is_empty() {
        return "nothing (anchor)".to_string();
    }
    let mut sorted = times.to_vec();
    sorted.sort_unstable();
    let parts: Vec<String> = sorted.iter().zip(strands.iter()).map(|(t, s)| format!("{} #{}", t, hex::encode(&blake3::hash(s).as_bytes()[..4]))).collect();
    format!("[{}]", parts.join(", "))
}


/// How often a send that finds a group member with no address asks the friends' phonebooks for it.
const MEMBER_BOOK_ASK_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// Does any of these routes have nowhere to send but the relay (no address held for its member)?
fn any_route_without_address(routes: &[Route]) -> bool {
    routes.iter().any(|r| r.peer_addr == crate::network::status::RELAY_ADDR)
}

/// Is a phonebook ask for a member's address due: never asked, or the last ask `MEMBER_BOOK_ASK_EVERY` ago?
fn member_book_ask_due(last: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    last.is_none_or(|t| now.duration_since(t) >= MEMBER_BOOK_ASK_EVERY)
}

#[cfg(test)]
mod member_address_ask_tests {
    use super::*;

    fn route(addr: std::net::SocketAddr) -> Route {
        Route { peer_addr: addr, alt_addr: None, recipient_pubkey: [7; 32], relay_to: Vec::new(), party: None }
    }

    #[test]
    fn a_route_with_only_the_relay_sentinel_is_a_member_without_an_address() {
        let known: std::net::SocketAddr = "10.77.0.14:4383".parse().unwrap();
        assert!(!any_route_without_address(&[]), "no routes: nothing to ask for");
        assert!(!any_route_without_address(&[route(known)]));
        assert!(any_route_without_address(&[route(known), route(crate::network::status::RELAY_ADDR)]));
    }

    #[test]
    fn the_ask_goes_at_once_and_then_not_more_than_every_five_seconds() {
        let t0 = std::time::Instant::now();
        assert!(member_book_ask_due(None, t0), "the first ask is not held back");
        assert!(!member_book_ask_due(Some(t0), t0 + MEMBER_BOOK_ASK_EVERY - std::time::Duration::from_millis(1)));
        assert!(member_book_ask_due(Some(t0), t0 + MEMBER_BOOK_ASK_EVERY));
    }
}
