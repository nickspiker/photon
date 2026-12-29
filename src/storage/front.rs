//! THE FRONT PAGE AND THE FACES (the owner, 2026-12-27: "group contact names and a few other items that we read right out the gate so ideally we have a few disk reads, not a thousand upon launch").
//!
//! Two values of the vault hold what the first frame of a launch draws, so a launch reads two values and draws, and everything else loads behind the drawn list:
//! - `front`: the window's place and size, the zoom, and the list as it draws, one row a conversation in its drawn order (the name, whether it is a real name, the colour's digest, the unread cue, the avatar's gradient seed, a group's pie).
//! - `faces`: every listed friend's picture as the vault holds it, with the pin that opens it, in one value.
//!
//! BOTH ARE COPIES. The source of each thing stays where it was (a contact's state, a conversation's state, the settings, each avatar's own value), and the copy is rewritten whenever what it would draw differs from what it holds (photon_app/front.rs: the owner, 2026-12-27, "rewrite upon change").
//! A copy that is behind its source is a list drawn a few hundred milliseconds from stale words, then drawn again from the source when the load lands; nothing is ever decided from a copy.

use crate::storage::FlatStorage;
use vsf::file_format::VsfSection;
use vsf::types::Tensor;
use vsf::VsfType;

/// One slice of a group's pie: a standing member's gradient seed, and the member (their party id), whose picture fills the slice where this device holds it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PieSlice {
    pub seed: u64,
    pub who: [u8; 32],
}

/// One row of the list as it draws.
#[derive(Clone, Debug, PartialEq)]
pub struct FrontRow {
    /// The name as the row shows it.
    pub name: String,
    /// Whether the name is one a person chose: a placeholder draws sheared.
    pub real_name: bool,
    /// The digest the row's colour is drawn from; None is our own grey (a conversation with nobody else in it).
    pub digest: Option<[u8; 32]>,
    pub unread: bool,
    /// The seed of the gradient the row wears where it has no picture.
    pub gradient_seed: u64,
    /// A group's pie, one slice a standing member; None is a person's row.
    pub pie: Option<Vec<PieSlice>>,
    /// The key of this row's picture in the faces value (a friend's handle hash), where the vault holds one.
    pub face: Option<[u8; 32]>,
}

/// What the first frame of a launch draws.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct FrontPage {
    /// The window's place, in fluor's desktop units (settings: display.window.pos).
    pub window_pos: Option<[i32; 2]>,
    /// The window's size (settings: display.window.size).
    pub window_size: Option<[u32; 2]>,
    /// This device's zoom (settings: display.zoom).
    pub zoom: Option<f32>,
    pub rows: Vec<FrontRow>,
}

/// One friend's picture as the vault holds it under its own key, and the pin that opens it.
#[derive(Clone, PartialEq)]
pub struct Face {
    pub key: [u8; 32],
    pub pin: [u8; 64],
    pub held: Vec<u8>,
}

fn front_addr(storage: &FlatStorage) -> [u8; 32] {
    crate::storage::vault_key("front", &storage.vault_seed())
}

fn faces_addr(storage: &FlatStorage) -> [u8; 32] {
    crate::storage::vault_key("faces", &storage.vault_seed())
}

fn document(section: VsfSection) -> Result<Vec<u8>, String> {
    vsf::VsfBuilder::new().add_section_direct(section).build().map_err(|e| format!("front: {e}"))
}

fn section_of(doc: &[u8]) -> Result<VsfSection, String> {
    let (header, end) = vsf::verification::read_verified(doc, None).map_err(|e| format!("front: {e}"))?;
    header.primary_section(doc, end).map_err(|e| format!("front: {e}"))
}

