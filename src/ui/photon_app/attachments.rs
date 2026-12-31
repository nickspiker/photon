//! Attachments — send/fetch/save of attachment blobs, wire keys, and the install drain.

use super::*;

/// The send cap (typed attachments Phase 1): the picker still hands the bytes over whole, so RAM at pick time is the bound — 256 MB, up from the 25 MB one-frame limit the chunked wire no longer needs.
pub(super) const MAX_ATTACH: usize = crate::storage::MAX_ATTACH;

impl FetchAsk {
    /// Asks in a row that brought none of the blob, counting the last one once it has gone quiet: an ask that brought some of it starts the count again, and an armed fetch never asked counts nothing.
    fn fruitless_after(&self) -> u8 {
        match (self.asked, self.progressed) {
            (None, _) => self.fruitless,
            (Some(_), true) => 0,
            // WHY/PROOF: only the tick checks the count against MAX_TRIES, and re-asks from other paths (a user tap, a reconnect) can each add one before it does — a wrap would hand a hopeless fetch a fresh run of asks.
            (Some(_), false) => self.fruitless.saturating_add(1),
        }
    }
}

/// A RAW's temp copy for limbus (file-only reader): written into the runtime dir under the content hash, None for every other kind or on a write failure. The caller removes it once the decode has landed.
/// A temp copy of any picked/held image for the opsin viewer path (its readers want a path). opsin recognises the file by its bytes, so the extension is only for the human who sees the name in the viewer's title; it is the original's when there is one, else what the bytes' magic says. Lives in runtime_dir beside the RAW temp; the caller removes it after the render.
pub(super) fn view_temp_path(name: &str, hash: &[u8; 32], bytes: &[u8]) -> Option<std::path::PathBuf> {
    // The name's extension when it has one; images travel nameless now, so the bytes' own magic names the rest.
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let ext = if ext.is_empty() { crate::types::sniff_ext(bytes).to_string() } else { ext };
    let dir = crate::storage::runtime_dir();
    crate::log_err!(std::fs::create_dir_all(&dir), "the runtime dir for the attachment view temp");
    let path = dir.join(format!("attach-view-{}.{}", hex::encode(&hash[..8]), if ext.is_empty() { "bin" } else { ext.as_str() }));
    match std::fs::write(&path, bytes) {
        Ok(()) => Some(path),
        Err(e) => {
            crate::logf!("attach: view temp write failed: {}", e);
            None
        }
    }
}


/// Why a file was not read for sending: past the limit (the byte count the filesystem reported), or any other refusal.
pub(super) enum ReadRefused {
    Oversize(u64),
    Other(String),
}

/// Read a dropped or picked file for sending, the size checked BEFORE the read (security audit UPW-015): the length comes from the metadata and the read itself stops one byte past `limit`, so a huge file, a FIFO or a device node never fills RAM or holds the UI thread on a stream that does not end.
pub(super) fn read_for_send(path: &std::path::Path, limit: usize) -> Result<Vec<u8>, ReadRefused> {
    use std::io::Read;
    let meta = std::fs::metadata(path).map_err(|e| ReadRefused::Other(format!("metadata: {}", e)))?;
    if !meta.is_file() {
        return Err(ReadRefused::Other("not a regular file".to_string()));
    }
    // WHY/PROOF: the length is the filesystem's word on a file the user pointed at — read whole first, a file past the limit was already in RAM when the limit refused it.
    if meta.len() > limit as u64 {
        return Err(ReadRefused::Oversize(meta.len()));
    }
    let mut bytes = Vec::new();
    // The read is cut one byte past the limit so a file that grew between the metadata and the read is refused whole, never sent half.
    std::fs::File::open(path)
        .and_then(|f| f.take(limit as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| ReadRefused::Other(format!("read: {}", e)))?;
    if bytes.len() > limit {
        return Err(ReadRefused::Oversize(bytes.len() as u64));
    }
    Ok(bytes)
}

pub(super) fn raw_temp_path(kind: crate::types::AttachKind, hash: &[u8; 32], bytes: &[u8]) -> Option<std::path::PathBuf> {
    if kind != crate::types::AttachKind::RawImage {
        return None;
    }
    let dir = crate::storage::runtime_dir();
    crate::log_err!(std::fs::create_dir_all(&dir), "the runtime dir for the RAW temp");
    let path = dir.join(format!("attach-raw-{}.tmp", hex::encode(&hash[..8])));
    match std::fs::write(&path, bytes) {
        Ok(()) => Some(path),
        Err(e) => {
            crate::logf!("attach: RAW temp write failed: {}", e);
            None
        }
    }
}

impl PhotonApp {
    /// The paperclip pressed: Android raises the any-file picker request the Choreographer poll drains into Kotlin; desktop has no picker dependency, so it says where to drop the file.
    pub(super) fn compose_attach_click(&mut self) {
        if !matches!(self.state, AppState::Conversation) {
            return;
        }
        #[cfg(target_os = "android")]
        {
            self.pending_attach_picker = true;
            crate::log("attach: picker requested");
        }
        #[cfg(not(target_os = "android"))]
        {
            self.core.say(tr(Msg::AttachDropHint).into_owned());
        }
        self.core.mark_dirty();
    }

}

impl super::app_core::Core {
    /// Send a dropped/picked file as an attachment (path entry — desktop drop). Reads and forwards to [`Self::send_attachment_from_bytes`].
    pub(super) fn send_attachment_from_path(&mut self, conv: crate::types::ConversationId, path: &str) {
        let bytes = match read_for_send(std::path::Path::new(path), MAX_ATTACH) {
            Ok(b) => b,
            Err(ReadRefused::Oversize(n)) => {
                self.say(tr(Msg::AttachmentLimit).into_owned());
                crate::logf!("attach: rejected before the read ({} bytes)", n);
                return;
            }
            Err(ReadRefused::Other(e)) => {
                crate::logf!("attach: read failed: {}", e);
                return;
            }
        };
        let name = std::path::Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_string());
        self.send_attachment_from_bytes(conv, name, bytes);
    }

    /// Byte entry (Android picker + desktop drop converge here). Every file — images included — sends BYTE-EXACT: no re-encode exists in this codebase (house doctrine; the JPEG resample overlay was excised 2026-08-20, the attachments rework is parked).
    /// Any conversation at any size (docs/conversations.md): the prepared send re-resolves the conversation, never a contact index.
    pub(super) fn send_attachment_from_bytes(&mut self, conv: crate::types::ConversationId, name: String, bytes: Vec<u8>) {
        // A Markdown file is held back for its sender's answer (viewer.rs drain_tuhinga_ask): the tuhinga it reads into, or the file as it is. One question at a time; a second file meanwhile goes as it is.
        if super::tuhinga::is_markdown(&name) && !bytes.is_empty() && bytes.len() <= super::tuhinga::ASK_MAX_BYTES && self.tuhinga_ask.is_none() && std::str::from_utf8(&bytes).is_ok() {
            self.tuhinga_ask = Some((conv, name, bytes));
            self.mark_dirty();
            return;
        }
        self.send_attachment_exact(conv, name, bytes);
    }

    /// Send these bytes as they are: the one road every attachment takes, a tuhinga made from a Markdown file included.
    pub(super) fn send_attachment_exact(&mut self, conv: crate::types::ConversationId, name: String, bytes: Vec<u8>) {
        if bytes.is_empty() || bytes.len() > MAX_ATTACH {
            self.say(tr(Msg::AttachmentLimit).into_owned());
            crate::logf!("attach: rejected ({} bytes)", bytes.len());
            return;
        }
        // PREPARE OFF-THREAD (typed attachments 2026-09-10): the kind sniff is cheap, but an image's decode for the previews is hundreds of ms on a phone photo and the AV1 encode more — the worker hands back the typed extras and the drain sends the row (re-resolving the contact by handle, the index may have moved). A RAW gets a temp copy for limbus (file-only reader), minted in the worker and removed by the drain.
        let Some(seed) = self.messenger_root() else {
            return;
        };
        let tx = self.attach_prepared_tx.clone();
        queue_job(&self.attach_job_tx, move || {
            let kind = crate::types::sniff(&bytes, &name);
            let hash = *blake3::hash(&bytes).as_bytes();
            let raw_tmp = raw_temp_path(kind, &hash, &bytes);
            let p = crate::ui::attach_preview::prepare(&bytes, &name, raw_tmp.as_deref());
            // Sealed to disk HERE, not in the drain: the row and the push need only the manifest.
            // WRAPPED (storage/wrapped.rs, 2026-10-17): the original rests and travels inside its own VSF document, named by the document's header hb — from v146 the row's identity too. A wrap that fails stores the raw form, named by its raw hash.
            let (wrap, manifest) = match crate::storage::blob_store_wrapped(&seed, &bytes, None) {
                Ok((hb, m)) => (Some(hb), m),
                Err(e) => {
                    crate::logf!("attach: wrap failed ({}) — storing the raw original", e);
                    match crate::storage::blob_store_any(&seed, &hash, &bytes) {
                        Ok(m) => (None, m),
                        Err(e) => {
                            crate::logf!("attach: blob store failed: {}", e);
                            if let Some(t) = raw_tmp.as_ref() {
                                if let Err(e) = std::fs::remove_file(t) {
                                    if e.kind() != std::io::ErrorKind::NotFound {
                                        crate::logf!("attach: RAW temp removal failed: {}", e);
                                    }
                                }
                            }
                            return;
                        }
                    }
                }
            };
            // THE HEAD (flag day 2026-10-07): name, kind, dims, the micro thumb and the preview, wrapped as one small VSF blob and sealed here too — the row on the chain is the original's hash and this head's hash, nothing else.
            let head = crate::types::AttachHead { name: name.clone(), kind: p.meta.kind, dims: p.meta.dims, micro: p.preview.clone(), preview: p.blob.clone() };
            let head_hash = head.encode().and_then(|hb| {
                let hh = *blake3::hash(&hb).as_bytes();
                match crate::storage::blob_store(&seed, &hh, &hb) {
                    Ok(()) => Some(hh),
                    Err(e) => {
                        crate::logf!("attach: head store failed: {} — sending without a head", e);
                        None
                    }
                }
            });
            crate::log_err!(tx.send(super::AttachPrepared { conv, name, bytes, meta: p.meta, preview: p.preview, blob: p.blob, raw_tmp, hash, manifest, head: head_hash, wrap }), "the prepared attachment to the UI thread");
        });
    }
}

