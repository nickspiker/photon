//! THE FRONT PAGE, kept and shown (storage/front.rs holds the two values; the owner, 2026-12-27: settings and contacts read, the window drawn from them, then the avatars, then the rest).
//!
//! SHOWN: a launch that remembers its session reads the front page and the faces the moment the vault opens, and the first frame is the list drawn from them, in its place, at its size and zoom, before one contact is loaded.
//! The rows are for the eye alone: none takes a tap, none is a contact, and the load that lands behind them replaces them whole.
//! KEPT: after every tick that drew, the page the list would draw now is compared with the one last written, and a different one goes to the writer's thread, which never runs on the thread that draws.

use super::{dm_conversation, molecule_digest, proof_gradient_seed, ready_admits_contact, ready_admits_group, relationship_digest, AppState, PhotonApp, ReadyFilter};
use crate::storage::front::{FrontPage, FrontRow, PieSlice};
use crate::storage::molecule::MoleculePhase;
use crate::storage::FlatStorage;
use std::sync::Arc;

/// The front page as the launch's worker hands it over: the page, and each face decoded to pixels.
pub struct FrontLoaded {
    pub page: FrontPage,
    pub faces: Vec<([u8; 32], Vec<u8>)>,
}

/// One decoded face and its copy at the row's diameter.
pub(super) struct FaceShown {
    pub(super) key: [u8; 32],
    pub(super) pixels: Vec<u8>,
    pub(super) scaled: Option<Vec<u8>>,
    pub(super) diameter: usize,
}

/// The front page while it is on the screen.
pub(super) struct FrontShown {
    pub(super) rows: Vec<FrontRow>,
    pub(super) faces: Vec<FaceShown>,
    /// Each row's name wrapped at the row's width, by the frame's layout pass.
    pub(super) lines: Vec<Vec<String>>,
}

/// What the writer's thread is handed.
pub(super) enum FrontJob {
    Page(FrontPage),
    /// Every listed friend with a picture: the handle hash its avatar is keyed by, and the pin that opens it.
    Faces(Vec<([u8; 32], [u8; 64])>),
}

/// Read the front page and the faces and decode the faces, a thread each. On the launch's worker, the moment the vault is open.
pub fn load(storage: &FlatStorage) -> Option<FrontLoaded> {
    let t = std::time::Instant::now();
    let (page, held) = crate::storage::front::load(storage)?;
    let faces: Vec<([u8; 32], Vec<u8>)> = std::thread::scope(|scope| {
        let jobs: Vec<_> = held.iter().map(|f| scope.spawn(move || crate::ui::avatar::decode_held(&f.held, &f.pin).0.map(|px| (f.key, px)))).collect();
        jobs.into_iter().filter_map(|j| j.join().ok().flatten()).collect()
    });
    crate::logf!("FRONT: {} row(s) and {} face(s) read and decoded in {} ms", page.rows.len(), faces.len(), t.elapsed().as_millis());
    Some(FrontLoaded { page, faces })
}

/// The pictures a pie of these slices needs, scaled for `diam` and held in `PhotonApp::pie_faces` (a function of the two fields, so a paint that holds the chrome can call it): each member who is a friend with a picture here, scaled once for a diameter.
pub(super) fn pie_faces_ready(held: &mut Vec<([u8; 32], usize, Vec<u8>)>, contacts: &[crate::types::Contact], pie: &[PieSlice], diam: usize) {
    for slice in pie {
        if held.iter().any(|(who, d, _)| *who == slice.who && *d == diam) {
            continue;
        }
        let Some(base) = contacts.iter().find(|c| c.handle_hash == slice.who).and_then(|c| c.avatar_pixels.as_ref()) else {
            continue;
        };
        let scaled = crate::ui::avatar_render::update_avatar_scaled(base, crate::ui::avatar::AVATAR_SIZE, diam);
        // A member is drawn at two diameters at most (the list's and the panel's), and a resize walks thru many: the copies for this member at any other diameter go as the new one comes, so the cache holds what the screen shows and not every size it has been.
        let copies = held.iter().filter(|(who, ..)| *who == slice.who).count();
        if copies > 1 {
            let oldest = held.iter().position(|(who, ..)| *who == slice.who).unwrap();
            held.remove(oldest);
        }
        held.push((slice.who, diam, scaled));
    }
}

