//! The attachment VIEWER and READER (typed attachments Phase 2/3, 2026-09-10): full-pane overlays inside the conversation — the image viewer and a text reader (prose word-wrapped to the pane, code unwrapped with a horizontal scroll). Both are conversation-scoped state, closed by Back, Escape, or the Android back gesture; neither is a timer.
//!
//! THE IMAGE VIEWER IS OPSIN'S (Nick 2026-09-17: "implement the same interface opsin has in Photon for the image viewer, DNG and all, exposure slider, etc. … not keen on the current state of it being weird and hand-rolled"): once the original decodes, [`opsin::view::View`] — the image area, the tool panel (navigator, 1:1/Fit/Save/Info, CCW/CW/Crop, the histogram with its HDR/X/Y/Clip pills, the exposure slider, the chromaticity chart), the frame-info HUD and every key binding — is hosted whole inside the conversation screen, with photon's Back pill at the top-left and Escape / the back gesture to leave. Until the decode lands the row's preview blob or micro thumb shows fitted, with the name and the state; a picture not held here is fetched once.

use super::*;

/// The open image: which row, and opsin's view once the original is decoded.
pub(super) struct Viewer {
    /// The conversation the picture belongs to, by id: the viewer stays open across ticks, and any conversation at any size can hold a picture.
    pub conv: crate::types::ConversationId,
    pub hash: [u8; 32],
    pub preview_hash: Option<[u8; 32]>,
    pub name: String,
    pub kind: crate::types::AttachKind,
    /// opsin's viewer — the whole interface — once the decode lands. Its widgets carry the ids at `viewer_view_base`, so hover, press and the overlay tables ride photon's Container walk.
    pub view: Option<opsin::view::View>,
    /// The decode job is out (off the UI thread; `drain_img_view` installs the result).
    pub decoding: bool,
    /// How far the decode is along, as the bits of opsin's own 0..=1 f32 (opsin reports its stages — the file read + decode, then the linear render); the job thread writes, the render reads, the tick repaints on the edge. Fetch progress is the chunk count, not this.
    pub decode_frac: std::sync::Arc<std::sync::atomic::AtomicU32>,
    /// The last bits the tick saw, so a moved bar repaints once per move and never on a timer.
    pub decode_frac_seen: u32,
    /// Nothing could open these bytes (opsin and the image crate both declined) — the preview stays, the log says why.
    pub failed: bool,
}

/// The open text file: its lines and the scroll position.
pub(super) struct Reader {
    pub hash: [u8; 32],
    pub name: String,
    pub lines: Vec<String>,
    /// The source line at the top of the pane.
    /// The scroll is held against a source line, never a wrapped row, so a resize or a zoom keeps the reader's place and only the lines in view are ever wrapped.
    pub top: usize,
    /// How far the top line has gone above the pane's top edge, in pixels.
    pub scroll: f32,
    pub hscroll: f32,
    /// Prose folds at the pane's width; code keeps its lines whole and scrolls sideways.
    pub wrap: bool,
    /// A tuhinga (tuhinga.rs): drawn in place of `lines`, with `top` and `scroll` counting its display lines.
    pub tuhinga: Option<super::tuhinga::TuhingaDoc>,
}

/// One source line of the reader as the rows it draws in: the line itself when the reader does not wrap, otherwise word-wrapped to `max_w` with its indent kept on every row (a nested list item or an indented block stays under its own first row).
pub(super) fn reader_rows(text: &mut fluor::text::TextRenderer, line: &str, style: &TextStyle, max_w: f32, wrap: bool) -> Vec<String> {
    if !wrap {
        return vec![line.to_string()];
    }
    let body = line.trim_start_matches(' ');
    let indent = &line[..line.len() - body.len()];
    let indent_w = text.measure_text(indent, style);
    // An indent deeper than half the pane would leave no room to fold in, so such a line folds from the margin instead.
    let (indent, indent_w) = if indent_w * 2. < max_w { (indent, indent_w) } else { ("", 0.) };
    super::wrap_text_lines(text, body, style, max_w - indent_w).into_iter().map(|row| format!("{indent}{row}")).collect()
}

/// Largest text file the reader will open (a bigger one saves instead).
const READER_MAX_BYTES: usize = 4 * 1024 * 1024;