impl PhotonApp {

    /// Drain prepared picks: stage the typed extras for the row and send (attach_send_now).
    pub(super) fn drain_attach_prepared(&mut self) {
        self.drain_tuhinga_ask();
        while let Ok(p) = self.core.attach_prepared_rx.try_recv() {
            if self.core.conv_by_id(p.conv).is_none() {
                crate::log("attach: prepared pick's conversation is gone — dropped");
                continue;
            }
            if let Some(t) = p.raw_tmp.as_ref() {
                if let Err(e) = std::fs::remove_file(t) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        crate::logf!("attach: RAW temp removal failed: {}", e);
                    }
                }
            }
            crate::logf!(
                "attach: prepared {} — kind {}{}, micro {} bytes, preview blob {}",
                crate::deglyph_for_log(&p.name),
                format!("{:?}", p.meta.kind),
                p.meta.dims.map_or(String::new(), |(w, h)| format!(", {w}×{h}")),
                p.preview.len(),
                p.blob.as_ref().map_or("none".to_string(), |b| format!("{} bytes", b.len()))
            );
            // A headed send needs no separate preview blob: the preview's bytes live inside the head. Only a head that failed to store falls back to the pre-flag-day shape (preview blob + inline extras).
            let mut meta = p.meta;
            if p.head.is_none() {
                if let (Some(blob), Some(ph), Some(seed)) = (p.blob.as_ref(), meta.preview_hash, self.core.messenger_root()) {
                    if let Err(e) = crate::storage::blob_store(&seed, &ph, blob) {
                        crate::logf!("attach: preview blob store failed: {}", e);
                        meta.preview_hash = None;
                    }
                }
            }
            self.attach_send_now(p.conv, p.name, p.bytes, meta, p.preview, p.hash, p.manifest, p.head, p.wrap);
        }
    }

    /// The actual send: cap 25MB, blob sealed to disk, the row = an ATTACHMENT_PREFIX content string riding the ordinary chain send (bubble, ACK, fleet sync, tombstones all inherited), then the blob itself pushed over PT.
    pub(super) fn attach_send_now(&mut self, conv: crate::types::ConversationId, name: String, bytes: Vec<u8>, meta: crate::types::AttachMeta, preview: Vec<u8>, hash: [u8; 32], manifest: Option<crate::storage::BlobManifest>, head: Option<[u8; 32]>, wrap: Option<[u8; 32]>) {
        // Images and music travel NAMELESS (Nick: "the user typed nothing. just an image" / "no name, just the waveform") — a filename is metadata nobody chose to send; the receiver derives extensions from the bytes' own magic.
        let wire_name = if meta.kind.is_image() || meta.kind == crate::types::AttachKind::Audio { "" } else { name.as_str() };
        // THE v146 FORM: a wrapped original's hb is the row's identity (`fh`) and its address (`fw`) alike; a wrap that failed leaves the raw hash in `fh` and no `fw`, the raw form.
        let id = wrap.unwrap_or(hash);
        // HEADED (flag day 2026-10-07): the chain row is two pointers; THIS device's row is hydrated at once from what it just built (runtime fields the writers never carry for a headed row), so the sender sees its picture and name without reading the head back.
        let (file, meta) = match head {
            Some(hh) => (
                crate::types::AttachRef::pointer(id, bytes.len() as u64, crate::types::AttachRole::File, hh),
                crate::types::AttachMeta { preview_hash: meta.preview_hash.map(|_| hh), ..meta },
            ),
            None => (crate::types::AttachRef::file(id, wire_name, bytes.len() as u64), meta),
        };
        // `fw` stays written: it is what marks the original as wrapped (row_control.rs, `AttachRef::addr`).
        let file = crate::types::AttachRef { wrap, ..file };
        // The row: ordinary chain send (or fleet-forward on a chainless device) — everything downstream treats it as a normal message. Its typed extras are STAGED so the minted row carries them before the transmit reads it.
        self.core.attach_stage = Some((meta, preview, file));
        if !self.core.send_in_conversation(conv, "", None) {
            self.core.attach_stage = None;
            crate::log("attach: row send failed (no chain, no fleet) — attachment stays local");
        }
        if head.is_some() {
            if let Some(view) = self.core.conv_by_id_mut(conv) {
                if let Some(m) = view.messages.iter_mut().rev().find(|m| m.is_outgoing && m.file.as_ref().is_some_and(|f| f.hash == id)) {
                    m.head_name = name.clone();
                }
            }
        }
        // WHO GETS THE PUSH: a pair's friend under the pair's own token; in a roster conversation every friend standing in it, under the conversation's token (its history key seals the blob, so any member opens it). A member we never friended has no address here and fetches by attach_req.
        let targets: Vec<(usize, Option<[u8; 32]>)> = match self.core.roster_id_of(conv) {
            Some(gid) => {
                let token = self.core.conversation_token_of(conv);
                let standing = self.core.molecule_rosters.iter().find(|(g, _)| *g == gid).map(|(_, r)| r.standing()).unwrap_or_default();
                (0..self.core.contacts.len()).filter(|&ci| !self.core.contacts[ci].is_sibling && standing.contains(&self.core.contacts[ci].handle_hash)).map(|ci| (ci, token)).collect()
            }
            None => self.core.pair_contact_of(conv).map(|ci| (ci, None)).into_iter().collect(),
        };
        // The original goes out under its address: the WRAPPER under its hb when it was stored wrapped (`manifest` is then the wrapper's chunks), which the friend verifies and keeps as is.
        let original = id;
        for (ci, token) in targets {
            // The head (or, unheaded, the preview blob) first — small, the name and the picture the friend sees before the file lands — then the original: one frame for a small file, manifest + chunks for a large one.
            match head {
                Some(hh) => self.core.send_attach_blob(ci, &hh, token),
                None => {
                    if let Some(ph) = meta.preview_hash {
                        self.core.send_attach_blob(ci, &ph, token);
                    }
                }
            }
            match manifest.clone() {
                Some(m) => self.core.send_attach_chunks(ci, &original, m, token),
                None => self.core.send_attach_blob(ci, &original, token),
            }
        }
        self.msg_wrap = None;
        self.core.mark_dirty();
        crate::logf!(
            "attach: sent {} ({} bytes)",
            crate::deglyph_for_log(&name),
            bytes.len()
        );
    }

}

impl super::app_core::Core {
    /// The wire seal key for an attachment exchanged with `device`: fleet key when the device is one of OUR siblings, else the conversation's friendship history key. (Blob files at rest use a separate local-only key.)
    pub(super) fn attach_wire_key(&self, device: &[u8; 32], token: &[u8; 32]) -> Option<[u8; 32]> {
        let is_sib = self
            .contacts
            .iter()
            .any(|c| c.is_sibling && c.device_key() == Some(*device));
        if is_sib {
            return self.fleet_key_cached();
        }
        self.friendship_chains
            .iter()
            .find(|(_, ch)| ch.conversation_token == *token)
            .and_then(|(_, ch)| ch.history_key().copied())
    }

    /// WHY `attach_wire_key` has no key for this sender and token, in words (2026-11-01, Nick's Pixel after a launch: 1076 of Emma's desktop's chunks "dropped — no wire key", re-asked every launch, with no hint which side of the lookup missed).
    pub(super) fn attach_key_miss(&self, device: &[u8; 32], token: &[u8; 32]) -> String {
        if self.contacts.iter().any(|c| c.is_sibling && c.device_key() == Some(*device)) {
            return format!("device {} is our own, but the fleet key is not loaded", crate::fp(device));
        }
        if self.friendship_chains.iter().any(|(_, ch)| ch.conversation_token == *token) {
            return format!("device {}: the chain for token {} is here but holds no history key yet", crate::fp(device), crate::fp(token));
        }
        let owner = self.contacts.iter().find(|c| !c.is_sibling && c.knows_device(device));
        let Some(owner) = owner else {
            return format!("device {} belongs to no contact, and no chain carries token {}", crate::fp(device), crate::fp(token));
        };
        let theirs = owner.friendship_id.and_then(|fid| self.friendship_chains.iter().find(|(id, _)| *id == fid)).map(|(_, ch)| (ch.conversation_token, ch.history_key().is_some()));
        match theirs {
            Some((t, keyed)) => format!("device {} of contact {}: no chain carries token {} — the contact's chain carries token {} ({}), so the ask named another conversation (a group's, or a token derived from members)", crate::fp(device), crate::fp(&owner.handle_proof), crate::fp(token), crate::fp(&t), if keyed { "keyed" } else { "keyless" }),
            None => format!("device {} of contact {}: we hold NO chain with this contact (friendship_id {}), so nothing it seals can be opened here", crate::fp(device), crate::fp(&owner.handle_proof), if owner.friendship_id.is_some() { "set, chains missing" } else { "unset" }),
        }
    }

    /// Say why a piece was dropped, once per sender and token: the same miss repeats for every chunk of every blob (1076 identical lines in one launch), and its first line is the whole story.
    pub(super) fn say_key_miss_once(&self, what: &str, device: &[u8; 32], token: &[u8; 32]) {
        static SAID: std::sync::Mutex<Vec<([u8; 32], [u8; 32])>> = std::sync::Mutex::new(Vec::new());
        let mut said = SAID.lock().unwrap();
        if said.contains(&(*device, *token)) {
            return;
        }
        said.push((*device, *token));
        crate::logf!("ATTACH: {} dropped — no key to open it: {} (said once per device and token)", what, self.attach_key_miss(device, token));
    }