impl PhotonApp {
    /// The front page in hand at the launch: the window asked into its place and zoom before its first frame, and the list shown from the page until the load lands.
    pub(super) fn adopt_front(&mut self, loaded: Option<FrontLoaded>) {
        let Some(FrontLoaded { page, faces }) = loaded else { return };
        if let Some(z) = page.zoom.filter(|z| z.is_finite() && *z > 0.) {
            self.pending_zoom_restore = Some(z);
        }
        if let (Some([x, y]), Some([w, h])) = (page.window_pos, page.window_size) {
            if w > 0 && h > 0 {
                self.pending_geometry_restore = Some((x, y, w, h));
            }
        }
        // The page is a copy of this device's own settings, rewritten whenever they change, so this WAS the launch's one restore (settings.rs): the load that follows does not ask the host again for what it was just given.
        self.zoom_restored = true;
        // A page of no rows is a person with nobody yet: the launch screen says more than an empty list would.
        if page.rows.is_empty() || !matches!(self.state, AppState::Launch(_)) {
            return;
        }
        crate::logf!("FRONT: the list is drawn from the front page, {} row(s), until the load lands", page.rows.len());
        self.front = Some(FrontShown {
            lines: Vec::new(),
            faces: faces.into_iter().map(|(key, pixels)| FaceShown { key, pixels, scaled: None, diameter: 0 }).collect(),
            rows: page.rows.clone(),
        });
        // What the vault holds is what was last written.
        self.front_written = Some(page);
        self.state = AppState::Ready;
        self.core.mark_dirty();
    }

    /// The load landed (or failed): the list is the contacts' from here.
    pub(super) fn drop_front(&mut self) {
        if self.front.take().is_some() {
            self.core.mark_dirty();
        }
    }

    /// The page the list would draw now, and every listed friend with a picture.
    /// The rows and their order are the Ready list's under All with nothing typed (render.rs, `matching` and its sort): invitations are left to the load, their pills being taps.
    fn front_page_now(&self) -> (FrontPage, Vec<([u8; 32], [u8; 64])>) {
        let us = self.core.own_party_id().unwrap_or([0u8; 32]);
        let seed = self.core.session.as_ref().map(|se| se.identity_seed);
        let settings = self.core.fleet_settings.as_ref();
        let newest = |conv: Option<&crate::types::Conversation>| conv.map(|v| v.messages.as_slice()).unwrap_or(&[]).iter().filter(|m| !m.is_control() && !m.deleted).map(|m| m.timestamp).max().unwrap_or(i64::MIN);
        // (unread first, newest first), then the row.
        let mut rows: Vec<((u8, std::cmp::Reverse<i64>), FrontRow)> = Vec::new();
        let mut listed: Vec<([u8; 32], [u8; 64])> = Vec::new();
        for c in self.core.contacts.iter().filter(|c| ready_admits_contact(ReadyFilter::All, c, &us)) {
            let conv = dm_conversation(&self.core.conversations, &us, c);
            let unread = conv.is_some_and(|v| v.unread_count > 0);
            if c.avatar_pixels.is_some() {
                listed.push((c.handle_hash, c.avatar_pin));
            }
            rows.push((
                (1 + u8::from(!unread), std::cmp::Reverse(newest(conv))),
                FrontRow {
                    name: super::contact_visible_name(c, seed.as_ref(), settings),
                    real_name: c.has_real_name(),
                    digest: (c.remote_count(&us) > 0).then(|| relationship_digest(&c.handle_hash, &us)),
                    unread,
                    gradient_seed: proof_gradient_seed(&c.handle_proof),
                    pie: None,
                    face: c.avatar_pixels.is_some().then_some(c.handle_hash),
                },
            ));
        }
        for (gid, roster) in self.core.molecule_rosters.iter().filter(|(g, r)| !self.core.molecule_is_left(g) && ready_admits_group(ReadyFilter::All, r.standing().len())) {
            let conv = self.core.conversations.iter().find(|v| v.id().as_bytes() == &gid.0);
            let unread = conv.is_some_and(|v| v.unread_count > 0);
            let phase = self.core.molecule_locals.iter().find(|(g, _)| g == gid).map(|(_, l)| l.phase).unwrap_or_default();
            rows.push((
                (1 + u8::from(!unread), std::cmp::Reverse(newest(conv))),
                FrontRow {
                    name: roster.display_title(),
                    real_name: matches!(phase, MoleculePhase::Standing | MoleculePhase::CatchingUp),
                    digest: Some(molecule_digest(gid, &us)),
                    unread,
                    gradient_seed: proof_gradient_seed(&gid.0),
                    pie: Some(roster.standing().iter().filter(|p| **p != us).map(|p| PieSlice { seed: proof_gradient_seed(&roster.members.get(p).map_or(*p, |m| m.handle_proof)), who: *p }).collect()),
                    face: None,
                },
            ));
            // A member whose picture fills a slice is in the faces value too, listed in their own row or not.
            for c in self.core.contacts.iter().filter(|c| c.handle_hash != us && roster.is_standing(&c.handle_hash) && c.avatar_pixels.is_some()) {
                if !listed.iter().any(|(k, _)| *k == c.handle_hash) {
                    listed.push((c.handle_hash, c.avatar_pin));
                }
            }
        }
        // A stable sort, as the list's own: rows of one key keep the order they were gathered in.
        rows.sort_by_key(|(key, _)| *key);
        use crate::storage::fleet_settings::{as_f32, as_i32_pair, as_u32_pair};
        let page = FrontPage {
            window_pos: settings.and_then(|fs| fs.device_local("display.window.pos")).and_then(as_i32_pair).map(|(x, y)| [x, y]),
            window_size: settings.and_then(|fs| fs.device_local("display.window.size")).and_then(as_u32_pair).map(|(w, h)| [w, h]),
            zoom: settings.and_then(|fs| fs.device_local("display.zoom")).and_then(as_f32),
            rows: rows.into_iter().map(|(_, row)| row).collect(),
        };
        (page, listed)
    }

