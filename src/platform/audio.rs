//! Wave audio I/O — the ONE capture/playback surface for waves (docs/waves.md), platform-split under a shared queue core.
//!
//! The wave engine speaks 48kHz mono i16 in 5ms frames (240 samples — the 2026-09-08 latency flag day; was 10ms/480) and never touches a device API: it drains `captured_frames()` and feeds `queue_playback()`. Under that:
//! - **Desktop**: a dedicated audio thread owns the cpal input+output streams (cpal streams are !Send — built and parked on their own thread, torn down when `stop()` clears the active flag). Device-rate/channel conversion happens at the callback edge via a naive linear resampler — correctness first; a better resampler is a drop-in.
//! - **Android**: Kotlin owns AudioRecord/AudioTrack and crosses JNI into the same queues: `nativeAudioCaptured` pushes mic frames, `nativeAudioNextFrame` pulls render frames. Both ends ride the LOW-LATENCY paths (capture: VOICE_RECOGNITION raw fast-track; render: USAGE_MEDIA fast mixer) — vendor voice-pipeline processing is deliberately OFF both ways (Nick, latency-first 2026-08-20), so echo control belongs to OUR canceller over RENDER_REF. Start/stop ride the MESSAGE_NOTIFIER service ref like notifications do.
//!
//! **AEC plumbing from day one** (the retrofit-misery lesson): every rendered sample lands in an eagle-stamped reference ring BEFORE it reaches the device, whether or not any canceller exists yet. When a canceller (or the suppression duck) arrives, its far-end reference is already exact — the decoded signal we handed the DAC, not a guess at what some stack played.
//!
//! Queues are bounded drop-oldest: realtime audio must never block and never balloon — a stalled consumer costs the oldest 5ms, not memory or latency.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::Mutex;

/// The wave engine's sample rate — everything above the device edge is 48kHz mono.
pub const SAMPLE_RATE: u32 = 48_000;
/// 5ms @ 48kHz mono — the CELT frame the engine encodes (the 2026-09-08 flag day: halving the frame halves the fill wait, the window batch, AND the jitter quantum in one move).
pub const FRAME_SAMPLES: usize = 240;

/// Mic frames waiting for the engine (drop-oldest past ~500ms): (true time its FIRST sample was captured, that sample's position in the stream's 48 kHz sample count, samples). The time is the HAL's boot-clock timestamp on Android and the callback instant less the device's reported capture delay on desktop, both mapped thru TrueClock (docs/lock.md §5.1); the position is what the sender's rate regression fits against.
/// Captured mic frames at 24-BIT depth (i32 holding −2^23..2^23−1; a 16-bit source is shifted up 8 — Nick 2026-09-14: "are we not doing 24 bit voice capture?"). The engine's fixed makeup consumes the extra bits directly (acc >> 40 into the i16 wire), so a calibrated Unprocessed mic at 40 LSB16 arrives as 10240 LSB24 and the makeup lifts SIGNAL, not dither.
/// One queue per PARTY (see PARTIES): every engine of a group wave drains its own copy of the one microphone; party 0 is the 1:1 wave's and every non-wave reader's (ringback, probes, measure).
type CaptureQ = Mutex<VecDeque<(i64, i64, Vec<i32>)>>;

/// A table that grows to any number of parties (docs/group-media-scale.md, Stage 1): one entry per far party, addressed by its slot number, never shrinking while the process runs — a slot a link gave back is claimed again by the next one, so the table only ever holds as many as were ever live at once.
/// Every per-party table (playout here, the link stamps in wave/mod.rs, the beam pictures) is one of these; none has a fixed size.
pub struct PartyTable<T> {
    rows: std::sync::RwLock<Vec<std::sync::Arc<T>>>,
    make: fn() -> T,
}

impl<T> PartyTable<T> {
    pub const fn new(make: fn() -> T) -> Self {
        PartyTable { rows: std::sync::RwLock::new(Vec::new()), make }
    }

    /// The row for `slot`, made (with every row before it) the first time any reader names it.
    pub fn at(&self, slot: usize) -> std::sync::Arc<T> {
        if let Some(r) = self.rows.read().unwrap().get(slot) {
            return r.clone();
        }
        let mut rows = self.rows.write().unwrap();
        while rows.len() <= slot {
            rows.push(std::sync::Arc::new((self.make)()));
        }
        rows[slot].clone()
    }

    /// Every row made so far, slot order.
    pub fn rows(&self) -> Vec<std::sync::Arc<T>> {
        self.rows.read().unwrap().clone()
    }
}

/// ONE FAR PARTY's audio (docs/group-media-scale.md, Stage 1; was eight fixed slot arrays, docs/group-waves.md): its copy of the microphone, its decoded frames by name and its playout cursor.
/// Party 0 is the 1:1 wave's, exactly as before; a group wave's links claim parties as they come up, as many as the wave has.
struct Party {
    /// Claimed by a live link (party 0 always counts as live): the render mixes it and the capture fans out to it.
    live: AtomicBool,
    /// The claim's generation: a link releases its party only while its generation still holds it, so a link that ends and a link that reuses the party never tear each other down.
    gen: std::sync::atomic::AtomicU64,
    capture_q: CaptureQ,
    /// The loss loop's margin over the path floor, frames.
    jitter_target: AtomicUsize,
    /// Decoded frames by grid name (k0 of the frame's first sample), ascending.
    wave_rx: Mutex<VecDeque<(i64, Vec<i16>)>>,
    /// L, the TARGET playout latency in samples (engine-set: the 1-in-256 point of arrival ages plus the repair copy's offset); `i64::MIN` until the engine sets it.
    play_target: AtomicI64,
    /// l, the ACTUAL playout latency in samples at the start of the last rendered frame (DAC true instant minus the name being played); `i64::MIN` before the first render.
    play_l: AtomicI64,
    /// The read cursor: the next grid name the speaker plays. Names before it have had their instant (played, or slipped past) and are never played again.
    play_next: AtomicI64,
    /// Some far audio has reached the speaker this wave — misses count only after it has.
    played_any: AtomicBool,
    /// Named-playout misses (a frame with samples due that never arrived in time), logged at session teardown.
    underruns: AtomicUsize,
    /// Far frames that arrived after their instant had passed — never played (the honest "frames shed").
    late_dropped: AtomicUsize,
    /// The DAC instant of the previous render: a gap of more than two frames between renders means the callback was away (a stream rebuild), and the cursor it left behind would read as that much latency.
    last_dac_k: AtomicI64,
    /// Playout slips this wave: samples dropped (l shortened) and repeated (l lengthened) — the trace line prints them.
    slip_drops: AtomicUsize,
    slip_repeats: AtomicUsize,
    /// Set when the far side is done (the engine's drain began): the render keeps naming frames that will never come, and those are not misses of the wave (2026-10-02: 195 of a wave's 199 "misses" were the second after the hangup).
    far_done: AtomicBool,
    /// The name and the hole count of the last named frame — named_frame leaves them for the render pull to trace.
    named_last_p: AtomicI64,
    named_last_missing: AtomicUsize,
    /// Playout re-anchors this wave (see `reanchor_playout`).
    reanchors: AtomicUsize,
}

impl Party {
    fn new() -> Self {
        Party {
            live: AtomicBool::new(false),
            gen: std::sync::atomic::AtomicU64::new(0),
            capture_q: Mutex::new(VecDeque::new()),
            jitter_target: AtomicUsize::new(JITTER_FLOOR),
            wave_rx: Mutex::new(VecDeque::new()),
            play_target: AtomicI64::new(i64::MIN),
            play_l: AtomicI64::new(i64::MIN),
            play_next: AtomicI64::new(i64::MIN),
            played_any: AtomicBool::new(false),
            underruns: AtomicUsize::new(0),
            late_dropped: AtomicUsize::new(0),
            last_dac_k: AtomicI64::new(i64::MIN),
            slip_drops: AtomicUsize::new(0),
            slip_repeats: AtomicUsize::new(0),
            far_done: AtomicBool::new(false),
            named_last_p: AtomicI64::new(i64::MIN),
            named_last_missing: AtomicUsize::new(0),
            reanchors: AtomicUsize::new(0),
        }
    }

    /// Clean for a new link: queues empty, cursor unset, counters zero.
    fn reset(&self) {
        self.capture_q.lock().unwrap().clear();
        self.wave_rx.lock().unwrap().clear();
        self.play_target.store(i64::MIN, Ordering::Relaxed);
        self.play_l.store(i64::MIN, Ordering::Relaxed);
        self.play_next.store(i64::MIN, Ordering::Relaxed);
        self.played_any.store(false, Ordering::Relaxed);
        // Each wave starts fresh at the least margin — never inheriting the last wave's grown latency.
        self.jitter_target.store(JITTER_FLOOR, Ordering::Relaxed);
        self.underruns.store(0, Ordering::Relaxed);
        self.late_dropped.store(0, Ordering::Relaxed);
        self.far_done.store(false, Ordering::Relaxed);
        self.slip_drops.store(0, Ordering::Relaxed);
        self.slip_repeats.store(0, Ordering::Relaxed);
        self.named_last_p.store(i64::MIN, Ordering::Relaxed);
        self.named_last_missing.store(0, Ordering::Relaxed);
        self.reanchors.store(0, Ordering::Relaxed);
        self.last_dac_k.store(i64::MIN, Ordering::Relaxed);
    }
}

/// THE PARTIES (group waves, docs/group-waves.md): a wave with N others runs N engines over the one audio session, each with its own capture queue and its own far channel, mixed at the render.
static PARTIES: PartyTable<Party> = PartyTable::new(Party::new);

fn party(slot: usize) -> std::sync::Arc<Party> {
    PARTIES.at(slot)
}

/// Claim a free party for a group link: its queues start clean and the render mixes it from here. A wave holds as many as it has links.
pub fn claim_slot() -> (usize, u64) {
    party(0);
    let mut slot = 1;
    loop {
        let p = party(slot);
        if p.live.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            p.reset();
            let gen = p.gen.fetch_add(1, Ordering::SeqCst) + 1;
            return (slot, gen);
        }
        slot += 1;
    }
}

/// Release a party, only while `gen` still holds it; true when it did.
pub fn release_slot(slot: usize, gen: u64) -> bool {
    let p = party(slot);
    if slot == 0 || p.gen.load(Ordering::SeqCst) != gen {
        return false;
    }
    p.live.store(false, Ordering::SeqCst);
    p.reset();
    true
}

/// Parties live right now, party 0 first and always (it plays while named playout runs).
fn live_parties() -> Vec<std::sync::Arc<Party>> {
    party(0);
    PARTIES.rows().into_iter().enumerate().filter(|(s, p)| *s == 0 || p.live.load(Ordering::Relaxed)).map(|(_, p)| p).collect()
}
/// Decoded far-end frames waiting for the device (drop-oldest past ~1s).
static PLAYBACK_Q: Mutex<VecDeque<Vec<i16>>> = Mutex::new(VecDeque::new());
/// The AEC far-end reference: (eagle osc at enqueue-to-device, samples) per frame, last ~500ms. The canceller/duck reads this; nothing else does.
static RENDER_REF: Mutex<VecDeque<(i64, Vec<i16>)>> = Mutex::new(VecDeque::new());
static RENDER_REF_TOTAL: AtomicUsize = AtomicUsize::new(0);
/// Audio session live? Device loops run only while true.
static ACTIVE: AtomicBool = AtomicBool::new(false);

const CAPTURE_Q_MAX: usize = 50; // 500ms
const PLAYBACK_Q_MAX: usize = 240; // 1.2s of 5ms frames — must EXCEED the 200-frame v-chirp (drop-oldest at push beheaded the 1s chirp against the old 100, field 2026-09-08: the second beheading mechanism after the ceiling trims)
const RENDER_REF_MAX: usize = 100; // 500ms of 5ms frames

/// The in-wave learner's far-end reference: (eagle osc at DAC-enqueue, mean |sample| envelope) per rendered frame — the envelope-only sibling of RENDER_REF, deep enough (~10s) for the learner's sliding correlation windows without cloning 48KB frame snapshots per tick. Silence/priming frames land as env 0.0, which is the CORRECT reference (that is what actually hit the DAC). Post-jitter post-splice, so the render→capture delay measured against it is route-constant.
static RENDER_ENV: Mutex<VecDeque<(i64, f32)>> = Mutex::new(VecDeque::new());
const RENDER_ENV_MAX: usize = 2048; // ~10s of 5ms frames
/// Monotonic count of entries ever pushed — the cursor base for `render_env_since`.
static RENDER_ENV_TOTAL: AtomicUsize = AtomicUsize::new(0);

// NAMED PLAYOUT (docs/lock.md §7, Nick 2026-09-25: "if it's not there, don't play it; if it gets there late and we are still within the window, cue it up and start it late … no fade in either. honest and clean"). The far party's frames arrive NAMED by grid sample (the sender's microphone instant) and are played by name against true time: each render asks for the samples whose names belong at the DAC's true instant minus the playout latency L. A sample that is here plays; one that is not plays as zero; one whose instant has passed is never played; nothing is repeated, faded, spliced or primed.
// L (target) = the engine's 1-in-256 point of arrival ages plus the repair copy's offset (spec §7.1 as amended 2026-09-28); l (actual) follows it one sample at a time at the stream's zero-slope and sign-change points (named_frame). It absorbs a peer whose clock is off (spec §7.5) because the offset is part of every age.
const JITTER_FLOOR: usize = 1; // the loss loop's least margin: one 5 ms frame over the path floor
const JITTER_CAP: usize = 24; // 120 ms of margin — the most the engine's loop may ask for, even on a bad relay

/// Engine hook: the loss-rate loop's margin over the path floor, in frames.
pub fn set_jitter_target(frames: usize) {
    set_jitter_target_slot(0, frames);
}

/// The same, for one far slot.
pub fn set_jitter_target_slot(slot: usize, frames: usize) {
    // WHY/PROOF: the margin's physical range — under one frame every jitter spike is a miss, past the cap the latency is a phone call from the moon; the loss controller's output is held to it here, at the one store.
    party(slot).jitter_target.store(frames.clamp(JITTER_FLOOR, JITTER_CAP), Ordering::Relaxed);
}

/// Named playout is live (a wave's far channel); off = the plain FIFO for local sources.
static NAMED: AtomicBool = AtomicBool::new(false);

/// The grid sample the speaker plays next, or None before named playout has begun — the wave screen's RX field ripples from here.
/// A group wave's slots each keep their own cursor; the field follows the first one that has begun.
pub fn play_head() -> Option<i64> {
    live_parties().iter().map(|p| p.play_next.load(Ordering::Relaxed)).find(|k| *k != i64::MIN)
}
/// Missing samples a frame may have before it counts as a miss: the DAC's own drift against true time opens a one-sample gap now and then, which is not the network losing anything.
const MISS_SLACK: usize = 2;

/// Wave playout on: the far channel plays by name from here until the session's queues clear.
pub fn set_named_playout(on: bool) {
    NAMED.store(on, Ordering::Relaxed);
}

/// Engine hook: L, the target playout latency in samples.
pub fn set_play_target(samples: i64) {
    set_play_target_slot(0, samples);
}

/// The same, for one far slot.
pub fn set_play_target_slot(slot: usize, samples: i64) {
    party(slot).play_target.store(samples, Ordering::Relaxed);
}

/// One decoded far frame, named by the grid sample of its first sample. A frame whose instant has already passed is dropped here — it would never play.
pub fn queue_named(k0: i64, frame: Vec<i16>) {
    queue_named_slot(0, k0, frame);
}