    /// Seal + push the blob for `content_hash` to contact `ci`'s device over PT (skips self/sibling contacts — they fetch lazily).
    /// The load, the seal and the dispatch run on the attach worker: the UI thread makes no vault call (2026-09-18 ANR).
    /// `token` names the conversation the blob belongs to when it is not the pair's own (a roster conversation's push to one of its members).
    pub(super) fn send_attach_blob(&mut self, ci: usize, content_hash: &[u8; 32], token: Option<[u8; 32]>) {
        // On the alias alone a friend gets no push from us (its devices take no frame from us yet); a sibling fetches lazily as ever.
        if self.alias_alone() {
            return;
        }
        let token_for = token;
        let Some(seed) = self.messenger_root() else {
            return;
        };
        let (device, addr_pair, relay_to, token) = {
            let Some(c) = self.contacts.get(ci) else {
                return;
            };
            // Nobody to push a blob to: our own notes have zero remote participants, and a sibling is our own fleet (it reads the blob from the fleet store, not from us).
            if self
                .our_party_id(c)
                .is_none_or(|us| c.remote_count(&us) == 0)
                || c.is_sibling
            {
                return;
            }
            let Some(token) = token_for.or_else(|| {
                self.friendship_chains
                    .iter()
                    .find(|(id, _)| Some(*id) == c.friendship_id)
                    .map(|(_, ch)| ch.conversation_token)
            }) else {
                crate::log("attach: no chains yet — blob waits for attach_req");
                return;
            };
            let relay_to = relay_unless_direct_trusted(&c, crate::network::udp::get_local_ip());
            let Some(recipient_key) = c.device_key() else {
                return; // nowhere to send a blob without a known device
            };
            (recipient_key, c.race_addrs_for(&recipient_key), relay_to, token)
        };
        let Some((peer_addr, alt_addr)) = addr_pair else {
            return;
        };
        let Some(wire_key) = self.attach_wire_key(&device, &token) else {
            crate::log("attach: no wire key (history key not derived yet)");
            return;
        };
        let (Some(kp), Some(checker)) =
            (self.device_keypair.as_ref(), self.status_checker.as_ref())
        else {
            return;
        };
        let (kp_pub, kp_sec) = (*kp.public.as_bytes(), *kp.secret.as_bytes());
        let dispatch = checker.history_dispatch();
        let content_hash = *content_hash;
        queue_job(&self.attach_job_tx, move || {
            // The bytes STORED under the name, a wrapper as the wrapper: the friend checks them against this name, and an unwrapped original would never bind to a wrapper's hb.
            let Some(plain) = crate::storage::blob_load_wire(&seed, &content_hash) else {
                crate::log("attach: blob missing locally — nothing to push");
                return;
            };
            let Ok(sealed) = kete::encrypt_bytes(&plain, &wire_key) else {
                return;
            };
            match crate::network::fgtw::protocol::build_attach_blob_vsf(&token, &content_hash, sealed, &kp_pub, &kp_sec) {
                Ok(vsf_bytes) => {
                    crate::log_err!(dispatch.send(crate::network::status::HistorySendRequest {
                        peer_addr,
                        alt_addr,
                        recipient_pubkey: device,
                        vsf_bytes,
                        relay_to,
                        tag: Some(content_hash), // the bar for THIS blob reads its transfer by this tag (the row's address)
                    }), "the attachment blob to the network dispatch");
                    crate::log("attach: blob dispatched over PT");
                }
                Err(e) => crate::logf!("attach: blob frame build failed: {}", e),
            }
        });
    }

    /// Push a CHUNKED blob to the friend: the sealed manifest, then every chunk, each its own PT frame — sealed and dispatched from the worker (256 seals of 256 KB do not belong on the render thread).
    pub(super) fn send_attach_chunks(&mut self, ci: usize, content_hash: &[u8; 32], m: crate::storage::BlobManifest, token: Option<[u8; 32]>) {
        // As send_attach_blob: nothing to a friend from the alias alone.
        if self.alias_alone() {
            return;
        }
        let token_for = token;
        let (device, addr_pair, relay_to, token) = {
            let Some(c) = self.contacts.get(ci) else {
                return;
            };
            if self.our_party_id(c).is_none_or(|us| c.remote_count(&us) == 0) || c.is_sibling {
                return;
            }
            let Some(token) = token_for.or_else(|| {
                self.friendship_chains
                    .iter()
                    .find(|(id, _)| Some(*id) == c.friendship_id)
                    .map(|(_, ch)| ch.conversation_token)
            }) else {
                crate::log("attach: no chains yet — chunks wait for attach_req");
                return;
            };
            let relay_to = relay_unless_direct_trusted(&c, crate::network::udp::get_local_ip());
            let Some(recipient_key) = c.device_key() else {
                return;
            };
            (recipient_key, c.race_addrs_for(&recipient_key), relay_to, token)
        };
        let Some((peer_addr, alt_addr)) = addr_pair else {
            return;
        };
        let Some(wire_key) = self.attach_wire_key(&device, &token) else {
            crate::log("attach: no wire key (history key not derived yet)");
            return;
        };
        let (Some(kp), Some(checker)) = (self.device_keypair.as_ref(), self.status_checker.as_ref()) else {
            return;
        };
        let (kp_pub, kp_sec) = (*kp.public.as_bytes(), *kp.secret.as_bytes());
        let dispatch = checker.history_dispatch();
        let content_hash = *content_hash;
        self.attach_send_total.insert(content_hash, m.chunks.len() as u32);
        queue_job(&self.attach_job_tx, move || {
            // Only the CHUNKS carry the blob's tag: the bar counts them against the chunk total, and the manifest is not one of them.
            let send = |vsf_bytes: Vec<u8>, tag: Option<[u8; 32]>| {
                crate::log_err!(dispatch.send(crate::network::status::HistorySendRequest {
                    peer_addr,
                    alt_addr,
                    recipient_pubkey: device,
                    vsf_bytes,
                    relay_to: relay_to.clone(),
                    tag,
                }), "an attachment chunk to the network dispatch");
            };
            match kete::encrypt_bytes(&m.to_bytes(), &wire_key).and_then(|sealed| {
                crate::network::fgtw::protocol::build_attach_manifest_vsf(&token, &content_hash, sealed, &kp_pub, &kp_sec)
            }) {
                Ok(v) => send(v, None),
                Err(e) => {
                    crate::logf!("attach: manifest frame build failed: {}", e);
                    return;
                }
            }
            let mut sent = 0usize;
            for (i, h) in m.chunks.iter().enumerate() {
                let Some(plain) = crate::storage::blob_chunk_load(h) else {
                    crate::logf!("attach: chunk {} missing locally — skipped", i);
                    continue;
                };
                match kete::encrypt_bytes(&plain, &wire_key).and_then(|sealed| {
                    crate::network::fgtw::protocol::build_attach_chunk_vsf(&token, &content_hash, i as u32, sealed, &kp_pub, &kp_sec)
                }) {
                    Ok(v) => {
                        send(v, Some(content_hash));
                        sent += 1;
                    }
                    Err(e) => crate::logf!("attach: chunk {} frame build failed: {}", i, e),
                }
            }
            crate::logf!("attach: manifest + {} of {} chunk(s) dispatched over PT", sent, m.chunks.len());
        });
    }

    /// Ask for a missing blob: attach_req to the conversation's friend device AND every online sibling — whoever holds it answers with an attach_blob (or, for a chunked blob, the manifest + chunks; a held manifest turns the ask into a RESUME carrying the want bitmap of the chunks still missing).
    /// Fetch a blob a row in ANY conversation names — the conversation-keyed door the row actions use (docs/conversations.md). A roster-backed conversation asks its members' devices and ours the way a pair asks its friend's.
    pub(super) fn attach_fetch_in(&mut self, id: crate::types::ConversationId, content_hash: &[u8; 32]) {
        match self.pair_contact_of(id) {
            Some(ci) => self.attach_fetch(ci, content_hash),
            None => self.attach_fetch_conversation(id, content_hash),
        }
    }

    pub(super) fn attach_fetch(&mut self, sci: usize, content_hash: &[u8; 32]) {
        if let Some(id) = self.contacts.get(sci).and_then(|c| self.our_party_id(c).map(|us| c.conversation(&us).id())) {
            self.attach_fetch_conversation(id, content_hash);
        }
    }