    /// REWRITE UPON CHANGE (the owner, 2026-12-27): after a tick that drew, the page the list would draw now against the one last written; a different one, or a different set of faces, goes to the writer.
    /// Nothing while the front page itself is on the screen, while the resume's load is still out, or before the settings are read (a page written then would lose the window's place).
    pub(super) fn front_keep(&mut self) {
        if self.front.is_some() || self.core.resume_vault_rx.is_some() || self.core.fleet_settings.is_none() || !matches!(self.core.phase, super::app_core::Phase::Attested) {
            return;
        }
        let Some(storage) = self.core.storage.clone() else { return };
        let (page, listed) = self.front_page_now();
        let page_differs = self.front_written.as_ref() != Some(&page);
        let faces_differ = self.faces_dirty || self.faces_listed.as_ref() != Some(&listed);
        if !page_differs && !faces_differ {
            return;
        }
        let tx = match self.front_tx.as_ref() {
            Some(tx) => tx.clone(),
            None => {
                let Some(tx) = front_writer(storage) else { return };
                self.front_tx = Some(tx.clone());
                tx
            }
        };
        if page_differs && tx.send(FrontJob::Page(page.clone())).is_ok() {
            self.front_written = Some(page);
        }
        if faces_differ && tx.send(FrontJob::Faces(listed.clone())).is_ok() {
            self.faces_listed = Some(listed);
            self.faces_dirty = false;
        }
    }
}

/// The writer's thread: each job in the order it was sent, written only where the vault holds something else.
fn front_writer(storage: Arc<FlatStorage>) -> Option<std::sync::mpsc::Sender<FrontJob>> {
    let (tx, rx) = std::sync::mpsc::channel::<FrontJob>();
    let spawned = std::thread::Builder::new().name("front-writer".into()).spawn(move || {
        while let Ok(mut job) = rx.recv() {
            // Several pages sent while one was being written: only the newest of each kind is worth the write.
            let (mut page, mut faces) = (None, None);
            loop {
                match job {
                    FrontJob::Page(p) => page = Some(p),
                    FrontJob::Faces(f) => faces = Some(f),
                }
                match rx.try_recv() {
                    Ok(next) => job = next,
                    Err(_) => break,
                }
            }
            if let Some(p) = page {
                match crate::storage::front::store_page(&storage, &p) {
                    Ok(true) => crate::logf!("FRONT: the front page rewritten, {} row(s)", p.rows.len()),
                    Ok(false) => {}
                    Err(e) => crate::logf!("FRONT: the front page was not written ({})", e),
                }
            }
            if let Some(f) = faces {
                match crate::storage::front::store_faces(&storage, &f) {
                    Ok(true) => crate::logf!("FRONT: the faces rewritten, {} listed", f.len()),
                    Ok(false) => {}
                    Err(e) => crate::logf!("FRONT: the faces were not written ({})", e),
                }
            }
        }
    });
    crate::log_err!(spawned, "the front page writer's thread").then_some(tx)
}