pub fn encode_page(page: &FrontPage) -> Result<Vec<u8>, String> {
    let mut sec = VsfSection::new("front");
    if let Some(p) = page.window_pos {
        sec.add_field("window_pos", VsfType::t_i5(Tensor::new(vec![2], p.to_vec())));
    }
    if let Some(s) = page.window_size {
        sec.add_field("window_size", VsfType::t_u5(Tensor::new(vec![2], s.to_vec())));
    }
    if let Some(z) = page.zoom {
        sec.add_field("zoom", VsfType::f5(z));
    }
    for row in &page.rows {
        let mut r = VsfSection::new("row");
        r.set_text("name", row.name.as_str());
        if row.real_name {
            r.add_flag("real_name");
        }
        if let Some(d) = row.digest {
            r.add_field("digest", VsfType::hb(d.to_vec()));
        }
        if row.unread {
            r.add_flag("unread");
        }
        r.set_uint("gradient", row.gradient_seed);
        if let Some(pie) = &row.pie {
            // A group with nobody else in it has a pie of no slices, which is not a person's row: the flag says which.
            r.add_flag("group");
            for slice in pie {
                let mut s = VsfSection::new("slice");
                s.set_uint("seed", slice.seed);
                s.add_field("who", VsfType::hb(slice.who.to_vec()));
                r.add_nested_section(s);
            }
        }
        if let Some(f) = row.face {
            r.add_field("face", VsfType::hb(f.to_vec()));
        }
        sec.add_nested_section(r);
    }
    document(sec)
}

pub fn decode_page(doc: &[u8]) -> Result<FrontPage, String> {
    let sec = section_of(doc)?;
    let mut page = FrontPage::default();
    // WHY the length checks: the tensors come from a document, and a pair is read by its two places.
    if let Some(VsfType::t_i5(t)) = sec.get_field("window_pos").and_then(|f| f.values.first()) {
        if let [x, y] = t.data[..] {
            page.window_pos = Some([x, y]);
        }
    }
    if let Some(VsfType::t_u5(t)) = sec.get_field("window_size").and_then(|f| f.values.first()) {
        if let [w, h] = t.data[..] {
            page.window_size = Some([w, h]);
        }
    }
    if let Some(VsfType::f5(z)) = sec.get_field("zoom").and_then(|f| f.values.first()) {
        page.zoom = Some(*z);
    }
    for r in sec.nested_sections("row") {
        page.rows.push(FrontRow {
            name: r.text("name").unwrap_or_default().to_string(),
            real_name: r.flag("real_name"),
            digest: r.bytes32("digest"),
            unread: r.flag("unread"),
            gradient_seed: r.uint("gradient").ok_or("front: a row with no gradient")?,
            pie: match r.flag("group") {
                true => Some(r.nested_sections("slice").map(|s| Some(PieSlice { seed: s.uint("seed")?, who: s.bytes32("who")? })).collect::<Option<Vec<_>>>().ok_or("front: a slice with no seed or no member")?),
                false => None,
            },
            face: r.bytes32("face"),
        });
    }
    Ok(page)
}

fn encode_faces(faces: &[Face]) -> Result<Vec<u8>, String> {
    let mut sec = VsfSection::new("faces");
    for f in faces {
        let mut s = VsfSection::new("face");
        s.add_field("key", VsfType::hb(f.key.to_vec()));
        s.add_field("pin", VsfType::ge(f.pin.to_vec()));
        s.add_field("held", VsfType::v(b'b', f.held.clone()));
        sec.add_nested_section(s);
    }
    document(sec)
}

fn decode_faces(doc: &[u8]) -> Result<Vec<Face>, String> {
    let sec = section_of(doc)?;
    let mut faces = Vec::new();
    for s in sec.nested_sections("face") {
        let first = |n: &str| s.get_field(n).and_then(|f| f.values.first());
        let (Some(key), Some(VsfType::ge(pin)), Some(VsfType::v(b'b', held))) = (s.bytes32("key"), first("pin"), first("held")) else {
            return Err("front: a face without its key, pin or picture".to_string());
        };
        // WHY: the pin is a field of a document, and the type holds any length.
        let Ok(pin) = <[u8; 64]>::try_from(pin.as_slice()) else {
            return Err("front: a pin that is not 64 bytes".to_string());
        };
        faces.push(Face { key, pin, held: held.clone() });
    }
    Ok(faces)
}