    /// Fetch a blob a row of conversation `id` names, from the conversation's other members' devices and our own siblings — one device per ask, ranked, rotating on each re-ask. Any conversation at any size (docs/conversations.md).
    pub(super) fn attach_fetch_conversation(&mut self, id: crate::types::ConversationId, content_hash: &[u8; 32]) {
        // Automatic paths gate on recording_wanted before calling, so reaching here is a deliberate fetch.
        self.space_unevict(content_hash);
        // A STREAMING DEVICE IS NEVER ABANDONED (Emma 2026-10-21: 432 re-asks in eight minutes, two devices streaming the same blobs): an ask whose device is not quiet and has answered since stands, so a tap or a second caller waits on it instead of asking another device to stream the same blob alongside.
        // An ask with no answer yet does not block a deliberate fetch: with no timer to end a silence, a tap is the edge that moves it on.
        let streaming = |f: &&FetchAsk| f.asked.is_some_and(|d| self.attach_heard.get(&d).is_some_and(|h| *h > f.at));
        if let Some(dev) = self.attach_fetch_inflight.get(content_hash).filter(|f| !self.fetch_quiet(f)).filter(streaming).and_then(|f| f.asked) {
            crate::logf!("attach: {}… already asked of device {}, which is not quiet — waiting on it", hex::encode(&content_hash[..4]), crate::fp(&dev));
            return;
        }
        // The conversation's own wire token (stored with its keys). Sibling exchanges seal under the FLEET key regardless of token, so for a conversation with nobody else in it the token only ever reaches sibling responders, where it is a plain discriminator.
        let Some(token) = self.conversation_token_of(id) else {
            return;
        };
        // The other members: a friend's devices are asked as in a pair; a member we never friended is asked too, by the roster (below).
        let members: Vec<[u8; 32]> = self.conv_by_id(id).map(|v| v.participants().to_vec()).unwrap_or_default();
        let (Some(kp), Some(checker)) =
            (self.device_keypair.as_ref(), self.status_checker.as_ref())
        else {
            return;
        };
        // THE ASK names the blob by the address the caller passes (`AttachRef::addr`: a wrapper's hb, or a raw-form row's raw hash), the name every holder stores and serves it under.
        let round = self.attach_fetch_inflight.get(content_hash).map_or(0, |f| f.tries);
        let ask = *content_hash;
        // ONE DEVICE PER ASK (field 2026-09-17, Nick: "re-uploads/replications of pigeons"): the request used to fan out to the friend's every device AND all our siblings at once, and every holder answered with the whole blob — a 142 MB pigeon served in full by three devices, ~300 KB pigeons landing nine times each. Now the candidates are ranked — the friend's devices with a proven direct path first, then the friend's other online devices, then our online siblings, then the rest — one is asked, and each re-ask (attach_fetch_retry_tick, once the asked device goes quiet) moves to the next.
        let tries = round;
        let mut targets: Vec<(
            u8,
            std::net::SocketAddr,
            Option<std::net::SocketAddr>,
            [u8; 32],
            Vec<[u8; 32]>,
        )> = Vec::new();
        // A PULL (holdings.rs, removal safety): the leaving device holds the only copy and asked us to take it — it outranks everyone; every other rank sits one lower.
        let prefer = self.attach_fetch_prefer.get(content_hash).copied();
        let ranked = |k: [u8; 32], rank: u8| if prefer == Some(k) { 0 } else { rank + 1 };
        let alias_alone = self.alias_alone();
        for c in &self.contacts {
            // On the alias alone a friend is never asked (its devices take no frame from us yet): only our siblings are.
            let is_friend = !alias_alone && !c.is_sibling && members.contains(&c.handle_hash);
            let is_target = c.is_sibling || is_friend;
            if !is_target {
                continue;
            }
            // A fleet member that is not a Photon (ferros's identity service, baf3dec7) holds none of our files: asking it spent a round on every fetch (the owner's MacBook, 2026-11-24).
            if c.is_sibling && self.sibling_awaits_list(c) {
                continue;
            }
            let primary = c.device_key();
            // The pinned device at ITS OWN addresses (race_addrs_for): the contact's pair can belong to another of their devices, which then answered an ask meant for this one.
            if let Some((a, alt)) = primary.and_then(|k| c.race_addrs_for(&k)) {
                let relay = relay_unless_direct_trusted(&c, crate::network::udp::get_local_ip());
                if let Some(k) = primary {
                    // The pinned DEVICE's own verdict, not the person's (an offline phone ranked as live because its owner's desktop was up, and took the ask).
                    let up = self.device_online(&k).unwrap_or(c.is_online);
                    let proven = c.validated_path.is_some_and(|(v, _)| v.ip().to_canonical() == a.ip().to_canonical() && v.port() == a.port());
                    let rank = match (is_friend, up, proven) {
                        (true, true, true) => 0,
                        (true, true, false) => 1,
                        (false, true, _) => 2,
                        (true, false, _) => 3,
                        (false, false, _) => 4,
                    };
                    targets.push((ranked(k, rank), a, alt, k, relay));
                }
            }
            // EVERY DEVICE OF THE FRIEND (field 2026-10-07, Jeff's PDF): the contact row carries ONE device's addresses — the one in their hand — so a file whose only copy sits on the sender's OTHER device (the desktop it was sent from) was never asked for; every retry went to the same phone. Each other known device of the friend joins the list at its own address with its own relay leg; the retry tick still asks ONE device per round, rotating, so this widens the reach without fanning out.
            if is_friend {
                for ep in &c.device_endpoints {
                    if Some(ep.pubkey) == primary || c.refused_devices.contains(&ep.pubkey) {
                        continue;
                    }
                    let Some(addr) = ep.lan().or(ep.public()) else { continue };
                    let alt = if ep.lan().is_some() { ep.public() } else { None };
                    targets.push((ranked(ep.pubkey, if ep.online { 1 } else { 3 }), addr, alt, ep.pubkey, vec![ep.pubkey]));
                }
            }
        }
        // STRANGERS IN THE ROOM (Nick 2026-10-26: "we know who's in it"): a standing member we never friended is asked like a friend — their devices from the roster's fold (member_devices), their addresses from the phonebook (device_addresses), the relay alone when none is known. They rank with a friend's offline devices: after the friends' live paths and our own siblings, before nobody.
        let us = self.own_party_id();
        let strangers: Vec<[u8; 32]> = members.iter().copied().filter(|p| !alias_alone && Some(*p) != us && !self.contacts.iter().any(|c| !c.is_sibling && c.handle_hash == *p)).collect();
        for party in &strangers {
            for dev in super::molecules::member_devices(&self.contacts, &self.molecule_peers, party) {
                let addrs = self.device_addresses(&dev);
                let (addr, alt) = (addrs.first().copied().unwrap_or(crate::network::status::RELAY_ADDR), addrs.get(1).copied());
                targets.push((ranked(dev, 3), addr, alt, dev, vec![dev]));
            }
        }
        targets.sort_by_key(|t| t.0);
        // Whether any device had an address before the key and era checks below: a list those checks empty waits for a key, not an address.
        let had_address = !targets.is_empty();
        // Passed over until the next address edge: devices the transport could not reach, and devices that said they hold none of this blob. With nobody left the fetch waits for that edge below, rather than spending its asks.
        targets.retain(|t| !self.attach_unreachable.contains(&t.3) && !self.attach_declined.contains(&(*content_hash, t.3)));
        // ASK ONLY WHOM WE CAN OPEN (2026-11-01, Nick's Pixel: every launch asked Emma's desktop for ~200 files and dropped all 1076 chunks it sent, holding no key for that token): a device whose answer `attach_wire_key` cannot open is never asked — the same lookup the receive side runs, so an ask and its answer agree. Why one was passed over is said once per device and token.
        // …AND WHOSE ERA IS OURS (2026-11-01, Nick's Pixel: it held a friendship at era 0 while the friend and Nick's own devices were on era 2 — a key exists, it is just the wrong one, and 103 chunks failed to open): a device that last advertised another era index for this conversation seals under another key.
        // The era is told by its TAG, the key it derives from, as the presence edge tells it (status.rs): the index is a counter each side keeps, and a friend on our very era under another index was passed over, the one device holding the owner's beam (2026-11-24).
        let chain_era = self.friendship_chains.iter().find(|(_, ch)| ch.conversation_token == token).and_then(|(fid, ch)| ch.era_tag().map(|t| (*fid, t)));
        let mut unopenable = Vec::new();
        let mut other_era = Vec::new();
        targets.retain(|t| {
            let era_differs = chain_era.is_some_and(|(fid, ours)| self.peer_era_seen.get(&(fid, t.3)).is_some_and(|(_, tag)| *tag != ours));
            if era_differs {
                other_era.push(t.3);
                return false;
            }
            let ok = self.attach_wire_key(&t.3, &token).is_some();
            if !ok {
                unopenable.push(t.3);
            }
            ok
        });
        for dev in unopenable {
            self.say_key_miss_once("an ask to this device", &dev, &token);
        }
        for dev in other_era {
            static SAID: std::sync::Mutex<Vec<([u8; 32], [u8; 32])>> = std::sync::Mutex::new(Vec::new());
            let mut said = SAID.lock().unwrap();
            if !said.contains(&(dev, token)) {
                said.push((dev, token));
                crate::logf!("attach: device {} is on another era of conversation {} than we are — not asked, its seal would not open here (said once)", crate::fp(&dev), crate::fp(&token));
            }
        }
        // A parked sibling cannot answer: asking it burns one of MAX_TRIES rounds and a relay leg into a closed pipe (Emma 2026-10-21: 72 asks at two old phones that never came online).
        // It stays a candidate only when nobody else is left, so a fetch is never dropped for want of a live device.
        let parked: Vec<[u8; 32]> = self.contacts.iter().filter(|c| c.sibling_parked()).filter_map(|c| c.device_key()).collect();
        if targets.iter().any(|t| !parked.contains(&t.3)) {
            targets.retain(|t| !parked.contains(&t.3));
        }
        // NOBODY TO ASK WAITS FOR THE EDGE (the Pro 2026-11-18: 1,607 lines of a re-ask per hash per tick): the fetch is held, armed, until an address or a key arrives (attach_address_edge), and the retry tick says the whole wait in one line.
        if targets.is_empty() {
            self.attach_addr_wait.park(*content_hash, had_address);
            if !self.attach_fetch_inflight.contains_key(content_hash) {
                let now = std::time::Instant::now();
                self.attach_fetch_inflight.insert(*content_hash, FetchAsk { conv: id, asked: None, at: now, last_heard: now, asked_online: false, tries: round, fruitless: 0, progressed: false, ended: false, pongs_since: 0 });
            }
            return;
        }
        let (rank, peer_addr, alt_addr, recipient_pubkey, relay_to) = targets[tries as usize % targets.len()].clone();
        let (kp_pub, kp_sec) = (*kp.public.as_bytes(), *kp.secret.as_bytes());
        let dispatch = checker.history_dispatch();
        let candidate = format!("rank {}, candidate {} of {}", rank, tries as usize % targets.len() + 1, targets.len());
        // OFF THE UI THREAD: the resume's want bitmap is a manifest read plus one read per chunk, so the worker builds the ask and dispatches it; on the attach worker it also sees every chunk already queued there for storing.
        queue_job(&self.attach_job_tx, move || {
            // Resume: the manifest is here and some chunks are not → ask only for those.
            let want: Option<Vec<u8>> = crate::storage::blob_chunks_held(&ask)
                .filter(|held| held.iter().any(|h| !h))
                .map(|held| crate::storage::BlobManifest::want_bitmap(&held));
            if let Some(w) = want.as_ref() {
                let missing = w.iter().map(|b| b.count_ones()).sum::<u32>();
                crate::logf!("attach: resuming — {} chunk(s) still wanted", missing);
            }
            let Ok(vsf_bytes) = crate::network::fgtw::protocol::build_attach_req_want_vsf(&token, &ask, want.as_deref(), &kp_pub, &kp_sec) else {
                return;
            };
            crate::log_err!(dispatch.send(crate::network::status::HistorySendRequest {
                peer_addr,
                alt_addr,
                recipient_pubkey,
                vsf_bytes,
                relay_to,
                tag: None,
            }), "the attachment want to the network dispatch");
            crate::logf!("attach: fetch request dispatched to device {} ({})", crate::fp(&recipient_pubkey), candidate);
        });
        let conv_id = id;
        let fruitless = self.attach_fetch_inflight.get(content_hash).map_or(0, |f| f.fruitless_after());
        let asked_online = self.device_online(&recipient_pubkey) == Some(true);
        self.attach_fetch_inflight.insert(
            *content_hash,
            FetchAsk {
                conv: conv_id,
                asked: Some(recipient_pubkey),
                at: std::time::Instant::now(),
                last_heard: std::time::Instant::now(),
                asked_online,
                tries: tries.saturating_add(1), // WHY/PROOF: a u8 of fetch rounds for a blob no device answers — it outlives 255, and saturating keeps the candidate rotation from wrapping back to rank 0's first try
                fruitless,
                progressed: false,
                ended: false,
                pongs_since: 0,
            },
        );
    }