/// Hit ids reserved for the view's widgets (two sliders and twelve pills today; room for the opsin features photon never builds).
pub(super) const VIEW_HIT_IDS: HitId = 16;

/// The decoded-picture cache type (hash → (w, h, packed pixels); None = decode failed).
pub(super) type ImgCache = crate::linear_map::SortedMap<[u8; 32], Option<(usize, usize, Vec<Px>)>>;

/// Lines an image row's picture band reserves: the decoded preview blob's tall band, the micro thumb's short one, or none. A free function over the cache so the render (which holds the chrome borrow) can call it.
pub(super) fn img_band_lines_of(cache: &ImgCache, m: &crate::types::ChatMessage) -> usize {
    let Some(a) = m.attach else {
        return 0;
    };
    let Some((key, _)) = preview_source(m) else {
        return 0;
    };
    if matches!(cache.get(&key), Some(Some(_))) {
        return super::render::IMG_PREVIEW_LINES_FULL;
    }
    if !a.kind.is_image() {
        return 0;
    }
    if crate::types::parse_micro_image(&m.preview).is_some() {
        return super::render::IMG_PREVIEW_LINES;
    }
    0
}

/// Where a row's picture comes from: `(cache key, from_original)`. An image's preview blob; a document's preview blob when it travelled with one, else its ORIGINAL rendered here once held (a PDF sent before previews existed — page one, the same tier). `None` = a row with no picture.
pub(super) fn preview_source(m: &crate::types::ChatMessage) -> Option<([u8; 32], bool)> {
    let a = m.attach?;
    if a.kind.is_image() {
        return a.preview_hash.map(|ph| (ph, false));
    }
    if a.kind == crate::types::AttachKind::Document {
        // A tuhinga has no page to picture: its row is a tile of its first words, and its original is never handed to the page renderer.
        if m.file_parts().is_some_and(|(_, name, _)| super::is_tuhinga_named(a.kind, &name)) {
            return None;
        }
        return match a.preview_hash {
            Some(ph) => Some((ph, false)),
            None => m.file_parts().map(|(h, _, _)| (h, true)),
        };
    }
    None
}

/// Lines an AUDIO row's waveform band reserves — a pigeon carrying a wave (Nick 2026-09-12): the band derives from the audio itself, so it exists once the blob is held. Wave recordings fold into their wave card instead.
pub(super) fn audio_band_lines_of(m: &crate::types::ChatMessage) -> usize {
    let Some(a) = m.attach else {
        return 0;
    };
    if a.kind != crate::types::AttachKind::Audio || m.is_wave_recording() {
        return 0;
    }
    let Some((h, _, _)) = m.file_parts() else {
        return 0;
    };
    if crate::storage::blob_present_or_pending(&h) { super::render::IMG_PREVIEW_LINES } else { 0 }
}

/// The picture shown while the original decodes: (w, h, pixels) — the preview blob, else the row's micro thumb (found in `msgs`, the open conversation's rows).
pub(super) fn viewer_pixels_of<'a>(v: &Viewer, cache: &'a ImgCache, msgs: &[crate::types::ChatMessage]) -> Option<(usize, usize, std::borrow::Cow<'a, Vec<Px>>)> {
    if let Some(Some((w, h, px))) = v.preview_hash.and_then(|ph| cache.get(&ph)) {
        return Some((*w, *h, std::borrow::Cow::Borrowed(px)));
    }
    let micro = msgs.iter().find_map(|m| {
        let (h, _, _) = m.file_parts()?;
        (h == v.hash).then(|| crate::types::parse_micro_image(&m.preview).map(|(w, h, px)| (w, h, crate::ui::attach_preview::micro_to_display(px))))
    })??;
    Some((micro.0, micro.1, std::borrow::Cow::Owned(micro.2)))
}