/// The same, into one far slot's store.
pub fn queue_named_slot(slot: usize, k0: i64, frame: Vec<i16>) {
    let pt = party(slot);
    if k0 + frame.len() as i64 <= pt.play_next.load(Ordering::Relaxed) {
        pt.late_dropped.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let mut q = pt.wave_rx.lock().unwrap();
    let at = q.partition_point(|(k, _)| *k < k0);
    if q.get(at).is_some_and(|(k, _)| *k == k0) {
        return; // the same name twice (a fill racing the live copy) — the first one stands
    }
    q.insert(at, (k0, frame));
}

/// Build the far channel's render frame for the DAC instant `at_osc` (true time of its first sample).
/// l FOLLOWS L BY SLIPS (Nick 2026-09-28): each output sample reads the next name at the cursor; at a sample where the stream's slope is zero or changes sign, and l ≠ L, exactly one sample is dropped (l too long) or repeated (l too short). Nothing else ever moves l: no jumps, no waiting for silence, no cap — a silent (all-zero) stretch is eligible at every sample, so l meets L there at once, and speech offers a slip at every peak and trough.
/// Missing names read as zero (a gap plays as silence, and silence is where l moves freest). A name whose instant has passed is never played.
/// The DAC's own crystal drift lands in l the same way (it is the DAC's true instant that sets l), so the §7.3 drift loop is this same corrector.
/// Output latency, callback to DAC, in grid samples on OUR clock (offset-free): summed per named frame for the wave's latency budget.
static OUT_AHEAD_SUM: AtomicI64 = AtomicI64::new(0);
static OUT_AHEAD_N: AtomicI64 = AtomicI64::new(0);
/// The output lead of the latest named frame, samples (callback → DAC); i64::MIN before any. L adds it (engine.rs).
static OUT_AHEAD_LAST: AtomicI64 = AtomicI64::new(i64::MIN);

/// The output lead now: how long before the DAC a render frame must be ready — L has to cover it or every frame arrives after its callback (field 2026-09-29: Emma's voice path runs 220 ms callback → DAC; L without it dropped 8957 of ~9000 frames as too late).
pub fn output_ahead() -> Option<i64> {
    let v = OUT_AHEAD_LAST.load(Ordering::Relaxed);
    (v != i64::MIN).then_some(v)
}

/// Mean output latency (samples) since the last read, then restarts the mean; `None` before any named frame.
pub fn take_output_ahead_mean() -> Option<i64> {
    let n = OUT_AHEAD_N.swap(0, Ordering::Relaxed);
    let s = OUT_AHEAD_SUM.swap(0, Ordering::Relaxed);
    (n > 0).then(|| s / n)
}

/// The far channels mixed for the DAC instant `at_osc`: each live slot plays by its own names against its own L, and the voices add.
/// One slot (every 1:1 wave) is that slot's frame exactly, untouched.
fn named_mix(at_osc: i64) -> Vec<i16> {
    let ahead = vsf::grid::eagle_to_sample(at_osc) - vsf::grid::eagle_to_sample(crate::network::time_base::now_osc());
    OUT_AHEAD_LAST.store(ahead.max(0), Ordering::Relaxed);
    OUT_AHEAD_SUM.fetch_add(ahead, Ordering::Relaxed);
    OUT_AHEAD_N.fetch_add(1, Ordering::Relaxed);
    let live = live_parties();
    if live.len() == 1 {
        return named_frame(&live[0], at_osc);
    }
    let mut sum = vec![0i32; FRAME_SAMPLES];
    for pt in &live {
        for (acc, v) in sum.iter_mut().zip(named_frame(pt, at_osc)) {
            *acc += v as i32;
        }
    }
    // WHY/PROOF: the sum of i16 voices fits i32 for up to 2^16 of them, and two loud talkers at once can pass the i16 rail — the clamp pins that peak to the rail instead of wrapping its sign.
    sum.into_iter().map(|v| v.clamp(i16::MIN as i32, i16::MAX as i32) as i16).collect()
}

fn named_frame(pt: &Party, at_osc: i64) -> Vec<i16> {
    let mut out = vec![0i16; FRAME_SAMPLES];
    let target = pt.play_target.load(Ordering::Relaxed);
    if target == i64::MIN {
        return out; // no target yet — nothing can be due
    }
    let dac_k = vsf::grid::eagle_to_sample(at_osc);
    let mut p = pt.play_next.load(Ordering::Relaxed);
    // A render gap (the callback was away: a stream rebuilt on a route change) or a cursor far from L is an EVENT, not jitter: the cursor re-anchors by the first-arrival rule (see REANCHOR_SAMPLES).
    let last_dac = pt.last_dac_k.swap(dac_k, Ordering::Relaxed);
    if p != i64::MIN {
        let gap = last_dac != i64::MIN && dac_k - last_dac > 2 * FRAME_SAMPLES as i64;
        // WHY/PROOF: `dac_k` comes from the device's timestamp, which can jump anywhere — `(x).abs()` of a far value wraps to i64::MIN and reads as "near"; abs_diff is exact for every pair.
        let far = (dac_k - p).abs_diff(target) > REANCHOR_SAMPLES as u64;
        if gap || far {
            p = i64::MIN;
            pt.reanchors.fetch_add(1, Ordering::Relaxed);
        }
    }
    // The first frame starts exactly on L. After that nothing but slips ever moves the cursor — however far L moves, l walks to it (Nick 2026-09-28: no hardcoded timings, no jumps).
    if p == i64::MIN {
        p = dac_k - target;
    }
    // The walk's pace this frame: one slip over audio, two when far from L (see WALK_FAR_SAMPLES).
    let pace = if (dac_k - p - target).abs() > WALK_FAR_SAMPLES { 2 * SLIPS_PER_FRAME } else { SLIPS_PER_FRAME };
    pt.named_last_p.store(p, Ordering::Relaxed);
    // The names this frame can reach: the one before the cursor (for the slope), and at most two per output sample (a drop per sample in a silent stretch).
    let lo = p - 1;
    let span = 2 * FRAME_SAMPLES + 3;
    let mut win = vec![0i16; span];
    let mut have = vec![false; span];
    {
        let q = pt.wave_rx.lock().unwrap();
        for (k0, f) in q.iter() {
            if *k0 >= lo + span as i64 {
                break;
            }
            let a = (*k0).max(lo);
            let b = (*k0 + f.len() as i64).min(lo + span as i64);
            for k in a..b {
                win[(k - lo) as usize] = f[(k - *k0) as usize]; // PROOF: lo ≤ a ≤ k < b ≤ lo + span, and k0 ≤ k < k0 + len
                have[(k - lo) as usize] = true;
            }
        }
    }
    let at = |k: i64| -> i32 { win[(k - lo) as usize] as i32 }; // PROOF: every k read below lies in [p−1, p + 2·FRAME + 1] ⊂ [lo, lo + span)
    let mut missing = 0usize;
    // ONE slip per point: a repeat leaves the cursor on the same sample, and that sample must not qualify again on the next output (it would chain repeats at one peak).
    let mut slipped_at = i64::MIN;
    let mut audible_slips = 0usize;
    let (mut drops, mut repeats) = (0usize, 0usize);
    for (i, o) in out.iter_mut().enumerate() {
        let l = dac_k + i as i64 - p;
        let (d0, d1) = (at(p) - at(p - 1), at(p + 1) - at(p));
        let silent = at(p - 1) == 0 && at(p) == 0 && at(p + 1) == 0;
        let eligible = p != slipped_at
            && (d0 == 0 || d1 == 0 || (d0 > 0) != (d1 > 0))
            && (silent || audible_slips < pace);
        if eligible && l > target + WALK_DEAD_BAND {
            p += 1; // DROP: this sample is skipped, l shortens by one
            drops += 1;
            if !silent {
                audible_slips += 1;
            }
        }
        if !have[(p - lo) as usize] {
            missing += 1;
        }
        *o = at(p) as i16;
        if eligible && l < target - WALK_DEAD_BAND {
            slipped_at = p; // a REPEAT leaves the cursor where it is, lengthening l by one
            repeats += 1;
            if !silent {
                audible_slips += 1;
            }
        } else {
            p += 1;
        }
    }
    pt.slip_drops.fetch_add(drops, Ordering::Relaxed);
    pt.slip_repeats.fetch_add(repeats, Ordering::Relaxed);
    pt.play_l.store(dac_k + FRAME_SAMPLES as i64 - p, Ordering::Relaxed); // the lag the next sample will play at
    pt.play_next.store(p, Ordering::Relaxed);
    // Every name before the cursor has had its instant.
    {
        let mut q = pt.wave_rx.lock().unwrap();
        while q.front().is_some_and(|(k0, f)| *k0 + f.len() as i64 <= p) {
            q.pop_front();
        }
    }
    let got = FRAME_SAMPLES - missing;
    pt.named_last_missing.store(missing, Ordering::Relaxed);
    if pt.played_any.load(Ordering::Relaxed) && missing > MISS_SLACK && !pt.far_done.load(Ordering::Relaxed) {
        pt.underruns.fetch_add(1, Ordering::Relaxed);
    }
    if got > 0 {
        pt.played_any.store(true, Ordering::Relaxed);
    }
    out
}
/// The earpiece trim in stops (−6..=6), device-local; see the render chain.
static RX_TRIM_STOPS: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
/// Six stops (Lun) each way (Nick 2026-09-16): a bar with a tick per stop shows how close the ear sits to loud-max and quiet-min.
pub const RX_TRIM_MAX_STOPS: i32 = 6;

pub fn rx_trim_stops() -> i32 {
    RX_TRIM_STOPS.load(Ordering::Relaxed)
}

pub fn set_rx_trim_stops(stops: i32) {
    // WHY/PROOF: the trim is a HUMAN's input (the Wave page's steppers, a synced setting) — held to the ± range the shift math below is sized for.
    RX_TRIM_STOPS.store(stops.clamp(-RX_TRIM_MAX_STOPS, RX_TRIM_MAX_STOPS), Ordering::Relaxed);
}
/// THE WALK'S PACE (Nick 2026-10-03, "do we have an accumulator on our latency adjustment? … sounds like the playback speed is oscillating"): l followed every move of L at one slip per zero crossing, and on a jittery LAN L stepped 5 to 10 ms every second or two, so each step was walked inside 100 ms — a 5% speed change, a third of a semitone, every couple of seconds. Over audio the walk now takes at most ONE slip per 5 ms frame (0.4%, seven cents, under the ear's notice); in digital silence, where a dropped or repeated zero costs nothing, it stays uncapped and l meets L at once.
const SLIPS_PER_FRAME: usize = 1;
/// THE DEAD BAND (2026-10-03, the Nick/Emma wave after the pace cap: 400 slips a second with l and L a millisecond apart): L is re-set every window with the output lead's jitter in it, so the cursor sat a sample or two off its target every frame and the walk dropped one and repeated one, forever — a micro time-stretch under every word. Within a millisecond of L the walk rests.
const WALK_DEAD_BAND: i64 = 48;
/// Past this far from L the walk doubles its pace (two slips a frame, 0.8%, fourteen cents): a 20 ms error walked at the single pace takes four seconds, long enough for the next spike to land on it.
const WALK_FAR_SAMPLES: i64 = 960;
/// Past THIS far from L nothing is walked: a 200 ms discrepancy is not jitter but an event (an output stream rebuilt on a route change, a window that collapsed), and the cursor re-anchors by the first-arrival rule (field 2026-10-03: Brittany's l sat 580 ms over L after two route changes, walking down at the single pace for the rest of the wave).
const REANCHOR_SAMPLES: i64 = 9600;

/// Samples dropped and repeated by the walk since the last audio reset.
pub fn slips() -> (usize, usize) {
    slips_slot(0)
}

/// The same, for one far slot.
pub fn slips_slot(slot: usize) -> (usize, usize) {
    let pt = party(slot);
    (pt.slip_drops.load(Ordering::Relaxed), pt.slip_repeats.load(Ordering::Relaxed))
}


/// The engine's drain edge: the far side has stopped sending; nothing due from here on is a miss.
pub fn far_done() {
    far_done_slot(0);
}

/// The same, for one far slot (a group link whose peer left).
pub fn far_done_slot(slot: usize) {
    party(slot).far_done.store(true, Ordering::Relaxed);
}

/// Per-wave playout diagnostics: (the loss loop's margin frames — telemetry only now, far frames waiting, misses, frames too late to play).
pub fn jitter_stats() -> (usize, usize, usize, usize) {
    jitter_stats_slot(0)
}

/// The same, for one far slot.
pub fn jitter_stats_slot(slot: usize) -> (usize, usize, usize, usize) {
    let pt = party(slot);
    let waiting = pt.wave_rx.lock().unwrap().len();
    (pt.jitter_target.load(Ordering::Relaxed), waiting, pt.underruns.load(Ordering::Relaxed), pt.late_dropped.load(Ordering::Relaxed))
}

/// l, the actual playout latency in samples; `None` before the first far frame.
pub fn play_latency() -> Option<i64> {
    play_latency_slot(0)
}

/// The same, for one far slot.
pub fn play_latency_slot(slot: usize) -> Option<i64> {
    let l = party(slot).play_l.load(Ordering::Relaxed);
    (l != i64::MIN).then_some(l)
}

/// L, the target playout latency in samples; `None` before the engine sets it.
pub fn play_target() -> Option<i64> {
    play_target_slot(0)
}

/// The same, for one far slot.
pub fn play_target_slot(slot: usize) -> Option<i64> {
    let l = party(slot).play_target.load(Ordering::Relaxed);
    (l != i64::MIN).then_some(l)
}

/// Peak-held mean |sample| of what the device is rendering (~80ms decay) — the engine's soft duck reads this as the far-end activity signal, covering the device-buffer + acoustic lag without sample-accurate alignment.
static FAR_LEVEL: AtomicUsize = AtomicUsize::new(0);
// THE SPEAKER DUCK (Nick 2026-09-13: "if the mic level gets hot, drop the speaker volume right before it gets played, do not keep record of post filtered values"). The mic goes to the wire untouched; the only echo control is here, on the render frame, in the moment: gain = 1 − near / SPEAKER_DUCK_MIC_FULL clamped to [0, 1], where `near` is the mean |sample| of the newest captured mic frame (the engine notes it per frame). No slew, no floor, no hold, and nothing downstream records the scaled frame — the learner's envelope tap and the canceller reference read what was emitted, which is the point of them.
/// The duck gain in Q32, PRE-COMPUTED on the capture side (`note_near_level` does the subtract-and-shift once per captured frame) so the render pull carries zero arithmetic beyond load + kernel. Unity outside a wave and while the mic is muted.
static SPEAKER_DUCK_GAIN: AtomicI64 = AtomicI64::new(crate::wave::qgain::UNITY);
/// The duck kernel's carried remainder (see wave/qgain.rs) — only the render thread touches it.
static SPEAKER_DUCK_CARRY: AtomicI64 = AtomicI64::new(0);
/// THE COUPLING-AWARE DUCK LAW (Nick 2026-09-13 night: the duck should scale with what the speaker actually leaks into the mic — rocker down = less echo = less duck; and "we scale our values so we don't lose any data or have any hard discontinuities"). gain = UNITY − near·k·2^7, where `near` is the plan-unit mic mean and `k` (Q16) is the MEASURED echo-per-emitted: during frames where the far side is rendering and the near mic sits under the emitted level, the mic is mostly echo, so k ≈ near/emitted — an EMA (>>6 per qualifying frame, τ ≈ a third of a second of far-talk-alone). Passive, no chirp, no volume mirror (the mirror lies on exclusive-MMAP routes — Nick's reads −32 dB while sounding proper); a rocker change re-converges k over ~a second of their speech, CONTINUOUSLY — the gain never steps, and the render kernel's carried remainder stays exact across every gain change. At k = K_REF (1/16, the earpiece midpoint) the law is exactly the old FULL=8192 map: plan-level talking halves the speaker, a shout silences it.
/// k's neutral seed in Q16 (1/16), and its clamp: 1/256 (a clean earpiece barely ducks) to 1/2 (a hot loudspeaker ducks hard).
pub const DUCK_K_REF_Q16: i64 = 1 << 12;
const DUCK_K_MIN_Q16: i64 = 1 << 8;
const DUCK_K_MAX_Q16: i64 = 1 << 15;
static DUCK_K_Q16: AtomicI64 = AtomicI64::new(DUCK_K_REF_Q16);
/// The receive loss plan's echo bound, Q16: k·speaker_gain is held at or under this. 1/64 ≈ −36 dB (0.05/−26 dB until 2026-09-14: "still a bit echo-ey and loud" on a wave with k 0.03 — at our ~100 ms acoustic round trip the ear wants echo under −40 dB, the same figure the POTS hybrid standards settled on; the loss this costs is loudness at the ceiling, which was the other complaint).
const RX_ECHO_MARGIN_Q16: i64 = 1024;
/// The downward expander's knee CEILING in plan units (voiced speech ≈ 2048; 256 is −18 dB under it). The live knee sits at a multiple of the far room's measured floor and never above this.
const RX_EXPAND_KNEE: i64 = 256;
/// The knee's floor, plan units: under it nothing is ever tapered (a whisper of a far voice over a silent room passes whole).
const RX_EXPAND_KNEE_MIN: i64 = 16;
/// The knee is this many times the far room's floor: the room itself sits at half gain (one stop down), anything a stop above it passes at unity. (Four for one wave, 2026-10-02: a far voice sent quiet sat at three to five times its room and was expanded on every soft syllable — the last smidge of underwater.)
const RX_EXPAND_FLOOR_MULT: i64 = 2;
/// THE FAR FLOOR (2026-10-02, the quiet LAN wave that stayed underwater with the duck idle): the far party's room, tracked as a slow-rise / fast-fall minimum of the followed far level (the mirror of the capture side's room tracker). The expander's knee follows IT, not the plan: a quiet wire (both parties opened at 4x under their calibration) ran its whole voice around a fixed 256 knee and was squashed in proportion to its own level — the underwater.
/// Kept in 8.8 (plan units × 256) so the slow rise's least step is 1/256 of a plan unit per frame, as the capture side's tracker has it.
static FAR_FLOOR_Q8: AtomicI64 = AtomicI64::new(0);
/// Mean |sample| of the newest frame handed to the DAC (post-duck — what the room actually receives), the k estimator's denominator. Reuses the FAR_LEVEL sum.
static EMITTED_LEVEL: AtomicUsize = AtomicUsize::new(0);
/// THE FOLLOWERS (Nick 2026-10-02, the fishtank: "we're dealing in 5 ms timescales… we should be averaging more"): a 5 ms mean of |sample| on a 100-150 Hz voice spans under one pitch period, so it ripples at the pitch rate and every gain fed by it modulated the far voice at that rate.
/// Each detector now runs a partial add — Nick's `new = (7·old + target) >> 3` on the way down (≈40 ms at 5 ms frames), `(old + target) >> 1` on the way up (≈10 ms, so a duck still catches an onset) — sitting across two or more pitch periods.
/// The followed near level (plan units) that the duck gain reads; the k learner keeps the raw frame (a minimum statistic wants the measurement, not its smoothing).
static NEAR_ENV: AtomicI64 = AtomicI64::new(0);
/// The followed far level (the frame about to render) that the expander reads.
static FAR_ENV: AtomicI64 = AtomicI64::new(0);
/// THE RAMP (same day): a gain computed once per frame used to multiply all 240 samples as one constant — a staircase with a step every 5 ms, each step a discontinuity. The render kernel now walks from the gain the previous frame ENDED on to this frame's target, one Q32 increment per sample; this is where it ended.
static RENDER_GAIN_LAST: AtomicI64 = AtomicI64::new(crate::wave::qgain::UNITY);

/// THE RENDER TRACE (Nick 2026-10-02, "Go!" on the instrument): what the DAC actually got, frame by frame, with the name it played, the composed gain it was scaled by and how many of its samples were holes.
/// The engine drains this ring each loop iteration into the spool's render channel (spool.rs RENDER_CHAN) and the 100 ms trace line; nothing is pushed while profiling is off.
pub struct RenderTrace {
    /// The grid name the frame started playing (the playout cursor at its first sample).
    pub name: i64,
    /// The composed render gain (duck · loss · expander) this frame was walked toward, Q32.
    pub gain_q32: i64,
    /// Samples of this frame that had no far audio to play (holes).
    pub missing: u16,
    /// The frame as handed to the DAC, after the gains, the trim and the overlay.
    pub pcm: Vec<i16>,
}
static PROFILE_ON: AtomicBool = AtomicBool::new(false);
static PROFILE_RING: Mutex<VecDeque<RenderTrace>> = Mutex::new(VecDeque::new());
/// Two seconds of 5 ms frames: the engine drains every loop pass; a ring this deep only ever matters if the engine stalls, and then the newest frames are the ones worth having.
const PROFILE_RING_MAX: usize = 400;

/// THE PHONE'S VOICE PROCESSING (Nick 2026-10-03, "we never actually tried the voice-call DSP to get real numbers"): on, the input opens with the VoiceCommunication preset — the vendor's echo canceller, noise suppressor and gain control in front of our mic — instead of Unprocessed. Device-local, default off, the Wave page's checkbox; applies at the next stream open. The sweep and the trace then say what it costs and what it cancels.
pub static VOICE_DSP: AtomicBool = AtomicBool::new(false);
/// A WAVE IS A CALL TO ANDROID (Nick 2026-11-01: "lets things ring me obnoxiously loud … we default to Android call audio"): on, the wave start puts the phone in its in-communication audio mode and takes voice-communication audio focus — the only signal Android has for "I'm in a call", which is what turns other apps' notifications and rings into the soft in-call tone (Lumis does the same during a shot). The cost is the vendor voice pipeline's latency (docs/waves.md, "The earpiece without the voice pipeline"). Device-local, default ON, the Wave page's checkbox; read by Kotlin at the next wave start.
pub static IN_CALL_MODE: AtomicBool = AtomicBool::new(true);
/// What the OPEN input stream actually is (set by the Android input open): the level plan, the duck and the loss read this, not the wish, because the preset follows the route — the loudspeaker always takes the phone's processing (ours is unusable there: a measured 0.023 coupling put the duck at three quarters and the loss at two stops on Nick's Pixel, 2026-10-03), the earpiece and a headset take it only on the Wave page's say-so.
pub static VOICE_DSP_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Is a vendor canceller in front of the mic right now: then the duck and the receive loss stand down. On the phone this is `VOICE_DSP_ACTIVE` (the canceller and the gain control come bundled); on the Mac the unit's gain control is switched off, so the canceller runs while the level plan keeps its calibration (audio_vpio.rs).
pub static VOICE_DSP_CANCELS: AtomicBool = AtomicBool::new(false);

/// Should the next input open thru the device's own voice processing: the loudspeaker always (the phone's loudspeaker, the Mac's built-in speakers — anything that is not a headset), a headset only on the Wave page's say-so. Android and macOS; every other platform answers no (no vendor path is wired there).
pub fn voice_dsp_wanted() -> bool {
    if cfg!(target_os = "android") {
        VOICE_DSP.load(Ordering::Relaxed) || matches!(route(), AudioRoute::Speaker)
    } else if cfg!(target_os = "macos") {
        VOICE_DSP.load(Ordering::Relaxed) || !matches!(route(), AudioRoute::Headset)
    } else {
        false
    }
}

/// Arm or disarm the render trace.
pub fn set_profile(on: bool) {
    PROFILE_ON.store(on, Ordering::Relaxed);
    if !on {
        PROFILE_RING.lock().unwrap().clear();
    }
}

/// Take every traced render frame since the last take, oldest first.
pub fn take_render_trace() -> Vec<RenderTrace> {
    PROFILE_RING.lock().unwrap().drain(..).collect()
}

/// The followed near and far levels, plan units — the trace line prints them.
pub fn envelopes() -> (i64, i64) {
    (NEAR_ENV.load(Ordering::Relaxed), FAR_ENV.load(Ordering::Relaxed))
}

/// The expander's live knee, plan units — the trace line prints it beside the far level.
pub fn expand_knee() -> i64 {
    // WHY/PROOF: the knee follows the far end's MEASURED noise floor (the peer's line) — the band is the expander's design range, so a silent line still gates and a roaring one never gates speech away.
    ((RX_EXPAND_FLOOR_MULT * FAR_FLOOR_Q8.load(Ordering::Relaxed)) >> 8).clamp(RX_EXPAND_KNEE_MIN, RX_EXPAND_KNEE)
}

/// A CLOCK STEP RE-ANCHOR (Nick 2026-10-02, the Emma wave that played at 2x): the far party's names can only run ahead of the cursor when the sender's clock stepped against ours, and the doctrine already answers that — the first arrival sets L, whatever it is.
/// Forgetting the cursor makes the next render the first frame again: it starts exactly on the L the engine just restarted from the stepped arrival. One jump, by the first-arrival rule; ordinary jitter stays a walk.
pub fn reanchor_playout() {
    reanchor_playout_slot(0);
}

/// The same, for one far slot.
pub fn reanchor_playout_slot(slot: usize) {
    party(slot).play_next.store(i64::MIN, Ordering::Relaxed);
    party(slot).reanchors.fetch_add(1, Ordering::Relaxed);
}

/// Playout re-anchors since the last audio reset.
pub fn reanchors() -> usize {
    party(0).reanchors.load(Ordering::Relaxed)
}

/// One step of the follower: fast on the way up, Nick's seven-eighths on the way down.
pub fn follow(env: i64, target: i64) -> i64 {
    if target > env {
        (env + target) >> 1
    } else {
        (7 * env + target) >> 3
    }
}

/// The speaker duck's tally since the last audio reset: render frames pulled, frames at or under half gain (the mic was hot), and the summed gain in 1/1024 (mean gain = sum / frames) — the engine's echo line and teardown readout. A frames-touched count was useless (the room floor alone puts every frame a hair under 1).
static SPEAKER_FRAMES: AtomicUsize = AtomicUsize::new(0);
static SPEAKER_HALF: AtomicUsize = AtomicUsize::new(0);
static SPEAKER_GAIN_SUM: AtomicUsize = AtomicUsize::new(0);
/// The engine arms the speaker duck for routes with an acoustic path (earpiece, loudspeaker, unknown) and disarms it for a headset, at engine start and on a mid-wave route swap.
static SPEAKER_DUCK_ARMED: AtomicBool = AtomicBool::new(false);

/// What the far end is acoustically coupled to — the echo-layer dispatcher. `Headset` = no acoustic path, bypass everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioRoute {
    Headset,
    Builtin,
    /// Loudspeaker — the speaker-toggle target. Falls into the "ducks" bucket like Builtin (only `Headset` bypasses the echo layers).
    Speaker,
    /// Earpiece (phone receiver) — the speaker-toggle's off state on a handset.
    Earpiece,
    Unknown,
}

