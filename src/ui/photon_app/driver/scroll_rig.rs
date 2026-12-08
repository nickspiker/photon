//! A desktop render rig at the Pro's panel (1344 × 2992 under the safe circle): a fling in a long conversation and down the contacts, a conversation left at rest, one back-filled by a sibling's history pages, and a cold launch's contact marks, each frame drawn as fluor's ferros host draws it (the app's rects, the scroll hint taken unless the frame is one whole rect, the rects cleared, the render told the hint it rode), counted, and held to the frame drawn whole at the same state.
//! Run it with `cargo test --lib scroll_rig -- --ignored --nocapture --test-threads=1`: it prints the frames on the memmove, the part of the frame drawn and the render's time a frame.
//! It lays out the UI alone (`init_display`): no vault, no network, no thread of the core.

use super::*;
use fluor::canvas::{Damage, DamageRects, PixelRect};

struct NullWindow;
impl fluor::host::window_handle::WindowHandle for NullWindow {
    fn request_redraw(&self) {}
}

/// The Pro's panel.
const W: usize = 1344;
const H: usize = 2992;

struct Rig {
    app: PhotonApp,
    text: fluor::text::TextRenderer,
    clip: Vec<u8>,
    damage: Damage,
    /// The frame as the host keeps it: moved by each hint it takes, cleared and drawn in each frame's rects.
    scratch: Vec<Px>,
    /// Each drawn frame printed with its rects and the lines that asked for it.
    verbose: bool,
}

#[derive(Default)]
struct Tally {
    frames: u32,
    hinted: u32,
    whole: u32,
    drawn_px: u64,
    render_us: u128,
    worst_us: u128,
    /// Frames whose pixels were not the frame drawn whole at the same state.
    wrong: u32,
    /// Frames whose rows' tap bookkeeping (hit rows, link targets, wave bands, attachment visuals) was not the frame drawn whole's.
    stale: u32,
}

macro_rules! ctx {
    ($r:expr, $clip:expr, $rects:expr, $scroll:expr) => {
        Context {
            viewport: Viewport::new(W as u32, H as u32),
            text: &mut $r.text,
            clip_mask: &mut $r.clip,
            damage: &mut $r.damage,
            damage_clip: $clip,
            damage_rects: $rects,
            scroll: $scroll,
            window: &NullWindow,
            modifiers: Default::default(),
            cursor_x: (W >> 1) as Coord,
            cursor_y: (H >> 1) as Coord,
            is_maximized: true,
            window_origin: (0, 0),
            pressed_hit: HIT_NONE,
            layers: None,
        }
    };
}