    /// The device's online verdict as this device holds it — a contact's own device, or one of a friend's other known devices; None when no contact names it.
    /// THE DEVICE'S OWN VERDICT FIRST (2026-11-01, Nick's desktop: an ask for Emma's group-wave recording aimed at her offline 8b29d719 sat four hours — the contact's is_online is the PERSON, kept true by her other devices, so the pinned device's 34 timeouts never ended the ask). Every pong and timeout lands on the pinged device's endpoint; the person's flag is the fallback for a device no endpoint names yet.
    fn device_online(&self, dev: &[u8; 32]) -> Option<bool> {
        self.contacts
            .iter()
            .find_map(|c| c.device_endpoints.iter().find(|ep| ep.pubkey == *dev).map(|ep| ep.online))
            .or_else(|| self.contacts.iter().find(|c| c.device_key() == Some(*dev)).map(|c| c.is_online))
    }

    /// QUIET, from edges alone (Nick 2026-10-21: "I don't like timers"): every ask ends in an event — the blob's frames (progress), "not held" (attach_none), the transport giving up on the device (a dead address, the relay's offline word), or the device's offline verdict.
    /// An armed fetch never asked is due at once: a friend's live attachment row records its pushing device as already asked (fetch_expect_push), so no push window is needed.
    /// Progress is per DEVICE, not per blob: a holder serves our asks one after another, so an ask queued behind other blobs shows nothing of its own until its turn, and the device streaming them is not quiet.
    fn fetch_quiet(&self, f: &FetchAsk) -> bool {
        let Some(dev) = f.asked else {
            return true;
        };
        if f.ended {
            return true;
        }
        // The offline verdict ends an ask made while the device was up, or one it had started answering.
        let heard = self.attach_heard.get(&dev).is_some_and(|h| *h > f.at);
        self.device_online(&dev) == Some(false) && (f.asked_online || heard)
    }

    /// A pong from `dev`: an ask aimed at it that has heard nothing of its blob since counts the pong, and the second one ends the ask — the device is up and talking, so its answer was lost (the reply is a single message), and the tick moves the fetch on. The first pong may have crossed the ask in flight, so one alone proves nothing. A device that has sent any frame of the blob since the ask is serving it and is never left.
    pub(super) fn fetch_pong_from(&mut self, dev: &[u8; 32]) {
        let heard = self.attach_heard.get(dev).copied();
        for (hash, f) in self.attach_fetch_inflight.iter_mut() {
            if f.asked != Some(*dev) || f.ended {
                continue;
            }
            // The device streamed something since the last pong (this blob or another queued ahead of it): still answering, the count starts over. A STREAMING DEVICE IS NEVER ABANDONED, but a device that has gone silent is not streaming, however much it sent before (2026-11-03: a manifest served from a device still receiving its own chunks, then nothing, held an ask "waiting on it" for good).
            if let Some(h) = heard.filter(|h| *h > f.last_heard) {
                f.last_heard = h;
                f.pongs_since = 0;
                continue;
            }
            f.pongs_since += 1;
            if f.pongs_since >= 2 {
                f.ended = true;
                if f.progressed {
                    crate::logf!("attach: device {} is up but its stream of {}… stopped — asking again for the rest", crate::fp(dev), hex::encode(&hash[..4]));
                } else {
                    crate::logf!("attach: device {} is up but its answer for {}… never came — asking the next", crate::fp(dev), hex::encode(&hash[..4]));
                }
            }
        }
    }

    /// Another device answered a ping meant for `pinged`: the address we hold for it is that device's, so an ask aimed at `pinged` that has heard nothing of its blob is over. A device already streaming the blob is never left.
    pub(super) fn fetch_wrong_responder(&mut self, pinged: &[u8; 32], responder: &[u8; 32]) {
        let heard = self.attach_heard.get(pinged).copied();
        for (hash, f) in self.attach_fetch_inflight.iter_mut() {
            if f.asked != Some(*pinged) || f.ended || f.progressed || heard.is_some_and(|h| h > f.at) {
                continue;
            }
            f.ended = true;
            crate::logf!("attach: device {} answers at {}'s address — the ask for {}… there is over, asking the next", crate::fp(responder), crate::fp(pinged), hex::encode(&hash[..4]));
        }
    }

    /// The asked device does not hold the blob: that ask is over (one fruitless ask), and the tick asks the next device.
    pub(super) fn fetch_answered_none(&mut self, hash: &[u8; 32], from: &[u8; 32]) {
        if let Some(f) = self.attach_fetch_inflight.get_mut(hash).filter(|f| f.asked == Some(*from)) {
            f.ended = true;
            crate::logf!("attach: device {} holds none of {}… — asking the next", crate::fp(from), hex::encode(&hash[..4]));
        }
        // Not asked for this blob again until a device comes online or a path proves out: asking it twice in a row only spent a round.
        if !self.attach_declined.contains(&(*hash, *from)) {
            self.attach_declined.push((*hash, *from));
        }
    }

    /// The transport gave up on a device (by key, or by an address one of its endpoints carries): every ask aimed there is over.
    pub(super) fn fetch_peer_unreachable(&mut self, addr: Option<std::net::SocketAddr>, device: Option<[u8; 32]>) {
        let same = |a: std::net::SocketAddr, b: std::net::SocketAddr| a.ip().to_canonical() == b.ip().to_canonical() && a.port() == b.port();
        let devs: crate::linear_map::SortedSet<[u8; 32]> = self
            .attach_fetch_inflight
            .values()
            .filter_map(|f| f.asked)
            .filter(|d| {
                device == Some(*d)
                    || addr.is_some_and(|a| {
                        self.contacts.iter().any(|c| {
                            (c.device_key() == Some(*d) && (c.ip.is_some_and(|i| same(i, a)) || c.validated_path.is_some_and(|(p, _)| same(p, a))))
                                || c.device_endpoints.iter().any(|ep| ep.pubkey == *d && (ep.addrs.iter().any(|s| same(s.addr, a))))
                        })
                    })
            })
            .collect();
        // An unreachable device tells nothing about the file, so its ask goes back to "not asked yet" (it never counts toward letting the fetch go), and the device is passed over until a device comes online or a path proves out (`attach_address_edge`).
        for f in self.attach_fetch_inflight.values_mut().filter(|f| f.asked.is_some_and(|d| devs.contains(&d)) && !f.ended) {
            f.asked = None;
        }
        for d in &devs {
            crate::logf!("attach: device {} is unreachable — its asks move on, and it is asked again once a device comes online", crate::fp(d));
            if !self.attach_unreachable.contains(d) {
                self.attach_unreachable.push(*d);
            }
        }
    }

    /// A friend's live attachment row: the device that sent it pushes the blob right behind it, so that device counts as asked — its frames are the answer, and replication does not ask anyone else meanwhile.
    pub(super) fn fetch_expect_push(&mut self, hash: [u8; 32], conv: crate::types::ConversationId, from: [u8; 32]) {
        if self.attach_fetch_inflight.contains_key(&hash) || crate::storage::blob_present_known(&hash) == Some(true) {
            return;
        }
        let asked_online = self.device_online(&from) != Some(false);
        self.attach_fetch_inflight.insert(hash, FetchAsk { conv, asked: Some(from), at: std::time::Instant::now(), last_heard: std::time::Instant::now(), asked_online, tries: 1, fruitless: 0, progressed: false, ended: false, pongs_since: 0 });
    }
}

impl PhotonApp {

    /// THE FLEET HOLDS EVERYTHING (Nick 2026-10-07: "if I have five devices, all five should get copies of waves, pigeons, beams, photons, all of it… be sane"). One pass per edge (`replicate_dirty`: rows arrived, presence answers landed, the network went unmetered): every live file row in every conversation whose bytes this device is KNOWN not to hold — pigeons, wave recordings, wave envelopes, previews' originals — is armed ONCE per session in the fetch map, and the retry tick asks one device at a time (friend's devices and our siblings, easiest first) until it lands. An armed fetch is asked on the next tick; a friend's live attachment row is already recorded as asked of the device pushing it (fetch_expect_push), so nobody else is asked while that push runs. A row whose presence is not known yet queues its probe here and is picked up on the edge its answer raises. Sane: a metered network arms nothing (Android reports it; desktops are never metered here).
    pub(super) fn replicate_sweep(&mut self) {
        let rows: usize = self.core.conversations.iter().map(|c| c.messages.len()).sum();
        if rows != self.core.replicate_rows_seen {
            self.core.replicate_rows_seen = rows;
            self.core.replicate_dirty = true;
        }
        let metered = crate::network::wfd::net_metered();
        if metered != self.core.replicate_metered {
            self.core.replicate_metered = metered;
            self.core.replicate_dirty |= !metered;
        }
        if !std::mem::take(&mut self.core.replicate_dirty) || !self.core.signed_in() {
            return;
        }
        if !self.core.rewrap_gate() {
            // The sweep is owed, and runs on the tick after the re-wrap job ends.
            self.core.replicate_dirty = true;
            return;
        }
        let now = std::time::Instant::now();
        let mut armed = 0usize;
        // Every conversation at any size (docs/conversations.md) — a sibling's is the bridge terminal and holds no files.
        let sibling_convs: Vec<crate::types::ConversationId> = self.core.contacts.iter().filter(|c| c.is_sibling).filter_map(|c| self.core.our_party_id(c).map(|us| c.conversation(&us).id())).collect();
        let conv_ids: Vec<crate::types::ConversationId> = self.core.conversations.iter().map(|v| v.id()).filter(|id| !sibling_convs.contains(id)).collect();
        for cid in conv_ids {
            // Each row's ORIGINAL (unmetered only) and its HEAD (any network — a few KB, the name and the picture). A device that opted out of holding waves (`waves.hold` off — a watch) skips recordings.
            let hashes: Vec<[u8; 32]> = self
                .core.conv_by_id(cid)
                .map(|v| {
                    v.messages
                        .iter()
                        .filter(|m| !m.deleted)
                        .flat_map(|m| {
                            // A recording also waits while the disk is below its floor, and never returns once evicted here (space.rs); no kind is fetched past this device's age limit or once trimmed here (keep.rs).
                            let original = m.file.as_ref().filter(|f| !metered && self.core.keep_wants(m) && (!m.is_wave_recording() || self.recording_wanted(&f.addr()))).map(|f| f.addr());
                            let head = m.file.as_ref().and_then(|f| f.head);
                            original.into_iter().chain(head)
                        })
                        .collect()
                })
                .unwrap_or_default();
            // A group's PICTURE (group_avatar.rs) rides with its files: a few KB, fetched on any network, like a head.
            let mut hashes = hashes;
            hashes.extend(self.core.molecule_rosters.iter().find(|(g, _)| g.0 == *cid.as_bytes()).and_then(|(_, r)| r.avatar_image()));
            for h in hashes {
                if self.core.attach_auto_fetched.contains(&h) || self.core.attach_fetch_inflight.contains_key(&h) {
                    continue;
                }
                if crate::storage::blob_present_known(&h) == Some(false) {
                    self.core.attach_auto_fetched.insert(h);
                    self.core.attach_fetch_inflight.insert(h, FetchAsk { conv: cid, asked: None, at: now, last_heard: now, asked_online: false, tries: 0, fruitless: 0, progressed: false, ended: false, pongs_since: 0 });
                    armed += 1;
                }
            }
        }
        if armed > 0 {
            crate::logf!("REPLICATE: {} file(s) not on this device — fetching each from the fleet, one device at a time", armed);
        }
    }

}