/// Requested output-route override (the speaker toggle). `None` = follow the sniffed device route. v1 is a pure INTENT seam: desktop records the state + logs (real device switching is a later layer); Android-future flips `AudioManager.setSpeakerphoneOn` from here.
static ROUTE_OVERRIDE: Mutex<Option<AudioRoute>> = Mutex::new(None);

/// Speaker-toggle intent. Stores the requested route (observable via [`route_override`]); no real device switch in v1.
pub fn set_route(r: AudioRoute) {
    *ROUTE_OVERRIDE.lock().unwrap() = Some(r);
    let name = match r {
        AudioRoute::Headset => "headset",
        AudioRoute::Builtin => "builtin",
        AudioRoute::Speaker => "speaker",
        AudioRoute::Earpiece => "earpiece",
        AudioRoute::Unknown => "unknown",
    };
    crate::logf!("AUDIO: route intent = {} (stub — no device switch yet)", name);
}

/// The current route override, if the speaker toggle set one.
pub fn route_override() -> Option<AudioRoute> {
    *ROUTE_OVERRIDE.lock().unwrap()
}

// ---------------------------------------------------------------------------
// Route IDENTITY + device volume — the calibration substrate (docs plan 2026-09-02).
// A calibration profile keys on WHICH output path is live (`speaker` vs `bt:<name>` couple very differently), and the echo prediction scales with the device volume the profile was measured at. Desktop fills these from the cpal device sniff (no portable volume API → volume stays None, the in-wave tracker absorbs drift); Android mirrors both down from Kotlin (AudioDeviceCallback + volume broadcast), the nativeImeInset pattern.
// ---------------------------------------------------------------------------

/// Normalized identity of the current OUTPUT path — the calibration-profile key. Examples: `speaker`, `earpiece`, `headset`, `bt:AirPods Pro`, `unknown:ALSA default`. Empty until the first device sniff/mirror.
static ROUTE_ID: Mutex<String> = Mutex::new(String::new());

/// Current output volume in dB (Android `getStreamVolumeDb`; `None` on desktop / pre-mirror).
static VOLUME_DB: Mutex<Option<f32>> = Mutex::new(None);

/// Identity of the current INPUT (mic) — the voice-profile key (Nick 2026-09-02: the voice measurement is a property of the MIC + user, not the output route; splitting the keys means switching speaker→earpiece keeps your voice profile). `builtin-mic` / `bt:<name>` / `mic:<device>`; empty until mirrored.
static MIC_ID: Mutex<String> = Mutex::new(String::new());

/// Kotlin's mic introspection at wave-audio start (Android): whether the vendor DECLARES the CDD Unprocessed calibration, the chosen input's 94 dB SPL sensitivity in dBFS (NaN = vendor reports unknown), and the input inventory string. The makeup's second-priority source; the log's ground truth for "is this raw feed calibrated or lawless".
static MIC_INFO: Mutex<Option<(bool, f32, String)>> = Mutex::new(None);

pub fn set_mic_info(unprocessed_declared: bool, sensitivity_dbfs: f32, desc: String) {
    crate::logf!(
        "AUDIO: mic introspection — unprocessed calibration {}, sensitivity {} dBFS @ 94 dB SPL, inputs [{}]",
        if unprocessed_declared { "DECLARED" } else { "NOT declared (the raw feed's gain is vendor-lawless)" },
        if sensitivity_dbfs.is_finite() { format!("{sensitivity_dbfs:.1}") } else { "unknown".into() },
        desc
    );
    *MIC_INFO.lock().unwrap() = Some((unprocessed_declared, sensitivity_dbfs, desc));
}

/// The chosen input's sensitivity (dBFS at 94 dB SPL), when the vendor reports one.
pub fn mic_sensitivity_dbfs() -> Option<f32> {
    MIC_INFO.lock().unwrap().as_ref().map(|(_, s, _)| *s).filter(|s| s.is_finite())
}

pub fn mic_id() -> String {
    MIC_ID.lock().unwrap().clone()
}

pub(crate) fn set_mic_identity(id: String) {
    *MIC_ID.lock().unwrap() = id;
}

pub fn route_id() -> String {
    ROUTE_ID.lock().unwrap().clone()
}

/// The mean absolute level of one 16-bit frame — the one level every duck, envelope and stall guard reads.
/// WHY the empty case: a caller may hand an empty frame (nothing captured yet), and an empty frame has no level.
/// PROOF: zero is that level; a bare `sum / len` would divide by zero, so the one place that divides says so here instead of `.max(1)` at every caller.
pub fn mean_abs(frame: &[i16]) -> u64 {
    if frame.is_empty() {
        return 0;
    }
    frame.iter().map(|s| s.unsigned_abs() as u64).sum::<u64>() / frame.len() as u64
}

/// The same level for a 24-bit capture frame (held in i32), in 24-bit units. Empty reads as silence, as above.
pub fn mean_abs_24(frame: &[i32]) -> i64 {
    if frame.is_empty() {
        return 0;
    }
    frame.iter().map(|s| s.unsigned_abs() as i64).sum::<i64>() / frame.len() as i64
}

pub fn current_volume_db() -> Option<f32> {
    *VOLUME_DB.lock().unwrap()
}

/// Install the route identity (platform layer only: the cpal output sniff or the Kotlin device callback).
pub(crate) fn set_route_identity(id: String) {
    *ROUTE_ID.lock().unwrap() = id;
}

#[cfg(target_os = "android")]
pub(crate) fn set_volume_db(db: Option<f32>) {
    *VOLUME_DB.lock().unwrap() = db;
}

/// Drain every captured frame since the last call (5ms 48kHz mono each). Engine-side, any thread.
pub fn captured_frames() -> Vec<(i64, i64, Vec<i32>)> {
    captured_frames_slot(0)
}

/// The same, from one far slot's copy of the microphone.
pub fn captured_frames_slot(slot: usize) -> Vec<(i64, i64, Vec<i32>)> {
    let pt = party(slot);
    let mut q = pt.capture_q.lock().unwrap();
    q.drain(..).collect()
}

/// Queue one decoded frame for render. Engine-side, any thread.
pub fn queue_playback(frame: Vec<i16>) {
    let mut q = PLAYBACK_Q.lock().unwrap();
    if q.len() >= PLAYBACK_Q_MAX {
        q.pop_front();
    }
    q.push_back(frame);
}

/// Frames currently queued for render — the engine's jitter-buffer depth signal.
pub fn playback_depth() -> usize {
    PLAYBACK_Q.lock().unwrap().len()
}

/// Snapshot the far-end reference ring (for the suppression duck / a future canceller).
pub fn render_reference() -> Vec<(i64, Vec<i16>)> {
    RENDER_REF.lock().unwrap().iter().cloned().collect()
}

/// The duck's far-end activity signal: peak-held mean |sample| of current render, decaying ~80ms.
pub fn far_level() -> u32 {
    FAR_LEVEL.load(Ordering::Relaxed) as u32
}

/// Arm (routes with an acoustic path) or disarm (headset) the speaker duck. Arming re-seeds k at the reference — a route swap is new physics, the estimator starts from neutral and re-learns.
pub fn set_speaker_duck(armed: bool) {
    SPEAKER_DUCK_ARMED.store(armed, Ordering::Relaxed);
    DSP_LEAK_SEEN.store(false, Ordering::Relaxed);
    DUCK_K_Q16.store(DUCK_K_REF_Q16, Ordering::Relaxed);
    // Until the sweep measures this route, a PRIOR by its kind: a loudspeaker ducks in full, an earpiece a quarter, a headset not at all. The sweep replaces it within two seconds of the route coming up.
    // Under the phone's voice processing the vendor's canceller owns echo: no duck, no loss, whatever the route.
    let prior = if VOICE_DSP_CANCELS.load(Ordering::Relaxed) {
        0
    } else {
        match route() {
            AudioRoute::Headset => 0,
            AudioRoute::Earpiece | AudioRoute::Builtin => crate::wave::qgain::UNITY / 4,
            AudioRoute::Speaker | AudioRoute::Unknown => crate::wave::qgain::UNITY,
        }
    };
    DUCK_DEPTH_Q32.store(prior, Ordering::Relaxed);
    RX_LOSS_Q32.store(if prior == crate::wave::qgain::UNITY { RX_LOSS_MIN_Q32 } else { crate::wave::qgain::UNITY }, Ordering::Relaxed);
}

/// THE DUCK'S DEPTH (Nick 2026-10-02: "if the coupling is less than 1% now, not sure why we are even suppressing anything"): how much of the duck law applies, Q32, set from the connect sweep's MEASURED speaker→mic coupling.
/// Zero below any coupling (a clean earpiece or a headset: nothing comes back, so nothing is suppressed), the full law from `DUCK_COUPLING_FULL` up (a loudspeaker at 0.25 is far past it), linear between.
static DUCK_DEPTH_Q32: AtomicI64 = AtomicI64::new(crate::wave::qgain::UNITY);
/// The live check found the phone's canceller letting echo thru this wave (`note_near_level`); cleared when the duck arms for a route.
static DSP_LEAK_SEEN: AtomicBool = AtomicBool::new(false);
/// THE RECEIVE LOSS, Q32, from the same measurement: `min(1, margin / coupling)`, never under a quarter (two stops: the rocker covers the rest). A clean route loses nothing; a loudspeaker at 0.25 takes the quarter. Until the sweep lands, a prior by route kind.
/// It used to be derived from the LEARNED k, which only moves on frames emitted above 256 plan units — a quiet wave never gave it one, and the loss sat at its seed's quarter for the whole wave (2026-10-02).
static RX_LOSS_Q32: AtomicI64 = AtomicI64::new(crate::wave::qgain::UNITY);
const RX_LOSS_MIN_Q32: i64 = crate::wave::qgain::UNITY / 4;
/// The coupling at which the whole duck law applies: 1/32 (−30 dB). An earpiece measures ~0.0003, a loudspeaker ~0.25.
pub const DUCK_COUPLING_FULL: f32 = 1.0 / 32.0;

/// The sweep's verdict for the live route: its measured speaker→mic amplitude coupling (0.0 for a route it found clean).
pub fn set_duck_coupling(coupling: f32) {
    if VOICE_DSP_CANCELS.load(Ordering::Relaxed) {
        // The live check already caught the vendor's canceller letting echo thru this wave: what it applied stands, and a later sweep the canceller's suppression hides cannot take it back.
        if DSP_LEAK_SEEN.load(Ordering::Relaxed) {
            crate::logf!("WAVE: sweep coupling {:.4} under the phone's voice processing; the live check's duck stands (the canceller leaked this wave)", coupling);
            return;
        }
        // The sweep's number says what the vendor's canceller LEFT of the chirp: a route it cleaned (under the duck's threshold) is the vendor's to own, and the duck and the loss stay down; a route it did not (Jeff's S25 Ultra on its loudspeaker, 2026-12-03: 0.30 left of the chirp at 7 percent volume, the AGC behind it then lifting the far voice back to the plan level whenever he was silent, a loop gain past one and a growing echo at any volume) gets the duck and the receive loss exactly as a route with no processing would, because the processing is not doing the job.
        if coupling <= DUCK_COUPLING_FULL {
            DUCK_DEPTH_Q32.store(0, Ordering::Relaxed);
            RX_LOSS_Q32.store(crate::wave::qgain::UNITY, Ordering::Relaxed);
            crate::logf!("WAVE: duck depth 0‰, receive loss 1000‰ — the phone's voice processing owns echo (sweep coupling {:.4}, under the duck's {:.4})", coupling, DUCK_COUPLING_FULL);
            return;
        }
        crate::logf!("WAVE: the phone's voice processing left {:.4} of the sweep on this route (the duck's threshold is {:.4}) — Photon's duck and receive loss apply as on a route with no processing", coupling, DUCK_COUPLING_FULL);
        DSP_LEAK_SEEN.store(true, Ordering::Relaxed);
        apply_coupling(coupling);
        return;
    }
    apply_coupling(coupling);
}

/// The duck's depth, its echo estimate's seed and the receive loss, from a measured speaker→mic coupling: the connect sweep's, or the live estimate's once the phone's own canceller is caught letting echo thru (`note_near_level`).
fn apply_coupling(coupling: f32) {
    // WHY/PROOF: a measured ratio from the sweep fit — finite and non-negative by construction; the division is by a constant, the clamp holds the depth to the unit interval the law multiplies by.
    let depth = (coupling / DUCK_COUPLING_FULL).clamp(0.0, 1.0);
    DUCK_DEPTH_Q32.store((depth as f64 * crate::wave::qgain::UNITY as f64) as i64, Ordering::Relaxed);
    // The duck's echo estimate starts from the MEASURED coupling, not the learner's 1/16 seed: on a loudspeaker the learner never climbed from its floor (k 0.0054 against a measured 0.25, 2026-10-03), so the duck read the speaker's own echo as a near talker and chopped the far voice by it. The learner still lowers it on evidence.
    // WHY/PROOF: the coupling is the sweep's MEASUREMENT of the room — the learner's band (the same one it accepts samples inside) keeps one odd sweep from seeding a coupling no speaker has.
    DUCK_K_Q16.store(((coupling as f64 * 65536.0) as i64).clamp(DUCK_K_MIN_Q16, DUCK_K_MAX_Q16), Ordering::Relaxed);
    // The loss: the echo margin over the coupling, at most unity, at least a quarter (a coupling of zero is a clean route: no loss at all).
    let margin = RX_ECHO_MARGIN_Q16 as f64 / 65536.0;
    // WHY/PROOF: the loss's design range (above) applied to a measured coupling — a weak coupling would ask for gain (> unity) and a strong one would cut the far voice below a quarter.
    let loss = if coupling <= 0.0 { 1.0 } else { (margin / coupling as f64).clamp(0.25, 1.0) };
    RX_LOSS_Q32.store((loss * crate::wave::qgain::UNITY as f64) as i64, Ordering::Relaxed);
    crate::logf!("WAVE: duck depth {}‰, receive loss {}‰ for coupling {:.4} (full duck at {:.4})", duck_depth_permille(), (RX_LOSS_Q32.load(Ordering::Relaxed) >> 22) * 1000 / 1024, coupling, DUCK_COUPLING_FULL);
}

/// The duck's depth as a per-mille, for the trace line.
pub fn duck_depth_permille() -> i64 {
    (DUCK_DEPTH_Q32.load(Ordering::Relaxed) >> 22) * 1000 / 1024
}

/// The duck law: the FIXED presence slope `UNITY − near·2^20` (full duck at plan-unit mic 4096 = twice the plan level, as 8192 was to the old 4096 plan — the field-passed 0.95.21 shape). k is measured and PRINTED but deliberately out of the gain path (2026-09-13 23:30: the 35× mic makeup sits INSIDE the echo loop, so true plan-unit coupling on a normal earpiece is ~0.3-1.0 — feeding measured k in as the slope silenced the far voice at any k ≈ 0.4; the coupling-aware law needs the margin form, gain ≤ ε·near/(k·far), designed against k telemetry across rocker positions, not another guessed slope).
pub fn duck_gain_q32(near: i64, _k_q16: i64) -> i64 {
    // WHY/PROOF: a duck only ever TAKES gain away — a loud near end drives UNITY − near past zero, and a negative gain would invert the speaker; the clip to [0, UNITY] is the duck's definition.
    let law = (crate::wave::qgain::UNITY - (near << 20)).clamp(0, crate::wave::qgain::UNITY);
    // Scaled by the route's measured depth (see DUCK_DEPTH_Q32): the cut the law asks for, times how much of the speaker actually reaches the mic.
    let depth = DUCK_DEPTH_Q32.load(Ordering::Relaxed);
    crate::wave::qgain::UNITY - crate::wave::qgain::compose(depth, crate::wave::qgain::UNITY - law)
}