impl Rig {
    /// Photon on `screen`, signed in as an alias with 64 contacts and a 600-row conversation with the third of them open.
    fn new(screen: AppState) -> Self {
        crate::ui::set_safe_circle(crate::ui::SafeCircle::of_panel(W, H));
        let mut r = Rig { app: PhotonApp::new(), text: fluor::text::TextRenderer::new(), clip: vec![255; W * H], damage: Damage::new(), scratch: vec![Px::default(); W * H], verbose: false };
        let full = PixelRect::new(0, 0, W, H);
        {
            let mut ctx = ctx!(r, full, DamageRects::EMPTY, None);
            r.app.init_display(&mut ctx);
            r.app.on_resize(W as u32, H as u32, &mut ctx);
        }
        let me = [1u8; 32];
        let them = [2u8; 32];
        r.app.core.set_device_keypair(crate::network::fgtw::derive_device_keypair(&[7u8; 32]));
        r.app.core.photon_keys = Some(crate::crypto::photon_keys::PhotonKeys::new([9u8; 32], [8u8; 32], me, Vec::new(), None));
        for k in 0..64u8 {
            let mut pid = them;
            pid[31] = k;
            let mut c = crate::types::Contact::from_pin([0u8; 64], [k ^ 0x5a; 32], pid, None);
            c.published_name = format!("Person {}", (b'A' + (k % 26)) as char);
            r.app.core.contacts.push(c);
        }
        let mut conv = crate::types::Conversation::new([me, them]);
        let words = ["so", "the", "beam", "landed", "on", "the", "pro", "and", "scrolling", "feels", "almost", "right", "but", "not", "quite", "yet", "today"];
        for i in 0..600usize {
            let n = 3 + (i * 7) % 40;
            let body: Vec<&str> = (0..n).map(|k| words[(i + k * 3) % words.len()]).collect();
            conv.messages.push(crate::types::ChatMessage::new_with_timestamp(body.join(" "), i % 3 == 0, 1_000_000_000_000 + i as i64 * 1_000_000_000));
            // Every third row's second word a link, so the link targets of a frame drawn in part are held to the whole frame's too.
            if i % 3 == 0 {
                let m = conv.messages.last_mut().unwrap();
                let s = m.content.find(' ').unwrap() + 1;
                let len = m.content[s..].find(' ').unwrap_or(m.content.len() - s);
                m.marks.push(crate::types::MessageMark { kind: 1, start: s, len, dest: "https://example.org".to_string() });
            }
        }
        conv.hydrated = true;
        r.app.core.look_at(Some(conv.id()));
        r.app.core.conversations.push(conv);
        if !matches!(screen, crate::ui::AppState::Launch(_)) {
            r.app.core.phase = super::super::app_core::Phase::Attested;
        }
        r.app.state = screen;
        r
    }

    /// One frame as the ferros host draws it (fluor host/ferros `draw`).
    fn frame(&mut self, t: &mut Tally) {
        let full = PixelRect::new(0, 0, W, H);
        {
            let mut ctx = ctx!(self, full, DamageRects::EMPTY, None);
            self.app.tick(&mut ctx);
        }
        let mut out = [PixelRect::empty(); fluor::canvas::DAMAGE_RECTS];
        let n = self.app.damage_rects(Viewport::new(W as u32, H as u32), &mut out);
        if n == 0 {
            return;
        }
        let rects = DamageRects::from_slice(&out[..n]).cut(W, H);
        if self.verbose {
            println!("  frame of {:?}, asks {:?}, dirty {} from {:?} line {}", rects.as_slice(), self.app.core.frame_why, self.app.core.scene_dirty, self.app.dirty_event, self.app.dirty_blame_line);
        }
        let mut applied = None;
        if rects.as_slice() != [full] {
            if let Some((rect, dy)) = self.app.scroll_hint(Viewport::new(W as u32, H as u32)) {
                fluor::paint::scroll_copy_rect(&mut self.scratch, W, H, rect.x0, rect.y0, rect.x1, rect.y1, dy);
                applied = Some((rect, dy));
                t.hinted += 1;
            }
        } else {
            t.whole += 1;
            println!("  whole at {:?}, scene_dirty {} from {:?} line {} before tick {} after render {} why {:?}", self.app.pane_offset_and_max(), self.app.core.scene_dirty, self.app.dirty_event, self.app.dirty_blame_line, self.app.dirty_before_tick, self.app.dirty_after_render, self.app.core.frame_why);
        }
        for r in rects.as_slice() {
            for y in r.y0..r.y1 {
                self.scratch[y * W + r.x0..y * W + r.x1].fill(Px::default());
            }
        }
        let t0 = std::time::Instant::now();
        {
            let mut scratch = std::mem::take(&mut self.scratch);
            let mut ctx = ctx!(self, rects.bbox(), rects, applied);
            self.app.render(&mut scratch, &mut ctx);
            self.scratch = scratch;
        }
        let us = t0.elapsed().as_micros();
        t.frames += 1;
        t.drawn_px += rects.area() as u64;
        t.render_us += us;
        t.worst_us = t.worst_us.max(us);
    }

    /// A finger's pixel step on the open pane, as a fling's frame hands it.
    fn scroll(&mut self, dy: isize) {
        let full = PixelRect::new(0, 0, W, H);
        let mut ctx = ctx!(self, full, DamageRects::EMPTY, None);
        self.app.pane_scroll(&mut ctx, dy, true, true);
    }

