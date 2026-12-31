//! The BEAM track — video beside the wave's voice (docs/beams.md). The transport only: codec-agnostic, it carries ENCODED frames (H.264 access units) from whoever produces them to whoever decodes them.
//!
//! Built the way the recording-fill plane is built: its own packet magic ([`packet::BEAM_MAGIC`]), its own sequence space, its own [`StepChain`]s from a domain-separated child of the wave secret ([`beam_secret`]), demuxed by magic at the media sink ([`super::deliver_media`]) so the audio engine never sees a beam datagram.
//!
//! One encoded frame = one fountain-code object. It is fragmented into symbols of [`SYMBOL_BYTES`] (MTU-safe with every header on), each symbol SELF-DESCRIBING — frame number, the frame's whole length (the fountain geometry both ends derive from it, no negotiation), the sender's per-frame white-balance gains (docs/beams.md: pre-emphasis applied by the ISP, divided back out on receipt) — so whichever symbol lands first opens the frame, and repair symbols ride in proportion. Arrival order is irrelevant; a frame that never completes is a loss the receiver counts and the next intra-refresh stripe heals (no keyframes, ever — the sender's rule, not the transport's).
//!
//! The beam describes itself IN-BAND: a [`Kind::Info`] packet (geometry, fps, codec, the VSF characterization entry: matrix, class, tier, transfer) goes out at start and once a second, like intra refresh for metadata — nothing is added to the offer/answer, a beam can start mid-wave, a late joiner needs nothing from signalling.
//!
//! The one thing a receiver says back is [`Kind::KeyAsk`]: its decoder cannot make a picture, so the sender owes it a picture to start from, now and once however many ask ([`KeyAsks`]).
//! It rides the receiver's own direction of the same link, under the same chains, so a link carries it whether or not that end is beaming.
//!
//! Threads: the sender runs on whatever thread produces frames ([`BeamTx::send_frame`] is a plain call); the receiver is one thread fed by the sink, handing completed frames to its [`RxShared`] for the decoder stage (one receiver per link of a group wave).

use super::keys::{Direction, StepChain, PACKETS_PER_STEP};
use super::packet;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::mpsc;
use std::sync::Mutex;
use zeroize::Zeroize;

/// One fountain symbol's payload. Sized so a full datagram stays under the IPv6 minimum MTU with every header on: 5 (media header) + 1 (kind) + 4 (frame) + 4 (len) + 8 (gains) + 4 (fountain payload id) + 1160 + 4 (tag) = 1190 < 1232.
pub const SYMBOL_BYTES: u16 = 1160;
/// Repair symbols per frame: one per this many source symbols, and never fewer than one. The loss loop can raise it later; one in eight covers the single-loss case a 1/512 setpoint makes the common one.
pub const REPAIR_PER_SOURCE: usize = 8;
/// Frames held open on the receiver awaiting symbols. Older than this behind the newest completed frame, a frame is given up and counted lost — the intra-refresh stripe will cover it.
pub const RX_HORIZON: u32 = 8;
/// The beam's VSF-free in-band info is re-sent every this many frames by the sender (the caller passes `info_due`; this is the suggested cadence).
pub const INFO_EVERY_FRAMES: u32 = 30;

/// The beam track's root: a domain-separated child of the wave secret, so beam datagrams run their own StepChains and seq space beside audio and fill without ever sharing a key+nonce pair.
pub fn beam_secret(wave_secret: &[u8; 32]) -> [u8; 32] {
    blake3::derive_key("PHOTON_WAVE_v1 beam video", wave_secret)
}

/// What a sealed beam payload carries, its first byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    /// One fountain symbol of an encoded frame.
    Data = 0,
    /// The beam's self-description (geometry, fps, codec, colour).
    Info = 1,
    /// ORIENTATION (Nick 2026-10-13: "we capture and send at whatever orientation the sensor is… flip it on demand based on the rotation set by the frame that we send"): `[2, quarter turns clockwise 0..=3]` — how far the receiver turns the sensor-native picture so the world's up is up. Sent at start, the moment it changes, and with every self-description; a v117 receiver counts the unknown kind as a bad packet and carries on.
    Orient = 2,
    /// A PICTURE TO START FROM (Nick 2026-11-11: "if my friends don't need a keyframe, don't send one. If they need one, I'd send it now"): `[3, frame number u32 LE]`, sent by a RECEIVER back toward the sender in its own direction when its decoder cannot make a picture (no parameter sets yet, or a lost reference concealment cannot carry).
    /// The frame number is the newest frame the asker holds: an ask older than the sender's last keyframe was made before that keyframe could arrive, so it is already answered.
    /// A sender from before this kind counts it as a bad packet and carries on; a receiver from before it never sends one.
    KeyAsk = 3,
    /// THE BEAM ENDED (field 2026-12-31: a beam turned off left its last picture standing on the far screen for the rest of the wave): `[4, frame number u32 LE]`, sent by a sender its person stopped.
    /// The frame number is the first one a later beam on this wave would use, so every frame before it is of the beam that ended and a straggler among them is dropped.
    /// A receiver from before this kind counts it as a bad packet and keeps the last picture, as it always did.
    End = 4,
}