impl PhotonApp {
    /// Open the viewer on an image row: the preview shows at once, the original's decode starts (or its fetch, when it is not held here).
    pub(super) fn open_viewer(&mut self, conv: crate::types::ConversationId, hash: [u8; 32]) {
        let Some((meta, name)) = self.core.conv_by_id(conv).and_then(|v| {
            v.messages.iter().find_map(|m| {
                let (h, n, _) = m.file_parts()?;
                (h == hash).then_some((m.attach?, n))
            })
        }) else {
            return;
        };
        self.viewer = Some(Viewer { conv, hash, preview_hash: meta.preview_hash, name, kind: meta.kind, view: None, decoding: false, failed: false, decode_frac: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0)), decode_frac_seen: 0 });
        self.reader = None;
        self.selected_msg = None;
        self.core.mark_dirty();
        crate::log("attach: viewer opened");
        self.request_view_decode();
    }

    /// Decode the ORIGINAL for the open viewer, off-thread: opsin's ingest for everything it decodes (DNG/RAW/TIFF/JXL/JPEG/WebP/VSF — thru a temp file in the runtime dir, its readers want a path), the image crate's linear sRGB decode handed to opsin as linear VSF RGB for the rest (PNG, GIF, BMP), so it is ONE viewer whatever the bytes. The display copy folds to [`crate::ui::attach_preview::LINEAR_VIEW_MAX_EDGE`] (twelve bytes a pixel); a phone drops the decode itself once its facts are captured. A picture not held here is fetched once; the tick re-runs this when it lands.
    pub(super) fn request_view_decode(&mut self) {
        let Some(seed) = self.core.messenger_root() else {
            return;
        };
        let Some(v) = self.viewer.as_mut() else {
            return;
        };
        if v.view.is_some() || v.decoding || v.failed {
            return;
        }
        let (conv, hash, name, kind) = (v.conv, v.hash, v.name.clone(), v.kind);
        match crate::storage::blob_present_known(&hash) {
            Some(true) => {}
            Some(false) => {
                if self.core.attach_auto_fetched.insert(hash) {
                    self.core.attach_fetch_conversation(conv, &hash);
                }
                return;
            }
            // The probe is on its way; the tick asks again.
            None => return,
        }
        v.decoding = true;
        v.decode_frac.store(0, std::sync::atomic::Ordering::Relaxed);
        let frac = v.decode_frac.clone();
        let tx = self.img_view_tx.clone();
        queue_job(&self.core.seal_job_tx, move || {
            let report = |p: f32| frac.store(p.to_bits(), std::sync::atomic::Ordering::Relaxed);
            // The poison mark (storage::decode_mark): a row whose decode ended the process last time is refused here, not decoded again into the same death.
            if crate::storage::decode_poisoned(&hash) {
                crate::logf!("attach: viewer decode of {}… skipped — a previous decode of this row did not finish (poison mark); the row stays as its preview", hex::encode(&hash[..4]));
                crate::log_err!(tx.send((hash, Err("a previous decode of this picture ended photon; it is not decoded again".to_string()))), "hand a viewer decode to the UI");
                return;
            }
            let marked = crate::storage::decode_mark(&hash);
            let out: Result<opsin::view::Loaded, String> = (|| {
                let bytes = crate::storage::blob_load(&seed, &hash).ok_or_else(|| "the blob would not open".to_string())?;
                // A phone (Android, ferros) keeps no second full decode beside the view's.
                let keep_decode = !cfg!(any(target_os = "android", target_os = "ferros"));
                let edge = Some(crate::ui::attach_preview::LINEAR_VIEW_MAX_EDGE);
                // opsin reads from a file; where none can be written (ferros has no file system, so no runtime dir) the in-memory decode below opens the picture instead.
                // Until 2026-11-21 a missing temp ended the job, so on ferros a JPEG, WebP, TIFF or JPEG XL opened as its preview alone, with no view to pinch or pan.
                let temp = if matches!(opsin::sniff::sniff(&bytes), opsin::sniff::Kind::Unknown) { None } else { super::attachments::view_temp_path(&name, &hash, &bytes) };
                if let Some(path) = temp {
                    let r = opsin::view::load_image_folded_with(&path, edge, keep_decode, &report);
                    // An already-gone temp is the goal reached; any other refusal leaves a decode temp behind and says so.
                    match std::fs::remove_file(&path) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => crate::logf!("attach: viewer decode temp not removed: {}", e),
                        _ => {}
                    }
                    match r {
                        Ok(loaded) => return Ok(loaded),
                        Err(e) => crate::logf!("attach: opsin declined {}: {} — image-crate path", if name.is_empty() { "the bytes" } else { name.as_str() }, e),
                    }
                }
                report(0.3);
                let (w, h, planar) = crate::ui::attach_preview::legacy_linear_planar(&bytes, &name, kind, crate::ui::attach_preview::LINEAR_VIEW_MAX_EDGE).ok_or_else(|| "no decoder opened these bytes".to_string())?;
                report(0.7);
                let dec = opsin::convert::ingest_linear_vsf_rgb(w, h, planar, "assumed_srgb (image crate)");
                opsin::view::Loaded::from_decoded(dec, None, &name, bytes.len() as u64, None, keep_decode)
            })();
            if marked {
                crate::storage::decode_clear(&hash);
            }
            report(1.0);
            match &out {
                Ok(l) => crate::logf!("attach: original decoded for the viewer — {}×{}", l.dims().0, l.dims().1),
                Err(e) => crate::logf!("attach: viewer decode failed: {}", e),
            }
            crate::log_err!(tx.send((hash, out)), "hand a viewer decode to the UI");
        });
        self.core.mark_dirty();
    }

    /// A decode landed: build opsin's view around it (widget ids from the reserved block, the export pill reading Save — photon hands the original over, no JPEG is written). A blob that arrived after the viewer opened (an auto-fetch) starts its decode here too.
    pub(super) fn drain_img_view(&mut self) {
        while let Ok((hash, out)) = self.img_view_rx.try_recv() {
            let base = self.viewer_view_base;
            let Some(v) = self.viewer.as_mut().filter(|v| v.hash == hash) else {
                continue;
            };
            v.decoding = false;
            match out {
                Ok(loaded) => {
                    let mut counter = base;
                    let mut view = opsin::view::View::new(loaded, &mut counter);
                    view.set_export_label(&tr(Msg::SavePill));
                    // Photon's speckle shows thru the viewer: the view paints no backdrop or panel surface of its own (Nick 2026-10-28, "the massive black rectangle that gets painted in front of the background").
                    view.set_host_backdrop(true);
                    // With the controls up the wheel and the pinch scale Photon's interface and the picture holds still; with them hidden the picture moves (Nick 2026-10-28).
                    view.set_controls_hold_picture(true);
                    v.view = Some(view);
                }
                Err(_) => v.failed = true,
            }
            self.core.mark_dirty();
        }
        if self.viewer.as_ref().is_some_and(|v| v.view.is_none() && !v.decoding && !v.failed && crate::storage::blob_present(&v.hash)) {
            self.request_view_decode();
        }
        // The decode's bar moved: one repaint per reported stage (an edge the job thread raised, not a timer).
        if let Some(v) = self.viewer.as_mut() {
            let now = v.decode_frac.load(std::sync::atomic::Ordering::Relaxed);
            if v.decoding && now != v.decode_frac_seen {
                v.decode_frac_seen = now;
                self.core.mark_dirty();
            }
        }
    }

    /// Save the open viewer's / reader's file to Downloads and toast the result — the Save pill and the view's export request share it.
    pub(super) fn viewer_save(&mut self) {
        let target = self.viewer.as_ref().map(|v| (v.hash, v.name.clone())).or_else(|| self.reader.as_ref().map(|r| (r.hash, r.name.clone())));
        if let Some((hash, name)) = target {
            match self.core.attach_save(&name, &hash) {
                Ok(dest) => self.core.say(tr(Msg::SavedTo(&dest)).into_owned()),
                Err(super::attachments::SaveMiss::Failed) => self.core.say(tr(Msg::SaveFailed).into_owned()),
                Err(super::attachments::SaveMiss::Cancelled) => return,
            }
        }
    }

    /// Step the viewer to the previous (−1) or next (+1) image row in the conversation.
    pub(super) fn viewer_step(&mut self, dir: i32) {
        let Some(v) = self.viewer.as_ref() else {
            return;
        };
        let (conv, cur) = (v.conv, v.hash);
        let images: Vec<[u8; 32]> = self
            .core.conv_by_id(conv)
            .map(|c| {
                c.messages
                    .iter()
                    .filter(|m| !m.deleted && m.attach.is_some_and(|a| a.kind.is_image()))
                    .filter_map(|m| m.file_parts().map(|(h, _, _)| h))
                    .filter(|h| crate::storage::blob_present(h) || self.img_cache.contains_key(h))
                    .collect()
            })
            .unwrap_or_default();
        let Some(i) = images.iter().position(|h| *h == cur) else {
            return;
        };
        let j = i as i32 + dir;
        if j < 0 || j as usize >= images.len() {
            return;
        }
        self.open_viewer(conv, images[j as usize]);
    }

    /// Open the reader on a text/code row (the blob must be held).
    pub(super) fn open_reader(&mut self, hash: [u8; 32], name: String) {
        let Some(seed) = self.core.messenger_root() else {
            return;
        };
        let Some(bytes) = crate::storage::blob_load(&seed, &hash) else {
            return;
        };
        if bytes.len() > READER_MAX_BYTES {
            self.core.say(tr(Msg::ReaderTooLarge).into_owned());
            return;
        }
        // A Markdown file shows as the tuhinga it reads into; the file itself is what Save writes.
        let tuhinga = if super::tuhinga::is_markdown(&name) { std::str::from_utf8(&bytes).ok().map(|text| vsf::tuhinga::from_markdown(text, |_| None)) } else { None };
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<String> = if tuhinga.is_some() { Vec::new() } else { text.lines().map(|l| l.replace('\t', "    ")).collect() };
        let wrap = crate::types::attach_kind::code_language(&name).is_none();
        let tuhinga = tuhinga.map(|p| super::tuhinga::TuhingaDoc { lines: super::tuhinga::lines_of(&p), ask: None });
        self.reader = Some(Reader { hash, name, lines, top: 0, scroll: 0.0, hscroll: 0.0, wrap, tuhinga });
        self.viewer = None;
        self.selected_msg = None;
        self.core.mark_dirty();
        crate::log("attach: reader opened");
    }

    /// Open the reader on a held VSF document when it is a tuhinga; false when it is some other document, which the viewer takes.
    pub(super) fn open_tuhinga(&mut self, hash: [u8; 32], name: String) -> bool {
        let Some(seed) = self.core.messenger_root() else {
            return false;
        };
        let Some(bytes) = crate::storage::blob_load(&seed, &hash) else {
            return false;
        };
        // WHY: the bytes are a contact's, and the reader lays a tuhinga out on the UI thread.
        if bytes.len() > READER_MAX_BYTES {
            return false;
        }
        let Ok(tuhinga) = vsf::tuhinga::Tuhinga::from_vsf_bytes(&bytes) else {
            return false;
        };
        self.reader = Some(Reader { hash, name, lines: Vec::new(), top: 0, scroll: 0.0, hscroll: 0.0, wrap: true, tuhinga: Some(super::tuhinga::TuhingaDoc { lines: super::tuhinga::lines_of(&tuhinga), ask: None }) });
        self.viewer = None;
        self.selected_msg = None;
        self.core.mark_dirty();
        crate::log("attach: tuhinga opened");
        true
    }

    /// A Markdown file was attached (attachments.rs holds it back): show the tuhinga it reads into and ask which to send, the tuhinga or the file.
    /// Where the question cannot be put (another conversation is open now, a question is already up, the tuhinga does not write), the file goes as it is.
    pub(super) fn drain_tuhinga_ask(&mut self) {
        let Some((conv, name, original)) = self.core.tuhinga_ask.take() else {
            return;
        };
        let here = matches!(self.state, AppState::Conversation) && self.core.active_conversation == Some(conv);
        let asking = self.reader.as_ref().is_some_and(|r| r.tuhinga.as_ref().is_some_and(|p| p.ask.is_some()));
        let made = std::str::from_utf8(&original).ok().filter(|_| here && !asking).and_then(|text| {
            let mut tuhinga = vsf::tuhinga::from_markdown(text, |_| None);
            tuhinga.source = Some(*blake3::hash(&original).as_bytes());
            match tuhinga.to_vsf_bytes(crate::network::time_base::now_osc()) {
                Ok(bytes) => Some((tuhinga, bytes)),
                Err(e) => {
                    crate::logf!("attach: the tuhinga did not write ({}); sending the file", e);
                    None
                }
            }
        });
        let Some((tuhinga, bytes)) = made else {
            self.core.send_attachment_exact(conv, name, original);
            return;
        };
        crate::logf!("attach: a Markdown file of {} bytes reads into a tuhinga of {} blocks, {} bytes; asking which to send", original.len(), tuhinga.blocks.len(), bytes.len());
        let doc = super::tuhinga::TuhingaDoc { lines: super::tuhinga::lines_of(&tuhinga), ask: Some(super::tuhinga::AskSend { conv, name: name.clone(), original, tuhinga: bytes }) };
        self.reader = Some(Reader { hash: [0; 32], name, lines: Vec::new(), top: 0, scroll: 0.0, hscroll: 0.0, wrap: true, tuhinga: Some(doc) });
        self.viewer = None;
        self.selected_msg = None;
        self.core.mark_dirty();
    }

    /// The asked sender answered: the tuhinga made from their file, or the file as it is.
    pub(super) fn tuhinga_send(&mut self, as_tuhinga: bool) {
        let Some(ask) = self.reader.take().and_then(|r| r.tuhinga).and_then(|p| p.ask) else {
            return;
        };
        crate::logf!("attach: the sender chose {}", if as_tuhinga { "the tuhinga" } else { "the file" });
        if as_tuhinga {
            self.core.send_attachment_exact(ask.conv, super::tuhinga::tuhinga_name(&ask.name), ask.tuhinga);
        } else {
            self.core.send_attachment_exact(ask.conv, ask.name, ask.original);
        }
        self.core.mark_dirty();
    }

    /// Close whichever overlay is open (the view and its decode go with it — up to 50 MB on a phone). Returns true when one was.
    pub(super) fn close_viewers(&mut self) -> bool {
        // The replayed wave screen closes on the same Back / Escape / gesture, and its recording stops with it (close_replay).
        let was = self.viewer.is_some() || self.reader.is_some() || self.wave_replay.is_some();
        self.viewer = None;
        self.reader = None;
        self.close_replay();
        if was {
            self.core.mark_dirty();
        }
        was
    }

    /// PRESENCE PROBES OFF THE UI THREAD (field 2026-09-18, the ANR): every hash the render asked about with no cached answer goes to the seal worker in one job; when it reports back the wrap re-measures (a band may have appeared) and the screen repaints. The render never waits on the vault for a presence answer again.
    pub(super) fn drain_presence_probes(&mut self) {
        let mut landed = false;
        while self.core.presence_rx.try_recv().is_ok() {
            landed = true;
        }
        if landed {
            self.msg_wrap = None;
            self.core.mark_dirty();
            // New presence answers can name files this device lacks: the replication sweep looks again.
            self.core.replicate_dirty = true;
            // … and a group picture whose presence was pending may be held now.
            self.core.group_faces_dirty = true;
        }
        let wanted = crate::storage::take_presence_wanted();
        if wanted.is_empty() {
            return;
        }
        let tx = self.core.presence_tx.clone();
        let wake = self.core.event_proxy.clone();
        queue_job(&self.core.seal_job_tx, move || {
            for h in &wanted {
                crate::storage::blob_present_probe_now(h);
            }
            crate::log_err!(tx.send(()), "hand blob presence probes to the UI");
            if let Some(w) = wake.as_ref() {
                wake_ui(w);
            }
        });
    }

    /// HEADS the last render asked for (flag day 2026-10-07): held → read + parse off-thread; missing → one fetch per session from the friend's devices or ours, on ANY network (a head is a few KB — the name and the picture of a file, never the file); presence not known yet → the probe is already queued and the next render asks again.
    pub(super) fn drain_head_wants(&mut self) {
        let wants = std::mem::take(&mut self.head_wants);
        if wants.is_empty() {
            return;
        }
        let Some(seed) = self.core.messenger_root() else {
            return;
        };
        if self.head_tx.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            self.head_tx = Some(tx);
            self.head_rx = Some(rx);
        }
        for (peer, hh) in wants {
            if self.head_pending.contains(&hh) || self.head_failed.contains(&hh) {
                continue;
            }
            match crate::storage::blob_present_known(&hh) {
                Some(true) => {
                    self.head_pending.insert(hh);
                    let tx = self.head_tx.clone().unwrap();
                    queue_job(&self.core.seal_job_tx, move || {
                        let head = crate::storage::blob_load(&seed, &hh).and_then(|b| crate::types::AttachHead::parse(&b));
                        crate::log_err!(tx.send((hh, head)), "hand an attachment head to the UI");
                    });
                }
                Some(false) => {
                    if self.core.attach_auto_fetched.insert(hh) {
                        if let Some(ci) = self.core.contacts.iter().position(|c| c.handle_hash == peer) {
                            crate::logf!("attach: head {}… not on this device — fetching it", hex::encode(&hh[..4]));
                            self.core.attach_fetch(ci, &hh);
                        }
                    }
                }
                None => {}
            }
        }
    }

    /// Heads the read jobs finished: hydrate EVERY row that points at one (a forwarded file can sit in several conversations), then re-measure and repaint.
    pub(super) fn drain_heads_loaded(&mut self) {
        let loaded: Vec<([u8; 32], Option<crate::types::AttachHead>)> = self.head_rx.as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default();
        if loaded.is_empty() {
            return;
        }
        for (hh, head) in loaded {
            self.head_pending.remove(&hh);
            match head {
                Some(h) => {
                    for conv in self.core.conversations.iter_mut() {
                        for m in conv.messages.iter_mut().filter(|m| m.file.as_ref().and_then(|f| f.head) == Some(hh)) {
                            m.hydrate(hh, &h);
                            // Our own sniff of bytes that already landed outranks the head's claim (a program dressed as a picture reads as a program).
                            if let (Some(local), Some(a)) = (m.file.as_ref().and_then(|f| self.core.attach_sniffed.get(&f.addr())).copied(), m.attach.as_mut()) {
                                a.kind = crate::types::AttachKind::reconcile(local, a.kind);
                            }
                        }
                    }
                }
                None => {
                    crate::logf!("attach: head {}… is held but would not read — its rows stay bare this session", hex::encode(&hh[..4]));
                    self.head_failed.insert(hh);
                }
            }
        }
        self.msg_wrap = None;
        self.core.mark_dirty();
    }

    /// Decoded previews the worker finished: into the cache (a failure is remembered as None so the walk stops asking), the wrap re-measures (the band grows to the preview size).
    pub(super) fn drain_img_decoded(&mut self) {
        while let Ok((hash, px)) = self.img_decoded_rx.try_recv() {
            self.img_pending.remove(&hash);
            self.img_cache.insert(hash, px);
            self.msg_wrap = None;
            self.core.mark_dirty();
        }
    }

    /// Preview wants the last render collected: a held preview blob → decode job; a missing one → one fetch per session (the friend + every sibling answer).
    pub(super) fn drain_img_wants(&mut self) {
        let wants = std::mem::take(&mut self.img_wants);
        let Some(seed) = self.core.messenger_root() else {
            return;
        };
        for (peer, hash, held, from_original) in wants {
            if self.img_cache.contains_key(&hash) || self.img_pending.contains(&hash) {
                continue;
            }
            if held {
                self.img_pending.insert(hash);
                let tx = self.img_decoded_tx.clone();
                queue_job(&self.core.seal_job_tx, move || {
                    let out = crate::storage::blob_load(&seed, &hash).and_then(|b| {
                        if from_original {
                            crate::ui::attach_preview::preview_from_original(&b, crate::types::sniff(&b, ""))
                        } else {
                            // A headed row addresses its preview at the HEAD, which carries the preview bytes inside.
                            crate::ui::attach_preview::decode_preview_blob(&b)
                                .or_else(|| crate::types::AttachHead::parse(&b).and_then(|h| h.preview).and_then(|p| crate::ui::attach_preview::decode_preview_blob(&p)))
                        }
                    });
                    crate::log_err!(tx.send((hash, out)), "hand an attachment preview to the UI");
                });
            } else if from_original {
                // The original itself is missing: the fleet replication sweep fetches it; the picture follows once it lands.
                continue;
            } else if self.core.attach_auto_fetched.insert(hash) {
                if let Some(ci) = self.core.contacts.iter().position(|c| c.handle_hash == peer) {
                    self.core.attach_fetch(ci, &hash);
                }
            }
        }
    }
}