impl super::app_core::Core {
    /// THE RE-WRAP PASS, ahead of every sweep (v146; storage `rewrap_raw_copies`): a v122–145 row (`fw` ≠ `fh`) addresses its original by the wrapper hb, but this device may hold only the RAW copy — one an older build delivered by `fh`, or one kept raw here — and the sweep would fetch the wrapper from the fleet for nothing.
    /// Rows not handed to the pass yet go to the attach worker (the UI thread makes no vault call), which rebuilds each wrapper it can from the raw bytes; true once no job is in flight, false while one runs.
    fn rewrap_gate(&mut self) -> bool {
        if let Some(rx) = self.rewrap_rx.as_ref() {
            if matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
                return false;
            }
            self.rewrap_rx = None;
        }
        let Some(seed) = self.messenger_root() else { return true };
        let mut pairs: Vec<([u8; 32], [u8; 32])> = Vec::new();
        for m in self.conversations.iter().flat_map(|c| c.messages.iter()).filter(|m| !m.deleted) {
            let Some(f) = m.file.as_ref() else { continue };
            if f.addr() != f.hash && self.rewrap_seen.insert(f.addr()) {
                pairs.push((f.hash, f.addr()));
            }
        }
        if pairs.is_empty() {
            return true;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = self.event_proxy.clone();
        queue_job(&self.attach_job_tx, move || {
            let (rebuilt, mismatched) = crate::storage::rewrap_raw_copies(&seed, &pairs);
            crate::logf!("REWRAP: {} v122–145 file(s) checked — {} wrapper(s) rebuilt from a raw copy held here, {} raw copy(ies) that wrap to another hb left as they are", pairs.len(), rebuilt, mismatched);
            // Each rebuilt wrapper's presence was forgotten by its store; the sweep re-probes it before arming anything.
            crate::log_err!(tx.send(()), "hand the re-wrap pass's end to the UI");
            if let Some(w) = wake {
                super::wake_ui(&w);
            }
        });
        self.rewrap_rx = Some(rx);
        false
    }

    /// Move each fetch whose asked device went QUIET ([`Self::fetch_quiet`]) to the next candidate, and let go after MAX_TRIES asks in a row that brought none of the blob. A device still sending is never left for another, and a blob that lands leaves the map on its own edge (drain_attach_installed).
    pub(super) fn attach_fetch_retry_tick(&mut self) {
        const MAX_TRIES: u8 = 8;
        for (hash, conv, from) in std::mem::take(&mut self.attach_expect_pushes) {
            self.fetch_expect_push(hash, conv, from);
        }
        // A fetch that found nobody to ask is not due until an address or key edge releases it (AddrWait).
        let due: Vec<[u8; 32]> = self.attach_fetch_inflight.iter().filter(|(h, f)| self.fetch_quiet(f) && !self.attach_addr_wait.is_waiting(h)).map(|(h, _)| *h).collect();
        for hash in due {
            // Presence from the cache alone (the UI thread makes no vault call): held → done; not known yet → its probe is queued, and the tick its answer raises looks again.
            match crate::storage::blob_present_known(&hash) {
                Some(true) => {
                    self.attach_fetch_inflight.remove(&hash);
                    self.holdings_pull_settled(&hash, true);
                    continue;
                }
                None => continue,
                Some(false) => {}
            }
            let Some(f) = self.attach_fetch_inflight.get(&hash) else { continue };
            let (id, tries, fruitless, asked) = (f.conv, f.tries, f.fruitless_after(), f.asked);
            // The conversation may be gone since the ask — its fetch is let go, never re-aimed elsewhere.
            if fruitless >= MAX_TRIES || self.conv_by_id(id).is_none() {
                crate::logf!("attach: fetch of {}… let go after {} asks — {} in a row brought none of it, or its conversation was removed", hex::encode(&hash[..4]), tries, fruitless);
                self.attach_fetch_inflight.remove(&hash);
                self.holdings_pull_settled(&hash, false);
                continue;
            }
            self.attach_fetch_conversation(id, &hash);
            // Said only for an ask that went out: one that found nobody joins the wait, said once below.
            if self.attach_addr_wait.is_waiting(&hash) {
                continue;
            }
            match asked {
                None => crate::logf!("attach: replicating {}… — first ask", hex::encode(&hash[..4])),
                Some(dev) => crate::logf!("attach: fetch of {}… — device {} went quiet, asking the next ({} of {} fruitless)", hex::encode(&hash[..4]), crate::fp(&dev), fruitless, MAX_TRIES),
            }
        }
        // The wait, in one line per edge: a fetch since landed or let go no longer counts.
        let inflight = &self.attach_fetch_inflight;
        self.attach_addr_wait.retain(|h| inflight.contains_key(h));
        if let Some((n, unopenable)) = self.attach_addr_wait.line_owed() {
            if unopenable == 0 {
                crate::logf!("attach: {} attachment(s) wait: nobody has an address yet — asked again when one arrives", n);
            } else {
                crate::logf!("attach: {} attachment(s) wait: nobody has an address yet, {} of them for a device that can open them — asked again when an address or a key arrives", n, unopenable);
            }
        }
    }

    /// An ADDRESS EDGE (a device came online, a direct path proved out, a record or a sibling's address book was adopted, a pair key was read): every fetch that found nobody to ask is asked again on the next tick.
    pub(super) fn attach_address_edge(&mut self, why: &str) {
        // A device came online or a path proved out: the devices passed over as unreachable, and those that held none, may be asked again.
        self.attach_unreachable.clear();
        self.attach_declined.clear();
        let n = self.attach_addr_wait.release();
        if n > 0 {
            crate::logf!("attach: {} waiting attachment(s) asked again — {}", n, why);
        }
    }
}

impl PhotonApp {