/// Which codec the encoded frames are in. One today; the byte exists so a second never needs a flag day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Codec {
    H264 = 1,
}

impl Codec {
    pub fn name(self) -> &'static str {
        match self {
            Codec::H264 => "H.264",
        }
    }
}

/// The beam's in-band self-description. `colour` is the VSF characterization entry's bytes (docs/beams.md §1: the camera→VSF-RGB matrix, `IdtClass`, `ProfileTier`, `Transfer`, provenance), opaque to the transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    pub width: u16,
    pub height: u16,
    pub fps: u8,
    pub codec: Codec,
    pub colour: Vec<u8>,
}

/// The per-frame white-balance gains the sender's ISP applied (R, G-even, G-odd, B) in Q12 — pre-emphasis the receiver divides back out. All 4096 = none applied (a desktop camera, or a phone whose HAL would not take ours).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gains(pub [u16; 4]);

impl Gains {
    pub const NONE: Gains = Gains([4096; 4]);
}

/// One completed encoded frame, as the receiver hands it to the decoder stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub frame_no: u32,
    pub gains: Gains,
    pub bytes: Vec<u8>,
}

// ───────────────────────── wire payloads ─────────────────────────

const DATA_HEAD: usize = 1 + 4 + 4 + 8; // kind, frame_no, len, gains
const INFO_HEAD: usize = 1 + 2 + 2 + 1 + 1; // kind, w, h, fps, codec

fn oti(len: u32) -> raptorq::ObjectTransmissionInformation {
    raptorq::ObjectTransmissionInformation::with_defaults(len as u64, SYMBOL_BYTES)
}

pub(crate) fn encode_info(info: &Info) -> Vec<u8> {
    let mut out = Vec::with_capacity(INFO_HEAD + info.colour.len());
    out.push(Kind::Info as u8);
    out.extend_from_slice(&info.width.to_le_bytes());
    out.extend_from_slice(&info.height.to_le_bytes());
    out.push(info.fps);
    out.push(info.codec as u8);
    out.extend_from_slice(&info.colour);
    out
}

pub(crate) fn decode_info(p: &[u8]) -> Option<Info> {
    if p.len() < INFO_HEAD || p[0] != Kind::Info as u8 {
        return None;
    }
    let codec = match p[6] {
        1 => Codec::H264,
        _ => return None,
    };
    Some(Info {
        width: u16::from_le_bytes([p[1], p[2]]),
        height: u16::from_le_bytes([p[3], p[4]]),
        fps: p[5],
        codec,
        colour: p[INFO_HEAD..].to_vec(),
    })
}

const END_LEN: usize = 1 + 4; // kind, the first frame number of a later beam
/// How many times one end is sent.
const END_COPIES: usize = 1 << 2;

fn encode_end(next: u32) -> [u8; END_LEN] {
    let mut p = [0u8; END_LEN];
    p[0] = Kind::End as u8;
    p[1..].copy_from_slice(&next.to_le_bytes());
    p
}

/// The length is checked because the payload is off the wire: a short one would index past its end.
fn decode_end(p: &[u8]) -> Option<u32> {
    if p.len() != END_LEN || p[0] != Kind::End as u8 {
        return None;
    }
    Some(u32::from_le_bytes([p[1], p[2], p[3], p[4]]))
}

const KEY_ASK_LEN: usize = 1 + 4; // kind, the newest frame number held

fn encode_key_ask(held: u32) -> [u8; KEY_ASK_LEN] {
    let mut p = [0u8; KEY_ASK_LEN];
    p[0] = Kind::KeyAsk as u8;
    p[1..5].copy_from_slice(&held.to_le_bytes());
    p
}

fn decode_key_ask(p: &[u8]) -> Option<u32> {
    if p.len() != KEY_ASK_LEN || p[0] != Kind::KeyAsk as u8 {
        return None;
    }
    Some(u32::from_le_bytes([p[1], p[2], p[3], p[4]]))
}

// ───────────────────────── asks for a picture to start from ─────────────────────────

/// The SENDER's view of its receivers' asks (Nick 2026-11-11: keyframes on request, no timer): whether one is owed, and the frame number of the last picture a cold decoder could start from that went out.
/// Several asks landing together cost one answer, and an ask made before the last answer could arrive is already answered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyAsks {
    owed: bool,
    last_answer: Option<u32>,
}

impl KeyAsks {
    pub const fn new() -> Self {
        KeyAsks { owed: false, last_answer: None }
    }

    /// A receiver's ask, naming the newest frame it holds.
    pub fn ask(&mut self, held: u32) {
        if let Some(k) = self.last_answer {
            // Frame numbers run forward and wrap: `held` behind the last answer means the ask left the receiver before that answer reached it.
            if (held.wrapping_sub(k) as i32) < 0 {
                return;
            }
        }
        self.owed = true;
    }

    /// Owed whatever the receivers last held: a link that joined mid-beam needs the parameter sets now.
    pub fn ask_now(&mut self) {
        self.owed = true;
    }