/// The engine notes the plan-unit mean |sample| of each captured mic frame here; the k estimator and the Q32 duck gain both run HERE (capture cadence) so the render pull only loads. Muted zeros keep k untouched and the gain at unity.
pub fn note_near_level(mean: u32) {
    let near = mean as i64;
    let emitted = EMITTED_LEVEL.load(Ordering::Relaxed) as i64;
    // k is a MINIMUM statistic, not a mean (field 2026-09-13 23:00, two waves: the EMA version could not tell echo from Emma's loud room — room/emitted ≈ 0.3 fed k as if it were coupling, and deeper duck → smaller emitted → bigger ratio was a RUNAWAY to k 0.37-0.46 that silenced the far voice outright). True echo scales WITH the emitted level, so near/emitted ≈ k in every echo-only instant, ducked or not; room and voice sit ON TOP, so every sample is ≥ k and the min over far-active frames converges to the truth in the quiet gaps. Down instantly; up by k>>9 per far-active frame (τ ≈ 2.5 s of far speech) so a rocker-up re-learns without ever stepping.
    if SPEAKER_DUCK_ARMED.load(Ordering::Relaxed) && emitted > 256 {
        // WHY/PROOF: one frame's coupling ratio is a noisy MEASUREMENT (near-end level over what we emitted); the learner accepts it only inside the physically plausible band, so a transient cannot teach the duck a coupling no speaker has.
        let sample = ((near << 16) / emitted).clamp(DUCK_K_MIN_Q16, DUCK_K_MAX_Q16);
        let k = DUCK_K_Q16.load(Ordering::Relaxed);
        let next = if sample < k { sample } else { (k + (k >> 9)).min(DUCK_K_MAX_Q16) };
        DUCK_K_Q16.store(next, Ordering::Relaxed);
        // THE CANCELLER CHECKED IN THE CALL (Jeff's speakerphone wave, 2026-11-24: the far voice came back at its own level while the connect sweep, hidden by the vendor's noise suppression, said "no coupling"): under the phone's voice processing k is what its canceller LEFT of the echo, a minimum over the wave, low while the canceller works. Past the full-duck coupling it is not working: Photon's own duck and receive loss take the measured k, once a wave.
        if VOICE_DSP_CANCELS.load(Ordering::Relaxed) && next > (DUCK_COUPLING_FULL as f64 * 65536.0) as i64 && !DSP_LEAK_SEEN.swap(true, Ordering::Relaxed) {
            let coupling = next as f32 / 65536.0;
            crate::logf!("WAVE: echo — the phone's voice processing is letting the far voice thru (live coupling {:.4}, past {:.4}); Photon's duck and receive loss take over", coupling, DUCK_COUPLING_FULL);
            apply_coupling(coupling);
        }
    }
    // The duck keys on the mic level ABOVE plausible echo (field 2026-09-14 00:15, the echo-ey wave: at 65-76x makeup the far side's own echo inflated `near` while they talked, so each talker was ducked BY their echo — chop with zero loss). k is the min-statistic lower bound, doubled for margin; the subtraction is continuous, no gate: echo-only mic → input ~0 → full duplex; real speech → input ≈ the voice.
    let k = DUCK_K_Q16.load(Ordering::Relaxed);
    let echo_est = (2 * k * emitted) >> 16;
    // The duck keys on the FOLLOWED near level (see NEAR_ENV): the pitch-rate ripple of a 5 ms mean no longer reaches the gain.
    let env = follow(NEAR_ENV.load(Ordering::Relaxed), near);
    NEAR_ENV.store(env, Ordering::Relaxed);
    let g = duck_gain_q32((env - echo_est).max(0), k); // the algorithm: the echo estimate can exceed the near level, and a negative residual is simply no near talker
    SPEAKER_DUCK_GAIN.store(g, Ordering::Relaxed);
}

/// Mean |sample| of the newest frame handed to the DAC — the engine gates the voiced-calibration accumulator on far-quiet with it.
pub fn emitted_level() -> i64 {
    EMITTED_LEVEL.load(Ordering::Relaxed) as i64
}

/// The duck's live coupling estimate (Q16) — the echo line prints it beside the tallies.
pub fn duck_k_q16() -> i64 {
    DUCK_K_Q16.load(Ordering::Relaxed)
}

/// `(render frames pulled, frames at or under half gain, mean gain over them as a per-mille)` since the last audio reset.
pub fn speaker_duck_stats() -> (u64, u64, u64) {
    let frames = SPEAKER_FRAMES.load(Ordering::Relaxed) as u64;
    let sum = SPEAKER_GAIN_SUM.load(Ordering::Relaxed) as u64;
    (
        frames,
        SPEAKER_HALF.load(Ordering::Relaxed) as u64,
        if frames == 0 { 1000 } else { sum * 1000 / (frames * 1024) },
    )
}

/// Render frames produced since process start — the stall watchdog's evidence that the speaker is being called back.
pub fn render_frames_total() -> usize {
    RENDER_REF_TOTAL.load(Ordering::Relaxed)
}

/// Rebuild the device streams in place (the stall watchdog). Android reopens both AAudio streams; elsewhere the device callback cannot silently die this way, so nothing.
pub fn rebuild_streams() {
    #[cfg(target_os = "android")]
    crate::platform::audio_aaudio::rebuild();
    #[cfg(not(any(target_os = "android", target_os = "ferros")))]
    desktop::rebuild();
}

/// The next pick after `cur` in the cycle [Auto, names…] — a name that is gone counts as Auto, and the last name wraps back to Auto (`None`).
/// Each NAME is one stop (Nick's desktop 2026-10-31: ALSA listed "HD-Audio Generic, ALCS1200A Analog" twice, the cycle found the first and stepped to the second — the same name — and nine more taps never left it): a pick is a name, so two devices under one name are one choice.
pub fn next_pick(cur: &Option<String>, names: &[String]) -> Option<String> {
    let mut uniq: Vec<String> = Vec::with_capacity(names.len());
    for n in names {
        if !uniq.contains(n) {
            uniq.push(n.clone());
        }
    }
    let names = &uniq[..];
    let at = cur.as_ref().and_then(|n| names.iter().position(|x| x == n)).map_or(0, |p| p + 1);
    let next = (at + 1) % (names.len() + 1);
    if next == 0 { None } else { Some(names[next - 1].clone()) }
}

pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// SESSION OWNERSHIP (field 2026-09-15 15:45, "Emma could not hear me"): every `start_owned` claims the session with a fresh generation; `stop_owned(gen)` tears it down ONLY while that generation still owns it. The ringback's late teardown (its thread finishes the probe estimate after the answer) used to race the engine's start on the UI thread — the engine's fresh input open met the ringback's still-closing input ("start: Disconnected"), then the ringback's stopWaveAudio pulled the foreground mic type and the earpiece route out from under the live wave: 0 packets out for the whole wave. A stale owner's stop is now a logged no-op.
static SESSION_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn start_owned() -> Option<u64> {
    if !start() {
        return None;
    }
    Some(SESSION_GEN.fetch_add(1, Ordering::SeqCst) + 1)
}

pub fn stop_owned(gen: u64) {
    let live = SESSION_GEN.load(Ordering::SeqCst);
    if live == gen {
        stop();
    } else {
        crate::logf!("AUDIO: stale owner's stop ignored (gen {} — the session belongs to gen {} now)", gen, live);
    }
}

pub(crate) fn push_captured(at_osc: i64, pos: i64, frame: Vec<i32>) {
    // Every live party gets the frame: one microphone, one copy per engine of a group wave.
    let live = live_parties();
    for pt in &live[1..] {
        let mut q = pt.capture_q.lock().unwrap();
        if q.len() >= CAPTURE_Q_MAX {
            q.pop_front();
        }
        q.push_back((at_osc, pos, frame.clone()));
    }
    let mut q = live[0].capture_q.lock().unwrap();
    if q.len() >= CAPTURE_Q_MAX {
        q.pop_front();
    }
    q.push_back((at_osc, pos, frame));
}

/// LOCAL-SOURCE playback (v-chirp probe, ringback, ended-screen preview): the queue is fed by a paced LOCAL source, not the network, so the whole adaptive apparatus must stand down — no priming, no target growth on dry (the source ENDING is dry), no standing-depth trims, no clock splice (there is no second clock to null). Field 2026-09-08, the conviction that unified three bugs: the engine dumps the 200-frame chirp into the queue at once and the hard ceiling TRIMMED IT FROM THE FRONT down to ~9 frames — the up-leg's low-frequency head never left the speaker (both field rejects: down-leg strong at a plausible lag, up-leg weak and late); the same splice/trim path made the ended-screen preview choppy and pitch-warped, and rode the ringback too.
static LOCAL_SOURCE: AtomicBool = AtomicBool::new(false);

pub fn set_local_source(on: bool) {
    LOCAL_SOURCE.store(on, Ordering::Relaxed);
}

/// Renders that found the local queue empty and played silence (counted on every in-order path, the session's idle tail included): a kept-wave replay reads it as the render running dry, as opposed to a hole held in the recording.
static LOCAL_DRY: AtomicUsize = AtomicUsize::new(0);

/// The dry-render count since the last take, reset to zero.
pub fn take_local_dry() -> usize {
    LOCAL_DRY.swap(0, Ordering::Relaxed)
}

/// THE USER'S OUTPUT (Nick 2026-09-29, "keeps the user chosen device, same with gain"): the route this device's user last picked on the route pill (a route id: "earpiece", "speaker", "bt:<name>", "headset:<name>"), persisted device-local as `audio.route`.
static PICKED_ROUTE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// The volume the user last set per route + usage (`<route>.v` voice / `<route>.m` media → stream index), persisted device-local as `audio.vol.<key>`.
static ROUTE_VOLUMES: std::sync::Mutex<Option<crate::linear_map::SortedMap<String, i32>>> = std::sync::Mutex::new(None);
/// Picks and volumes reported from the platform, waiting for the UI thread to persist them.
static ROUTE_PICK_OUT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static ROUTE_VOLUME_OUT: std::sync::Mutex<Vec<(String, i32)>> = std::sync::Mutex::new(Vec::new());
/// This device's voice-communication path was refused the fast path at the last open (the route pill says "slower" beside the earpiece).
static VOICE_PATH_SLOW: AtomicBool = AtomicBool::new(false);

/// The route + usage key a volume is kept under.
pub fn route_volume_key(route: &str, voice: bool) -> String {
    format!("{route}.{}", if voice { "v" } else { "m" })
}

/// Install the persisted pick (settings load).
pub fn set_picked_route(r: Option<String>) {
    *PICKED_ROUTE.lock().unwrap() = r;
}

pub fn picked_route() -> Option<String> {
    PICKED_ROUTE.lock().unwrap().clone()
}

/// Install the persisted per-route volumes (settings load).
pub fn set_route_volumes(m: crate::linear_map::SortedMap<String, i32>) {
    *ROUTE_VOLUMES.lock().unwrap() = Some(m);
}

pub fn route_volume(route: &str, voice: bool) -> Option<i32> {
    ROUTE_VOLUMES.lock().unwrap().as_ref()?.get(&route_volume_key(route, voice)).copied()
}

/// The platform saw the user pick `route`: remember it now, queue it for the UI to persist.
pub fn note_route_pick(route: String) {
    *PICKED_ROUTE.lock().unwrap() = Some(route.clone());
    *ROUTE_PICK_OUT.lock().unwrap() = Some(route);
}

/// The platform saw the user set the wave's volume on `route` + usage: remember it now, queue it for the UI to persist.
pub fn note_route_volume(route: &str, voice: bool, index: i32) {
    let key = route_volume_key(route, voice);
    ROUTE_VOLUMES.lock().unwrap().get_or_insert_with(Default::default).insert(key.clone(), index);
    ROUTE_VOLUME_OUT.lock().unwrap().push((key, index));
}

/// The UI thread's drain: a pick and the volume reports waiting to be persisted.
pub fn take_route_reports() -> (Option<String>, Vec<(String, i32)>) {
    (ROUTE_PICK_OUT.lock().unwrap().take(), std::mem::take(&mut *ROUTE_VOLUME_OUT.lock().unwrap()))
}

#[cfg(target_os = "android")]
pub(crate) fn set_voice_path_slow(slow: bool) {
    VOICE_PATH_SLOW.store(slow, Ordering::Relaxed);
}

pub fn voice_path_slow() -> bool {
    VOICE_PATH_SLOW.load(Ordering::Relaxed)
}

/// THE OVERLAY (the connect / disconnect sweep, wave/sweep.rs): samples MIXED into whatever is playing, right before the DAC — never replacing the wave, never held back by its playout, never ducked. Popped one sample per rendered sample.
static OVERLAY: std::sync::Mutex<std::collections::VecDeque<i16>> = std::sync::Mutex::new(std::collections::VecDeque::new());
/// A fresh overlay's first sample has not rendered yet: the next render stamps its DAC instant into OVERLAY_START.
static OVERLAY_FRESH: AtomicBool = AtomicBool::new(false);
/// The DAC instant (Eagle oscillations) of the latest overlay's first sample; i64::MIN = not rendered yet.
static OVERLAY_START: AtomicI64 = AtomicI64::new(i64::MIN);
/// Signalled when the overlay runs dry — the edge the end sweep's deferred stop waits on.
static OVERLAY_DRAINED: (std::sync::Mutex<()>, std::sync::Condvar) = (std::sync::Mutex::new(()), std::sync::Condvar::new());
/// While the disconnect sweep plays, `stop()` is held: the session closes when the sweep has left the speaker.
static END_HOLD: AtomicBool = AtomicBool::new(false);

/// Mix `samples` over the output from the next rendered frame on.
pub fn play_overlay(samples: &[i16]) {
    let mut q = OVERLAY.lock().unwrap();
    q.clear();
    q.extend(samples.iter().copied());
    OVERLAY_START.store(i64::MIN, Ordering::Relaxed);
    OVERLAY_FRESH.store(true, Ordering::Relaxed);
}

/// The DAC instant of the current overlay's first sample, once it has rendered.
pub fn overlay_start_osc() -> Option<i64> {
    let s = OVERLAY_START.load(Ordering::Relaxed);
    (s != i64::MIN).then_some(s)
}

fn mix_overlay(frame: &mut [i16], at_osc: i64) {
    let mut q = OVERLAY.lock().unwrap();
    if q.is_empty() {
        return;
    }
    if OVERLAY_FRESH.swap(false, Ordering::Relaxed) {
        OVERLAY_START.store(at_osc, Ordering::Relaxed);
    }
    for s in frame.iter_mut() {
        match q.pop_front() {
            // WHY/PROOF: two full-scale i16 samples sum past i16 — saturating is the clip; a wrap would flip a loud peak to full-scale of the other sign, a crack in the speaker.
            Some(o) => *s = s.saturating_add(o),
            None => break,
        }
    }
    if q.is_empty() {
        drop(q);
        let _g = OVERLAY_DRAINED.0.lock().unwrap();
        OVERLAY_DRAINED.1.notify_all();
    }
}

/// The disconnect sound (Nick 2026-09-29): a connected wave that ends plays the connect sweep reversed, and the audio session closes when it has left the speaker — `stop()` is held until the overlay drains, then this session's own stop runs (a wave that started in the meantime owns a new generation, and its session is left alone).
pub fn play_end_sweep() {
    if !is_active() {
        return;
    }
    let gen = SESSION_GEN.load(Ordering::SeqCst);
    play_overlay(&crate::wave::sweep::down());
    END_HOLD.store(true, Ordering::SeqCst);
    // The waiter runs detached (its JoinHandle is dropped); a waiter that cannot spawn releases the hold and stops the session at once, cutting the sweep short.
    let waiter = std::thread::Builder::new().name("end-sweep".into()).spawn(move || {
        let g = OVERLAY_DRAINED.0.lock().unwrap();
        // WHY/PROOF: the drain edge comes from the render callback; a device that stops calling back (unplugged, route torn down) can never drain the sweep, and the mic must not stay open waiting for it — twice the sweep's length bounds the hold.
        crate::log_err!(OVERLAY_DRAINED.1.wait_timeout_while(g, std::time::Duration::from_secs(2), |_| !OVERLAY.lock().unwrap().is_empty()), "AUDIO: end-sweep drain wait");
        END_HOLD.store(false, Ordering::SeqCst);
        stop_owned(gen);
    });
    if !crate::log_err!(waiter, "AUDIO: end-sweep waiter spawn") {
        END_HOLD.store(false, Ordering::SeqCst);
        stop_owned(gen);
    }
}

/// `stop()` is held while the disconnect sweep plays (see [`play_end_sweep`]).
fn end_sweep_holds_stop() -> bool {
    END_HOLD.load(Ordering::SeqCst)
}

/// Render the next frame at NOW — the tests' render call (every device path stamps its own DAC instant).
#[cfg(test)]
fn next_render_frame() -> Vec<i16> {
    next_render_frame_at(crate::network::time_base::eagle_at_boot_rt(crate::network::time_base::boot_now()))
}

