//! Waves (docs/waves.md) — 1:1, fleet-native, wire-invisible.
//!
//! The three planes: SIGNALING rides the friendship lanes as encrypted control rows (a wave is indistinguishable from a message on the wire — no relay ever learns a wave happened); MEDIA is an ephemeral UDP plane under a basket-derived key ([`keys`]); HISTORY is ordinary rows (missed/completed/duration) plus the optional kept recording on the attachment plane.
//!
//! No timers anywhere: ringing stops on answer/decline/hangup edges, the origin's patience is the timeout, and the intra-wave key ratchet steps on packet COUNT, not clocks.

pub mod align;
pub mod live;
pub mod calibrate;
pub mod qgain;
pub mod learn;
pub mod vchirp;
pub mod nlms;
pub mod ringback;
pub mod engine;
pub mod export;
pub mod measure;
pub mod spool;
pub mod sweep;
pub mod record;
pub mod wave_env;
pub mod music;
pub mod playback;
pub mod keys;
pub mod packet;
pub mod beam;
pub mod beam_ladder;
pub mod beam_scale;
pub mod beam_hdr;
pub mod beam_settings;
pub mod beam_colour;
pub mod beam_keep;
pub mod replay_video;
pub mod beam_session;
pub mod beam_calibrate;
pub mod h264;
pub mod signal;

use std::net::SocketAddr;
use std::sync::Mutex;

/// The media ingress sinks: each wave engine installs one at start and clears it at teardown — one for a 1:1 wave, one per link of a group wave (docs/group-waves.md). The recv worker's two-byte fast path hands matching datagrams here RAW — no PT ack, no StatusUpdate, no parse ladder. No sink (no live wave) means media datagrams silently drop, which is also the correct answer for stragglers after hangup.
/// A datagram goes to the sink whose engine already hears that address; one from an address no engine knows goes to every sink, and each engine's own seal keeps or refuses it (packet::open never moves a chain on a packet that fails) — so a link whose peer moved finds it again by the same address-follows-auth rule as a 1:1 wave.
struct MediaSink {
    gen: u64,
    tx: std::sync::mpsc::Sender<MediaIn>,
    peer: Option<SocketAddr>,
}
static MEDIA_SINKS: Mutex<Vec<MediaSink>> = Mutex::new(Vec::new());

/// One media datagram as the recv worker saw it: bytes, source, and the instant `recv` returned — the RTT and arrival ages measure from the socket, not from whenever the engine thread got round to it.
pub type MediaIn = (Vec<u8>, SocketAddr, std::time::Instant);

/// True exactly while a wave engine is up (sink installed → cleared) — the "be quiet, media is flowing" signal for background chatter (discovery beacons, history walks) that shares the socket/recv path with the 50pps media stream. Engine lifecycle, not audio-session: recording playback never sets it.
pub static MEDIA_QUIET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// THE MIC IS SILENT (field 2026-10-10, Jon's MacBook: 5627 captured frames, every one zero, and nothing on either end said so): set by the engine once the first [`engine::MIC_SILENT_FRAMES`] unmuted captured frames all measured zero, cleared on the first non-zero frame; the wave screen reads it. A silent capture with no error is the one failure a user cannot diagnose, so the screen names which end is broken.
pub static MIC_SILENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// macOS: the Microphone grant is DENIED for Photon (platform/mic_permission.rs sets it at wave start); the wave screen says so and where the switch is.
pub static MIC_DENIED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// THE MIC DELIVERS NOTHING (Ben's Mac, 2026-12-07): the Mac's audio unit captured no slice at all, and a fresh unit was as deaf or would not open; the wave screen says to quit and reopen Photon. Cleared by the first captured slice and at the next wave's start.
pub static MIC_DEAF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// macOS refused the microphone WITHOUT asking (an answer in under half a second — the stale-bundle case): the bundle is repaired and its permission entry reset, so the wave screen says to quit and reopen Photon rather than sending anyone to a Settings list Photon is not even in.
pub static MIC_RELAUNCH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// THE LINK READINGS (the beam's input: its ladder since 2026-10-13, its ceiling since 2026-11-11): each link's audio engine judges the path it rides once a second and publishes here under its own far slot, every link and not only the lead (Nick 2026-11-11, the three-way beam: the mesh sends every frame on every link, so two links double the upload, and the lead link alone never saw the second link's queue).
/// The verdict word: bit 0 CLEAN (no loss reported, delay calm), bit 1 CONGESTED (loss the queue corroborates, delay building, a standing queue, a silent second), the rest a sequence number so a reader sees each verdict once.
/// Beside it, the link's round trip and the queue it is carrying (the round trip's average over its floor), in whole ms, 0 = not measured.
pub struct LinkReading {
    verdict: std::sync::atomic::AtomicU32,
    rtt_ms: std::sync::atomic::AtomicU32,
    queue_ms: std::sync::atomic::AtomicU32,
    /// Bumped when the link's engine ends: a reader holding an older epoch is looking at a link that is gone (the slot may carry a new one).
    epoch: std::sync::atomic::AtomicU32,
}