    /// The sender's frame edge: is an answer owed on this frame? Taking it clears it, so a burst of asks costs one.
    pub fn take(&mut self) -> bool {
        std::mem::take(&mut self.owed)
    }

    /// Frame `frame_no` went out as a picture a cold decoder can start from (an IDR, or the parameter sets ahead of a rolling refresh): every ask made before it is answered.
    pub fn answered(&mut self, frame_no: u32) {
        self.owed = false;
        self.last_answer = Some(frame_no);
    }
}

/// This device's outgoing beam's asks (one outgoing beam per device: a 1:1 wave's or the group's fan).
static KEY_ASKS: Mutex<KeyAsks> = Mutex::new(KeyAsks::new());

/// A receiver's ask arrived (the beam-rx thread of the link it came on).
pub fn note_key_ask(held: u32) {
    KEY_ASKS.lock().unwrap().ask(held);
}

/// A link joined mid-beam: the next frame carries what a cold decoder needs.
pub fn ask_key_now() {
    KEY_ASKS.lock().unwrap().ask_now();
}

/// The sender's frame edge (see [`KeyAsks::take`]).
pub fn take_key_ask() -> bool {
    KEY_ASKS.lock().unwrap().take()
}

/// The sender's report that frame `frame_no` carried a starting picture (see [`KeyAsks::answered`]).
pub fn key_answered(frame_no: u32) {
    KEY_ASKS.lock().unwrap().answered(frame_no);
}

/// A sender starting: its first frame is a starting picture anyway, so nothing an earlier beam was asked is owed.
pub fn reset_key_asks() {
    *KEY_ASKS.lock().unwrap() = KeyAsks::new();
}

fn data_head(frame_no: u32, len: u32, gains: Gains) -> [u8; DATA_HEAD] {
    let mut h = [0u8; DATA_HEAD];
    h[0] = Kind::Data as u8;
    h[1..5].copy_from_slice(&frame_no.to_le_bytes());
    h[5..9].copy_from_slice(&len.to_le_bytes());
    for (i, g) in gains.0.iter().enumerate() {
        h[9 + i * 2..11 + i * 2].copy_from_slice(&g.to_le_bytes());
    }
    h
}

fn parse_data_head(p: &[u8]) -> Option<(u32, u32, Gains, &[u8])> {
    if p.len() <= DATA_HEAD || p[0] != Kind::Data as u8 {
        return None;
    }
    let frame_no = u32::from_le_bytes([p[1], p[2], p[3], p[4]]);
    let len = u32::from_le_bytes([p[5], p[6], p[7], p[8]]);
    let mut g = [0u16; 4];
    for (i, v) in g.iter_mut().enumerate() {
        *v = u16::from_le_bytes([p[9 + i * 2], p[10 + i * 2]]);
    }
    Some((frame_no, len, Gains(g), &p[DATA_HEAD..]))
}

// ───────────────────────── the sender ─────────────────────────

/// The sending half: fragments, fountain-codes and seals frames toward `peer`. Lives on whatever thread produces frames.
pub struct BeamTx {
    chain: StepChain,
    seq: u32,
    peer: SocketAddr,
    /// Datagrams handed to the socket forwarder; `send_fail` counts the ones it refused (the runtime gone = a stop edge the caller reads).
    pub sent: u64,
    pub send_fail: u64,
    /// Wire bytes handed to the socket forwarder: the link's achieved send rate, read on each of its verdicts (beam_session's link watch).
    pub bytes: u64,
}

impl BeamTx {
    pub fn new(wave_secret: &[u8; 32], dir: Direction, peer: SocketAddr) -> Self {
        let mut s = beam_secret(wave_secret);
        let chain = StepChain::new(&s, dir);
        s.zeroize();
        Self { chain, seq: 0, peer, sent: 0, send_fail: 0, bytes: 0 }
    }

    /// The peer moved (address-follows-auth, the wave's own redirect): point the beam there too.
    pub fn set_peer(&mut self, peer: SocketAddr) {
        self.peer = peer;
    }

    pub fn peer(&self) -> SocketAddr {
        self.peer
    }

    fn seal_and_send(&mut self, payload: &[u8]) {
        let seq = self.seq;
        self.seq = self.seq.wrapping_add(1);
        self.chain.advance_to(StepChain::step_for_seq(seq));
        if let Some(wire) = packet::seal_beam(&self.chain, seq, payload) {
            let n = wire.len() as u64;
            if super::send_video(wire, self.peer) {
                self.sent += 1;
                self.bytes += n;
            } else {
                self.send_fail += 1;
            }
        }
    }

    /// Send the picture's rotation: quarter turns clockwise (0..=3) that put the world's up at the top.
    pub fn send_orient(&mut self, quarter_turns: u8) {
        self.seal_and_send(&[Kind::Orient as u8, quarter_turns & 3]);
    }