/// The next render frame for the DAC instant `at_osc` (true time of its first sample, from the HAL on Android and the callback's playback delay on desktop), logged into the reference ring and envelope tap under that stamp.
/// A wave's far channel plays BY NAME (see NAMED PLAYOUT); local sources (the chirp, ringback, previews, kept-wave replay) play their queue in order, exactly once, silence when dry — neither path ever repeats, fades, splices or primes.
pub(crate) fn next_render_frame_at(at_osc: i64) -> Vec<i16> {
    let frame = if NAMED.load(Ordering::Relaxed) && !LOCAL_SOURCE.load(Ordering::Relaxed) {
        named_mix(at_osc)
    } else {
        PLAYBACK_Q.lock().unwrap().pop_front().unwrap_or_else(|| {
            LOCAL_DRY.fetch_add(1, Ordering::Relaxed);
            vec![0i16; FRAME_SAMPLES]
        })
    };
    // The speaker duck: the live render frame scaled by the mic level of the moment, right before the DAC — Q32 with the carried remainder (wave/qgain.rs), the gain pre-shifted at capture time, so this path is load + mul-add-shift-and per sample. The chirp (a local source) plays at full — the probe measures the route, it must not be ducked by the voice that reads it.
    let mut frame = frame;
    let mut traced_gain = crate::wave::qgain::UNITY;
    if !LOCAL_SOURCE.load(Ordering::Relaxed) && SPEAKER_DUCK_ARMED.load(Ordering::Relaxed) {
        SPEAKER_FRAMES.fetch_add(1, Ordering::Relaxed);
        let duck = SPEAKER_DUCK_GAIN.load(Ordering::Relaxed);
        SPEAKER_GAIN_SUM.fetch_add((duck >> 22) as usize, Ordering::Relaxed);
        if duck <= crate::wave::qgain::UNITY / 2 {
            SPEAKER_HALF.fetch_add(1, Ordering::Relaxed);
        }
        // THE RECEIVE LOSS PLAN (2026-09-14, the echo-ey waves at 40-70× makeup: k 0.2 in plan units = a fifth of the earpiece back on the wire, the far talker hearing themselves at −14 dB). POTS bounded echo with static loss per link; ours is `min(1, RX_ECHO_MARGIN / k)` — the speaker is held where k·gain ≤ margin, so echo returns at −26 dB at worst whatever the rocker does (rocker up raises k, which lowers this). Loudness becomes physics-bounded, which is honest.
        let loss = RX_LOSS_Q32.load(Ordering::Relaxed); // from the sweep's measured coupling (see RX_LOSS_Q32), no longer the learned k
        // THE DOWNWARD EXPANDER (Nick: "keep the ambient no talking level from screaming"): a continuous linear taper below a knee — the far room's floor and returning echo residue sink, speech above the knee passes at unity. Speaker-side, temporary, never recorded; no gate, no hold.
        // The expander keys on the FOLLOWED far level (see FAR_ENV): a quiet syllable tail no longer modulates itself at its own pitch rate.
        let level = follow(FAR_ENV.load(Ordering::Relaxed), mean_abs(&frame) as i64); // a mean of absolute values — never negative
        FAR_ENV.store(level, Ordering::Relaxed);
        // The far room's floor: rises slowly (>>10 per frame, ~5 s to a louder room), falls fast (>>2, ~50 ms into a quieter one); a hole (zeros) is not a room and leaves it alone.
        if level > 0 {
            let level_q8 = level << 8;
            let floor = FAR_FLOOR_Q8.load(Ordering::Relaxed);
            let next = if floor == 0 || level_q8 < floor { level_q8 + ((floor - level_q8) >> 2).max(0) } else { floor + ((level_q8 - floor) >> 10).max(1) };
            FAR_FLOOR_Q8.store(next, Ordering::Relaxed);
        }
        let knee = expand_knee();
        let expand = ((level << 32) / knee).min(crate::wave::qgain::UNITY);
        let g = crate::wave::qgain::compose(crate::wave::qgain::compose(duck, loss), expand);
        traced_gain = g;
        // THE RAMP: from the gain the previous frame ended on to this frame's target, one Q32 step per sample (see RENDER_GAIN_LAST). The step's integer division leaves the last sample within 240/2^32 of the target; the next frame starts from where this one actually ended, so nothing accumulates.
        let last = RENDER_GAIN_LAST.load(Ordering::Relaxed);
        if g != crate::wave::qgain::UNITY || last != crate::wave::qgain::UNITY {
            // Inline kernel (single render thread owns the carry): acc = s·g + carry; out = acc >> 32; carry = the low mask, exactly the residue. No saturation arm — g ≤ unity here, the product can only shrink.
            let step = (g - last) / FRAME_SAMPLES as i64;
            let mut gi = last;
            let mut carry = SPEAKER_DUCK_CARRY.load(Ordering::Relaxed);
            for s in frame.iter_mut() {
                gi += step;
                let acc = *s as i64 * gi + carry;
                *s = (acc >> 32) as i16;
                carry = acc & 0xFFFF_FFFF;
            }
            SPEAKER_DUCK_CARRY.store(carry, Ordering::Relaxed);
            RENDER_GAIN_LAST.store(gi, Ordering::Relaxed);
        }
    }
    // THE EARPIECE TRIM (Nick 2026-09-16, the Kalispell↔Southworth wave: a Pixel 3a at max rocker heard the plan level as quiet while a Pixel 8 Pro at its lowest step heard it loud — the earpieces differ by more than Android's narrow STREAM_VOICE_CALL rocker can span, and no vendor number tells us an earpiece's loudness). A per-device static gain in STOPS (one stop = ×2), remembered in `audio.rx.trim`, the pot under the rocker: a power of two, so it is an exact shift with no carry; upward it saturates at the rail. Never on the wire, never in the archive — this device's ear only. Local sources (ringback, previews) skip it: they were built for the rung the wave plays at.
    if !LOCAL_SOURCE.load(Ordering::Relaxed) {
        let stops = RX_TRIM_STOPS.load(Ordering::Relaxed);
        if stops > 0 {
            for s in frame.iter_mut() {
                // WHY/PROOF: a positive trim shifts an i16 up in i32, past ±32767, and an int→int `as` WRAPS — the clamp is the saturating gain, pinning overs to the rail instead of flipping their sign.
                *s = ((*s as i32) << stops).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            }
        } else if stops < 0 {
            for s in frame.iter_mut() {
                *s = (*s as i32 >> (-stops)) as i16;
            }
        }
    }
    // The connect / disconnect sweep rides OVER whatever plays (wave/sweep.rs), after the duck and the trim — it is ours, not the far side's.
    mix_overlay(&mut frame, at_osc);
    // The render trace: the frame exactly as the DAC gets it (see RenderTrace); only a named far frame is traced, and only while profiling.
    // A frame rendered before the first far frame was due has no name yet: the cursor is unset (i64::MIN), and tracing it under that name wrapped into a garbage stamp that wrecked the answering phone's keep (2026-10-02, Jeff's one-stream keep). Nothing to trace it under; nothing traced.
    if PROFILE_ON.load(Ordering::Relaxed) && NAMED.load(Ordering::Relaxed) && !LOCAL_SOURCE.load(Ordering::Relaxed) && party(0).named_last_p.load(Ordering::Relaxed) != i64::MIN {
        let mut r = PROFILE_RING.lock().unwrap();
        if r.len() >= PROFILE_RING_MAX {
            r.pop_front();
        }
        r.push_back(RenderTrace {
            name: party(0).named_last_p.load(Ordering::Relaxed),
            gain_q32: traced_gain,
            missing: party(0).named_last_missing.load(Ordering::Relaxed).min(u16::MAX as usize) as u16,
            pcm: frame.clone(),
        });
    }
    // Far-end level for the duck: peak-hold with a per-frame decay (~80ms fall from full at 5ms frames — old/8 per frame; was old/4 at 10ms), so the mic stays attenuated across the device-buffer + acoustic lag rather than only the exact rendered instant.
    let lvl = mean_abs(&frame) as usize;
    let old = FAR_LEVEL.load(Ordering::Relaxed);
    FAR_LEVEL.store(lvl.max(old - old / 8), Ordering::Relaxed);
    // The k estimator's denominator: this mean is POST-duck — what the room actually receives — so k = near/emitted stays consistent whatever the duck is doing (both sides of the ratio scale together).
    EMITTED_LEVEL.store(lvl, Ordering::Relaxed);
    {
        let mut r = RENDER_REF.lock().unwrap();
        if r.len() >= RENDER_REF_MAX {
            r.pop_front();
        }
        r.push_back((at_osc, frame.clone()));
        RENDER_REF_TOTAL.fetch_add(1, Ordering::Relaxed);
    }
    // The learner's envelope tap — reuses `lvl` computed above (zero new arithmetic).
    {
        let mut r = RENDER_ENV.lock().unwrap();
        if r.len() >= RENDER_ENV_MAX {
            r.pop_front();
        }
        r.push_back((at_osc, lvl as f32));
        RENDER_ENV_TOTAL.fetch_add(1, Ordering::Relaxed);
    }
    frame
}

/// Drain the render-REFERENCE frames newer than `cursor` — the NLMS canceller's far-end sample feed (same cursor law as render_env_since). Frames that aged past the ring before a poll are gone; the consumer's resident-window check skips those stretches.
pub fn render_ref_since(cursor: usize) -> (Vec<(i64, Vec<i16>)>, usize) {
    let r = RENDER_REF.lock().unwrap();
    let total = RENDER_REF_TOTAL.load(Ordering::Relaxed);
    let missed = total - cursor; // the total only grows, and every cursor is a total this function returned
    let take = missed.min(r.len()); // the algorithm: the ring keeps only its newest entries — anything older than that fell off and is simply gone
    let out: Vec<(i64, Vec<i16>)> = r.iter().skip(r.len() - take).cloned().collect();
    (out, total)
}

/// Drain the render-envelope entries newer than `cursor` (a count of entries ever pushed; start at 0). Returns (new entries oldest-first, next cursor). The single learner consumer polls this each engine iteration; entries that aged past the ring before a poll are simply gone (the learner's window logic tolerates gaps — a stalled consumer loses history, never correctness).
pub fn render_env_since(cursor: usize) -> (Vec<(i64, f32)>, usize) {
    let r = RENDER_ENV.lock().unwrap();
    let total = RENDER_ENV_TOTAL.load(Ordering::Relaxed);
    let missed = total - cursor; // the total only grows, and every cursor is a total this function returned
    let take = missed.min(r.len()); // the algorithm: the ring keeps only its newest entries — anything older than that fell off and is simply gone
    let out: Vec<(i64, f32)> = r.iter().skip(r.len() - take).cloned().collect();
    (out, total)
}