impl LinkReading {
    fn new() -> Self {
        use std::sync::atomic::AtomicU32;
        LinkReading { verdict: AtomicU32::new(0), rtt_ms: AtomicU32::new(0), queue_ms: AtomicU32::new(0), epoch: AtomicU32::new(0) }
    }
}

pub static LINK_READINGS: crate::platform::audio::PartyTable<LinkReading> = crate::platform::audio::PartyTable::new(LinkReading::new);

/// One link's reading as a reader takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkNow {
    pub epoch: u32,
    /// The verdict's sequence number; 0 = no verdict yet on this link.
    pub seq: u32,
    pub congested: bool,
    pub clean: bool,
    pub rtt_ms: u32,
    pub queue_ms: u32,
}

/// The engine of the link on far slot `slot`, once a second.
pub fn publish_link_reading(slot: usize, congested: bool, clean: bool, rtt_ms: u32, queue_ms: u32) {
    use std::sync::atomic::Ordering;
    let r = LINK_READINGS.at(slot);
    r.rtt_ms.store(rtt_ms, Ordering::Relaxed);
    r.queue_ms.store(queue_ms, Ordering::Relaxed);
    let seq = (r.verdict.load(Ordering::Relaxed) >> 2).wrapping_add(1) & 0x3FFF_FFFF;
    r.verdict.store((seq << 2) | ((congested as u32) << 1) | clean as u32, Ordering::Relaxed);
}

/// The link's engine ended: no verdict on that slot until a new link publishes one.
pub fn clear_link_reading(slot: usize) {
    use std::sync::atomic::Ordering;
    let r = LINK_READINGS.at(slot);
    r.epoch.fetch_add(1, Ordering::Relaxed);
    r.verdict.store(0, Ordering::Relaxed);
    r.rtt_ms.store(0, Ordering::Relaxed);
    r.queue_ms.store(0, Ordering::Relaxed);
}

pub fn link_reading(slot: usize) -> LinkNow {
    use std::sync::atomic::Ordering;
    let r = LINK_READINGS.at(slot);
    let v = r.verdict.load(Ordering::Relaxed);
    LinkNow { epoch: r.epoch.load(Ordering::Relaxed), seq: v >> 2, congested: v & 2 != 0, clean: v & 1 != 0, rtt_ms: r.rtt_ms.load(Ordering::Relaxed), queue_ms: r.queue_ms.load(Ordering::Relaxed) }
}

/// Sink generation: each install bumps it; an engine clears only the generation it installed (a drained engine exiting seconds after hangup must not tear down the next wave's sink).
static MEDIA_SINK_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn install_media_sink(tx: std::sync::mpsc::Sender<MediaIn>) -> u64 {
    let gen = MEDIA_SINK_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    MEDIA_SINKS.lock().unwrap().push(MediaSink { gen, tx, peer: None });
    MEDIA_QUIET.store(true, std::sync::atomic::Ordering::Relaxed);
    gen
}

/// The address an engine is hearing its peer from now: datagrams from it go to that engine alone.
pub fn set_media_sink_peer(gen: u64, peer: SocketAddr) {
    let peer = SocketAddr::new(peer.ip().to_canonical(), peer.port());
    if let Some(s) = MEDIA_SINKS.lock().unwrap().iter_mut().find(|s| s.gen == gen) {
        s.peer = Some(peer);
    }
}