    /// Whether the frame the host holds is the frame drawn whole at the same state; the rows that differ printed when not.
    fn matches_whole(&mut self) -> bool {
        let full = PixelRect::new(0, 0, W, H);
        let mut buf = vec![Px::default(); W * H];
        self.app.core.mark_dirty();
        {
            let mut ctx = ctx!(self, full, DamageRects::one(full), None);
            self.app.render(&mut buf, &mut ctx);
        }
        let rows: Vec<usize> = (0..H).filter(|y| self.scratch[y * W..(y + 1) * W] != buf[y * W..(y + 1) * W]).collect();
        if let (Some(a), Some(b)) = (rows.first(), rows.last()) {
            println!("  {} rows differ from the frame drawn whole, {a}..={b}, at {:?}", rows.len(), self.app.pane_offset_and_max());
        }
        rows.is_empty()
    }

    /// The conversation rows' tap bookkeeping the last frame left, as text.
    fn bookkeeping(&self) -> String {
        format!("{:?} {:?} {:?} {:?}", self.app.msg_hit_rows, self.app.msg_link_hits, self.app.msg_wave_bands, self.app.msg_attach_visuals)
    }

    /// A fling `steps` frames one way and back, each frame a pixel slower (`pane_scroll`'s sign: positive moves a conversation into its history and the contacts back up), every frame held to the frame drawn whole.
    fn fling(&mut self, sign: isize, steps: isize) -> Tally {
        let mut t = Tally::default();
        for _ in 0..3 {
            self.frame(&mut t);
        }
        let mut t = Tally::default();
        for v in (1..=steps).rev().chain((1..=steps).rev().map(|v| -v)) {
            self.scroll(sign * v);
            self.frame(&mut t);
            let kept = self.bookkeeping();
            if !self.matches_whole() {
                t.wrong += 1;
            }
            if kept != self.bookkeeping() {
                t.stale += 1;
            }
        }
        t
    }
}

fn report(what: &str, t: &Tally) {
    let n = t.frames.max(1) as u64;
    println!(
        "{what}: {} frames, {} on the memmove, {} drawn whole; drawn {} % of the frame a frame; render {} us a frame, worst {} us; {} frames not the frame drawn whole, {} with stale row bookkeeping",
        t.frames,
        t.hinted,
        t.whole,
        t.drawn_px * 100 / ((W * H) as u64 * n),
        t.render_us / n as u128,
        t.worst_us,
        t.wrong,
        t.stale
    );
}

/// A fling into a long conversation's history and back: the frames between its ends ride the memmove, and every frame is the frame drawn whole.
#[test]
#[ignore]
fn conversation_fling_at_the_pros_size() {
    let mut r = Rig::new(AppState::Conversation);
    let t = r.fling(1, 1 << 5);
    report("conversation", &t);
    assert_eq!(t.wrong, 0, "a memmove frame is the frame drawn whole");
    assert!(t.hinted * 4 >= t.frames * 3, "most of a fling rides the memmove");
}

/// The same down the contacts.
/// Not held to the whole frame: a mark landing from its worker between the two draws differs by itself, and the filters' slat's pills, laid out in a band cut at the search box, land about a pixel off a pure move for the frames they pass under the box (2026-11-21, open).
#[test]
#[ignore]
fn contacts_fling_at_the_pros_size() {
    let mut r = Rig::new(AppState::Ready);
    let t = r.fling(-1, 1 << 5);
    report("contacts", &t);
    assert!(t.hinted * 4 >= t.frames * 3, "most of a fling rides the memmove");
}