/// Reset all queues — session start/stop hygiene so a new wave never hears the last wave's tail.
/// Logs the session's jitter diagnostics FIRST (this runs at both start and stop; the stop edge is the one whose numbers matter, and a start against zeroed stats logs nothing).
fn clear_queues() {
    let (_, waiting, misses, late) = jitter_stats();
    if misses > 0 || waiting > 0 || late > 0 {
        crate::logf!("WAVE: playout — l {} samples against L {}, {} far frame(s) left waiting, {} miss(es), {} too late to play (5 ms frames)", play_latency().map_or("?".to_string(), |l| l.to_string()), play_target().map_or("?".to_string(), |l| l.to_string()), waiting, misses, late);
    }
    // Every party, and with them every group link's claim: a session edge ends the whole wave.
    for pt in PARTIES.rows() {
        pt.live.store(false, Ordering::SeqCst);
        pt.reset();
    }
    PLAYBACK_Q.lock().unwrap().clear();
    OVERLAY.lock().unwrap().clear();
    NAMED.store(false, Ordering::Relaxed);
    RENDER_REF.lock().unwrap().clear();
    // RENDER_ENV clears but its TOTAL cursor base does NOT reset — a learner holding a cursor across the hygiene edge just sees a gap, never a phantom replay.
    RENDER_ENV.lock().unwrap().clear();
    LOCAL_SOURCE.store(false, Ordering::Relaxed);
    OUT_AHEAD_LAST.store(i64::MIN, Ordering::Relaxed);
    FAR_LEVEL.store(0, Ordering::Relaxed);
    SPEAKER_DUCK_GAIN.store(crate::wave::qgain::UNITY, Ordering::Relaxed);
    SPEAKER_DUCK_CARRY.store(0, Ordering::Relaxed);
    NEAR_ENV.store(0, Ordering::Relaxed);
    FAR_ENV.store(0, Ordering::Relaxed);
    FAR_FLOOR_Q8.store(0, Ordering::Relaxed);
    RX_LOSS_Q32.store(crate::wave::qgain::UNITY, Ordering::Relaxed);
    RENDER_GAIN_LAST.store(crate::wave::qgain::UNITY, Ordering::Relaxed);
    PROFILE_RING.lock().unwrap().clear();
    DUCK_K_Q16.store(DUCK_K_REF_Q16, Ordering::Relaxed);
    EMITTED_LEVEL.store(0, Ordering::Relaxed);
    SPEAKER_DUCK_ARMED.store(false, Ordering::Relaxed);
    SPEAKER_FRAMES.store(0, Ordering::Relaxed);
    SPEAKER_HALF.store(0, Ordering::Relaxed);
    SPEAKER_GAIN_SUM.store(0, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// Desktop: cpal capture + playback on a dedicated audio thread.
// ---------------------------------------------------------------------------

#[cfg(not(any(target_os = "android", target_os = "ferros")))]
mod desktop {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::Sample as _;

    /// Naive linear resampler + channel folder: device-rate interleaved f32 → 48kHz mono i16 (and the reverse). Stateful across callbacks (fractional position carries over). Correctness-first; swap-in point for a windowed-sinc later.
    struct Resampler {
        ratio: f64, // src_rate / dst_rate
        pos: f64,
        prev: f32,
    }

    impl Resampler {
        fn new(src_rate: u32, dst_rate: u32) -> Self {
            Self {
                ratio: src_rate as f64 / dst_rate as f64,
                pos: 0.0,
                prev: 0.0,
            }
        }

        /// Consume mono f32 at src rate, emit mono f32 at dst rate.
        fn run(&mut self, input: &[f32], out: &mut Vec<f32>) {
            if (self.ratio - 1.0).abs() < 1e-9 {
                out.extend_from_slice(input);
                return;
            }
            // Virtual timeline: sample dst points across [prev, input...] by linear interpolation.
            let mut idx = self.pos;
            while (idx as usize) < input.len() {
                let i = idx as usize;
                let frac = idx - i as f64;
                let a = if i == 0 { self.prev } else { input[i - 1] };
                let b = input[i];
                out.push(a + (b - a) * frac as f32);
                idx += self.ratio;
            }
            self.pos = idx - input.len() as f64;
            self.prev = *input.last().unwrap_or(&self.prev);
        }
    }

    fn fold_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
        if channels <= 1 {
            return interleaved.to_vec();
        }
        interleaved
            .chunks_exact(channels)
            .map(|c| c.iter().sum::<f32>() / channels as f32)
            .collect()
    }

    /// Crude route sniff from the output device name — Headset means the echo layers all bypass. Real route change detection (device-change events) is a later layer; Unknown is the safe default (duck engages).
    fn sniff_route(name: &str) -> AudioRoute {
        let n = name.to_ascii_lowercase();
        if n.contains("headset")
            || n.contains("headphone")
            || n.contains("earbud")
            || n.contains("airpod")
        {
            AudioRoute::Headset
        } else {
            AudioRoute::Unknown
        }
    }

    static ROUTE: Mutex<AudioRoute> = Mutex::new(AudioRoute::Unknown);

    pub fn route() -> AudioRoute {
        *ROUTE.lock().unwrap()
    }

    /// THE PICKS (Nick 2026-10-17: "cycle thru … mic/speaker sources and enumerate the names"): the device the user chose by name, `None` = Auto.
    /// Auto is the host's default device, else the FIRST device the host lists (field 2026-10-17, Emma's Arch box: no ALSA default at all, so the wave ran with neither mic nor speaker).
    static MIC_PICK: Mutex<Option<String>> = Mutex::new(None);
    static SPEAKER_PICK: Mutex<Option<String>> = Mutex::new(None);
    /// What the live session actually opened, by name — the label the wave screen shows.
    static MIC_OPEN: Mutex<Option<String>> = Mutex::new(None);
    static CAPTURE_RATE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    static SPEAKER_OPEN: Mutex<Option<String>> = Mutex::new(None);
    /// A pick changed: the session thread drops its streams and opens the new devices, the session itself staying up.
    static REBUILD: AtomicBool = AtomicBool::new(false);
    /// The session has a render stream (the engine's stall watchdog has nothing to rebuild without one).
    static HAS_RENDER: AtomicBool = AtomicBool::new(false);
    /// The thread that owns this session's streams, so stop can wake it and wait for it to let go of the devices before a start opens its own (2026-10-29, Nick and Josh: a caller's ringback stopped and the engine started inside one 50 ms poll, the old thread never saw the stop, and two mic streams fed one wave — 400 frames a second, thousands of re-anchors, "it sounded terrible").
    static SESSION_THREAD: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

    /// Errors a stream has reported since it opened. A dead device repeats its error from the callback thread without pause (Nick's desktop 2026-10-31: 76 542 "POLLERR" lines in one second filled the log and rotated the beam it should have shown out of it), so each stream logs its first few and then every STREAM_ERROR_EVERY-th with the count.
    static CAPTURE_ERRORS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static RENDER_ERRORS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    const STREAM_ERROR_FIRST: u64 = 1 << 2;
    const STREAM_ERROR_EVERY: u64 = 1 << 10;

    fn stream_error(kind: &str, count: &std::sync::atomic::AtomicU64, e: &cpal::StreamError) {
        let n = count.fetch_add(1, Ordering::Relaxed) + 1;
        if n <= STREAM_ERROR_FIRST || n % STREAM_ERROR_EVERY == 0 {
            crate::logf!("AUDIO: {} stream error #{}: {}", kind, n, e);
        }
    }

    /// This wave gave up on the picked microphone: it opens Auto until the session ends (the pick is kept for the next wave).
    static MIC_FALLBACK: AtomicBool = AtomicBool::new(false);

    /// A PICKED MICROPHONE THAT OPENS AND THEN FAILS (Nick's desktop 2026-10-31: a raw ALSA card PipeWire already holds opened, then answered every poll with POLLERR, and Emma heard nothing): any capture error but an overrun means the device is unusable, so the session reopens on the system default — an edge, once per wave.
    fn capture_failed(e: &cpal::StreamError) {
        if matches!(e, cpal::StreamError::BufferUnderrun) || MIC_PICK.lock().unwrap().is_none() || MIC_FALLBACK.swap(true, Ordering::SeqCst) {
            return;
        }
        crate::log("AUDIO: the picked microphone failed after opening — Auto for this wave");
        REBUILD.store(true, Ordering::SeqCst);
        if let Some(h) = SESSION_THREAD.lock().unwrap().as_ref() {
            h.thread().unpark();
        }
    }

    fn name_of(dev: &cpal::Device) -> String {
        dev.description().map(|d| d.name().to_string()).unwrap_or_else(|_| "?".into())
    }

    /// ALSA's null plugin, listed as "Discard all samples (playback) or generate zero samples (capture)": it opens and carries nothing, so the list walk never settles on it.
    fn is_null_device(dev: &cpal::Device) -> bool {
        name_of(dev).starts_with("Discard all samples")
    }

    pub fn input_names() -> Vec<String> {
        cpal::default_host().input_devices().map(|ds| ds.map(|d| name_of(&d)).collect()).unwrap_or_default()
    }

    pub fn output_names() -> Vec<String> {
        cpal::default_host().output_devices().map(|ds| ds.map(|d| name_of(&d)).collect()).unwrap_or_default()
    }

    /// The device for a pick: the named one when it is still there, else Auto (the default, else the first listed).
    fn choose(pick: Option<String>, listed: Vec<cpal::Device>, default: Option<cpal::Device>) -> Option<cpal::Device> {
        if let Some(want) = pick {
            if let Some(d) = listed.iter().find(|d| name_of(d) == want) {
                return Some(d.clone());
            }
            crate::logf!("AUDIO: picked device '{}' is gone — Auto", want);
        }
        default.or_else(|| listed.into_iter().next())
    }

    fn input_device(host: &cpal::Host) -> Option<cpal::Device> {
        let listed: Vec<cpal::Device> = host.input_devices().map(|ds| ds.collect()).unwrap_or_default();
        choose(if MIC_FALLBACK.load(Ordering::SeqCst) { None } else { MIC_PICK.lock().unwrap().clone() }, listed, host.default_input_device())
    }

    fn output_device(host: &cpal::Host) -> Option<cpal::Device> {
        let listed: Vec<cpal::Device> = host.output_devices().map(|ds| ds.collect()).unwrap_or_default();
        choose(SPEAKER_PICK.lock().unwrap().clone(), listed, host.default_output_device())
    }

    pub fn picks() -> (Option<String>, Option<String>) {
        (MIC_PICK.lock().unwrap().clone(), SPEAKER_PICK.lock().unwrap().clone())
    }

    pub fn set_picks(mic: Option<String>, speaker: Option<String>) {
        *MIC_PICK.lock().unwrap() = mic;
        *SPEAKER_PICK.lock().unwrap() = speaker;
    }

    pub fn set_mic_pick(pick: Option<String>) {
        *MIC_PICK.lock().unwrap() = pick;
        rebuild();
    }

    pub fn set_speaker_pick(pick: Option<String>) {
        *SPEAKER_PICK.lock().unwrap() = pick;
        rebuild();
    }

    pub fn opened() -> (Option<String>, Option<String>) {
        (MIC_OPEN.lock().unwrap().clone(), SPEAKER_OPEN.lock().unwrap().clone())
    }

    /// The open microphone's own sample rate (it is resampled to 48 kHz), for the wave screen's numbers; None before a capture opens.
    pub fn capture_rate() -> Option<u32> {
        Some(CAPTURE_RATE.load(Ordering::Relaxed)).filter(|&r| r != 0)
    }

    pub fn has_render() -> bool {
        HAS_RENDER.load(Ordering::Relaxed)
    }

    /// THE HANDOVER LOCK, the desktop twin of the Android one below (Nick's MacBook 2026-10-25: a beam with no audio either way, video fine): start and stop each run as ONE unit.
    /// The ringback's stop began tearing the Mac's voice-processing unit down (AudioOutputUnitStop blocks ~100 ms) the instant the answer landed; the engine's start in that window saw ACTIVE still true, returned "already live" and claimed a session that closed 87 ms later — no capture, no render, for the whole wave.
    /// Held across each whole sequence, a stop finishes before a start begins, and the start then sees a closed session and opens its own.
    static HANDOVER: Mutex<()> = Mutex::new(());

    /// Reopen the devices for the current picks while a session is live. On a Mac whose voice-processing unit holds the session, a pick moves it to the plain path (the unit only ever opens the system defaults).
    pub fn rebuild() {
        let _h = HANDOVER.lock().unwrap();
        if !ACTIVE.load(Ordering::SeqCst) {
            return;
        }
        #[cfg(target_os = "macos")]
        if crate::platform::audio_vpio::live() {
            crate::platform::audio_vpio::stop();
            *SESSION_THREAD.lock().unwrap() = std::thread::Builder::new().name("wave-audio".into()).spawn(audio_thread).ok();
            return;
        }
        REBUILD.store(true, Ordering::SeqCst);
        // Wake the session thread now rather than at its next poll.
        if let Some(h) = SESSION_THREAD.lock().unwrap().as_ref() {
            h.thread().unpark();
        }
    }

    /// Start the audio session: spawns the thread that owns both cpal streams for the life of the wave. Returns false when no devices exist (the wave proceeds one-way rather than failing — a mic-less desktop can still listen).
    pub fn start() -> bool {
        let _h = HANDOVER.lock().unwrap();
        if ACTIVE.swap(true, Ordering::SeqCst) {
            return true; // already live
        }
        // A new wave tries the pick again.
        MIC_FALLBACK.store(false, Ordering::SeqCst);
        clear_queues();
        // The route first (the output device's name), so the backend choice below can read it.
        if let Some(dev) = output_device(&cpal::default_host()) {
            *ROUTE.lock().unwrap() = sniff_route(&name_of(&dev));
        }
        // THE MAC'S VOICE PROCESSING UNIT (audio_vpio.rs): built-in speakers always, a headset on the Wave page's say-so; a unit that refuses hands the wave to the plain path below.
        #[cfg(target_os = "macos")]
        if super::voice_dsp_wanted() && picks() == (None, None) && crate::platform::audio_vpio::start() {
            return true;
        }
        let spawned = std::thread::Builder::new().name("wave-audio".into()).spawn(audio_thread).ok();
        let ok = spawned.is_some();
        *SESSION_THREAD.lock().unwrap() = spawned;
        ok
    }

    pub fn stop() {
        if super::end_sweep_holds_stop() {
            return; // the disconnect sweep is playing; its own stop follows the drain
        }
        let _h = HANDOVER.lock().unwrap();
        #[cfg(target_os = "macos")]
        if crate::platform::audio_vpio::live() {
            crate::platform::audio_vpio::stop();
            ACTIVE.store(false, Ordering::SeqCst);
            clear_queues();
            crate::log("AUDIO: session closed");
            return;
        }
        ACTIVE.store(false, Ordering::SeqCst);
        // Wake the session thread and wait for it to drop its streams: the next start must find the devices released, never a second pair open beside the first.
        let session = SESSION_THREAD.lock().unwrap().take();
        if let Some(h) = session {
            h.thread().unpark();
            if h.join().is_err() {
                crate::log("AUDIO: the session thread panicked before releasing its streams");
            }
        }
    }

    /// Build the capture stream for whatever sample format the device speaks (ALSA defaults love i16; everything folds thru f32 internally).
    fn build_capture<T>(
        dev: &cpal::Device,
        cfg: cpal::StreamConfig,
        channels: usize,
        src_rate: u32,
    ) -> Option<cpal::Stream>
    where
        T: cpal::SizedSample,
        f32: cpal::FromSample<T>,
    {
        let mut rs = Resampler::new(src_rate, SAMPLE_RATE);
        let mut pending: Vec<f32> = Vec::with_capacity(FRAME_SAMPLES * 2);
        // The float-cast carry (see the map below) — lives in the closure, one per stream.
        let mut cast_carry: f64 = 0.0;
        // The 48 kHz position of `pending[0]`.
        let mut framed_pos: i64 = 0;
        let stream = dev
            .build_input_stream(
                &cfg,
                move |data: &[T], info: &cpal::InputCallbackInfo| {
                    // When this buffer's first sample was CAPTURED: now, less the delay the device reports between capture and this callback — never "when the callback ran" (docs/lock.md §5.1).
                    let ts = info.timestamp();
                    let held = ts.callback.duration_since(&ts.capture).map_or(0, |d| crate::network::time_base::boot_ns_to_osc(d.as_nanos() as i64));
                    let cap_boot = crate::network::time_base::boot_now() - held;
                    let as_f32: Vec<f32> = data.iter().map(|s| s.to_sample::<f32>()).collect();
                    let mono = fold_mono(&as_f32, channels);
                    let mut out = Vec::with_capacity(mono.len());
                    rs.run(&mono, &mut out);
                    // (position, true time) of this callback's first sample — each frame's stamp extrapolates from it at the nominal rate (the engine's regression fits the real one).
                    let anchor = (framed_pos + pending.len() as i64, crate::network::time_base::eagle_at_boot_rt(cap_boot));
                    pending.extend(out);
                    while pending.len() >= FRAME_SAMPLES {
                        let frame: Vec<i32> = pending
                            .drain(..FRAME_SAMPLES)
                            .map(|s| {
                                // The one float boundary (the OS hands f32): error-feedback the cast at 24-bit — floor with the fraction carried to the next sample, zero-mean instead of a truncation bias.
                                // WHY/PROOF: as on Android — the 24-bit domain's rails, which the later i32 cast (±2^31) would not enforce, applied where the OS's float enters.
                                let acc = (s as f64 * 8_388_608.0).clamp(-8_388_608.0, 8_388_607.0) + cast_carry;
                                let out = acc.floor();
                                cast_carry = acc - out;
                                out as i32
                            })
                            .collect();
                        let at = anchor.1 + ((framed_pos - anchor.0) as i128 * crate::OSC_PER_SEC as i128 / SAMPLE_RATE as i128) as i64;
                        push_captured(at, framed_pos, frame);
                        framed_pos += FRAME_SAMPLES as i64;
                    }
                },
                |e| {
                    stream_error("capture", &CAPTURE_ERRORS, &e);
                    capture_failed(&e);
                },
                None,
            )
            .ok()?;
        stream.play().ok()?;
        Some(stream)
    }

    /// Build the render stream, format-generic like capture.
    fn build_render<T>(
        dev: &cpal::Device,
        cfg: cpal::StreamConfig,
        channels: usize,
        dst_rate: u32,
    ) -> Option<cpal::Stream>
    where
        T: cpal::SizedSample + cpal::FromSample<f32>,
    {
        let mut rs = Resampler::new(SAMPLE_RATE, dst_rate);
        let mut staged: VecDeque<f32> = VecDeque::new();
        let stream = dev
            .build_output_stream(
                &cfg,
                move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
                    let ch = channels.max(1); // WHY/PROOF: the device's reported channel count — the buffer is chunked by it, and a chunk size of 0 panics
                    let need_mono = data.len() / ch;
                    // When this buffer's first sample reaches the DAC: now, plus the delay the device reports between this callback and playback (docs/lock.md §7.2) — named playout schedules against it.
                    let ts = info.timestamp();
                    let ahead = ts.playback.duration_since(&ts.callback).map_or(0, |d| crate::network::time_base::boot_ns_to_osc(d.as_nanos() as i64));
                    let dac_boot = crate::network::time_base::boot_now() + ahead;
                    while staged.len() < need_mono {
                        // Each pulled frame starts after everything already staged, at the device rate.
                        let offset = staged.len() as i128 * crate::OSC_PER_SEC as i128 / dst_rate as i128;
                        let frame = next_render_frame_at(crate::network::time_base::eagle_at_boot_rt(dac_boot + offset as i64));
                        let f: Vec<f32> = frame.iter().map(|&s| s as f32 / 32768.0).collect();
                        let mut out = Vec::with_capacity(f.len() + 8);
                        rs.run(&f, &mut out);
                        staged.extend(out);
                    }
                    for slot in data.chunks_exact_mut(ch) {
                        let s = staged.pop_front().unwrap_or(0.0);
                        for c in slot.iter_mut() {
                            *c = s.to_sample::<T>();
                        }
                    }
                },
                |e| stream_error("render", &RENDER_ERRORS, &e),
                None,
            )
            .ok()?;
        stream.play().ok()?;
        Some(stream)
    }

    /// The session thread: open the picked devices, park, and reopen in place when a pick changes (REBUILD) until the wave ends.
    fn audio_thread() {
        let host = cpal::default_host();
        crate::logf!("AUDIO: devices — inputs {}, outputs {} (picks {})", format!("{:?}", input_names()), format!("{:?}", output_names()), format!("{:?}", picks()));
        loop {
            REBUILD.store(false, Ordering::SeqCst);
            let (in_stream, out_stream) = open_streams(&host);
            HAS_RENDER.store(out_stream.is_some(), Ordering::Relaxed);
            while ACTIVE.load(Ordering::Relaxed) && !REBUILD.load(Ordering::SeqCst) {
                // Parked until an edge: stop and rebuild store their flag before they unpark, and an unpark that lands before this park leaves the token set, so the park returns at once and the loop reads the flag.
                std::thread::park();
            }
            drop(in_stream);
            drop(out_stream);
            if !ACTIVE.load(Ordering::Relaxed) {
                break;
            }
            crate::log("AUDIO: a device pick changed — reopening the streams");
        }
        HAS_RENDER.store(false, Ordering::Relaxed);
        *MIC_OPEN.lock().unwrap() = None;
        *SPEAKER_OPEN.lock().unwrap() = None;
        clear_queues();
        crate::log("AUDIO: session closed");
    }

    /// One open of the picked mic and speaker (either may be absent — the wave runs one-way rather than not at all).
    fn open_streams(host: &cpal::Host) -> (Option<cpal::Stream>, Option<cpal::Stream>) {
        use cpal::SampleFormat;
        CAPTURE_ERRORS.store(0, Ordering::Relaxed);
        RENDER_ERRORS.store(0, Ordering::Relaxed);
        // ---- input (mic) ----
        let open_capture = |dev: cpal::Device| -> Option<cpal::Stream> {
            let name = name_of(&dev);
            *MIC_OPEN.lock().unwrap() = Some(name.clone());
            super::set_mic_identity(format!("mic:{name}"));
            let sc = match dev.default_input_config() {
                Ok(c) => c,
                Err(e) => {
                    crate::logf!("AUDIO: '{}' offers no capture configuration: {}", name, e);
                    return None;
                }
            };
            let src_rate = sc.sample_rate();
            CAPTURE_RATE.store(src_rate, Ordering::Relaxed);
            let channels = sc.channels() as usize;
            let fmt = sc.sample_format();
            crate::logf!(
                "AUDIO: capture on '{}' @ {}Hz x{}ch {} → 48k mono",
                dev.description().map(|d| d.name().to_string()).unwrap_or_else(|_| "?".into()),
                src_rate,
                channels,
                format!("{:?}", fmt)
            );
            let cfg: cpal::StreamConfig = sc.into();
            match fmt {
                SampleFormat::F32 => build_capture::<f32>(&dev, cfg, channels, src_rate),
                SampleFormat::I16 => build_capture::<i16>(&dev, cfg, channels, src_rate),
                SampleFormat::U16 => build_capture::<u16>(&dev, cfg, channels, src_rate),
                other => {
                    crate::logf!("AUDIO: unsupported capture format {:?}", other);
                    None
                }
            }
        };
        // A PICKED DEVICE THAT WILL NOT OPEN FALLS BACK TO AUTO (Nick's desktop 2026-10-31: the picker left both picks on a raw ALSA card PipeWire already holds, and every wave after it ran with no speaker — "no render device" — and a mic that overran and died; Emma heard almost nothing): this wave opens the system default instead; the pick is kept, so plugging the device back in or freeing it brings it back.
        let mic_picked = MIC_PICK.lock().unwrap().is_some();
        let mut in_stream = input_device(host).and_then(open_capture);
        if in_stream.is_none() && mic_picked {
            crate::log("AUDIO: the picked microphone would not open — Auto for this wave");
            in_stream = host.default_input_device().and_then(open_capture);
        }
        // AUTO THAT WILL NOT OPEN WALKS THE LIST (Emma's desktop 2026-11-30: the default device gave no capture and no render configuration, both streams stayed closed, and a 47 s beam carried her nothing and sent nothing while every other device on the list was there to try).
        if in_stream.is_none() {
            let listed: Vec<cpal::Device> = host.input_devices().map(|ds| ds.collect()).unwrap_or_default();
            for dev in listed.into_iter().filter(|d| !is_null_device(d)) {
                crate::logf!("AUDIO: trying '{}' for capture", name_of(&dev));
                in_stream = open_capture(dev);
                if in_stream.is_some() {
                    break;
                }
            }
        }
        if in_stream.is_none() {
            *MIC_OPEN.lock().unwrap() = None;
            crate::log("AUDIO: no capture device — the wave is listen-only on this end");
        }

        // ---- output (speaker) ----
        let open_render = |dev: cpal::Device| -> Option<cpal::Stream> {
            let name = name_of(&dev);
            *SPEAKER_OPEN.lock().unwrap() = Some(name.clone());
            let sniffed = sniff_route(&name);
            *ROUTE.lock().unwrap() = sniffed;
            // Calibration-profile key: coarse route + the device name (a USB headset and the built-in jack must not share a profile).
            super::set_route_identity(match sniffed {
                AudioRoute::Headset => format!("headset:{name}"),
                _ => format!("out:{name}"),
            });
            let sc = match dev.default_output_config() {
                Ok(c) => c,
                Err(e) => {
                    crate::logf!("AUDIO: '{}' offers no render configuration: {}", name, e);
                    return None;
                }
            };
            let dst_rate = sc.sample_rate();
            let channels = sc.channels() as usize;
            let fmt = sc.sample_format();
            crate::logf!(
                "AUDIO: render on '{}' @ {}Hz x{}ch {} ← 48k mono (route {})",
                name,
                dst_rate,
                channels,
                format!("{:?}", fmt),
                format!("{:?}", route())
            );
            let cfg: cpal::StreamConfig = sc.into();
            match fmt {
                SampleFormat::F32 => build_render::<f32>(&dev, cfg, channels, dst_rate),
                SampleFormat::I16 => build_render::<i16>(&dev, cfg, channels, dst_rate),
                SampleFormat::U16 => build_render::<u16>(&dev, cfg, channels, dst_rate),
                other => {
                    crate::logf!("AUDIO: unsupported render format {:?}", other);
                    None
                }
            }
        };
        let speaker_picked = SPEAKER_PICK.lock().unwrap().is_some();
        let mut out_stream = output_device(host).and_then(open_render);
        if out_stream.is_none() && speaker_picked {
            crate::log("AUDIO: the picked speaker would not open — Auto for this wave");
            out_stream = host.default_output_device().and_then(open_render);
        }
        // The same walk for the speaker (the capture walk above says why).
        if out_stream.is_none() {
            let listed: Vec<cpal::Device> = host.output_devices().map(|ds| ds.collect()).unwrap_or_default();
            for dev in listed.into_iter().filter(|d| !is_null_device(d)) {
                crate::logf!("AUDIO: trying '{}' for render", name_of(&dev));
                out_stream = open_render(dev);
                if out_stream.is_some() {
                    break;
                }
            }
        }
        if out_stream.is_none() {
            *SPEAKER_OPEN.lock().unwrap() = None;
            crate::log("AUDIO: no render device — the wave is talk-only on this end");
        }
        (in_stream, out_stream)
    }
}

#[cfg(not(any(target_os = "android", target_os = "ferros")))]
pub use desktop::{route, start, stop};
#[cfg(target_os = "ferros")]
pub use ferros::{mic_hold, route, start, stop, MicHold};
/// The wave screen's mic and speaker pickers (desktop: cpal's devices by name).
#[cfg(not(any(target_os = "android", target_os = "ferros")))]
pub use desktop::{capture_rate, has_render, input_names, opened, output_names, picks, set_mic_pick, set_picks, set_speaker_pick};
#[cfg(target_os = "ferros")]
pub use ferros::{capture_rate, has_render, input_names, opened, output_names, picks, set_mic_pick, set_picks, set_speaker_pick};

// ferros (docs/ferros-media.md): the speaker thru ferros's audio service (ferros docs/AUDIO.md; ferros_sys `audio` is the protocol's one copy, restated here since Photon calls the kernel itself): a MEDIA stream at 48 kHz, stereo i16, each 5 ms engine frame written as the service frees room, so the writer runs on the hardware's clock.
// Today's WRITE keeps the stream's ring full (1024 frames, 21.3 ms) plus the two periods the service keeps at the AoC: the floor docs/ferros-media.md measures first, then replaces with a shared ring held one period ahead.
// The microphones: a wave's engine holds them (`mic_hold`), which opens the MIC mailbox with the mic right as proof (the bead lights) and reads its ring of 1 ms periods by position into engine frames; before that (the ringback) the render clock hands the engine silence.
#[cfg(target_os = "ferros")]
mod ferros {
    use super::*;

    /// The `audio` grant: the kernel's sound out, after the wants (the mic tenth) and the GPU's three (ferros_kist::slots; tools/photon-capsule.sh, ferros 374cb1ba).
    const AUDIO_SLOT: u64 = 14;
    /// The `mic` right (ferros_kist::MIC): its send right on the audio service's `mic` endpoint, the proof that opens the MIC mailbox and the endpoint that starts the stream.
    const MIC_SLOT: u64 = 10;
    /// The stream's op on `mic` (ferros_sys `audio::MIC_STREAM`): [0] streaming, [1] refused (no view held, or the Developer page's meter has the capture).
    const MIC_STREAM: u8 = 11;
    /// SYS_MAILBOX and its ops; the microphones' mailbox (ferros_mailbox `MIC`).
    const SYS_MAILBOX: u64 = 47;
    const MAILBOX_OPEN: u64 = 0;
    const MAILBOX_CLOSE: u64 = 1;
    const MIC_BOX: u64 = 2;
    const SYS_WAIT: u64 = 16;
    /// The mailbox's words (ferros_mailbox, restated): the sequence (odd while a publish runs, bit 63 when the writer ended), the kind, the payload's words, then the payload from word 8.
    const MB_SEQ: u64 = 0;
    const MB_KIND: u64 = 1;
    const MB_LEN: u64 = 2;
    const MB_HEADER: u64 = 1 << 3;
    const MB_DEAD: u64 = 1 << 63;
    /// The microphones' layout (ferros_mailbox `mic`, version 0): the newest position, the format (rate | channels << 32), the anchor (a position and its CNTVCT), the AoC's overruns, then the ring of 2^12 frames of four channel words each, i32 in a word's low half.
    const MIC_KIND: u64 = 0x4D49_4300_0000_0000;
    const MIC_POS: u64 = 0;
    const MIC_FORMAT: u64 = 1;
    const MIC_ANCHOR_POS: u64 = 2;
    const MIC_ANCHOR_AT: u64 = 3;
    const MIC_RING: u64 = 8;
    const MIC_RING_FRAMES: u64 = 1 << 12;
    const MIC_CHANNELS_MAX: u64 = 1 << 2;
    const MIC_WORDS: u64 = MIC_RING + MIC_RING_FRAMES * MIC_CHANNELS_MAX;
    const OPEN: u8 = 0;
    const WRITE: u8 = 1;
    const CLOSE: u8 = 2;
    /// A call's voice is media: it plays in every sound mode.
    const MEDIA: u8 = 0;
    /// The service's period and a stream's ring, in frames (ferros_sys `audio::PERIOD`, `RING`).
    const PERIOD: i64 = 1 << 8;
    const RING: i64 = PERIOD << 2;
    /// What the service keeps queued at the AoC beyond the ring (AUDIO.md "Latency").
    const AOC_QUEUED: i64 = 2 * PERIOD;