/// Clear the sink `gen` installed (a drained engine exiting seconds after hangup leaves the next wave's sinks alone).
pub fn clear_media_sink_gen(gen: u64) {
    let mut sinks = MEDIA_SINKS.lock().unwrap();
    sinks.retain(|s| s.gen != gen);
    MEDIA_QUIET.store(!sinks.is_empty(), std::sync::atomic::Ordering::Relaxed);
}

/// Is an engine holding the media path? The ringback asks before deciding whether to close the audio session it opened — answered means the engine owns it now, unanswered means nobody does.
pub fn media_sink_live() -> bool {
    !MEDIA_SINKS.lock().unwrap().is_empty()
}

pub fn clear_media_sink() {
    MEDIA_SINKS.lock().unwrap().clear();
    MEDIA_QUIET.store(false, std::sync::atomic::Ordering::Relaxed);
}

/// Called from the recv worker for every magic-matched datagram. Cheap when idle (one mutex + an empty list).
pub fn deliver_media(bytes: &[u8], src: SocketAddr) {
    // BEAM datagrams (docs/beams.md) take their own door: the video receiver's sink, never the audio engine's channel — one byte decides, before any lock the engine shares.
    if bytes.first() == Some(&packet::BEAM_MAGIC) {
        beam::deliver(bytes);
        return;
    }
    let at = std::time::Instant::now(); // straight after recv returned: the socket's arrival instant
    let from = SocketAddr::new(src.ip().to_canonical(), src.port());
    let sinks = MEDIA_SINKS.lock().unwrap();
    let known = sinks.iter().any(|s| s.peer == Some(from));
    for s in sinks.iter().filter(|s| !known || s.peer == Some(from)) {
        crate::log_err!(s.tx.send((bytes.to_vec(), src, at)), "WAVE: handing a media datagram to an engine");
    }
}

/// Express-signal ingress (signal.rs EXPRESS frames): the recv worker parks magic-matched datagrams here raw; the UI tick drains + trial-opens them against its friendships (it owns the keys). Bounded — signals are rare, and anything beyond the cap is flood noise.
static EXPRESS_RX: Mutex<Vec<(Vec<u8>, SocketAddr)>> = Mutex::new(Vec::new());
/// Sized for a UI stall (2026-09-14: a 2.9 s vault commit blocked the drain while a peer's anchors fanned 7 copies every 2 s); drop-OLDEST, so the newest signal — the one that still matters — always survives.
const EXPRESS_RX_CAP: usize = 128;

/// Recv-worker side: park one express frame for the UI drain. Cheap, lock-push-unlock.
pub fn deliver_express(bytes: &[u8], src: SocketAddr) {
    let mut q = EXPRESS_RX.lock().unwrap();
    if q.len() >= EXPRESS_RX_CAP {
        q.remove(0);
    }
    q.push((bytes.to_vec(), src));
}

/// UI-tick side: take everything parked since the last drain.
pub fn take_express_frames() -> Vec<(Vec<u8>, SocketAddr)> {
    std::mem::take(&mut *EXPRESS_RX.lock().unwrap())
}

/// THE INSTRUMENT (Nick 2026-10-02): development builds profile every wave — the render channel in the spool and the keep, the 100 ms trace line in the log. A release build never traces.
pub fn profile_enabled() -> bool {
    // A DEV LINE BUILD, by its version: shipped versions are x.y.0 and dev builds carry a patch number (RELEASE_NOTES.md), and the Android dev APK is built without the `development` cargo feature (the 0.110.5 field wave traced nothing).
    crate::is_dev_build()
}

/// Media EGRESS: packets must leave from the MAIN UDP socket (the port the peer's NAT knows), so the engine hands them to a dedicated tokio forwarder inside the network runtime — installed once at checker startup.
static MEDIA_TX: Mutex<Option<tokio::sync::mpsc::UnboundedSender<(Vec<u8>, SocketAddr, MediaKind)>>> =
    Mutex::new(None);

/// What a media packet carries, for the queue it rides where the link has classes (ferros: WiFi's voice queue, EF, and its video queue, AF41); elsewhere both go alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    /// A wave's sound and its express signals: small, and late is lost.
    Voice,
    /// A beam's pictures: bursts that must not crowd the voice queue.
    Video,
}