    /// Tell the far receiver this beam ended (see [`Kind::End`]): `next` is the first frame number a later beam would use.
    /// Sent [`END_COPIES`] times: a datagram may be lost, and a lost end is a picture left standing.
    pub fn send_end(&mut self, next: u32) {
        let p = encode_end(next);
        for _ in 0..END_COPIES {
            self.seal_and_send(&p);
        }
    }

    /// Ask the far sender for a picture to start from (see [`Kind::KeyAsk`]): `held` is the newest frame number this receiver holds.
    pub fn send_key_ask(&mut self, held: u32) {
        self.seal_and_send(&encode_key_ask(held));
    }

    /// Send the beam's self-description. Call at start and on the `INFO_EVERY_FRAMES` cadence (the caller's frame counter is the edge).
    pub fn send_info(&mut self, info: &Info) {
        let p = encode_info(info);
        self.seal_and_send(&p);
    }

    /// Send one encoded frame: fragment to symbols, add repair in proportion, seal each under this seq, hand every datagram to the socket. Returns the number of datagrams sent (source + repair).
    pub fn send_frame(&mut self, frame_no: u32, gains: Gains, bytes: &[u8]) -> usize {
        if bytes.is_empty() || bytes.len() > u32::MAX as usize {
            return 0;
        }
        let len = bytes.len() as u32;
        let head = data_head(frame_no, len, gains);
        let enc = raptorq::Encoder::new(bytes, oti(len));
        let source_n = (bytes.len() + SYMBOL_BYTES as usize - 1) / SYMBOL_BYTES as usize;
        let repair_n = (source_n + REPAIR_PER_SOURCE - 1) / REPAIR_PER_SOURCE;
        let pkts = enc.get_encoded_packets(repair_n as u32);
        let mut n = 0;
        for pkt in pkts {
            let sym = pkt.serialize();
            let mut payload = Vec::with_capacity(DATA_HEAD + sym.len());
            payload.extend_from_slice(&head);
            payload.extend_from_slice(&sym);
            self.seal_and_send(&payload);
            n += 1;
        }
        n
    }
}

// ───────────────────────── the receiver ─────────────────────────

/// The receiving half: opens beam datagrams, feeds symbols to per-frame fountain decoders, emits completed frames in order of completion, counts what never completed.
pub struct BeamRx {
    chain: StepChain,
    open: BTreeMap<u32, (u32, Gains, raptorq::Decoder)>,
    done: BTreeMap<u32, ()>,
    newest_done: u32,
    /// The latest self-description heard, and whether it changed since the decoder stage last looked.
    info: Option<Info>,
    info_changed: bool,
    /// The sender's latest rotation, quarter turns clockwise.
    pub rotation: u8,
    /// The far receiver's latest ask for a picture to start from (the newest frame it holds), until the thread hands it on.
    key_ask: Option<u32>,
    /// The sender's end (the first frame number of a later beam), until the thread hands it on.
    end: Option<u32>,
    pub frames_done: u64,
    pub frames_lost: u64,
    pub bad_packets: u64,
}

impl BeamRx {
    pub fn new(wave_secret: &[u8; 32], dir: Direction) -> Self {
        let mut s = beam_secret(wave_secret);
        let chain = StepChain::new(&s, dir);
        s.zeroize();
        Self {
            chain,
            open: BTreeMap::new(),
            done: BTreeMap::new(),
            newest_done: 0,
            info: None,
            info_changed: false,
            rotation: 0,
            key_ask: None,
            end: None,
            frames_done: 0,
            frames_lost: 0,
            bad_packets: 0,
        }
    }

    pub fn info(&self) -> Option<&Info> {
        self.info.as_ref()
    }

    /// The self-description, iff it changed since the last take (the decoder stage reconfigures on this edge).
    pub fn take_info_change(&mut self) -> Option<Info> {
        if self.info_changed {
            self.info_changed = false;
            self.info.clone()
        } else {
            None
        }
    }

    /// The far receiver's ask, iff one arrived since the last take.
    pub fn take_key_ask(&mut self) -> Option<u32> {
        self.key_ask.take()
    }

    /// The sender's end, once.
    pub fn take_end(&mut self) -> Option<u32> {
        self.end.take()
    }

    /// One beam datagram off the wire. Returns a completed frame when this symbol finished one.
    pub fn push(&mut self, wire: &[u8]) -> Option<Frame> {
        let (header, sealed) = match packet::parse_header(wire) {
            Some(h) if h.0.beam => h,
            _ => {
                self.bad_packets += 1;
                return None;
            }
        };
        let payload = match packet::open(&mut self.chain, &header, sealed) {
            Some(p) => p,
            None => {
                self.bad_packets += 1;
                return None;
            }
        };
        match payload.first() {
            Some(&k) if k == Kind::Info as u8 => {
                if let Some(info) = decode_info(&payload) {
                    if self.info.as_ref() != Some(&info) {
                        self.info = Some(info);
                        self.info_changed = true;
                    }
                } else {
                    self.bad_packets += 1;
                }
                None
            }
            Some(&k) if k == Kind::Data as u8 => self.push_symbol(&payload),
            Some(&k) if k == Kind::Orient as u8 && payload.len() >= 2 => {
                self.rotation = payload[1] & 3;
                None
            }
            Some(&k) if k == Kind::End as u8 => {
                match decode_end(&payload) {
                    Some(next) => self.end = Some(next),
                    None => self.bad_packets += 1,
                }
                None
            }
            Some(&k) if k == Kind::KeyAsk as u8 => {
                match decode_key_ask(&payload) {
                    Some(held) => self.key_ask = Some(held),
                    None => self.bad_packets += 1,
                }
                None
            }
            _ => {
                self.bad_packets += 1;
                None
            }
        }
    }