    /// EXPORT a kept wave in `fmt` (wave/export.rs): the vault read and the decode run on a worker — an hour of audio decodes for seconds and the UI thread never touches the vault — then the file goes where Save puts files (Downloads; on Android the public Downloads/Photon). The result toasts from the tick drain.
    pub(super) fn wave_export_start(&mut self, conv: crate::types::ConversationId, ts: i64, fmt: crate::wave::export::ExportFormat) {
        // Every way out of here says why in the log (field 2026-12-31: an export left no file and no line; five of these returns were silent).
        crate::logf!("WAVE: export asked ({})", fmt.label());
        let Some(seed) = self.core.messenger_root() else {
            crate::log("WAVE: export stopped — no messenger root");
            return;
        };
        let rec = self.core.conv_by_id(conv).and_then(|v| {
            v.messages
                .iter()
                .filter(|m| !m.deleted && matches!(m.reference, Some((crate::types::RefKind::Wave, t)) if t == ts))
                .find(|m| m.is_wave_recording())
                .and_then(|m| m.file_parts().map(|(h, _, _)| h))
        });
        let Some(hash) = rec else {
            crate::log("WAVE: export stopped — this wave has no kept recording row in its conversation");
            self.core.say(tr(Msg::SaveFailed).into_owned());
            return;
        };
        // The file is named for the conversation: the person in a pair, the group's title in a group (export in a group used to do nothing — it asked for a pair's contact).
        let who = match self.core.pair_contact_of(conv) {
            Some(ci) => self.core.contacts[ci].display_name(),
            None => self.core.molecule_rosters.iter().find(|(g, _)| g.0 == conv.0).map(|(_, r)| r.display_title()).unwrap_or_default(),
        };
        #[cfg(target_os = "android")]
        let Some(dir) = crate::storage::photon_config_dir().ok().map(|d| d.join("staging")) else { return };
        #[cfg(target_os = "ferros")]
        let dir: std::path::PathBuf = return;
        #[cfg(not(any(target_os = "android", target_os = "ferros")))]
        let Some(dir) = dirs::download_dir() else {
            crate::log("WAVE: export stopped — this computer names no Downloads directory");
            self.core.say(tr(Msg::SaveFailed).into_owned());
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = self.core.event_proxy.clone();
        self.core.say(tr(Msg::ExportingWave).into_owned());
        crate::log_err!(std::thread::Builder::new().name("wave-export".into()).spawn(move || {
            let out = (|| {
                let Some(blob) = crate::storage::blob_load(&seed, &hash) else {
                    crate::log("WAVE: export failed — the recording is not held on this device");
                    return None;
                };
                crate::log_err!(std::fs::create_dir_all(&dir), "the wave export directory creation");
                let start = blob.get(13..21).and_then(|b| b.try_into().ok()).map(i64::from_le_bytes).unwrap_or(ts);
                let name = crate::wave::export::file_name(start, &who, fmt);
                let path = dir.join(&name);
                // The one sanctioned Downloads writer opens the file; the export only fills it.
                let mut file = match std::fs::File::create(&path) {
                    Ok(file) => file,
                    Err(e) => {
                        crate::logf!("WAVE: export failed — {} could not be made: {}", name, e);
                        return None;
                    }
                };
                match crate::wave::export::export_to(&blob, fmt, &mut file) {
                    Ok(frames) => crate::logf!("WAVE: exported {} ({} frames, {})", name, frames, fmt.label()),
                    Err(e) => {
                        crate::logf!("WAVE: export failed — {}", e);
                        if let Err(e) = std::fs::remove_file(&path) {
                            if e.kind() != std::io::ErrorKind::NotFound {
                                crate::logf!("WAVE: export file removal failed: {}", e);
                            }
                        }
                        return None;
                    }
                }
                #[cfg(target_os = "android")]
                {
                    let shared = crate::platform::jni_android::save_to_downloads(&path, &name);
                    // The staging copy is done with either way.
                    if let Err(e) = std::fs::remove_file(&path) {
                        if e.kind() != std::io::ErrorKind::NotFound {
                            crate::logf!("WAVE: export file removal failed: {}", e);
                        }
                    }
                    shared
                }
                #[cfg(not(target_os = "android"))]
                Some(path.to_string_lossy().into_owned())
            })();
            crate::log_err!(tx.send(out), "the wave export result to the UI thread");
            #[cfg(not(target_os = "android"))]
            if let Some(w) = wake.as_ref() {
                super::wake_ui(w);
            }
            #[cfg(target_os = "android")]
            // Android wakes thru JNI, not the proxy: the clone has nothing to do here.
            drop(wake);
        }), "the wave-export thread spawn");
        self.wave_export_rx = Some(rx);
    }

    /// A finished export: toast where it went (or that it failed). Returns true when something landed.
    pub(super) fn drain_wave_export(&mut self) -> bool {
        let Some(res) = self.wave_export_rx.as_ref().and_then(|rx| rx.try_recv().ok()) else { return false };
        self.wave_export_rx = None;
        // A `photon-cli save` that asked for this export is waiting on its connection for exactly this.
        #[cfg(all(unix, not(any(target_os = "android", target_os = "ferros"))))]
        if let Some(mut stream) = crate::platform::control::take_held_reply() {
            crate::log_err!(std::io::Write::write_all(&mut stream, &super::headless_api::export_reply(&res)), "HEADLESS: the export's reply");
        }
        self.core.say(match res {
            Some(dest) => tr(Msg::SavedTo(&dest)).into_owned(),
            None => tr(Msg::SaveFailed).into_owned(),
        });
        true
    }

}

impl super::app_core::Core {
    /// Save a held blob to the user's Downloads dir under its own name, replacing an earlier save of that name. Returns the destination on success.
    pub(super) fn attach_save(&mut self, name: &str, content_hash: &[u8; 32]) -> Result<String, SaveMiss> {
        let seed = self.messenger_root().ok_or(SaveMiss::Failed)?;
        // Android: stage in the app's private dir, then hand the file to the PUBLIC Downloads/Photon (MediaStore) — the private dir was invisible to the user and every other app (Nick 2026-09-28: "somewhere sane and shared").
        #[cfg(target_os = "android")]
        let base = crate::storage::photon_config_dir().map_err(|_| SaveMiss::Failed)?.join("staging");
        #[cfg(target_os = "ferros")]
        let base: std::path::PathBuf = return Err(SaveMiss::Failed);
        #[cfg(not(any(target_os = "android", target_os = "ferros")))]
        let base = dirs::download_dir().ok_or(SaveMiss::Failed)?;
        crate::log_err!(std::fs::create_dir_all(&base), "the save directory creation");
        let name = Self::attach_file_name(&seed, name, content_hash);
        let name = name.as_str();
        // macOS: the system save panel, opening in Downloads with the name filled in — a place the user picked is writable with no privacy prompt (Nick 2026-10-26, after "unable to save pigeons on mac"); cancelling is no failure.
        #[cfg(target_os = "macos")]
        let (base, name) = {
            let dest = fluor::host::file_drag::save_dialog(name, Some(&base)).ok_or(SaveMiss::Cancelled)?;
            let file = dest.file_name().and_then(|f| crate::storage::clean_file_name(&f.to_string_lossy())).ok_or(SaveMiss::Failed)?;
            (dest.parent().map(|p| p.to_path_buf()).ok_or(SaveMiss::Failed)?, file)
        };
        #[cfg(target_os = "macos")]
        let name = name.as_str();
        // Stream the blob under exactly that name, replacing any earlier save — the same landing a bridge pigeon does, factored out.
        let landed = crate::storage::land_blob(&seed, content_hash, &base, name).ok_or(SaveMiss::Failed)?;
        #[cfg(target_os = "android")]
        {
            let staged = std::path::PathBuf::from(&landed);
            let shared = crate::platform::jni_android::save_to_downloads(&staged, name);
            // The staging copy is done with either way.
            if let Err(e) = std::fs::remove_file(&staged) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    crate::logf!("attach: staging copy removal failed: {}", e);
                }
            }
            return shared.ok_or(SaveMiss::Failed);
        }
        #[cfg(not(target_os = "android"))]
        Ok(landed)
    }

    /// The name a saved or dragged file lands under: its own, or for a nameless attachment (images travel without filenames) its hash prefix with a magic-sniffed extension.
    pub(super) fn attach_file_name(seed: &[u8; 32], name: &str, content_hash: &[u8; 32]) -> String {
        // The sender's name, reduced to one plain file name (security audit UPW-002): it is joined onto Downloads, a drag target, or Android's staging folder.
        if let Some(n) = crate::storage::clean_file_name(name) {
            return n;
        }
        let head = crate::storage::blob_load(seed, content_hash).unwrap_or_default();
        format!("photon-{}.{}", hex::encode(&content_hash[..8]), crate::types::sniff_ext(&head))
    }
}

impl PhotonApp {

    /// Drain completed peer-avatar downloads: colour-convert the VSF-RGB pixels to the display buffer (same path as the self avatar) and install them on the matching contact, invalidating its scaled cache so the next render rebuilds + shows it. A `None` result (no avatar / fetch failed) just leaves the placeholder.
    /// Drain attachment blobs a worker verified + stored off-thread: send the attach_have confirm (needs the keypair + checker, which is why it can't run in the worker) so the pusher's pill flips to delivered, then clear the compose wrap and repaint.
    pub(super) fn drain_attach_installed(&mut self) {
        while let Ok(r) = self.core.attach_installed_rx.try_recv() {
            // Every map here — progress, sniff verdicts, attach_have — speaks the row's ADDRESS, the name the blob travelled under (`AttachRef::addr`).
            // A piece of a blob we asked for landed: the ask brought something, so it does not count toward letting go (attach_fetch_retry_tick).
            if let Some(f) = self.core.attach_fetch_inflight.get_mut(&r.content_hash) {
                f.progressed = true;
                // A piece landed: the pong count toward "its answer stopped" starts over.
                f.pongs_since = 0;
            }
            // A manifest landed: seed the progress bar and repaint; nothing is installed yet.
            if let Some((held, total)) = r.manifest {
                self.core.attach_chunk_progress.insert(r.content_hash, (held, total));
                self.msg_wrap = None;
                self.core.mark_dirty();
                continue;
            }
            // A chunk: count it toward the bar; only the LAST one is an install (attach_have + re-sniff below).
            let mut complete = true;
            if let Some((idx, total, done)) = r.chunk {
                let e = self.core.attach_chunk_progress.entry(r.content_hash).or_insert((0, total));
                e.0 = (e.0 + 1).min(total);
                e.1 = total;
                complete = done;
                if done {
                    crate::logf!("ATTACH: chunked blob complete — {} chunk(s)", total);
                    self.core.attach_chunk_progress.remove(&r.content_hash);
                } else if idx % 16 == 0 {
                    crate::logf!("ATTACH: chunk {} of {} stored", idx + 1, total);
                }
                self.core.mark_dirty();
            } else {
                crate::logf!("ATTACH: blob received + stored ({} bytes)", r.len);
            }
            // RE-SNIFF (the receiver's own verdict): the row's kind is the peer's claim until the bytes are here; a stricter local sniff wins (a program dressed as a picture reads as a program from now on).
            if let Some(local) = r.sniffed {
                self.core.attach_sniffed.insert(r.content_hash, local);
                for conv in self.core.conversations.iter_mut() {
                    for m in conv.messages.iter_mut() {
                        let is_row = m.file.as_ref().is_some_and(|f| f.addr() == r.content_hash);
                        // A headed row whose head is not read yet is left alone — a bare kind here would read as hydrated and its head would never load; the verdict applies when the head hydrates it (drain_heads_loaded).
                        if !is_row || m.head_pending().is_some() {
                            continue;
                        }
                        let claimed = m.attach.map_or(crate::types::AttachKind::Unknown, |a| a.kind);
                        let verdict = crate::types::AttachKind::reconcile(local, claimed);
                        if verdict != claimed {
                            crate::logf!("ATTACH: kind reconciled {} → {} (our sniff outranks the claim)", format!("{claimed:?}"), format!("{verdict:?}"));
                            let mut a = m.attach.unwrap_or(crate::types::AttachMeta { kind: verdict, dims: None, preview_hash: None });
                            a.kind = verdict;
                            m.attach = Some(a);
                        }
                    }
                }
            }
            if !complete {
                continue;
            }
            // The landing is the fetch's end edge: nothing re-asks for a blob that is here.
            self.core.attach_fetch_inflight.remove(&r.content_hash);
            // A replay on screen waiting for this beam's video: its frames start now, with no reopening.
            let seed = self.core.session.as_ref().map(|s| s.identity_seed);
            if let (Some(rp), Some(seed)) = (self.wave_replay.as_mut(), seed) {
                if rp.video.is_none() && rp.video_want == Some(r.content_hash) {
                    rp.video_want = None;
                    rp.video = crate::wave::replay_video::ReplayVideo::start(seed, r.content_hash);
                    crate::logf!("BEAM: replay — the kept beam {}… arrived; its frames start", hex::encode(&r.content_hash[..4]));
                    self.core.mark_dirty();
                }
            }
            // A group's picture may be what landed (group_avatar.rs).
            self.core.group_faces_dirty = true;
            // A blob a leaver asked us to take (holdings.rs): one fewer item at risk on its screen.
            self.core.holdings_pull_settled(&r.content_hash, true);
            // A recording landing is the disk's edge (space.rs).
            if self.core.conversations.iter().flat_map(|c| c.messages.iter()).any(|m| m.is_wave_recording() && m.file.as_ref().is_some_and(|f| f.addr() == r.content_hash)) {
                self.core.space_check("a recording landed");
            }
            // Any held kind landing may put its kind over a size limit (keep.rs).
            self.core.keep_trim("bytes landed");
            if let (Some(kp), Some(checker)) =
                (self.core.device_keypair.as_ref(), self.core.status_checker.as_ref())
            {
                if let Ok(vsf_bytes) = crate::network::fgtw::protocol::build_attach_have_vsf(
                    &r.conversation_token,
                    &r.content_hash,
                    kp.public.as_bytes(),
                    kp.secret.as_bytes(),
                ) {
                    checker.send_history(crate::network::status::HistorySendRequest {
                        peer_addr: r.sender_addr,
                        alt_addr: None,
                        recipient_pubkey: r.sender_pubkey.key,
                        vsf_bytes,
                        relay_to: vec![r.sender_pubkey.key], // always the one-device relay copy — responses die on one-directional reverse paths,
                        tag: None,
                    });
                }
            }
            self.msg_wrap = None;
            self.core.mark_dirty();
        }
    }
}