pub fn install_media_tx(tx: tokio::sync::mpsc::UnboundedSender<(Vec<u8>, SocketAddr, MediaKind)>) {
    *MEDIA_TX.lock().unwrap() = Some(tx);
}

/// Engine-side send. False when the network runtime is gone (shutdown) — the engine treats that as a stop edge.
pub fn send_media(bytes: Vec<u8>, addr: SocketAddr) -> bool {
    send_kind(bytes, addr, MediaKind::Voice)
}

/// A beam's send: [`send_media`] in the video class.
pub fn send_video(bytes: Vec<u8>, addr: SocketAddr) -> bool {
    send_kind(bytes, addr, MediaKind::Video)
}

fn send_kind(bytes: Vec<u8>, addr: SocketAddr, kind: MediaKind) -> bool {
    let tx = MEDIA_TX.lock().unwrap();
    match tx.as_ref() {
        Some(t) => t.send((bytes, addr, kind)).is_ok(),
        None => false,
    }
}

/// Where a wave stands. The phases are edges, not timers: Outgoing ends on answer/decline/busy or OUR hangup (the origin's patience is the timeout); Ringing ends on local answer/decline, a sibling's answer, or the origin's hangup; Active ends on either side's hangup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WavePhase {
    /// We sent the offer; nothing answered yet.
    Outgoing,
    /// Their offer reached us; we are ringing.
    Ringing,
    /// Media flowing.
    Active,
}

/// Live wave playback runs this many stops below full scale (1 stop = x2 amplitude = one bit-shift): the headset default while the speaker toggle is parked (Nick 2026-09-03, field waves 1-2 — the loudspeaker at max media volume ran ~2.5 stops hot). Shared so the ringback lands at the SAME loudness as the conversation that follows it.
pub const OUTPUT_PAD_STOPS: u32 = 4;

/// The desktop's alert chirps — message chirps, molecule chimes, the incoming ring — play this many stops below the clip's full scale (Nick 2026-10-31: "The chirps are pretty loud. can we make those 8x quieter?"; 3 stops = 1/8).
pub const CHIRP_PAD_STOPS: u32 = 3;

/// [`CHIRP_PAD_STOPS`] as the gain the player takes.
pub fn chirp_gain() -> f32 {
    1. / (1u32 << CHIRP_PAD_STOPS) as f32
}

/// THE BEAM RINGS THREE TIMES (Nick 2026-10-31: "three ring beam, maybe same duration but quicker bursts"): the express path marks the offer it hands on as a beam's here, and the ring alert consumes the mark — a beam's ring is three bursts in a wave's two-burst span.
pub static RING_IS_BEAM: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The ring sounding now is a beam's, so a beam flag that arrives after a plain copy of the offer started a wave's ring knows to restart it.
pub static RING_SOUNDING_BEAM: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The relationship ring for a wave (two bursts) or a beam (three).
pub fn ring_chirp(digest: [u8; 32], beam: bool) -> chirp::Chirp {
    if beam { chirp::Chirp::beam_ring_from_hash(digest) } else { chirp::Chirp::ring_from_hash(digest) }
}