    fn push_symbol(&mut self, payload: &[u8]) -> Option<Frame> {
        let (frame_no, len, gains, sym) = parse_data_head(payload)?;
        if len == 0 {
            self.bad_packets += 1;
            return None;
        }
        if self.done.contains_key(&frame_no) {
            return None; // a late duplicate of a frame already handed out
        }
        if frame_no + RX_HORIZON < self.newest_done {
            return None; // given up on already
        }
        let pkt = raptorq::EncodingPacket::deserialize(sym);
        let entry = self
            .open
            .entry(frame_no)
            .or_insert_with(|| (len, gains, raptorq::Decoder::new(oti(len))));
        if entry.0 != len {
            // Two symbols disagreeing about the frame's length cannot both be this frame; keep the first, drop the stranger.
            self.bad_packets += 1;
            return None;
        }
        let out = entry.2.decode(pkt)?;
        self.open.remove(&frame_no);
        self.done.insert(frame_no, ());
        self.frames_done += 1;
        if frame_no > self.newest_done {
            self.newest_done = frame_no;
        }
        self.reap();
        Some(Frame { frame_no, gains, bytes: out })
    }

    /// Give up frames the horizon has passed: every open frame older than `newest_done − RX_HORIZON` is a loss; every done marker older still is forgotten.
    fn reap(&mut self) {
        // WHY/PROOF: `newest_done` is a frame number off the peer's wire, below the horizon for a beam's first frames — the floor is then 0 (nothing passed), where a wrap would reap every open frame as lost.
        let floor = self.newest_done.saturating_sub(RX_HORIZON);
        let stale: Vec<u32> = self.open.range(..floor).map(|(k, _)| *k).collect();
        for k in stale {
            self.open.remove(&k);
            self.frames_lost += 1;
        }
        let forget: Vec<u32> = self.done.range(..floor.saturating_sub(RX_HORIZON)).map(|(k, _)| *k).collect();
        for k in forget {
            self.done.remove(&k);
        }
    }

    /// Frames still open (awaiting symbols) — the instrument line.
    pub fn open_frames(&self) -> usize {
        self.open.len()
    }
}

// ───────────────────────── the sink and the thread ─────────────────────────

/// Beam ingress, demuxed by [`super::deliver_media`] on the magic: one sink per running receiver (a 1:1 wave runs one, a group wave one per link — docs/group-waves.md).
/// Every beam datagram goes to every receiver and each receiver's own seal keeps or refuses it: `packet::open` never moves a chain on a packet that fails, so a foreign link's datagram costs one tag check and nothing else.
static BEAM_SINKS: Mutex<Vec<(u64, mpsc::Sender<Vec<u8>>)>> = Mutex::new(Vec::new());
static BEAM_SINK_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Generous: the decoder must see EVERY frame in order (H.264 frames reference their predecessors and a beam never keyframes) — the display, not the mailbox, is where staleness is dropped. A cap only for a decoder that has stalled outright.
const FRAMES_CAP: usize = 120;

/// What one receiver hands its decoder stage: completed encoded frames (newest last, bounded drop-oldest), the latest self-description, and the sender's rotation.
pub struct RxShared {
    frames: Mutex<Vec<Frame>>,
    /// Signalled on every completed frame, so the decoder stage blocks instead of polling.
    cv: std::sync::Condvar,
    info: Mutex<Option<Info>>,
    /// The peer's picture rotation (quarter turns clockwise), from its Orient packets — the decoder stage turns each displayed picture by it.
    rotation: std::sync::atomic::AtomicU8,
    /// The sender's end ([`Kind::End`]), until the decoder stage takes it. Set under the queue's lock, so a parked decoder is woken for it as for a frame.
    end: Mutex<Option<u32>>,
}

impl RxShared {
    /// The sender's end, once.
    pub fn take_end(&self) -> Option<u32> {
        self.end.lock().unwrap().take()
    }

    /// The blocking take: waits for a frame to complete or for `stop` to rise, then takes everything queued.
    /// No timeout: a completed frame is one edge and the stop is the other, signalled by [`RxShared::wake`].
    pub fn take_frames_wait(&self, stop: &std::sync::atomic::AtomicBool) -> Vec<Frame> {
        let guard = self.frames.lock().unwrap();
        let mut guard = self.cv.wait_while(guard, |q| q.is_empty() && !stop.load(std::sync::atomic::Ordering::Relaxed) && self.end.lock().unwrap().is_none()).unwrap();
        std::mem::take(&mut *guard)
    }