    static THREAD: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);
    static OPENED: AtomicBool = AtomicBool::new(false);

    pub fn route() -> AudioRoute {
        AudioRoute::Speaker
    }

    pub fn input_names() -> Vec<String> {
        Vec::new()
    }

    pub fn output_names() -> Vec<String> {
        Vec::new()
    }

    pub fn picks() -> (Option<String>, Option<String>) {
        (None, None)
    }

    pub fn set_picks(_mic: Option<String>, _speaker: Option<String>) {}

    pub fn set_mic_pick(_pick: Option<String>) {}

    pub fn set_speaker_pick(_pick: Option<String>) {}

    pub fn opened() -> (Option<String>, Option<String>) {
        (None, OPENED.load(Ordering::Relaxed).then(|| "speaker".to_string()))
    }

    pub fn capture_rate() -> Option<u32> {
        None
    }

    pub fn has_render() -> bool {
        OPENED.load(Ordering::Relaxed)
    }

    pub fn start() -> bool {
        if ACTIVE.swap(true, Ordering::SeqCst) {
            return true;
        }
        clear_queues();
        let spawned = std::thread::Builder::new().name("wave-render".into()).spawn(render_thread).ok();
        let ok = spawned.is_some();
        if !ok {
            ACTIVE.store(false, Ordering::SeqCst);
            crate::log("AUDIO: the render thread did not start");
        }
        *THREAD.lock().unwrap() = spawned;
        ok
    }

    pub fn stop() {
        if super::end_sweep_holds_stop() {
            return; // the disconnect sweep is playing; its own stop follows the drain
        }
        ACTIVE.store(false, Ordering::SeqCst);
        let t = THREAD.lock().unwrap().take();
        if let Some(h) = t {
            if h.join().is_err() {
                crate::log("AUDIO: the render thread panicked");
            }
        }
    }

    /// Frames as oscillations on the boot clock.
    fn frames_osc(frames: i64) -> i64 {
        (frames as i128 * crate::OSC_PER_SEC as i128 / SAMPLE_RATE as i128) as i64
    }

    /// The session: open the stream, then write a frame at a time until the wave ends; the service's answer to each write (the ring's room) says how much plays ahead of the next frame, which stamps its DAC instant.
    fn render_thread() {
        let mut r = [0u8; 19];
        let opened = crate::platform::ferros_net::call_slot(AUDIO_SLOT, &[OPEN, MEDIA], &mut r);
        if opened != Some(19) || r[0] != 0 {
            match opened {
                Some(n) => crate::logf!("AUDIO: the audio service refused the stream ({} bytes back, status {})", n, r[0]),
                None => crate::log("AUDIO: the kernel refused the call: no audio grant in slot 13"),
            }
            ACTIVE.store(false, Ordering::SeqCst);
            return;
        }
        let handle: [u8; 8] = r[1..9].try_into().expect("an 8-byte handle in a 19-byte reply");
        let rate = u32::from_le_bytes([r[9], r[10], r[11], r[12]]);
        let period = u16::from_le_bytes([r[13], r[14]]);
        let ring = u32::from_le_bytes([r[15], r[16], r[17], r[18]]);
        crate::logf!("AUDIO: speaker open on ferros: {} Hz, period {} frames, ring {} frames", rate, period, ring);
        OPENED.store(true, Ordering::Relaxed);
        let mut msg = vec![0u8; 9 + FRAME_SAMPLES * 4];
        msg[0] = WRITE;
        msg[1..9].copy_from_slice(&handle);
        // Until the first answer, the ring is taken as full: the stamp errs late, never early.
        let mut queued = RING;
        while ACTIVE.load(Ordering::Relaxed) {
            let now = crate::network::time_base::boot_now();
            let at = crate::network::time_base::eagle_at_boot_rt(now + frames_osc(queued + AOC_QUEUED));
            let frame = next_render_frame_at(at);
            // Before the microphones stream (the ringback, or a mic the person has not granted): a silent frame stamped as it would have been heard, so the engine's capture cadence runs.
            if !MIC_LIVE.load(Ordering::Relaxed) {
                push_captured(crate::network::time_base::eagle_at_boot_rt(now), CAP_POS.fetch_add(FRAME_SAMPLES as i64, Ordering::Relaxed), vec![0i32; FRAME_SAMPLES]);
            }
            for (k, s) in frame.iter().enumerate() {
                let b = s.to_le_bytes();
                msg[9 + 4 * k..11 + 4 * k].copy_from_slice(&b);
                msg[11 + 4 * k..13 + 4 * k].copy_from_slice(&b);
            }
            let mut a = [0u8; 5];
            let got = crate::platform::ferros_net::call_slot(AUDIO_SLOT, &msg, &mut a);
            if got != Some(5) || a[0] != 0 {
                match got {
                    Some(n) => crate::logf!("AUDIO: the speaker stream ended ({} bytes back, status {})", n, a[0]),
                    None => crate::log("AUDIO: the speaker stream ended: the kernel refused the write"),
                }
                break;
            }
            queued = RING - u32::from_le_bytes([a[1], a[2], a[3], a[4]]) as i64;
        }
        let mut c = [0u8; 9];
        c[0] = CLOSE;
        c[1..9].copy_from_slice(&handle);
        let mut a = [0u8; 1];
        crate::platform::ferros_net::call_slot(AUDIO_SLOT, &c, &mut a);
        OPENED.store(false, Ordering::Relaxed);
        crate::log("AUDIO: speaker closed");
    }

    /// The capture stream's position in frames, one count for the render clock's silent frames and the microphones' after them: the engine's aligner fits position to time and drops a position that goes back, so the hand-over keeps counting up.
    static CAP_POS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
    /// The microphones stream into the engine (the render clock's silent frames stop).
    static MIC_LIVE: AtomicBool = AtomicBool::new(false);
    /// The engines holding the microphones (a group wave runs one a link), and the capture thread they share.
    static MIC_HOLDERS: Mutex<(u32, Option<std::thread::JoinHandle<()>>)> = Mutex::new((0, None));
    static MIC_WANTED: AtomicBool = AtomicBool::new(false);

    /// Held by a wave's engine for its life: the first holder opens the microphones' view (the mic bead lights) and starts the capture, the last one's drop closes it, so the bead is lit exactly while a voice is live.
    pub struct MicHold(());

    pub fn mic_hold() -> MicHold {
        let mut h = MIC_HOLDERS.lock().unwrap();
        h.0 += 1;
        if h.0 == 1 {
            MIC_WANTED.store(true, Ordering::SeqCst);
            h.1 = std::thread::Builder::new().name("wave-mic".into()).spawn(mic_thread).ok();
            if h.1.is_none() {
                crate::log("AUDIO: the microphone thread did not start");
            }
        }
        MicHold(())
    }

    impl Drop for MicHold {
        fn drop(&mut self) {
            let t = {
                let mut h = MIC_HOLDERS.lock().unwrap();
                h.0 -= 1;
                if h.0 > 0 {
                    return;
                }
                MIC_WANTED.store(false, Ordering::SeqCst);
                h.1.take()
            };
            if let Some(t) = t {
                if t.join().is_err() {
                    crate::log("AUDIO: the microphone thread panicked");
                }
            }
        }
    }

    #[inline(always)]
    fn svc(n: u64, a0: u64, a1: u64, a2: u64, a3: u64, a4: u64) -> u64 {
        let r: u64;
        unsafe { core::arch::asm!("svc #0", inlateout("x0") a0 => r, in("x1") a1, in("x2") a2, in("x3") a3, in("x4") a4, in("x8") n, options(nostack)) };
        r
    }

    #[inline(always)]
    fn arc_base() -> u64 {
        let b: u64;
        unsafe { core::arch::asm!("mov {}, x28", out(reg) b, options(nomem, nostack, preserves_flags)) };
        b
    }

    fn cntvct() -> u64 {
        let t: u64;
        unsafe { core::arch::asm!("isb", "mrs {}, cntvct_el0", out(reg) t, options(nomem, nostack, preserves_flags)) };
        t
    }

    fn cntfrq() -> u64 {
        let f: u64;
        unsafe { core::arch::asm!("mrs {}, cntfrq_el0", out(reg) f, options(nomem, nostack, preserves_flags)) };
        f
    }

    /// The capture: the view opened with the mic right as proof, the stream started, then every publish read from our position up to the newest, channel 0's samples cut into engine frames, each stamped with the instant its first sample was taken (the publish's anchor), until the last holder lets go.
    fn mic_thread() {
        use crate::platform::ferros_handle as h;
        // The grant's token: past the handle table (512 bytes) and the u32 count at G#200 (ferros SANDBOX.md "Handles"), as ferros_net's `cap`.
        let proof = 0x204 + 32 * MIC_SLOT;
        let mut token = [0u8; 32];
        let base = svc(SYS_MAILBOX, MAILBOX_OPEN, MIC_BOX, proof, (token.as_mut_ptr() as u64).wrapping_sub(arc_base()), 0);
        let Some(slot) = (base != u64::MAX && base != 0).then(|| h::slot_of(base, 0)).flatten() else {
            crate::log("AUDIO: the microphones refused: no mic right granted, or no handle for the view");
            return;
        };
        let mut r = [0u8; 4];
        let streaming = crate::platform::ferros_net::call_slot(MIC_SLOT, &[MIC_STREAM], &mut r);
        if streaming.is_none() || r[0] != 0 {
            crate::logf!("AUDIO: the microphone stream refused (status {})", r[0]);
            svc(SYS_MAILBOX, MAILBOX_CLOSE, MIC_BOX, 0, 0, 0);
            return;
        }
        crate::log("AUDIO: microphones open on ferros");
        let ld = |i: u64| h::read64(slot, 8 * i);
        let p = |i: u64| ld(MB_HEADER + i);
        let freq = cntfrq();
        // Our position: None until the first publish says where the capture stands (we take what comes after, not the ring's past).
        let mut next: Option<u64> = None;
        // Channel 0's samples not yet a whole engine frame, and the position and counter instant of the first of them.
        let mut pend: Vec<i32> = Vec::with_capacity(FRAME_SAMPLES);
        let mut pend_at: (u64, i64) = (0, 0);
        let mut copied: Vec<i32> = Vec::with_capacity(MIC_RING_FRAMES as usize);
        let mut seen = 0u64;
        while MIC_WANTED.load(Ordering::Relaxed) {
            // Asleep until the next publish (1 ms) or 2^4 ms, so a let-go is seen promptly even if the writer stalls; the wait names the word by its address, the kernel resolving it to the view.
            let deadline = cntvct() + (freq >> 6);
            svc(SYS_WAIT, (base + 8 * MB_SEQ).wrapping_sub(arc_base()), seen, deadline, 1, 0);
            let s0 = ld(MB_SEQ);
            std::sync::atomic::fence(Ordering::Acquire);
            if s0 & MB_DEAD != 0 {
                crate::log("AUDIO: the microphones' writer ended");
                break;
            }
            if s0 & 1 != 0 || s0 == 0 || s0 == seen {
                continue;
            }
            if ld(MB_KIND) != MIC_KIND || ld(MB_LEN) != MIC_WORDS {
                crate::log("AUDIO: the microphones' mailbox is in a layout this Photon does not know");
                break;
            }
            let pos = p(MIC_POS);
            let format = p(MIC_FORMAT);
            // WHY the min: the channels are the writer's word, read under no lock; the stride stays inside a frame's slots whatever it says (a torn read is caught by the sequence below).
            let channels = ((format >> 32) & 0xFF).min(MIC_CHANNELS_MAX);
            let rate = format as u32 as u64;
            let (anchor_pos, anchor_at) = (p(MIC_ANCHOR_POS), p(MIC_ANCHOR_AT));
            // WHY the saturating subtract: positions count from zero at the capture's start, and until a ring's frames are in the oldest frame held is frame 0.
            // PROOF: `pos - MIC_RING_FRAMES` with fewer frames written than a ring underflows a u64 and would name a frame beyond every frame written.
            let oldest = pos.saturating_sub(MIC_RING_FRAMES);
            let from = match next {
                None => pos,
                // A position past the newest is a writer that started again from zero: taken from the oldest it holds.
                Some(n) if n < oldest || n > pos => oldest,
                Some(n) => n,
            };
            copied.clear();
            if channels > 0 {
                for f in from..pos {
                    let w = MIC_RING + (f & (MIC_RING_FRAMES - 1)) * MIC_CHANNELS_MAX;
                    copied.push(p(w) as u32 as i32);
                }
            }
            std::sync::atomic::fence(Ordering::Acquire);
            if ld(MB_SEQ) != s0 {
                continue; // a publish landed during the copy: look again at the next one
            }
            seen = s0;
            if let Some(n) = next {
                if from > n {
                    crate::logf!("AUDIO: {} microphone frames lost (more than a ring behind)", from - n);
                    // The stream position moves past the gap and the partial frame dropped with it, so the aligner's fit of position to time stays a line.
                    CAP_POS.fetch_add((from - n) as i64 + pend.len() as i64, Ordering::Relaxed);
                    pend.clear();
                }
            }
            next = Some(pos);
            if channels == 0 || rate == 0 {
                continue;
            }
            MIC_LIVE.store(true, Ordering::Relaxed);
            for (k, s) in copied.iter().enumerate() {
                if pend.is_empty() {
                    let f = from + k as u64;
                    // The instant of frame f: the anchor's counter plus its distance from the anchor at the capture's rate.
                    let ticks = (f as i64 - anchor_pos as i64) as i128 * freq as i128 / rate as i128;
                    pend_at = (f, anchor_at as i64 + ticks as i64);
                }
                // The capture is full-scale 32-bit; the engine's queues hold 24-bit (the Android and desktop captures').
                pend.push(*s >> 8);
                if pend.len() == FRAME_SAMPLES {
                    // Counter → boot clock: the two read together, the frame's age on the counter carried across.
                    let age = (cntvct() as i64 - pend_at.1) as i128 * crate::OSC_PER_SEC as i128 / freq as i128;
                    let boot = crate::network::time_base::boot_now() - age as i64;
                    push_captured(crate::network::time_base::eagle_at_boot_rt(boot), CAP_POS.fetch_add(FRAME_SAMPLES as i64, Ordering::Relaxed), std::mem::replace(&mut pend, Vec::with_capacity(FRAME_SAMPLES)));
                }
            }
        }
        MIC_LIVE.store(false, Ordering::Relaxed);
        svc(SYS_MAILBOX, MAILBOX_CLOSE, MIC_BOX, 0, 0, 0);
        crate::log("AUDIO: microphones closed");
    }
}

/// Android renders thru AAudio for the life of the wave; its stall watchdog always has a stream to rebuild.
#[cfg(target_os = "android")]
pub fn has_render() -> bool {
    true
}

// ---------------------------------------------------------------------------
// Android: Kotlin owns the device loops; JNI crosses into the shared queues.
// ---------------------------------------------------------------------------

#[cfg(target_os = "android")]
mod android {
    use super::*;

    /// Start: flip the flag, clear the queues, and ask the service to spin up AudioRecord/AudioTrack (VOICE_COMMUNICATION). Returns false when the service ref isn't up or the call fails — mic permission handling is Kotlin's side of the line.
    /// Start: flip the flag, clear the queues, let Kotlin do the Android-only chores (proximity lock, foreground microphone type, lock-screen flags, the RECORD_AUDIO prompt), then open the AAudio streams from Rust (audio_aaudio). False when the output stream cannot open.
    /// THE HANDOVER LOCK (field 2026-09-15 16:54, Emma's Note 10: "doesn't turn her screen off"): start and stop each run as ONE unit — streams AND the Kotlin chores. The session-ownership fix serialized the AAudio streams thru their own lock, but the ringback's stop reached Kotlin's stopWaveAudio AFTER the engine's startWaveAudio had already returned early on the still-true running flag, so the chores went down under the live wave and never came back: no proximity lock (the screen stayed lit at the ear), no mic foreground type, the earpiece route cleared. Held across the whole sequence, a stop finishes tearing down before a start begins building up, and the start then sees a stopped service and runs its full body.
    static HANDOVER: Mutex<()> = Mutex::new(());

    pub fn start() -> bool {
        let _h = HANDOVER.lock().unwrap();
        if ACTIVE.swap(true, Ordering::SeqCst) {
            return true;
        }
        clear_queues();
        // Every wave starts on Kotlin's route ladder (routeWaveAudio: wired, Bluetooth, earpiece, loudspeaker; a beam swaps the last two), never on a remembered pick (Nick 2026-12-03); the pill's pick lasts its wave. The wave_service_* calls log their own failures.
        crate::platform::jni_android::wave_service_void("startWaveAudio");
        if crate::platform::audio_aaudio::start() {
            true
        } else {
            crate::platform::jni_android::wave_service_void("stopWaveAudio");
            ACTIVE.store(false, Ordering::SeqCst);
            false
        }
    }

    pub fn stop() {
        if super::end_sweep_holds_stop() {
            return; // the disconnect sweep is playing; its own stop follows the drain
        }
        let _h = HANDOVER.lock().unwrap();
        if ACTIVE.swap(false, Ordering::SeqCst) {
            crate::platform::audio_aaudio::stop();
            crate::platform::jni_android::wave_service_void("stopWaveAudio");
            clear_queues();
        }
    }

    /// JNI ingress (PhotonConnectionService.nativeMicGranted): the RECORD_AUDIO grant landed mid-wave — open the input leg.
    pub(crate) fn on_mic_granted() {
        if ACTIVE.load(Ordering::Relaxed) {
            crate::platform::audio_aaudio::ensure_input();
        }
    }

    /// THE MIC PICKER on a phone (Nick 2026-10-17): the inputs Kotlin lists, as (AudioDeviceInfo id, name); the pick is by NAME (ids are reassigned across boots and plugs), resolved to an id at each input open.
    static MICS: Mutex<Vec<(i32, String)>> = Mutex::new(Vec::new());
    static MIC_PICK: Mutex<Option<String>> = Mutex::new(None);
    /// The input the live stream actually opened, by name.
    static MIC_OPEN: Mutex<Option<String>> = Mutex::new(None);