/// Silences the desktop ring loop when dropped (or explicitly). The loop thread replays the relationship ring cadence (`chirp::Chirp::ring_from_hash`) until this flag flips; holding the guard inside [`ActiveWave`] makes every teardown edge — decline, sibling answer, origin hangup, wave overwrite — a ring-stop edge for free, honoring the no-timers rule (the flag IS an edge).
pub struct RingGuard(pub std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for RingGuard {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The one live wave (v1: singular — a second inbound offer during any phase gets an automatic `Busy`).
pub struct ActiveWave {
    pub wave_id: [u8; 16],
    /// The friend on the other end (their handle hash — the contact key).
    pub peer_handle_hash: [u8; 32],
    pub we_are_origin: bool,
    pub phase: WavePhase,
    /// Eagle osc at the current phase's start (answer re-stamps it — the duration base).
    pub phase_osc: i64,
    /// Eagle osc frozen at the Active→Ended edge, so the end-screen wave-duration summary doesn't keep growing while the Keep/Delete decision is open. `None` until hangup. A single stamp at the end edge — no timer.
    pub final_osc: Option<i64>,
    /// The offer row's eagle stamp — identical on BOTH fleets (it's the row's wire timestamp), so summary rows minted independently at offer_osc+1 dedup across every device.
    pub offer_osc: i64,
    pub origin_nonce: [u8; 32],
    pub answer_nonce: Option<[u8; 32]>,
    /// The lane key the offer row was sealed under — the doomed egg (keys.rs). Captured at the send COMMIT (origin, via drain_braid_tx matching the offer content) or at decrypt (answerer, pre-advance).
    pub offer_lane_key: Option<[u8; 32]>,
    /// The basket-derived wave secret, once both nonces exist. The media engine builds its StepChains from this; teardown drops it (RAM only, never persisted).
    pub secret: Option<[u8; 32]>,
    /// The running media engine (Active phase). Teardown = explicit `stop()` — the thread zeroizes its chains and releases audio on exit.
    pub engine: Option<engine::EngineHandle>,
    /// This wave was offered as a BEAM (docs/beams.md): set on the origin by the Beam slat, on the ringing side by the express offer's flag. The ring screen reads it.
    pub beam: bool,
    /// The beam's receiving half — up with the engine, so a peer's beam shows with no signalling (docs/beams.md).
    pub beam_rx: Option<beam_session::Receiver>,
    /// The beam's sending half — up while this device beams.
    pub beam_tx: Option<beam_session::Sender>,
    /// A desktop camera opening on its worker (`beam_session::start_desktop_async`): the wave tick drains it into `beam_tx`; the Beam button again or the wave's end retires it.
    pub beam_opening: Option<std::sync::mpsc::Receiver<Result<beam_session::Sender, String>>>,
    /// The recording's keep/delete material (Active → Ended). Dropping it undecided IS the shred — the key lives nowhere else.
    pub spool: Option<spool::SpoolTicket>,
    /// Desktop ring-loop stopper (Ringing phase only; `None` on Android — Kotlin owns playback there). Dropped or cleared = ring stops at the next cadence boundary.
    pub ring: Option<RingGuard>,
    /// Outgoing-wave ringback stopper (Outgoing phase only): the answering side's own ring cadence playing in OUR earpiece, plus the room-coupling probe it measures. Dropped on every teardown edge — answered, declined, hung up, glare-folded — so the ringback stops without a timer.
    pub ringback: Option<ringback::RingbackGuard>,
    /// The source address the peer's most recent EXPRESS signal arrived from — the freshest known direct path to the device actually driving this wave. Express replies target it first (answer rides back the offer's path); the contact's validated path is only the fallback when this is unknown.
    pub express_addr: Option<SocketAddr>,
    /// The peer DEVICE driving this wave (offer's device for the answering side, answer's device for the origin), gated thru `knows_device` before storage. Reply routing resolves this device's freshest endpoint addresses; `None` (pre-device-id peer) falls back to source-address routing.
    pub peer_device: Option<[u8; 32]>,
    /// Receive drought crossed the reconnect threshold (wave_drought_tick) — the panel shows "reconnecting", anchors are firing. Cleared the moment media resumes.
    pub reconnecting: bool,
    /// Eagle osc of the last anchor this side fired into a drought — the re-fire spacing check (a measurement cadence, not a UI timer).
    pub last_anchor_osc: i64,
    /// Ring-lease heartbeat (2026-09-08): origin side = osc we last BEAT the offer (re-express every ~1s during Outgoing); answerer side = osc we last RECEIVED an offer beat. The answering side drops a Ringing wave after 3 missed beats (~3s) — the origin stopping its beat (answered elsewhere / hung up / gone) is the universal stop, needing no delivered edge. A lease on the offer heartbeat, NOT a UI timer.
    pub last_beat_osc: i64,
    /// The friendship era key that OPENED this wave's first express frame from the peer (the offer on the answering side, the answer on the origin) — every express reply for this wave seals under it first, so a one-era skew between the two fleets never strands an answer (field 2026-09-10: Esme re-keyed, Nick's phone had not; his offers opened on her retired era, her answers under her current one were "opened by no friendship").
    pub express_key: Option<[u8; 32]>,
    /// Which candidate endpoint the drought's media probe is on (wave_drought_tick walks the peer's candidates one per anchor round). Reset when media resumes.
    pub reconnect_probe: u32,
    /// Offer beats that arrived as EXPRESS frames while Ringing. Zero means the ring came by the lane alone (no direct path, no relay-carried express yet), and the ring lease must not lapse on the express cadence.
    pub express_beats: u32,
}

/// The last wave's link readout for the Diagnostics page (engine.rs writes at every stats tick and at teardown): RTT ema in ms (0 = no wave yet), losses in the 256 ring, the jitter target in frames.
pub static LAST_LINK_RTT_MS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub static LAST_LINK_LOSS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub static LAST_LINK_TARGET: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The wire rung the engine is sending on (index into engine::TIER_NAMES), for the wave panel's live line.
pub static LAST_LINK_TIER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The rung the PEER is sending on (from its packets' ctrl byte), for the wave panel's line under their avatar; u32::MAX = none heard yet.
pub static LAST_PEER_TIER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);
/// The peer's own playout latency l in ms — how late OUR voice plays for them — from its once-a-second long tail; u32::MAX = not reported (an older peer, or none yet).
pub static LAST_PEER_L_MS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);

/// THE LAST WAVE (the Wave settings page, Nick 2026-09-16 "a wave config screen"): the engine's teardown writes one summary; the page renders it. Session-only — the log holds history.
#[derive(Clone, Debug, Default)]
pub struct LastWave {
    pub seconds: u64,
    pub lan_path: bool,
    pub rtt_floor_ms: u32,
    pub rtt_ema_ms: u32,
    pub rtt_max_ms: u32,
    pub windows_in: u64,
    pub windows_lost: u64,
    pub fills_got: u64,
    /// Ladder: where it ended (engine::TIER_RATES index), how often it moved.
    pub tier_end: usize,
    pub tier_ups: u32,
    pub tier_downs: u32,
    /// The peer's worst reported loss in one second (0 = a v96 peer that never said).
    pub peer_lost_max: u32,
    /// The level plan: the makeup the wave started on and ended on (×10), the whole-wave voiced level, and the re-aim steps as (voiced evidence, from ×10, to ×10).
    pub makeup_start_x10: u32,
    pub makeup_end_x10: u32,
    pub measured_voiced: u32,
    pub reaims: Vec<(u32, u32, u32)>,
    /// Frames with samples due that had not arrived (named playout misses).
    pub underruns: u64,
    /// Frames that arrived after their instant and were never played.
    pub trims: u64,
}
pub static LAST_WAVE: std::sync::Mutex<Option<LastWave>> = std::sync::Mutex::new(None);

pub fn last_wave() -> Option<LastWave> {
    LAST_WAVE.lock().unwrap().clone()
}

/// Eagle osc of the last AUTHENTICATED media packet the engine opened; 0 = none this wave. Written by the engine thread, read by the UI's drought measurement.
pub static LAST_MEDIA_RX_OSC: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
/// Eagle osc at engine start — the drought baseline before the first packet ever arrives (0 = no engine).
pub static MEDIA_START_OSC: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// One group link's stamps and addresses, per far party (docs/group-waves.md; a table of any size, platform::audio::PartyTable): the last authenticated packet the link opened, when its engine started, where it is sending right now, and a fresh address waiting for it.
pub struct SlotLink {
    pub rx_osc: std::sync::atomic::AtomicI64,
    pub start_osc: std::sync::atomic::AtomicI64,
    tx_addr: Mutex<Option<SocketAddr>>,
    redirect: Mutex<Option<SocketAddr>>,
}

impl SlotLink {
    fn new() -> Self {
        SlotLink { rx_osc: std::sync::atomic::AtomicI64::new(0), start_osc: std::sync::atomic::AtomicI64::new(0), tx_addr: Mutex::new(None), redirect: Mutex::new(None) }
    }
}

pub static SLOT_LINKS: crate::platform::audio::PartyTable<SlotLink> = crate::platform::audio::PartyTable::new(SlotLink::new);

/// A fresh peer address for the LIVE engine's TX, set by an authenticated express Anchor's source (drain_express_signals) and drained by the engine loop. The media-plane "address follows authenticated packets" rule can't heal a both-sides-moved deadlock — this is the signal-plane override that can.
static PEER_REDIRECT: Mutex<Option<SocketAddr>> = Mutex::new(None);

/// Where the engine is sending media RIGHT NOW (None between waves, the sentinel while it waits for the peer's first packet): the wave screen's presence ring reads the path from this (Nick 2026-09-11: "no coloured ring around the avatar on the wave screen reflecting the WAN/LAN/Direct status").
static WAVE_TX_ADDR: Mutex<Option<SocketAddr>> = Mutex::new(None);

pub fn set_wave_tx_addr(addr: Option<SocketAddr>) {
    // CANONICAL (field 2026-09-12: the ring stayed green on the same LAN): the dual-stack socket reports a v4 peer as an IPv4-mapped IPv6 address, and a mapped address is not `IpAddr::V4` — every reader that asks "is this private" would have called it public.
    *WAVE_TX_ADDR.lock().unwrap() = addr.map(|a| SocketAddr::new(a.ip().to_canonical(), a.port()));
}

pub fn wave_tx_addr() -> Option<SocketAddr> {
    *WAVE_TX_ADDR.lock().unwrap()
}

pub fn set_slot_tx_addr(slot: usize, addr: Option<SocketAddr>) {
    *SLOT_LINKS.at(slot).tx_addr.lock().unwrap() = addr.map(|a| SocketAddr::new(a.ip().to_canonical(), a.port()));
}

pub fn slot_tx_addr(slot: usize) -> Option<SocketAddr> {
    *SLOT_LINKS.at(slot).tx_addr.lock().unwrap()
}

/// A device that just pushed us its new address mid-wave, so the UI pushes ours back to it on the next tick (the network thread cannot: our freshest reflexive lives in the app).
static ADDRESS_PUSH_WANTED: Mutex<Option<[u8; 32]>> = Mutex::new(None);

/// Devices the relay answered "recipient offline" for an express frame: the relay fan-out skips them until the device is heard again (PT parks its ladder on the same verdict). Without it a ring posted its offer to every offline device of a friend twice a second for thirty seconds and the relay refused each (Emma's log, 2026-11-30).
static EXPRESS_PARKED: Mutex<Vec<[u8; 32]>> = Mutex::new(Vec::new());

/// Park `dev`: true when it was not parked before (the caller's one log line).
pub fn express_park(dev: [u8; 32]) -> bool {
    let mut g = EXPRESS_PARKED.lock().unwrap();
    if g.contains(&dev) {
        return false;
    }
    g.push(dev);
    true
}

pub fn express_parked(dev: &[u8; 32]) -> bool {
    EXPRESS_PARKED.lock().unwrap().contains(dev)
}

/// The device was heard (a pong, a frame): its relay leg is tried again.
pub fn express_unpark(dev: &[u8; 32]) {
    EXPRESS_PARKED.lock().unwrap().retain(|d| d != dev);
}

/// Our own connectivity came back: every verdict was taken while we were the one offline.
pub fn express_unpark_all() {
    EXPRESS_PARKED.lock().unwrap().clear();
}

pub fn request_address_push(dev: [u8; 32]) {
    *ADDRESS_PUSH_WANTED.lock().unwrap() = Some(dev);
}

pub fn take_address_push() -> Option<[u8; 32]> {
    ADDRESS_PUSH_WANTED.lock().unwrap().take()
}

/// The DEVICE on the other end of the live wave, for the network thread (it has no view of the UI's ActiveWave). A pushed address record for this device re-aims media the moment it lands — the push reroute, 2026-09-11.
static WAVE_PEER_DEVICE: Mutex<Option<[u8; 32]>> = Mutex::new(None);

pub fn set_wave_peer_device(dev: Option<[u8; 32]>) {
    *WAVE_PEER_DEVICE.lock().unwrap() = dev;
}

pub fn wave_peer_device() -> Option<[u8; 32]> {
    *WAVE_PEER_DEVICE.lock().unwrap()
}

pub fn set_peer_redirect(addr: SocketAddr) {
    *PEER_REDIRECT.lock().unwrap() = Some(addr);
}

pub fn take_peer_redirect() -> Option<SocketAddr> {
    PEER_REDIRECT.lock().unwrap().take()
}

pub fn set_slot_redirect(slot: usize, addr: SocketAddr) {
    *SLOT_LINKS.at(slot).redirect.lock().unwrap() = Some(addr);
}

pub fn take_slot_redirect(slot: usize) -> Option<SocketAddr> {
    SLOT_LINKS.at(slot).redirect.lock().unwrap().take()
}