    /// The stop edge for a decoder parked in [`RxShared::take_frames_wait`]: the caller raises its stop flag first, then calls this.
    /// Taking the queue's lock between the flag and the signal is what makes it race-free: a waiter is either before its predicate check (it will see the flag) or parked (it gets the signal).
    pub fn wake(&self) {
        drop(self.frames.lock().unwrap());
        self.cv.notify_all();
    }

    pub fn info(&self) -> Option<Info> {
        self.info.lock().unwrap().clone()
    }

    pub fn rotation(&self) -> u8 {
        self.rotation.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Recv-worker side: one beam datagram, to every running receiver. Cheap when none is up (one mutex + an empty list).
pub fn deliver(bytes: &[u8]) {
    for (_, tx) in BEAM_SINKS.lock().unwrap().iter() {
        crate::log_err!(tx.send(bytes.to_vec()), "BEAM: handing a datagram to a receiver");
    }
}

/// A running beam receiver thread; dropping the handle stops it.
pub struct RxHandle {
    id: u64,
    pub shared: std::sync::Arc<RxShared>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for RxHandle {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        // Removing the sink drops the only sender, so the thread's blocking recv returns at once with the stop.
        BEAM_SINKS.lock().unwrap().retain(|(id, _)| *id != self.id);
        if let Some(t) = self.thread.take() {
            // A panicked thread's Err is the panic the hook already logged; the join is for the ordering.
            drop(t.join());
        }
    }
}

/// Start a beam receiver: installs its sink and runs its reassembly thread. `dir` is the direction the PEER sends in (the chain this end opens with).
pub fn start_rx(wave_secret: &[u8; 32], dir: Direction) -> RxHandle {
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let id = BEAM_SINK_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    BEAM_SINKS.lock().unwrap().push((id, tx));
    let shared = std::sync::Arc::new(RxShared { frames: Mutex::new(Vec::new()), cv: std::sync::Condvar::new(), info: Mutex::new(None), rotation: std::sync::atomic::AtomicU8::new(0), end: Mutex::new(None) });
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (stop2, shared2) = (stop.clone(), shared.clone());
    let mut brx = BeamRx::new(wave_secret, dir);
    let thread = std::thread::Builder::new()
        .name("beam-rx".into())
        .spawn(move || {
            while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
                // A blocking recv is the thread's only wait: datagrams are the edges, and the handle's drop removing the sink drops the only sender.
                match rx.recv() {
                    Ok(bytes) => {
                        if let Some(frame) = brx.push(&bytes) {
                            let mut q = shared2.frames.lock().unwrap();
                            if q.len() >= FRAMES_CAP {
                                q.remove(0);
                            }
                            q.push(frame);
                            shared2.cv.notify_one();
                        }
                        if let Some(info) = brx.take_info_change() {
                            *shared2.info.lock().unwrap() = Some(info);
                        }
                        if let Some(held) = brx.take_key_ask() {
                            note_key_ask(held);
                        }
                        if let Some(next) = brx.take_end() {
                            // Under the queue's lock, as a frame is: a decoder between its predicate and its park cannot miss it.
                            let q = shared2.frames.lock().unwrap();
                            *shared2.end.lock().unwrap() = Some(next);
                            drop(q);
                            shared2.cv.notify_one();
                        }
                        shared2.rotation.store(brx.rotation, std::sync::atomic::Ordering::Relaxed);
                    }
                    Err(mpsc::RecvError) => break,
                }
            }
            // A group link's receiver sees every other link's datagrams too, and refuses them: its bad-packet count is theirs, not loss.
            crate::logf!("BEAM: rx thread down — {} frames done, {} lost, {} refused packets", brx.frames_done, brx.frames_lost, brx.bad_packets);
        })
        .expect("beam-rx thread");
    RxHandle { id, shared, stop, thread: Some(thread) }
}

#[allow(dead_code)]
const _STEP_SANITY: () = assert!(PACKETS_PER_STEP > 0);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wave::keys::derive_wave_secret;

    fn secret() -> [u8; 32] {
        derive_wave_secret(&[9; 32], &[8; 16], &[7; 32], &[6; 32])
    }

    /// A sender that captures its datagrams instead of touching the socket: the seal path, bare.
    fn sealed_datagrams(tx: &mut BeamTx, frame_no: u32, gains: Gains, bytes: &[u8]) -> Vec<Vec<u8>> {
        let len = bytes.len() as u32;
        let head = data_head(frame_no, len, gains);
        let enc = raptorq::Encoder::new(bytes, oti(len));
        let source_n = (bytes.len() + SYMBOL_BYTES as usize - 1) / SYMBOL_BYTES as usize;
        let repair_n = (source_n + REPAIR_PER_SOURCE - 1) / REPAIR_PER_SOURCE;
        let mut out = Vec::new();
        for pkt in enc.get_encoded_packets(repair_n as u32) {
            let sym = pkt.serialize();
            let mut payload = Vec::with_capacity(DATA_HEAD + sym.len());
            payload.extend_from_slice(&head);
            payload.extend_from_slice(&sym);
            let seq = tx.seq;
            tx.seq += 1;
            tx.chain.advance_to(StepChain::step_for_seq(seq));
            out.push(packet::seal_beam(&tx.chain, seq, &payload).unwrap());
        }
        out
    }