/// Write `doc` at `addr` unless what the vault holds there already reads as the same thing (`same`, over the held document: two documents of one thing differ in their header's time).
fn store(storage: &FlatStorage, addr: &[u8; 32], doc: Vec<u8>, same: impl FnOnce(&[u8]) -> bool) -> Result<bool, String> {
    if matches!(storage.read_addr(addr), Ok(Some(held)) if same(&held)) {
        return Ok(false);
    }
    storage.write_addr(addr, &doc).map_err(|e| format!("front: {e}"))?;
    Ok(true)
}

/// The front page into the vault, when it differs from the one held. Never on the thread that draws.
pub fn store_page(storage: &FlatStorage, page: &FrontPage) -> Result<bool, String> {
    store(storage, &front_addr(storage), encode_page(page)?, |held| decode_page(held).is_ok_and(|h| h == *page))
}

/// The faces value built from each listed friend's own avatar value, into the vault when it differs from the one held. Never on the thread that draws.
pub fn store_faces(storage: &FlatStorage, listed: &[([u8; 32], [u8; 64])]) -> Result<bool, String> {
    let addrs: Vec<[u8; 32]> = listed.iter().map(|(key, _)| crate::storage::vault_key("avatar", key)).collect();
    // One value that does not open fails the whole batch; then each is read alone and that one is simply not held.
    let held = storage.read_addr_batch(&addrs).unwrap_or_else(|_| addrs.iter().map(|a| storage.read_addr(a).ok().flatten()).collect());
    let faces: Vec<Face> = listed.iter().zip(held).filter_map(|((key, pin), held)| held.map(|held| Face { key: *key, pin: *pin, held })).collect();
    store(storage, &faces_addr(storage), encode_faces(&faces)?, |held| decode_faces(held).is_ok_and(|h| h == faces))
}

/// The front page and the faces as the vault holds them: two reads in one turn of the vault. None where there is no front page yet, or it does not read.
pub fn load(storage: &FlatStorage) -> Option<(FrontPage, Vec<Face>)> {
    let both = storage.read_addr_batch(&[front_addr(storage), faces_addr(storage)]).ok()?;
    let [page, faces] = <[Option<Vec<u8>>; 2]>::try_from(both).ok()?;
    let page = match decode_page(&page?) {
        Ok(p) => p,
        Err(e) => {
            crate::logf!("FRONT: the held front page does not read ({})", e);
            return None;
        }
    };
    let faces = faces.and_then(|f| decode_faces(&f).map_err(|e| crate::logf!("FRONT: the held faces do not read ({})", e)).ok()).unwrap_or_default();
    Some((page, faces))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_front_page_reads_back_as_written() {
        let page = FrontPage {
            window_pos: Some([-40, 828]),
            window_size: Some([536, 960]),
            zoom: Some(1.25),
            rows: vec![
                FrontRow { name: "A friend".into(), real_name: true, digest: Some([7; 32]), unread: true, gradient_seed: u64::MAX, pie: None, face: Some([9; 32]) },
                FrontRow { name: String::new(), real_name: false, digest: None, unread: false, gradient_seed: 0, pie: Some(vec![PieSlice { seed: 1, who: [2; 32] }, PieSlice { seed: u64::MAX, who: [3; 32] }]), face: None },
                FrontRow { name: "An atom".into(), real_name: true, digest: Some([1; 32]), unread: false, gradient_seed: 5, pie: Some(Vec::new()), face: None },
            ],
        };
        let doc = encode_page(&page).unwrap();
        assert_eq!(decode_page(&doc).unwrap(), page);
        assert_eq!(decode_page(&encode_page(&FrontPage::default()).unwrap()).unwrap(), FrontPage::default());
    }

    #[test]
    fn faces_read_back_as_written() {
        let faces = vec![Face { key: [3; 32], pin: [4; 64], held: vec![1, 2, 3, 4, 5] }, Face { key: [5; 32], pin: [0; 64], held: Vec::new() }];
        let doc = encode_faces(&faces).unwrap();
        assert!(decode_faces(&doc).unwrap() == faces);
        assert!(decode_faces(&encode_faces(&[]).unwrap()).unwrap().is_empty());
    }
}