    pub(crate) fn set_mic_list(mics: Vec<(i32, String)>) {
        *MICS.lock().unwrap() = mics;
    }

    fn refresh_mics() {
        crate::platform::jni_android::wave_service_void("pushMicList");
    }

    pub fn input_names() -> Vec<String> {
        refresh_mics();
        MICS.lock().unwrap().iter().map(|(_, n)| n.clone()).collect()
    }

    /// A phone's speaker is the route pill, not this picker.
    pub fn output_names() -> Vec<String> {
        Vec::new()
    }

    pub fn picks() -> (Option<String>, Option<String>) {
        (MIC_PICK.lock().unwrap().clone(), None)
    }

    pub fn set_picks(mic: Option<String>, _speaker: Option<String>) {
        *MIC_PICK.lock().unwrap() = mic;
    }

    pub fn set_mic_pick(pick: Option<String>) {
        *MIC_PICK.lock().unwrap() = pick;
        if ACTIVE.load(Ordering::Relaxed) {
            crate::platform::audio_aaudio::rebuild();
        }
    }

    pub fn set_speaker_pick(_pick: Option<String>) {}

    pub fn opened() -> (Option<String>, Option<String>) {
        (MIC_OPEN.lock().unwrap().clone(), None)
    }

    pub fn capture_rate() -> Option<u32> {
        None
    }

    /// The AAudio device id for the picked mic, 0 (Android routes) for Auto or a pick that is gone.
    pub(crate) fn picked_mic_id() -> i32 {
        let Some(want) = MIC_PICK.lock().unwrap().clone() else { return 0 };
        refresh_mics();
        let found = MICS.lock().unwrap().iter().find(|(_, n)| *n == want).map(|(id, _)| *id);
        if found.is_none() {
            crate::logf!("AUDIO: picked mic '{}' is gone — Auto", want);
        }
        found.unwrap_or(0)
    }

    /// The input stream opened on this device id: name it for the picker label.
    pub(crate) fn note_mic_opened(device_id: i32) {
        refresh_mics();
        let name = MICS.lock().unwrap().iter().find(|(id, _)| *id == device_id).map(|(_, n)| n.clone());
        *MIC_OPEN.lock().unwrap() = name;
    }

    /// Route on Android — mirrored down from Kotlin's AudioDeviceCallback (see `on_route_mirror`); Unknown until the first callback (the duck treats Unknown as Builtin, the safe default).
    static ANDROID_ROUTE: Mutex<AudioRoute> = Mutex::new(AudioRoute::Unknown);

    pub fn route() -> AudioRoute {
        *ANDROID_ROUTE.lock().unwrap()
    }

    /// JNI ingress (PhotonConnectionService.nativeAudioRoute): the routed output device changed. `kind` is the coarse route (0 speaker / 1 earpiece / 2 headset / 3 bluetooth / else unknown); `id` is the calibration-profile identity (device type + BT name when present).
    pub(crate) fn on_route_mirror(kind: i32, id: String) {
        let route = match kind {
            0 => AudioRoute::Speaker,
            1 => AudioRoute::Earpiece,
            2 | 3 => AudioRoute::Headset,
            _ => AudioRoute::Unknown,
        };
        *ANDROID_ROUTE.lock().unwrap() = route;
        crate::logf!("AUDIO: route mirror — {} ({})", id, kind);
        super::set_route_identity(id);
    }

    /// JNI ingress: STREAM_VOICE_CALL volume in dB (getStreamVolumeDb), mirrored at service start + on every volume change.
    pub(crate) fn on_volume_mirror(db: f32) {
        super::set_volume_db(Some(db));
    }

    /// JNI ingress: the routed INPUT (mic) identity — the voice-profile key.
    pub(crate) fn on_mic_mirror(id: String) {
        crate::logf!("AUDIO: mic mirror — {}", id);
        super::set_mic_identity(id);
    }
}


#[cfg(target_os = "android")]
pub use android::{route, start, stop};
#[cfg(target_os = "android")]
pub(crate) use android::{on_mic_granted, on_mic_mirror, on_route_mirror, on_volume_mirror};
/// The wave screen's mic picker on a phone (its speaker is the route pill).
#[cfg(target_os = "android")]
pub use android::{capture_rate, input_names, opened, output_names, picks, set_mic_pick, set_picks, set_speaker_pick};
#[cfg(target_os = "android")]
pub(crate) use android::{note_mic_opened, picked_mic_id, set_mic_list};

#[cfg(test)]
mod tests {
    use super::*;

    /// The picker cycle (Nick 2026-10-17): Auto, then every device by name, then Auto again; a device that vanished counts as Auto so the next tap lands on the first real one.
    #[test]
    fn device_picks_cycle_auto_then_each_name() {
        let names = vec!["Built-in".to_string(), "USB Headset".to_string()];
        assert_eq!(next_pick(&None, &names), Some("Built-in".into()));
        assert_eq!(next_pick(&Some("Built-in".into()), &names), Some("USB Headset".into()));
        assert_eq!(next_pick(&Some("USB Headset".into()), &names), None);
        assert_eq!(next_pick(&Some("Unplugged".into()), &names), Some("Built-in".into()));
        assert_eq!(next_pick(&None, &[]), None);
    }

    /// Two devices under one name are one stop, so the cycle always reaches Auto again (2026-10-31: a duplicated ALSA name trapped it).
    #[test]
    fn a_duplicated_name_never_traps_the_cycle() {
        let names = vec!["Analog".to_string(), "Analog".to_string(), "HDMI".to_string()];
        assert_eq!(next_pick(&Some("Analog".into()), &names), Some("HDMI".into()));
        assert_eq!(next_pick(&Some("HDMI".into()), &names), None);
    }

    /// ONE test on purpose: the queues are process-global statics, so parallel test threads racing clear_queues corrupt each other — everything that touches them serializes here.
    #[test]
    fn queue_core_bounds_silence_and_reference() {
        // Bounded drop-oldest capture.
        clear_queues();
        for i in 0..(CAPTURE_Q_MAX + 10) {
            push_captured(0, i as i64 * FRAME_SAMPLES as i64, vec![i as i32; FRAME_SAMPLES]);
        }
        let drained = captured_frames();
        assert_eq!(drained.len(), CAPTURE_Q_MAX);
        // Oldest were dropped: the first surviving frame is #10, and its stream position rides with it.
        assert_eq!(drained[0].2[0], 10);
        assert_eq!(drained[0].1, 10 * FRAME_SAMPLES as i64);

        // LOCAL SOURCES play their queue verbatim: in order, exactly once, silence when dry — no priming, no splice, no trims.
        clear_queues();
        let s = next_render_frame();
        assert_eq!(s[0], 0, "a dry queue renders silence");
        queue_playback(vec![100i16; FRAME_SAMPLES]);
        let a = next_render_frame();
        assert_eq!(a, vec![100i16; FRAME_SAMPLES], "the first frame plays at once and whole");
        queue_playback(vec![101i16; FRAME_SAMPLES]);
        let b = next_render_frame();
        assert_eq!(b[0], 101, "then the next in order");
        let c = next_render_frame();
        assert_eq!(c[0], 0, "dry again: silence, never a guess");
        let r = render_reference();
        assert_eq!(r.len(), 4, "every rendered frame — silence or real — lands in the AEC reference");
        assert!(r[0].0 <= r[3].0, "reference is eagle-stamped in order");
        assert!(far_level() > 0, "far_level tracks rendered energy for the duck");
        // The learner's envelope tap: every rendered frame (silence AND real) appended as (osc, env), cursor drain is exactly-once, and the cursor base survives hygiene (a gap, never a replay).
        let (entries, cur) = render_env_since(0);
        assert_eq!(entries.len().min(4), 4, "all four rendered frames tapped (silence env 0.0 included)");
        let tail = &entries[entries.len() - 4..];
        assert_eq!(tail[0].1, 0.0, "dry-queue silence lands as env 0.0 — the true DAC signal");
        assert!(tail[1].1 > 0.0 && tail[2].1 > 0.0, "real frames carry their envelope");
        assert_eq!(tail[3].1, 0.0, "underrun silence lands as env 0.0");
        let (none, cur2) = render_env_since(cur);
        assert!(none.is_empty(), "cursor drain is exactly-once");
        assert_eq!(cur, cur2);

        clear_queues();
        assert_eq!(far_level(), 0, "clear_queues resets the duck's far-end signal");
        let (after_clear, cur3) = render_env_since(cur);
        assert!(after_clear.is_empty(), "hygiene clears the ring without rewinding the cursor base");
        assert_eq!(cur3, cur, "TOTAL survives clear — a held cursor sees a gap, never a phantom replay");
        queue_playback(vec![55i16; FRAME_SAMPLES]);
        next_render_frame();
        let (fresh, _) = render_env_since(cur);
        assert_eq!(fresh.len(), 1, "post-hygiene renders resume flowing to the held cursor");

        // NAMED PLAYOUT (as amended 2026-09-28): the far channel plays by name; l, the actual latency, follows L, the target, by ONE sample per zero-slope or sign-change point — never a jump.
        clear_queues();
        set_named_playout(true);
        let f = FRAME_SAMPLES as i64;
        set_play_target(f); // L = one frame
        let k: i64 = 1_000_000 * f;
        let dac = |dac_k: i64| vsf::grid::sample_to_eagle(dac_k);
        // On target, a present frame plays whole and exactly; an absent one is its own silence and a miss.
        queue_named(k, vec![100; FRAME_SAMPLES]);
        assert_eq!(next_render_frame_at(dac(k + f)), vec![100i16; FRAME_SAMPLES], "present and due: played whole");
        assert_eq!(next_render_frame_at(dac(k + 2 * f)), vec![0i16; FRAME_SAMPLES], "absent: its own silence, nothing repeated or faded");
        assert_eq!(jitter_stats().2, 1, "and it counts as a miss");
        assert_eq!(play_latency(), Some(f), "l held on L");
        // L drops by 100 samples: across SILENCE every sample is a zero-slope point, so l walks down one per sample and meets L inside the frame.
        set_play_target(f - 100);
        next_render_frame_at(dac(k + 3 * f));
        let met = play_latency().unwrap();
        assert!((met - (f - 100)).abs() <= WALK_DEAD_BAND, "silence lets l meet L at once, to within the dead band ({met} vs {})", f - 100);
        // Speech-like audio (a 1 kHz tone, two peaks per 48 samples, no flat runs): l moves exactly one sample per peak or trough.
        let tone = |n: i64| (8000.0 * (2.0 * std::f64::consts::PI * n as f64 / 48.0 + 0.3).sin()) as i16;
        let start = party(0).play_next.load(Ordering::Relaxed);
        for fr in 0..4 {
            let k0 = start + fr * f;
            queue_named(k0, (k0..k0 + f).map(tone).collect());
        }
        set_play_target(f - 150); // 50 samples shorter than l
        let before = play_latency().unwrap();
        next_render_frame_at(dac(k + 4 * f));
        let moved = before - play_latency().unwrap();
        assert_eq!(moved, 1, "over audio the walk takes one slip per frame, however many peaks the frame holds ({moved})");
        // l too SHORT: repeats at the same points, lengthening l one at a time.
        set_play_target(play_latency().unwrap() + 100); // past the dead band
        let before = play_latency().unwrap();
        next_render_frame_at(dac(k + 5 * f));
        let grew = play_latency().unwrap() - before;
        assert_eq!(grew, 1, "repeats lengthen l by one per frame over audio ({grew})");
        // TOO LATE: every name of a frame has had its instant — dropped at the door, never played.
        queue_named(k, vec![5; FRAME_SAMPLES]);
        assert_eq!(jitter_stats().3, 1, "counted as too late");
        // A CLOCK STEP RE-ANCHOR: the far names jump six seconds ahead; the engine restarts L from the stepped arrival and forgets the cursor, and the next render is the first frame again — exactly on the new L, no walk.
        let stepped = party(0).play_next.load(Ordering::Relaxed) + 6 * 48_000;
        queue_named(stepped, vec![77; FRAME_SAMPLES]);
        set_play_target(-6 * 48_000 + f); // the stepped arrival alone sets L (names ahead of our clock read as a negative age)
        reanchor_playout();
        assert_eq!(reanchors(), 1);
        let dac_k = stepped + (-6 * 48_000 + f); // the DAC instant whose first-frame cursor (dac − L) lands exactly on the stepped name
        let out = next_render_frame_at(dac(dac_k));
        assert_eq!(out, vec![77i16; FRAME_SAMPLES], "the first frame after a re-anchor starts on the new L and plays the stepped frame whole");
        assert_eq!(play_latency(), Some(-6 * 48_000 + f), "l is the new L at once — a jump by the first-arrival rule, not a walk");
        // THE RENDER TRACE: armed, every named far frame lands in the ring as the DAC got it, with its name and holes.
        set_profile(true);
        take_render_trace();
        let p0 = party(0).play_next.load(Ordering::Relaxed);
        queue_named(p0, vec![31; FRAME_SAMPLES]);
        next_render_frame_at(dac(p0 + play_latency().unwrap()));
        let tr = take_render_trace();
        assert_eq!(tr.len(), 1, "one traced frame per render");
        assert_eq!(tr[0].name, p0, "traced under the name it started on");
        assert_eq!(tr[0].missing, 0);
        assert_eq!(tr[0].pcm, vec![31i16; FRAME_SAMPLES], "the trace is the DAC's frame");
        set_profile(false);
        assert!(take_render_trace().is_empty(), "disarmed: nothing traced");
        clear_queues();
        assert_eq!(reanchors(), 0, "reset with the rest");
        // THE EXPANDER'S KNEE follows the far room: a quiet far voice (150) over a silent room passes whole; the same voice over a room at 100 sits under a knee of 256 and tapers.
        clear_queues();
        set_speaker_duck(true);
        set_duck_coupling(0.0);
        let far = |v: i16| vec![v; FRAME_SAMPLES];
        for _ in 0..40 {
            queue_playback(far(20)); // the room: the floor settles at 20, knee 40
            next_render_frame();
        }
        assert!(expand_knee() <= 48, "a quiet room keeps the knee low ({})", expand_knee());
        for _ in 0..20 {
            queue_playback(far(150));
            next_render_frame();
        }
        queue_playback(far(150));
        let heard = next_render_frame();
        assert!(heard[FRAME_SAMPLES - 1] >= 148, "a far voice four times the room passes at unity ({})", heard[FRAME_SAMPLES - 1]);
        clear_queues();
        set_speaker_duck(true);
        set_duck_coupling(0.0);
        for _ in 0..4000 {
            queue_playback(far(100)); // a loud room, held the twenty seconds the slow rise takes to settle: the knee reaches twice it
            next_render_frame();
        }
        assert!((190..=256).contains(&expand_knee()), "a loud room lifts the knee to twice itself, never past the plan's ceiling ({})", expand_knee());
        for _ in 0..20 {
            queue_playback(far(150));
            next_render_frame();
        }
        queue_playback(far(150));
        let heard = next_render_frame();
        assert!(heard[FRAME_SAMPLES - 1] < 120, "under the knee the voice tapers ({})", heard[FRAME_SAMPLES - 1]);
        clear_queues();
        // THE DEPTH: a clean route ducks nothing however hot the mic; a loudspeaker ducks by the whole law; between, in proportion to the measured coupling.
        set_duck_coupling(0.0);
        assert_eq!(duck_gain_q32(1 << 20, 0), crate::wave::qgain::UNITY, "no coupling: no duck at any near level");
        set_duck_coupling(0.25);
        assert_eq!(duck_gain_q32(1 << 20, 0), 0, "a loudspeaker: the full law, silent past full near");
        set_duck_coupling(DUCK_COUPLING_FULL / 2.0);
        let half = duck_gain_q32(4096, 0); // the law alone says zero here; half depth leaves half
        assert!((half - crate::wave::qgain::UNITY / 2).abs() < crate::wave::qgain::UNITY / 1000, "half the coupling, half the cut ({half})");
        // THE FOLLOWER: fast up, seven-eighths down — a step settles in frames, not instantly, and the way down is the slower.
        let mut up = 0i64;
        for _ in 0..3 {
            up = follow(up, 4096);
        }
        assert_eq!(up, 3584, "three frames up from zero reach 7/8 of a 4096 step");
        let mut down = 4096i64;
        for _ in 0..3 {
            down = follow(down, 0);
        }
        assert!(down > 2048 && down < 3000, "three frames down from 4096 keep over half of it ({down})");
        let mut steady = 100i64;
        for _ in 0..200 {
            steady = follow(steady, 100);
        }
        assert_eq!(steady, 100, "a steady input is passed exactly");
        // THE RAMP: a frame whose target gain steps from unity to zero walks there one sample at a time — no staircase edge.
        clear_queues();
        set_speaker_duck(true);
        set_duck_coupling(1.0); // a loudspeaker's coupling: the full law
        // Armed with k at its neutral seed (1/16) the loss term alone is a quarter: the first frame walks from the unity it inherited down to that, never a step.
        queue_playback(vec![10000i16; FRAME_SAMPLES]);
        let first = next_render_frame();
        assert!(first[0] > 9900, "the first sample is still at the inherited unity ({})", first[0]);
        assert!((2480..=2520).contains(&first[FRAME_SAMPLES - 1]), "the last sample has reached the quarter loss ({})", first[FRAME_SAMPLES - 1]);
        assert!(first.windows(2).all(|w| w[0] >= w[1]), "the walk is monotonic — one step per sample, never a jump");
        note_near_level(1 << 20); // a near level past full duck: the duck's target is zero
        queue_playback(vec![10000i16; FRAME_SAMPLES]);
        let ramp = next_render_frame();
        assert!((2400..=2520).contains(&ramp[0]), "the next frame starts where the last one ended ({})", ramp[0]);
        assert!(ramp[FRAME_SAMPLES - 1] <= 1, "the last sample has reached the zero target ({})", ramp[FRAME_SAMPLES - 1]);
        assert!(ramp.windows(2).all(|w| w[0] >= w[1]), "the walk is monotonic — one step per sample, never a jump");
        queue_playback(vec![10000i16; FRAME_SAMPLES]);
        let held = next_render_frame();
        assert!(held.iter().all(|&s| s <= 1), "the next frame starts where the ramp ended");
        // THE PARTY TABLE (docs/group-media-scale.md, Stage 1): a wave holds as many links as it has, past the eight fixed slots there were; a released party is claimed again under a new generation, and the old generation cannot release it.
        clear_queues();
        let claims: Vec<(usize, u64)> = (0..(1 << 4)).map(|_| claim_slot()).collect();
        let mut slots: Vec<usize> = claims.iter().map(|c| c.0).collect();
        slots.sort();
        assert_eq!(slots, (1..=(1 << 4)).collect::<Vec<_>>(), "sixteen links, sixteen distinct parties after party 0");
        let (s, g) = claims[3];
        assert!(release_slot(s, g));
        let (s2, g2) = claim_slot();
        assert_eq!(s2, s, "the next link takes the freed party");
        assert!(g2 > g);
        assert!(!release_slot(s, g), "the old generation cannot tear down the new link");
        // Every live party hears the microphone.
        push_captured(0, 0, vec![7; FRAME_SAMPLES]);
        assert_eq!(captured_frames_slot(claims[15].0).len(), 1);
        assert_eq!(live_parties().len(), 1 + (1 << 4));
        clear_queues();
        assert_eq!(live_parties().len(), 1, "a session edge ends every link");
        clear_queues();
    }
}