    /// A group wave runs one receiver per link and hands every beam datagram to all of them: each opens only its own link's frames, and another link's datagrams never move its chain.
    #[test]
    fn each_link_receiver_opens_only_its_own_link() {
        let (a, b) = (secret(), derive_wave_secret(&[1; 32], &[2; 16], &[3; 32], &[4; 32]));
        let peer: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let (mut tx_a, mut tx_b) = (BeamTx::new(&a, Direction::OriginToAnswer, peer), BeamTx::new(&b, Direction::OriginToAnswer, peer));
        let (mut rx_a, mut rx_b) = (BeamRx::new(&a, Direction::OriginToAnswer), BeamRx::new(&b, Direction::OriginToAnswer));
        let frame: Vec<u8> = (0..3_000u32).map(|i| (i % 251) as u8).collect();
        // Link B's sender runs far ahead first, as a busy link would.
        for n in 0..300 {
            for d in sealed_datagrams(&mut tx_b, n, Gains::NONE, &frame) {
                assert!(rx_a.push(&d).is_none(), "A must refuse B's datagrams");
                rx_b.push(&d);
            }
        }
        assert_eq!(rx_b.frames_done, 300);
        // A's own frames still open, whatever B's datagrams asked A's chain to do.
        let mut got = 0;
        for d in sealed_datagrams(&mut tx_a, 0, Gains::NONE, &frame) {
            if rx_a.push(&d).is_some() {
                got += 1;
            }
        }
        assert_eq!(got, 1);
        assert_eq!(rx_a.frames_done, 1);
    }