#[cfg(test)]
mod land_tests {
    /// The no-overwrite property that makes a bridge drop safe: a colliding name lands beside the original as "name (2)", never on top of it — a drop can only ADD a file to a remote machine.
    /// The name given is the name landed, and a second drop under it REPLACES the first — no `(2)`, no backup, no third path. The suffixing this replaced hid a bridge-dropped script under a name nobody asked for.
    #[test]
    fn landing_overwrites_under_the_given_name() {
        crate::storage::isolate_test_storage();
        let seed = [0x4Du8; 32];
        let _session = crate::storage::session_test_lock();
        let _v = crate::storage::open_session_vault(seed, [0x4E; 32], [0x4F; 32]).expect("vault");
        let dir = std::env::temp_dir().join(format!("photon-land-{}", std::process::id()));
        // A stale dir from an earlier run is the only thing to clear; a fresh run finds none.
        if let Err(e) = std::fs::remove_dir_all(&dir) {
            assert_eq!(e.kind(), std::io::ErrorKind::NotFound, "stale test dir removal: {e}");
        }
        let hash = *blake3::hash(b"pigeon body one").as_bytes();
        crate::storage::blob_store(&seed, &hash, b"pigeon body one").expect("store");
        let first = crate::storage::land_blob(&seed, &hash, &dir, "notes.txt").expect("first lands");
        assert!(first.ends_with("notes.txt"), "first keeps the name: {first}");
        // A DIFFERENT blob under the SAME name replaces the first, at the same path.
        let hash2 = *blake3::hash(b"pigeon body two").as_bytes();
        crate::storage::blob_store(&seed, &hash2, b"pigeon body two").expect("store2");
        let second = crate::storage::land_blob(&seed, &hash2, &dir, "notes.txt").expect("second lands");
        assert_eq!(second, first, "the same name lands at the same path");
        assert_eq!(std::fs::read(&second).unwrap(), b"pigeon body two", "and holds the new bytes");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no second file was minted");
        // A name that is not one plain file name never lands (security audit UPW-002): nothing is written outside the folder.
        for bad in ["../escape.txt", "/tmp/escape.txt", "a/b.txt", "..", "", "x\u{202E}txt.exe"] {
            assert!(crate::storage::land_blob(&seed, &hash, &dir, bad).is_none(), "{bad:?} refused");
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing else landed");
        assert!(!dir.parent().unwrap().join("escape.txt").exists(), "nothing escaped the folder");
        std::fs::remove_dir_all(&dir).expect("test dir cleanup");
    }

    /// A sender's name cleaned to one plain file name: the last component of either separator, hidden and Windows-hostile characters handled, device names defused, nothing-left refused.
    #[test]
    fn sender_names_clean_to_one_plain_file_name() {
        use crate::storage::clean_file_name as c;
        assert_eq!(c("photo.jpg").as_deref(), Some("photo.jpg"));
        assert_eq!(c("../../.config/autostart/x.desktop").as_deref(), Some("x.desktop"));
        assert_eq!(c("C:\\Users\\u\\Startup\\run.bat").as_deref(), Some("run.bat"));
        assert_eq!(c("/home/u/.bashrc").as_deref(), Some(".bashrc"));
        assert_eq!(c("a:stream.txt").as_deref(), Some("a_stream.txt"));
        assert_eq!(c("report\u{202E}fdp.exe").as_deref(), Some("reportfdp.exe"));
        assert_eq!(c("notes. . ").as_deref(), Some("notes"));
        assert_eq!(c("CON.txt").as_deref(), Some("_CON.txt"));
        assert_eq!(c("com7").as_deref(), Some("_com7"));
        assert_eq!(c("compact.txt").as_deref(), Some("compact.txt"));
        assert_eq!(c("Zoë café.txt").as_deref(), Some("Zoë café.txt"));
        for none in ["", ".", "..", "dir/", "a/..", "\u{0}\u{7}"] {
            assert_eq!(c(none), None, "{none:?}");
        }
        assert!(c(&"é".repeat(200)).unwrap().len() <= 255);
    }
}

#[cfg(test)]
mod fetch_tests {
    use super::super::FetchAsk;

    fn ask(asked: bool, fruitless: u8, progressed: bool) -> FetchAsk {
        FetchAsk { conv: crate::types::FriendshipId::from_bytes([7; 32]), asked: asked.then_some([9; 32]), at: std::time::Instant::now(), last_heard: std::time::Instant::now(), asked_online: true, tries: 3, fruitless, progressed, ended: false, pongs_since: 0 }
    }

    /// The let-go count: an ask that brought none of the blob adds one, an ask that brought any of it starts over, and an armed fetch nobody has asked yet adds nothing.
    #[test]
    fn fruitless_counts_only_asks_that_brought_nothing() {
        assert_eq!(ask(true, 4, false).fruitless_after(), 5, "a quiet ask with nothing landed counts");
        assert_eq!(ask(true, 4, true).fruitless_after(), 0, "a quiet ask that brought chunks starts the count again");
        assert_eq!(ask(false, 0, false).fruitless_after(), 0, "an armed fetch was never asked");
        assert_eq!(ask(true, u8::MAX, false).fruitless_after(), u8::MAX, "the count saturates");
    }

    /// The fetch loop with nobody to ask: 1024 waiting fetches say one line, stay off the retry tick until an address edge, and the edge makes every one of them due again (and owes one line for the next wait).
    #[test]
    fn nobody_to_ask_is_said_once_and_asked_again_on_the_address_edge() {
        let mut w = super::AddrWait::default();
        for i in 0..1u32 << 10 {
            let mut h = [0u8; 32];
            h[..4].copy_from_slice(&i.to_be_bytes());
            w.park(h, false);
        }
        assert_eq!(w.line_owed(), Some((1 << 10, 0)), "the whole wait is one line");
        assert_eq!(w.line_owed(), None, "and it is said once, however many ticks pass");
        assert!(w.is_waiting(&[0; 32]), "a waiting fetch is not due on a tick");
        assert_eq!(w.release(), 1 << 10, "the address edge releases every waiting fetch");
        assert!(!w.is_waiting(&[0; 32]), "and each is due again");
        w.park([1; 32], true);
        assert_eq!(w.line_owed(), Some((1, 1)), "a wait after the edge is said again, once");
    }
}

/// FETCHES THAT FOUND NOBODY TO ASK (the Pro 2026-11-18: 1,607 lines of "first ask" and "nobody to ask", one per hash per tick): no device of the conversation's members or ours has an address, or none that has one can open the blob.
/// Each waits for an edge that can change that (a device online, a path proven, a record or address book adopted, a pair key read: attach_address_edge) instead of being asked again every tick, and the wait is said in one line per edge.
#[derive(Default)]
pub(super) struct AddrWait {
    waiting: crate::linear_map::SortedSet<[u8; 32]>,
    /// Of those, the ones a device had an address for but none could open.
    unopenable: crate::linear_map::SortedSet<[u8; 32]>,
    /// The line for this wait was said.
    said: bool,
}

impl AddrWait {
    /// Fetch `hash` found nobody to ask; `unopenable` when some device had an address but none could open it.
    pub(super) fn park(&mut self, hash: [u8; 32], unopenable: bool) {
        self.waiting.insert(hash);
        if unopenable {
            self.unopenable.insert(hash);
        } else {
            self.unopenable.remove(&hash);
        }
    }

    pub(super) fn is_waiting(&self, hash: &[u8; 32]) -> bool {
        self.waiting.contains(hash)
    }

    /// Keep only the waits `keep` still holds a fetch for.
    pub(super) fn retain(&mut self, mut keep: impl FnMut(&[u8; 32]) -> bool) {
        self.waiting.retain(&mut keep);
        self.unopenable.retain(keep);
    }

    /// The one line owed for this wait, (waiting, of which unopenable): Some once, then None until the next edge.
    pub(super) fn line_owed(&mut self) -> Option<(usize, usize)> {
        if self.said || self.waiting.is_empty() {
            return None;
        }
        self.said = true;
        Some((self.waiting.len(), self.unopenable.len()))
    }

    /// An edge: every waiting fetch is due again. Returns how many were waiting.
    pub(super) fn release(&mut self) -> usize {
        let n = self.waiting.len();
        self.waiting.clear();
        self.unopenable.clear();
        self.said = false;
        n
    }
}

/// Why a Save did not land: the user cancelled the save panel (no toast, nothing went wrong), or it failed.
// Only macOS has a save panel to cancel; the other platforms save straight to Downloads.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) enum SaveMiss {
    Cancelled,
    Failed,
}

impl PhotonApp {
    /// Hand the pressed file to the host's drag-out (fluor host/file_drag.rs): its name now, its bytes read from the vault when a drop asks — no file exists anywhere until the drop writes one where the user put it.
    #[cfg(not(target_os = "android"))]
    pub(super) fn start_file_drag(&mut self) -> Option<fluor::host::EventResponse> {
        let (hash, name, _, _) = self.file_drag_from.take()?;
        let seed = self.core.messenger_root()?;
        let name = super::app_core::Core::attach_file_name(&seed, &name, &hash);
        // The press is the OS's now: its release never reaches us, so nothing of ours may wait on it.
        self.press_held = false;
        crate::logf!("attach: {}… dragged out of the window as {}", hex::encode(&hash[..4]), name);
        #[cfg(target_os = "ferros")]
        return None;
        #[cfg(not(target_os = "ferros"))]
        fluor::host::file_drag::request(fluor::host::file_drag::DragFile { name, bytes: std::sync::Arc::new(move || crate::storage::blob_load_named(&hash)) });
        Some(fluor::host::EventResponse::StartFileDrag)
    }
}

impl super::app_core::Core {
    /// May this device trade files with us in the conversation `token` names? A contact's device, or a device of a member standing in that very conversation — a member we never friended asks, serves and answers like a friend (docs/conversations.md; only members hold the token).
    pub(super) fn attach_peer_known(&self, device: &[u8; 32], token: &[u8; 32]) -> bool {
        self.contacts.iter().any(|c| c.knows_device(device))
            || self.molecule_rosters.iter().find(|(g, _)| g.token() == *token).is_some_and(|(_, r)| self.molecule_peers.iter().any(|p| p.knows_device(device) && r.is_standing(&p.party)))
    }
}