/// A conversation left alone, its window attended, at sixty frames a second for `secs` seconds, its newest row `age_secs` old and the ages in arabic (the Pro's base): the frames it drew, each held to the frame drawn whole.
fn idle(age_secs: i64, secs: u64) -> Tally {
    let mut r = at_rest(age_secs);
    let mut t = Tally::default();
    for _ in 0..8 {
        r.frame(&mut t);
    }
    let mut t = Tally::default();
    r.verbose = true;
    let t0 = std::time::Instant::now();
    while t0.elapsed() < std::time::Duration::from_secs(secs) {
        let before = t.frames;
        r.frame(&mut t);
        if t.frames != before {
            let links = r.app.msg_link_hits.clone();
            if !r.matches_whole() {
                t.wrong += 1;
            }
            // Each link's tap target where the whole frame puts it, to within a pixel (a culled run is measured, a drawn one reports its width).
            let near = |a: &(f32, f32, f32, f32, String), b: &(f32, f32, f32, f32, String)| (a.0 - b.0).abs() < 1. && (a.1 - b.1).abs() < 1. && (a.2 - b.2).abs() < 1. && (a.3 - b.3).abs() < 1. && a.4 == b.4;
            if links.is_empty() || links.len() != r.app.msg_link_hits.len() || !links.iter().zip(&r.app.msg_link_hits).all(|(a, b)| near(a, b)) {
                println!("  link targets differ: {} drawn in part, {} whole", links.len(), r.app.msg_link_hits.len());
                t.wrong += 1;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    t
}

/// A conversation whose newest row is a day old, left alone for three seconds: nothing on it changes, and it draws nothing.
/// Until 2026-11-22 the live age the tick watched was the row's age in whole seconds while the strip shows the largest whole unit ("1 d ago"), so on the Pro a conversation drew a whole frame every second at rest.
#[test]
#[ignore]
fn conversation_idle_at_the_pros_size() {
    let t = idle(86_400 + 7, 3);
    report("conversation idle, its newest row a day old", &t);
    assert_eq!(t.frames, 0, "an idle conversation draws nothing");
}

/// A conversation whose newest row is ten seconds old: its strip's age counts the seconds, one frame a second, each only the strip's box, and each the frame drawn whole.
#[test]
#[ignore]
fn conversation_live_age_at_the_pros_size() {
    let t = idle(10, 3);
    report("conversation idle, its newest row ten seconds old", &t);
    assert!(t.frames <= 4, "a frame a second at most");
    assert_eq!(t.whole, 0, "the age alone draws only its own box");
    assert_eq!(t.wrong, 0, "each frame is the frame drawn whole");
}

/// A cold launch's contacts list, none of them with a picture: the frames and the time until every row on the screen wears its mark, the launch's warm of every contact's mark (`prewarm_marks`, as the resume starts it) first when `warm`.
/// The marks are the process's: each test that calls this is run alone, by its whole name.
fn cold_marks(warm: bool) {
    let t0 = std::time::Instant::now();
    let mut r = Rig::new(AppState::Ready);
    if warm {
        super::super::prewarm_marks(r.app.core.contacts.iter().map(|c| super::super::proof_gradient_seed(&c.handle_proof)).collect(), None);
    }
    let mut t = Tally::default();
    let mut every: Option<u32> = None;
    let mut shown_first = 0usize;
    while t0.elapsed() < std::time::Duration::from_secs(2) {
        // The marks held as the frame begins: a row drawn with one wears it (one that lands during the render is drawn by the landing's own frame).
        let before: Vec<u64> = super::super::MARK_RGB_STORE.lock().unwrap().iter().map(|(k, _)| *k).collect();
        let drawn = t.frames;
        r.frame(&mut t);
        if t.frames == drawn {
            std::thread::sleep(std::time::Duration::from_millis(4));
            continue;
        }
        // The rows this frame left on the screen, and how many of them wear their mark.
        let rows: Vec<u64> = r.app.ready_rings.iter().filter_map(|d| match d.key {
            super::super::render::RingKey::Contact(id) => r.app.core.contacts.iter().find(|c| c.id == id).map(|c| super::super::proof_gradient_seed(&c.handle_proof)),
            _ => None,
        }).collect();
        let held = rows.iter().filter(|s| before.contains(s)).count();
        if t.frames == 1 {
            shown_first = held;
            println!("  first frame: {held} of {} rows wear their mark, at {} ms", rows.len(), t0.elapsed().as_millis());
        }
        if held == rows.len() && !rows.is_empty() && every.is_none() {
            every = Some(t.frames);
            println!("  every row wears its mark from frame {}, at {} ms", t.frames, t0.elapsed().as_millis());
        }
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
    report(if warm { "contacts cold start, the launch's warm first" } else { "contacts cold start, the rows' asks alone" }, &t);
    let same = r.matches_whole();
    println!("  marks on the first frame: {shown_first}; the frame held is the frame drawn whole: {same}");
    assert!(every.is_some_and(|f| f <= 3), "every row wears its mark by the frame its landing draws (the first asks, the second may be the layout's own)");
    assert!(same, "the host's frame is the frame drawn whole");
}

/// The rows' own asks: `cargo test --lib scroll_rig::contacts_marks_asked -- --ignored --nocapture`.
#[test]
#[ignore]
fn contacts_marks_asked() {
    cold_marks(false);
}

/// The launch's warm first: `cargo test --lib scroll_rig::contacts_marks_warm -- --ignored --nocapture`.
#[test]
#[ignore]
fn contacts_marks_warm() {
    cold_marks(true);
}

/// The open conversation of a rig, its window attended and the ages in arabic (the Pro's base), its rows a minute apart and the newest, the strip's unasked row, stamped `age_secs` ago.
fn at_rest(age_secs: i64) -> Rig {
    crate::platform::desktop_notify::set_window_visible(true);
    crate::platform::desktop_notify::set_window_focused(true);
    crate::set_num_base(crate::NumBase::Arabic);
    let mut r = Rig::new(AppState::Conversation);
    let now = vsf::eagle_time_oscillations();
    let conv = r.app.core.conversations.last_mut().unwrap();
    let n = conv.messages.len() as i64;
    for (i, m) in conv.messages.iter_mut().enumerate() {
        m.timestamp = now - (age_secs + (n - 1 - i as i64) * 60) * crate::OSC_PER_SEC;
    }
    r
}

/// A sibling's history page of `rows` rows, a minute apart, all older than `before`, as its page handler hands it to the merge.
fn older_page(before: i64, rows: i64) -> Vec<crate::network::history_pages::HistoryRow> {
    let words = ["the", "walk", "brought", "back", "an", "older", "row", "from", "the", "sibling"];
    (0..rows)
        .map(|k| {
            let body: Vec<&str> = (0..3 + (k as usize * 5) % 20).map(|w| words[(k as usize + w) % words.len()]).collect();
            crate::network::history_pages::HistoryRow::from_message(&crate::types::ChatMessage::new_with_timestamp(body.join(" "), k % 2 == 0, before - (k + 1) * 60 * crate::OSC_PER_SEC))
        })
        .collect()
}

/// Where the open conversation sits among the conversations (a tick may found others beside it).
fn open_pos(r: &Rig) -> usize {
    r.app.core.conversations.iter().position(|v| Some(v.id()) == r.app.core.active_conversation).expect("the rig opens its conversation")
}

/// One page merged into the open conversation as the history page handler merges it: the merge, then the frame its changed rows ask for (`ask_frame_for_rows`).
fn merge_page(r: &mut Rig, rows: &[crate::network::history_pages::HistoryRow]) -> usize {
    let pos = open_pos(r);
    let m = super::super::conversation::merge_pair_page_rows(&mut r.app.core.conversations[pos], rows, true);
    r.app.ask_frame_for_rows(pos, &m.drawn, false);
    m.drawn.len()
}

/// A long conversation left at rest while a sibling back-fills its history (the Pro 2026-11-22, idle in Jeff's: twelve pages in fifteen seconds, each a whole frame of 68 to 119 ms).
/// Pages of rows older than the screen draw nothing, and the frame the host holds is the frame drawn whole after them, pixel for pixel; a fling into the history they brought, with no frame drawn since, rides the memmove, every frame the frame drawn whole.
/// A page whose row lands among the rows on the screen draws one frame, the list above that row alone, and that frame is the frame drawn whole with the rows' tap bookkeeping a whole frame leaves.
#[test]
#[ignore]
fn conversation_backfill_at_the_pros_size() {
    let mut r = at_rest(86_400 + 7);
    let mut t = Tally::default();
    for _ in 0..8 {
        r.frame(&mut t);
    }
    r.verbose = true;
    let pos = open_pos(&r);
    let held = r.scratch.clone();
    let pages = |r: &mut Rig, t: &mut Tally| {
        let mut landed = 0;
        for _ in 0..12 {
            let oldest = r.app.core.conversations[pos].messages[0].timestamp;
            landed += merge_page(r, &older_page(oldest, 50));
            for _ in 0..4 {
                r.frame(t);
            }
        }
        landed
    };
    let mut t = Tally::default();
    let landed = pages(&mut r, &mut t);
    report("twelve pages of older rows landing at rest", &t);
    println!("  {landed} rows landed, the conversation holds {}", r.app.core.conversations[pos].messages.len());
    assert_eq!(landed, 12 * 50);
    assert_eq!(t.frames, 0, "rows above the screen draw nothing");
    assert!(r.scratch == held, "the frame the host holds is untouched");
    assert!(r.matches_whole(), "and it is the frame drawn whole with the rows landed");

    // Twelve more, then a fling into them with no frame drawn since: the ceiling the last frame measured is a floor now.
    let mut t = Tally::default();
    pages(&mut r, &mut t);
    assert_eq!(t.frames, 0);
    let t = r.fling(1, 1 << 5);
    report("a fling into the history the pages brought", &t);
    assert_eq!(t.wrong, 0, "a memmove frame is the frame drawn whole");
    assert_eq!(t.stale, 0, "and leaves the rows' tap bookkeeping a whole frame does");
    assert!(t.hinted * 4 >= t.frames * 3, "most of a fling rides the memmove");

    // Back at rest at the newest row: a row lands under the third newest row the last frame laid out, on the screen.
    let mut t = Tally::default();
    for _ in 0..8 {
        r.frame(&mut t);
    }
    let v = r.app.conv_view.clone().expect("the frame laid the rows out");
    println!("  the last frame laid out {} rows", v.walked.len());
    let at = v.walked[2].0 - 30 * crate::OSC_PER_SEC;
    let row = crate::network::history_pages::HistoryRow::from_message(&crate::types::ChatMessage::new_with_timestamp("a row the walk found on the screen".to_string(), false, at));
    let mut t = Tally::default();
    assert_eq!(merge_page(&mut r, &[row]), 1);
    for _ in 0..4 {
        r.frame(&mut t);
    }
    report("a page whose row lands on the screen", &t);
    let kept = r.bookkeeping();
    assert_eq!(t.frames, 1, "one frame");
    assert_eq!(t.whole, 0, "the list above the row alone");
    assert!(r.matches_whole(), "the frame drawn whole");
    assert_eq!(kept, r.bookkeeping(), "the rows' tap bookkeeping a whole frame leaves");
}

impl Rig {
    /// The frame drawn whole at the rig's state, as one blake3 of its pixels.
    fn whole_digest(&mut self) -> String {
        let full = PixelRect::new(0, 0, W, H);
        let mut buf = vec![Px::default(); W * H];
        self.app.core.mark_dirty();
        {
            let mut ctx = ctx!(self, full, DamageRects::one(full), None);
            self.app.render(&mut buf, &mut ctx);
        }
        let bytes: Vec<u8> = buf.iter().flat_map(|p| p.to_le_bytes()).collect();
        blake3::hash(&bytes).to_hex()[..16].to_string()
    }
}

/// Whole frames at the Pro's size as blake3 digests, printed: the attest screen, a conversation at rest and scrolled into its history, each twice from a rig of its own (the two must agree, or the frame is not a function of the state).
/// A change meant to leave every pixel alone is checked by running it before and after: `cargo test --lib scroll_rig::whole_frames_digest -- --ignored --nocapture` (2026-11-22: the noise and the chrome laid thru fluor's `Context::lay_noise` and `Context::lay_chrome`).
#[test]
#[ignore]
fn whole_frames_digest() {
    let one = || {
        let mut t = Tally::default();
        let mut launch = Rig::new(AppState::Launch(LaunchState::Fresh));
        for _ in 0..3 {
            launch.frame(&mut t);
        }
        let a = launch.whole_digest();
        let mut r = Rig::new(AppState::Conversation);
        for _ in 0..3 {
            r.frame(&mut t);
        }
        let b = r.whole_digest();
        r.scroll(1 << 8);
        for _ in 0..3 {
            r.frame(&mut t);
        }
        let c = r.whole_digest();
        [a, b, c]
    };
    let (x, y) = (one(), one());
    println!("whole frames digest: attest {}, conversation {}, scrolled {}", x[0], x[1], x[2]);
    assert_eq!(x, y, "the same state draws the same frame");
}

/// A conversation's whole frame laid in layers, as for a ferros display that composes them (fluor `Context::layers`): the noise handed over as parameters and the chrome in a layer of its own.
/// Laid back under the frame, the noise makes every pixel outside the chrome's box the frame drawn flat, and every pixel the chrome's layer covers whole is the flat frame's; nothing of the chrome's layer lies outside its box.
#[test]
#[ignore]
fn layered_frame_is_the_flat_frame() {
    use fluor::pixel::Pixel;
    let mut r = Rig::new(AppState::Conversation);
    let mut t = Tally::default();
    for _ in 0..3 {
        r.frame(&mut t);
    }
    let full = PixelRect::new(0, 0, W, H);
    let mut flat = vec![Px::default(); W * H];
    r.app.core.mark_dirty();
    {
        let mut ctx = ctx!(r, full, DamageRects::one(full), None);
        r.app.render(&mut flat, &mut ctx);
    }
    let mut layers = fluor::host::app::Layers::new::<Px>(W, H);
    let mut buf = vec![Px::default(); W * H];
    r.app.core.mark_dirty();
    {
        let mut ctx = ctx!(r, full, DamageRects::one(full), None);
        ctx.layers = Some(&mut layers);
        r.app.render(&mut buf, &mut ctx);
    }
    let noise = layers.noise.expect("the frame lays its noise");
    assert_eq!((noise.axis, noise.clip, noise.frame), (W >> 1, None, 0));
    assert!(buf.iter().any(|&p| p == Px::EMPTY), "the noise is not in the frame");
    noise.lay_over(&mut fluor::canvas::Canvas::new(&mut buf, W, H, &mut Damage::new()), &[full]);
    let b = layers.chrome_box;
    assert!(!b.is_empty() && b != full, "the chrome's layer is its own box: {b:?}");
    let chrome = layers.chrome::<Px>();
    let (mut whole, mut outside) = (0usize, 0usize);
    for y in 0..H {
        for x in 0..W {
            let i = y * W + x;
            if (b.x0..b.x1).contains(&x) && (b.y0..b.y1).contains(&y) {
                if chrome[i].alpha() == Px::ONE {
                    assert_eq!(chrome[i], flat[i], "the chrome's layer at {x}, {y}");
                    whole += 1;
                }
            } else {
                assert_eq!((chrome[i], buf[i]), (Px::EMPTY, flat[i]), "outside the chrome's box at {x}, {y}");
                outside += 1;
            }
        }
    }
    println!("layered frame: the chrome's box {b:?}, {whole} pixels of it whole, {outside} outside it as the flat frame");
    assert!(whole > 0 && outside > 0);
}