    #[test]
    fn a_frame_survives_losing_its_repair_share() {
        let s = secret();
        let peer: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let mut tx = BeamTx::new(&s, Direction::OriginToAnswer, peer);
        let mut rx = BeamRx::new(&s, Direction::OriginToAnswer);
        // A 20 KB frame: 18 source symbols, 3 repair.
        let frame: Vec<u8> = (0..20_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let gains = Gains([5000, 4096, 4096, 7000]);
        let wire = sealed_datagrams(&mut tx, 42, gains, &frame);
        assert_eq!(wire.len(), 18 + 3);
        // Lose two source symbols; the repair covers them.
        let mut got = None;
        for (i, d) in wire.iter().enumerate() {
            if i == 3 || i == 11 {
                continue;
            }
            if let Some(f) = rx.push(d) {
                got = Some(f);
            }
        }
        let f = got.expect("the frame completes from source + repair");
        assert_eq!(f.frame_no, 42);
        assert_eq!(f.gains, gains);
        assert_eq!(f.bytes, frame);
        assert_eq!(rx.frames_done, 1);
        assert_eq!(rx.bad_packets, 0);
        // Late duplicates of a done frame are silently ignored.
        assert!(rx.push(&wire[0]).is_none());
    }

    #[test]
    fn a_frame_the_horizon_passes_is_counted_lost() {
        let s = secret();
        let peer: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let mut tx = BeamTx::new(&s, Direction::AnswerToOrigin, peer);
        let mut rx = BeamRx::new(&s, Direction::AnswerToOrigin);
        let small = vec![1u8; 500];
        // Frame 1 arrives with only half its symbols (two source, no repair reaches): stays open.
        let big: Vec<u8> = vec![2u8; 3000];
        let w1 = sealed_datagrams(&mut tx, 1, Gains::NONE, &big);
        assert!(rx.push(&w1[0]).is_none());
        assert_eq!(rx.open_frames(), 1);
        // Frames up to 1 + RX_HORIZON + 1 complete; the horizon passes frame 1.
        for n in 2..=(2 + RX_HORIZON) {
            let w = sealed_datagrams(&mut tx, n, Gains::NONE, &small);
            assert!(rx.push(&w[0]).is_some(), "a one-symbol frame completes on its first symbol");
        }
        assert_eq!(rx.open_frames(), 0);
        assert_eq!(rx.frames_lost, 1);
    }

    #[test]
    fn info_round_trips_and_changes_are_edges() {
        let s = secret();
        let peer: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let mut tx = BeamTx::new(&s, Direction::OriginToAnswer, peer);
        let mut rx = BeamRx::new(&s, Direction::OriginToAnswer);
        let info = Info { width: 640, height: 480, fps: 30, codec: Codec::H264, colour: b"vsf-characterization-bytes".to_vec() };
        let p = encode_info(&info);
        assert_eq!(decode_info(&p).unwrap(), info);
        tx.chain.advance_to(0);
        let wire = packet::seal_beam(&tx.chain, 0, &p).unwrap();
        assert!(rx.push(&wire).is_none());
        assert_eq!(rx.take_info_change(), Some(info.clone()));
        assert_eq!(rx.take_info_change(), None, "unchanged info is not an edge");
        let wire2 = packet::seal_beam(&tx.chain, 1, &p).unwrap();
        rx.push(&wire2);
        assert_eq!(rx.take_info_change(), None);
    }

    #[test]
    fn an_end_is_an_edge_taken_once_and_a_short_one_is_refused() {
        let s = secret();
        let peer: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let mut tx = BeamTx::new(&s, Direction::OriginToAnswer, peer);
        let mut rx = BeamRx::new(&s, Direction::OriginToAnswer);
        tx.chain.advance_to(0);
        let p = encode_end(267);
        assert_eq!(decode_end(&p), Some(267));
        let wire = packet::seal_beam(&tx.chain, 0, &p).unwrap();
        assert!(rx.push(&wire).is_none());
        assert_eq!(rx.take_end(), Some(267));
        assert_eq!(rx.take_end(), None, "an end is taken once");
        let short = packet::seal_beam(&tx.chain, 1, &[Kind::End as u8, 1, 2]).unwrap();
        let bad = rx.bad_packets;
        assert!(rx.push(&short).is_none());
        assert_eq!(rx.take_end(), None);
        assert_eq!(rx.bad_packets, bad + 1);
    }

    #[test]
    fn orientation_rides_its_own_packet() {
        let s = secret();
        let peer: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let mut tx = BeamTx::new(&s, Direction::OriginToAnswer, peer);
        let mut rx = BeamRx::new(&s, Direction::OriginToAnswer);
        tx.chain.advance_to(0);
        let wire = packet::seal_beam(&tx.chain, 0, &[Kind::Orient as u8, 3]).unwrap();
        assert!(rx.push(&wire).is_none());
        assert_eq!(rx.rotation, 3);
        assert_eq!(rx.bad_packets, 0);
    }

    /// A receiver's ask rides its own direction of the link and the sender's receiver hands it on; a malformed one is a bad packet, never an ask.
    #[test]
    fn a_key_ask_rides_the_receivers_direction() {
        let s = secret();
        let peer: SocketAddr = "127.0.0.1:1".parse().unwrap();
        // The asker (the answering side) seals in its own direction; the sender opens with the asker's.
        let mut asker = BeamTx::new(&s, Direction::AnswerToOrigin, peer);
        let mut sender_rx = BeamRx::new(&s, Direction::AnswerToOrigin);
        asker.chain.advance_to(0);
        let wire = packet::seal_beam(&asker.chain, 0, &encode_key_ask(0x0102_0304)).unwrap();
        assert!(sender_rx.push(&wire).is_none());
        assert_eq!(sender_rx.take_key_ask(), Some(0x0102_0304));
        assert_eq!(sender_rx.take_key_ask(), None, "an ask is handed on once");
        let short = packet::seal_beam(&asker.chain, 1, &[Kind::KeyAsk as u8, 1, 2]).unwrap();
        assert!(sender_rx.push(&short).is_none());
        assert_eq!((sender_rx.take_key_ask(), sender_rx.bad_packets), (None, 1));
    }

    /// Several asks landing together cost ONE starting picture; an ask made before the last answer could arrive is already answered; one made after it (that answer lost) is owed again.
    #[test]
    fn asks_coalesce_into_one_answer() {
        let mut k = KeyAsks::new();
        assert!(!k.take(), "nothing is owed until someone asks");
        // Three receivers ask before the sender's next frame: one answer.
        k.ask(40);
        k.ask(41);
        k.ask(39);
        assert!(k.take());
        assert!(!k.take(), "taken once, owed no more");
        k.answered(45);
        // Asks still in flight from before frame 45 reached them: already answered.
        k.ask(42);
        k.ask(44);
        assert!(!k.take());
        // An asker that holds frame 45 or later and still cannot decode lost that answer: owed again.
        k.ask(47);
        assert!(k.take());
        // A link added mid-beam is owed one whatever it holds.
        k.ask_now();
        assert!(k.take());
        // Answering clears an ask the same frame already satisfied.
        k.ask(50);
        k.answered(51);
        assert!(!k.take());
        // Frame numbers wrap: an ask just past the wrap is after an answer just before it.
        k.answered(u32::MAX - 1);
        k.ask(2);
        assert!(k.take());
        k.ask(u32::MAX - 3);
        assert!(!k.take());
    }

    #[test]
    fn the_wrong_direction_and_the_audio_key_both_fail() {
        let s = secret();
        let peer: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let mut tx = BeamTx::new(&s, Direction::OriginToAnswer, peer);
        let w = sealed_datagrams(&mut tx, 1, Gains::NONE, &[3u8; 100]);
        let mut wrong = BeamRx::new(&s, Direction::AnswerToOrigin);
        assert!(wrong.push(&w[0]).is_none());
        assert_eq!(wrong.bad_packets, 1);
        // The audio chain of the same direction must not open a beam datagram either (domain-separated secret).
        let mut audio = StepChain::new(&s, Direction::OriginToAnswer);
        let (h, sealed) = packet::parse_header(&w[0]).unwrap();
        assert!(h.beam);
        assert!(packet::open(&mut audio, &h, sealed).is_none());
    }
}
