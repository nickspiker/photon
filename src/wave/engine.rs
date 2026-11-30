//! The media engine (docs/waves.md) — one thread per wave: mic frames (5ms CELT, the 2026-09-08 latency flag day) → Opus → RaptorQ window → sealed packets out; packets in → window decode → Opus → speaker.
//!
//! Shape choices, and why:
//! - **Opus RESTRICTED_LOWDELAY (CELT), CBR, on a channel-aware ladder.** No SILK prediction, no in-band FEC, 2.5ms lookahead — loss repair belongs to the fountain code, not psychoacoustic guesswork. Within a rung the wire is constant-size CBR (traffic-shape privacy); the rung climbs/drops only on channel evidence (see the TIER_RATES block).
//! - **RaptorQ over a tier-sized window (8×5ms at the floor, down to 2×5ms at the top rungs), one datagram per window.** Frames length-prefix into that rung's fixed slots; the sealed payload is [ctrl][source(N)][repair(N−1)] — the repair PIGGYBACKS on the next window's datagram, so the two copies ride 10-40ms apart (burst-loss immunity), and seq IS the window id. The ctrl byte names both rungs; steady-state latency is untouched (only loss RECOVERY waits one window).
//! - **No PLC.** A window that can't decode is silence (the playback queue runs dry and renders zeros) — never synthesized guesswork.
//! - **The peer's address FOLLOWS its authenticated packets**: a media packet that opens under the wave key re-points our TX at its source address. NAT rebinds and (later) device handoff work without any signaling — the AEAD is the authorization.
//! - Teardown zeroizes both step chains ([`keys::StepChain`] Drop) — the wave becomes undecryptable everywhere, forever.

use super::keys::{Direction, StepChain};
use super::packet;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// 5ms @ 48kHz mono — must match platform::audio::FRAME_SAMPLES.
const FRAME_SAMPLES: usize = crate::platform::audio::FRAME_SAMPLES;
// Frames per window is PER-RUNG, in 5ms frames (flag day 2026-09-08, Nick: "batching nuke"): 8 at the floor (the same 40ms batching where bandwidth is scarcest), 4 at 32k (20ms), 2 at the top rungs — 10ms windows, one datagram per 10ms = double the old packet rate, and the jitter floor rides down with it. Packets per window stays invariantly 2, so the seq derivations hold at every rung.
const TIER_FRAMES: [usize; 5] = [8, 4, 2, 2, 1];
// Repair symbols per window — with the symbol spanning the WHOLE window (see `oti`), 1 repair = 2 packets per window and the window survives EITHER packet lost. This beats the old 3-source+2-repair spread on both axes: fewer bytes (2 packets not 5) AND better loss odds (window dies only when BOTH packets drop, p² vs the old ≥3-of-5 tail).
const REPAIR_PACKETS: u32 = 1;
/// Unmuted captured frames that must all measure zero before the mic is called silent: 3 s at the 5 ms cadence.
pub const MIC_SILENT_FRAMES: u32 = 600;

// CHANNEL-AWARE CBR LADDER (Nick's ruling 2026-08-19, flag day #2): four rungs 16k → 128k, every wave starts at rung 0 and climbs on evidence — TCP-slow-start for voice.
// The rate is CHANNEL-driven, never content-driven: within a rung everything is constant-size CBR (the VBR phoneme side channel stays closed), and a rung switch only tells an observer what the network already shows them.
// Slots and windows are TIER-SIZED so low rungs are genuinely cheap on the wire — a fixed max-size slot would pad 16k out to 128k's cost (the padding trap).
// The ctrl byte names each symbol's rung (a switch between windows makes the bundle's two symbols different sizes — length alone went ambiguous when the repair started piggybacking); a mid-wave switch decodes seamlessly.
// Dynamics are AIMD on edges, not timers: CLIMB_CLEAN_WINDOWS completed windows → one rung up; a lost window → DROP_RUNGS_ON_LOSS down.
// Climb evidence is RECEIVE-side cleanliness — a proxy for the channel both ways until a wave_stats feedback frame exists (deferred in docs/waves.md); comment here so nobody mistakes it for measured TX loss.
// Opus bandwidth follows bitrate automatically (NB at 16k thru fullband at 128k), so this ladder IS the 8kHz→48kHz ramp with the PCM interface pinned at 48k.
// FLAG-DAY: pre-ladder builds cannot parse this wire at all; the whole fleet updates together.
pub const TIER_RATES: [i32; 5] = [16_000, 32_000, 64_000, 128_000, 768_000];
/// The rungs' names for the wave panel (Nick 2026-09-11: "spaceball themed names for the quality rungs"): Spaceballs' speeds, bottom to top, the top rung already being plaid.
pub const TIER_NAMES: [&str; 5] = ["sublight", "light speed", "ridiculous speed", "ludicrous speed", "plaid"];

/// A rung's name; anything off the ladder reads as the floor.
pub fn tier_name(tier: usize) -> &'static str {
    // WHY/PROOF: the far avatar's rung is the PEER's tier byte off the wire — a value past the ladder would index past the names.
    TIER_NAMES.get(tier).copied().unwrap_or(TIER_NAMES[0])
}
// PLAID (Nick 2026-09-10, "stupid plaid mode"): the top rung is RAW 48 kHz mono 16-bit PCM — no codec at all, one 5 ms frame per datagram, no repair symbol. A lost datagram is skipped outright (a 5 ms hole, played as its own silence — never faded, never synthesized) so the jitter buffer stays hot instead of paying standing latency for everyone. Reached only on a LAN-class direct path (EngineParams::plaid_allowed) after a full second of clean 10 ms windows; left only when losses run past a rate, not on a lone pair. What it buys is the codec's lookahead and CPU, not fidelity — 128 kbps CELT is already transparent for speech.
const RAW_TIER: usize = 4;
const RAW_FRAME_BYTES: usize = FRAME_SAMPLES * 2;
/// Clean 10 ms windows in a row that earn the plaid rung (1 s at the 128 kbps rung's cadence).
const PLAID_CLIMB_CLEAN_WINDOWS: u32 = 100;
/// Lost windows inside LOSS_WINDOW that push a plaid wave back to 128 kbps: 20 of ~400 = a 5 % loss rate. Below that the crispies are the price of the hot buffer.
const PLAID_LOSSES_TO_DROP: usize = 20;
// PLAID IS A LAN RUNG (Nick 2026-10-01, "no plaid on WAN, no reason"): the raw rung is offered only on a LAN-class direct path. The off-LAN "plaid on headroom" probation of 2026-09-14 is gone with its strikes — the Jeff/Nick waves of 2026-10-01 climbed to raw PCM on two Verizon uplinks within seven seconds of every wave, got demoted, climbed again, and five to eight percent of every 5 ms frame arrived too late to play: the fishtank.
// LOSS-RATE JITTER LOOP (Nick 2026-09-10: "we just always assume packet loss and we PID loop it to keep packet loss under 1/256 and fill in the rest"): a late window is a lost window, never waited for; a 256-slot ring (u8 index, ~1.3-2.5 s — an Earth round trip is under half a second) records lost/played per window slot (an underrun since the last window counts as lost too); the loop drives the jitter TARGET so the loss rate sits at LOSS_SETPOINT. Error in STOPS (log2 of measured over setpoint, floored at −4 stops for a clean window), P + a slow I, no D (loss is too noisy for it). A hole plays as its own silence at its own instant (named playout, 2026-09-25) — never faded, never synthesized.
const LOSS_RING: usize = 256;
const LOSS_SETPOINT: f32 = 1.0 / 512.0; // 2026-09-15: the loop HELD the 1/256 setpoint exactly — 50 five-millisecond gaps a minute at plaid, every one audible; "under 1/256" wants the setpoint below the ceiling
const LOSS_KP: f32 = 1.0; // frames per stop of error, immediately
const LOSS_KI: f32 = 0.01; // frames per stop per window, accumulated
const JITTER_TARGET_CAP: usize = 24;
/// Every bundle carries a 10-byte LINK TAIL: [our send stamp µs u32][echo of the peer's newest stamp u32][µs we held it u16, saturating] — an RTT measured on every packet, no separate probe, on OUR clock only (no offset). MICROSECONDS since 2026-09-28 (were ms: the truncation alone cost up to 2-3 ms on a 5 ms LAN path); the stamp wraps every 71 min, which modular subtraction absorbs. Arrival is the recv worker's instant (MediaIn), not the engine thread's.
const LINK_TAIL: usize = 10;
/// L's window, in RECEIVED windows (a count, never a time): the floor and the 1-in-this-many point are taken over the last this-many arrivals — Nick's 1-in-256.
const L_WINDOW: usize = 256;
/// The window's SPAN in frames (5 ms each), whatever the rung: 1024 frames is five seconds at every rate. At 256 WINDOWS the span was 1.3 s on plaid (one frame per window) and every Wi-Fi spike sailed thru L in a second — the sawtooth l then walked, audibly (2026-10-03). The 1-in-256 allowance stays per arrival.
const L_WINDOW_FRAMES: usize = 1024;

/// L before the repair slack, from the recent arrival ages in ARRIVAL order (docs/lock.md §7.1 as amended): the 1-in-L_WINDOW point of the arrival EVENTS — with a full window, the single slowest event may sit above L (Nick's 1-in-256 loss rule), with fewer none may.
/// A BURST COUNTS ONCE (Nick 2026-09-29): a queue spike delays a run of consecutive windows together, and the queue releases them back to back, each a little younger than the one before — a falling run of ages. The 1-in-256 rule assumed independent arrivals, so one spike spent the whole allowance and L rose to cover the rest of the same burst (a 134 ms jitter margin on an 81 ms WAN). An event starts wherever the age RISES over the previous arrival; the falling run behind it is the same event, and its first (oldest) arrival stands for it. No threshold, no constant — only the order of the arrivals.
/// NO CUTOFF (2026-09-28): 2 × floor doubled the clock offset, and floor + the round trip was blind to the SENDER's capture jitter. Every age shifts by the offset, so L shifts by exactly it and nothing else.
fn target_latency(ages: &std::collections::VecDeque<i64>) -> i64 {
    let mut events: Vec<i64> = Vec::with_capacity(ages.len());
    let mut prev: Option<i64> = None;
    for &a in ages {
        if prev.map_or(true, |p| a > p) {
            events.push(a);
        }
        prev = Some(a);
    }
    events.sort_unstable_by(|a, b| b.cmp(a));
    // With a full window of arrivals, one event is allowed above L; with fewer, none is.
    let allowed_above = ages.len() / L_WINDOW;
    events.get(allowed_above).or(events.last()).copied().unwrap_or(0)
}
// PEER LOSS IN THE TAIL (Nick 2026-09-14, "go for both"): the 11th byte is MY windows-lost count over the last second — the one signal the SENDER needs, because a sender's tier affects what the PEER receives, and until today every tier decision keyed on the local receive side (the cellular wave: Emma's clean rx held her plaid at 768 kbps while Nick lost 500 windows per 10 s, and Nick's drowning rx flapped his innocent tx 11-up/8-down). A 10-byte tail (v96 and earlier) still parses — the byte is simply absent and the old local-loss governance carries.
const LINK_TAIL_V2: usize = 11;
/// THE LATENCY TAIL (Nick 2026-09-28, "show our and their latency below the avatar"): once a second the tail grows by a u16 — OUR playout latency l in whole ms — so the peer can show how late its voice plays for us. Only one packet a second carries it: an older peer, whose parser accepts only 10/11-byte tails, drops that one packet and its repair copy covers it.
const LINK_TAIL_V3: usize = 13;
// DELAY-GRADIENT GOVERNANCE (Nick 2026-09-14: "if it's 20,22,24,26,28,31 then I know I'm over" — exactly LEDBAT/BBR's observation, made quantitative): a queue growing at slope s seconds-per-second means send rate R exceeds capacity C with s = (R−C)/C, so C = R/(1+s). The RTT is min-filtered per 100 ms bucket (cellular grant jitter is spike noise; the min is immune), the slope is the endpoints' gradient over ~1 s of buckets, and a drop jumps DIRECTLY to the rung under 0.85·C — one right-sized step instead of a staircase, and it fires while the queue is still BUILDING, seconds before the ema-over-floor check or any loss.
/// Slope above this (ms of RTT growth per second) convicts a building queue and computes the drop.
const SLOPE_DROP_MS_PER_SEC: f32 = 50.0;
/// Climbs need the slope calmer than this.
const SLOPE_CLIMB_MS_PER_SEC: f32 = 10.0;
/// Safety margin under the computed capacity.
const SLOPE_CAPACITY_MARGIN: f32 = 0.85;
/// LOSS IS ONLY CONGESTION WHEN DELAY AGREES (field 2026-09-14 18:08, the sawtooth wave: the peer reported 2-10 lost EVERY second at every tier from 32 to 128 — the same loss rate regardless of rate, with the RTT flat at 55 ms — pure radio fades, not a queue; the loss-driven drops sawtoothed both ladders for 76 s and changed nothing about the loss). A peer-loss drop needs a corroborating queue: the ema over the floor, or a positive slope. Loss past this per second is catastrophic and drops regardless.
const PEER_LOSS_CATASTROPHIC: u32 = 20;
/// The corroborating-queue threshold for a loss drop: ema this far over the floor says the loss is congestion's.
const LOSS_BLOAT_CORROBORATION_MS: f32 = 100.0;
// RECORDING FILLS (Nick 2026-09-10: "get the missing pieces the other party has… fill in as we go and only lose a second or so"): what one side lost is exactly what the other side SENT and spooled, so every window this side declares lost is asked back over a FILL datagram (packet.rs FILL_MAGIC, its own chain), and the peer serves it straight off its spool by window seq. Fills go to the RECORDING only (FILL_FLAG records slotted by seq at transcode) — the live ear already heard the hole. After hangup both engines DRAIN: audio off, the wanted list (declared losses + the tail up to the peer's final window) asked in bulk, each side exits when both are satisfied or the drain deadline passes.
/// Window seqs asked per fill datagram.
const FILL_REQ_PER_PACKET: usize = 8;
/// Bytes of served windows per fill datagram (one plaid window is ~500 B; a floor-rung window ~110 B).
const FILL_PACKET_BUDGET: usize = 1100;
/// Live re-request cadence: a wanted window is asked again this often until it lands or is nacked (an RTT and change on any real link).
const FILL_REQ_LIVE: std::time::Duration = std::time::Duration::from_millis(40);
/// Live fills beyond this round trip serve only the recording (the jitter cap is 120 ms — a fill that lands a second late plays nothing), and on a starved link they are the load that finishes it off: the 22:07 Kalispell wave (2026-09-16) ran a 1.26 s round trip at a measured 25 kbps capacity and asked 7,682 fills for 280 lost windows; the fills served back outweighed the 16 kbps stream itself. Past the horizon the wanted set still accumulates and the DRAIN asks for everything at hangup, so the kept wave stays whole.
const FILL_LIVE_HORIZON_MS: f32 = 600.0;
/// Drain re-request cadence.
const FILL_REQ_DRAIN: std::time::Duration = std::time::Duration::from_millis(8);
/// Drain heartbeat: flags + our final window count go out at least this often so the peer's tail list closes.
const FILL_HEARTBEAT: std::time::Duration = std::time::Duration::from_millis(40);
/// The post-hangup drain deadline — a peer that vanished (the wave died with the link) must not hold the recording open; what landed by now is the recording.
const DRAIN_MAX: std::time::Duration = std::time::Duration::from_millis(2500);
/// The wanted set's cap: a link losing more than this many windows is not one a drain can mend.
const FILL_WANTED_CAP: usize = 4096;
/// Fill-plane wire byte for "I do not have that window" (never a rung).
const FILL_NACK: u8 = 0xFF;
/// Sent-frame index cap (seq, slot, tier, spool position) — ~90 min of plaid, half a day at the floor rung; older windows can no longer be served.
const TX_INDEX_CAP: usize = 1 << 20;
/// Max encoded bytes per 5ms frame at each rung: hard CBR emits exactly rate/1600 bytes, +2 headroom — sized so every rung's WINDOW is a multiple of 8, which makes the RaptorQ symbol exactly the window (its alignment rounds max_packet_size down to a multiple of 8; an unaligned window would split into two padded symbols and re-grow the wire).
const TIER_MAX_ENC: [usize; 5] = [12, 22, 42, 82, 486];
/// Completed-window streak that earns one rung up (~0.25s at 10ms windows, ~1s at the floor's 40ms) — the fast first climb keeps the POTS-ish floor a blink on a clean link.
const CLIMB_CLEAN_WINDOWS: u32 = 25;
/// LADDER HYSTERESIS (field 2026-09-09, the Emma+Nick LAN wave: 27 ups / 13 downs in 53s — a burst of paired losses dropped two rungs per lost window and 25 clean windows climbed back in a quarter second at the top rungs, so the rate flapped 16↔64 kbps every 300ms for five seconds). Three edges-not-timers rules on top of AIMD: a climb needs CLIMB_HOLD since the last change as well as the clean streak (so the streak means the same at every rung); a drop needs LOSSES_TO_DROP lost windows inside LOSS_WINDOW (one lost pair on an otherwise clean channel is not a congestion signal); and no climb for DROP_HOLD after a drop.
const CLIMB_HOLD: std::time::Duration = std::time::Duration::from_millis(1000);
const LOSS_WINDOW: std::time::Duration = std::time::Duration::from_millis(2000);
/// How long the path TX is aimed at must go without a packet before TX follows the peer's packets to another address (the follow rule in the RX loop).
const FOLLOW_AFTER_QUIET: std::time::Duration = std::time::Duration::from_millis(1 << 10);
const LOSSES_TO_DROP: usize = 2;
const DROP_HOLD: std::time::Duration = std::time::Duration::from_millis(2000);
/// Rungs dropped on a lost window.
const DROP_RUNGS_ON_LOSS: usize = 1; // 2026-09-09: was 2 — on a 5ms-RTT LAN the losses are the radio's bursts, not congestion, and the top rung is the MORE burst-robust one (10ms per datagram); the drop is a nudge now, the diversity below is the fix

/// Slot per encoded frame at a rung: 2-byte length prefix + that rung's max payload.
const fn tier_slot(tier: usize) -> usize {
    2 + TIER_MAX_ENC[tier]
}

/// FEC window bytes at a rung.
const fn tier_window_bytes(tier: usize) -> usize {
    TIER_FRAMES[tier] * tier_slot(tier)
}

// THE MIC IS UNTOUCHED (Nick 2026-09-13: "mic needs untouched before it hits the wire, filtering is always done on the speaker side which is only temporary… if the mic level gets hot, drop the speaker volume right before it gets played, do not keep record of post filtered values"). No AGC, no canceller, no duck on the TX path: the captured frame is what the wire carries, so the wire copy IS the good copy of every party and a kept wave needs only its missed windows filled. The echo control is the SPEAKER duck in platform::audio (`SPEAKER_DUCK_MIC_FULL`): the render frame is scaled by the mic level of the moment, right before the DAC, and nothing records it. The PID level loop, the chirp-seeded NLMS subtract and the linear mic duck that lived here until this day are in the history.
// NO OUTPUT PAD ON THE WAVE (2026-09-13 19:53 wave, Brittany: "quiet even at max volume" — her normalizer rode its gain to the 16× clamp against Nick's 147-mean mic, and the 4-stop pad composed into the same stage capped the EFFECTIVE lift at 16/16 = 1.0: her rx(play) tallied 148, bit-for-bit his raw level). The pad predates the normalizer (raw full-scale plaid ran the loudspeaker hot, 2026-09-03); now the RX_TARGET_LEVEL IS the output level control (~−18 dBFS mean), the rocker governs the rest, and padding the normalizer's output four stops only threw away the headroom it exists to provide. The ringback keeps its own pad (it is a full-scale clip, not a normalized stream — super::OUTPUT_PAD_STOPS lives on for it).
// THE LEVEL PLAN (Nick 2026-09-13 night: "keep the levels fixed if the mic is calibrated and let the user listening do the volume adjustment with the rocker… calibrated mic level goes on the wire and in the archive"). Bell ran the telephone network exactly this way — every link at a defined level, the earpiece knob the only variable — and calibrated capture brings it back: the Unprocessed preset is CDD-calibrated (94 dB SPL ≡ ~520 RMS), so the mic's number MEANS an SPL. TX applies ONE fixed makeup constant (a recording level — deterministic, invertible, not an AGC) and the cubic rail shaper (qgain::cubic_rail: slope 3/2 at the origin, folded in below; slope 0 at the rails; 3rd-order-only distortion; exactly invertible), and that shaped calibrated signal IS the wire and the archive. RX applies NOTHING adaptive: decode → speaker duck → DAC, the rocker is the only adjustment, per wave, thru the OS voice stream. A quiet talker is quiet, like standing next to them. The RX normalizer (one afternoon of life, three field waves) is deleted, not demoted — its whole job was unknown mic levels, and the plan makes them known.
/// The wire's voiced-speech mean |sample| — the plan level. 2048 ≈ −22 dBFS RMS with speech's 12-15 dB crest factor putting peaks near −8 dBFS: the rail is rarely touched and the rocker has headroom both ways (4096 until 2026-09-14 — "pretty hot": peaks at full scale on every syllable, the rail working constantly). Bell's plan ran speech near −20 dBm0; this is that. The shaper's origin slope is 3/2, so the pre-shaper target is ×⅔ of this.
const TX_WIRE_TARGET: i64 = 2048;
/// The most makeup a wave may OPEN with, before its own re-aim; the re-aim's 16x budget is unchanged.
const TX_MAKEUP_OPENING_CAP: i64 = 8;

/// THE HOT-MIC GUARD's decision (Nick 2026-10-29): given this second's raw mean (q8, 16-bit units × 256) and the current makeup (Q32), the makeup to drop to — when that raw level would put more than twice the target on the wire — or None to leave it.
/// The drop lands the second on target and never goes below 1:1: the guard takes boost away from a hot mic, it never attenuates one. q8 × Q32 is Q40 against the 16-bit wire; raw < 2^23 and makeup ≤ 64× (2^38) keep the product under 2^61.
fn hot_mic_makeup(raw_q8: i64, makeup_q32: i64) -> Option<i64> {
    let wire = (raw_q8 * makeup_q32) >> 40;
    if wire <= TX_WIRE_TARGET << 1 || makeup_q32 <= crate::wave::qgain::UNITY {
        return None;
    }
    // Past twice the target the fit TARGET<<40 / raw_q8 is under half the current makeup, so it is always a drop.
    // A mic that reaches the target on its own (raw ≥ target at 1:1) falls to 1:1 instead of the fit.
    // WHY: there the fit is a gain under 1:1, and a makeup under 1:1 attenuates the mic, which THE MIC IS UNTOUCHED (above) forbids: the wire carries the calibrated capture, lifted or as is.
    // PROOF: raw_q8 ≥ TARGET<<8 ⇔ TARGET<<40 / raw_q8 ≤ UNITY (Q40 over Q8 is Q32), and this is the only path that value could take into tx_makeup_q32.
    // It guards no memory; it is the level plan's rule written as a decision (Nick 2026-10-29: "down to 1:1").
    if raw_q8 >= TX_WIRE_TARGET << 8 {
        Some(crate::wave::qgain::UNITY)
    } else {
        Some((TX_WIRE_TARGET << 40) / raw_q8)
    }
}
/// Calibrated Unprocessed voiced speech measured on the field phones (Nick 75, Esme 82 — conversation sits ~15 dB under the 94 dB SPL reference).
const TX_CAL_VOICED: i64 = 78;
/// The CDD reference: Unprocessed puts 94 dB SPL at ~520 RMS ≈ −36 dBFS; TX_CAL_VOICED (78) is conversation at that reference. A reported per-mic sensitivity S shifts it: voiced_est = 78 · 10^((S+36)/20).
const CDD_REF_SENS_DBFS: f32 = -36.0;

pub struct EngineParams {
    pub secret: [u8; 32],
    pub we_are_origin: bool,
    pub peer_addr: SocketAddr,
    /// Recording spool (key, path) — recording by default; None only when the spool couldn't be minted (disk trouble; the wave proceeds unrecorded, logged).
    pub spool: Option<([u8; 32], std::path::PathBuf)>,
    /// The stored calibration for the route/mic this wave starts on — read on the UI thread (the engine can't touch settings). None = uncalibrated: reactive duck + PID until the in-wave learner reaches Usable and arms the predictive path itself.
    pub cal: Option<CalSnapshot>,
    /// The peer sits on a LAN-class direct path — the ladder may climb past 128 kbps to the raw PCM plaid rung.
    pub plaid_allowed: bool,
    /// Our own global IPv6 /64s (interfaces + reflexive), so a re-point judges LAN-class by the SAME rule the start did ([`lan_class`]).
    pub lan_prefixes: Vec<[u16; 4]>,
    /// The far slot this engine captures from and plays into (platform::audio PARTIES): 0 for a 1:1 wave, a claimed slot for a group link.
    pub slot: usize,
    /// A GROUP LINK (docs/group-waves.md): the audio session belongs to the group wave, not this engine, and only the lead link does the session-wide work. `None` = a 1:1 wave, which owns the session and is its own lead.
    pub group: Option<GroupLink>,
}

/// LAN-CLASS FOR PLAID, ONE RULE for the wave's start and every media re-point (2026-11-01, Nick and Emma's jerky beam: the start counted a global v6 on our own /64 as LAN, the re-point did not, so one side dropped raw PCM and the other kept 768 kbps on a crowded link): private or link-local v4 (mapped or not), link-local or unique-local v6, or a global v6 sharing a /64 with one of ours — one router's prefix, the same room.
pub fn lan_class(a: SocketAddr, our_v6_64s: &[[u16; 4]]) -> bool {
    match a.ip().to_canonical() {
        std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            (s[0] & 0xffc0) == 0xfe80 || (s[0] & 0xfe00) == 0xfc00 || our_v6_64s.iter().any(|p| p[..] == s[..4])
        }
    }
}

/// What a group link's engine needs beyond a 1:1 wave's.
pub struct GroupLink {
    /// This link does the session-wide work (the connect sweep, the speaker duck, the route watch, the live field's TX side, the stall watchdog, the wave panel's readouts, the calibration post); the group hands it on when the lead link ends.
    pub lead: Arc<AtomicBool>,
    /// The generation the group claimed this engine's far slot under: the engine releases the slot at teardown only while it still holds it.
    pub slot_gen: u64,
    /// The group's one encode: the lead link publishes every frame into it, and every link sends from it.
    pub tx: Arc<GroupTx>,
}

/// ONE ENCODE FOR THE GROUP (docs/group-media-scale.md, step 1b): a device in a wave with N others ran N microphones' worth of level plan and encoder, one per link; now the lead link encodes once and every link seals and sends the same frames.
/// The encoder runs at the lowest rung any link's ladder wants, so the worst path sets everyone's quality (each link's repair and loss loop stay its own); a link on a plaid path sends the frame's samples bare.
pub struct GroupTx {
    inner: std::sync::Mutex<GroupTxInner>,
}

struct GroupTxInner {
    /// The newest published frames: (count, grid name, the rung it was encoded at, the wire frame's samples, its encoded bytes).
    frames: std::collections::VecDeque<(u64, i64, usize, Vec<i16>, Vec<u8>)>,
    /// Frames ever published — a link's cursor counts against it.
    published: u64,
    /// Each live link's wanted rung, by its far slot.
    wants: Vec<(usize, usize)>,
}

/// Frames a lagging link can still catch up on: 64 × 5 ms, past any engine loop pass.
const GROUP_TX_FRAMES: usize = 1 << 6;

impl GroupTx {
    pub fn new() -> Self {
        GroupTx { inner: std::sync::Mutex::new(GroupTxInner { frames: std::collections::VecDeque::new(), published: 0, wants: Vec::new() }) }
    }

    fn publish(&self, k0: i64, tier: usize, pcm: Vec<i16>, enc: Vec<u8>) {
        let mut g = self.inner.lock().unwrap();
        if g.frames.len() >= GROUP_TX_FRAMES {
            g.frames.pop_front();
        }
        let n = g.published;
        g.frames.push_back((n, k0, tier, pcm, enc));
        g.published += 1;
    }

    /// Every frame published since `cursor` (a link too slow to keep up skips the ones already gone), and the cursor moved past them.
    fn since(&self, cursor: &mut u64) -> Vec<(i64, usize, Vec<i16>, Vec<u8>)> {
        let g = self.inner.lock().unwrap();
        let out = g.frames.iter().filter(|f| f.0 >= *cursor).map(|f| (f.1, f.2, f.3.clone(), f.4.clone())).collect();
        *cursor = g.published;
        out
    }

    /// Where a new link starts: the next frame published.
    fn cursor_now(&self) -> u64 {
        self.inner.lock().unwrap().published
    }

    fn want(&self, far: usize, tier: usize) {
        let mut g = self.inner.lock().unwrap();
        match g.wants.iter_mut().find(|w| w.0 == far) {
            Some(w) => w.1 = tier,
            None => g.wants.push((far, tier)),
        }
    }

    fn drop_want(&self, far: usize) {
        self.inner.lock().unwrap().wants.retain(|w| w.0 != far);
    }

    /// The encoder's rung: the lowest any link wants, plaid read as the top coded rung (a plaid link sends samples, not the encoder's bytes).
    fn rung(&self) -> usize {
        self.inner.lock().unwrap().wants.iter().map(|w| w.1.min(RAW_TIER - 1)).min().unwrap_or(0)
    }
}

/// The stored voice profile for this mic: `voiced` sets the fixed TX makeup for the whole wave, `floor` seeds it when no voiced level exists yet.
#[derive(Debug, Clone, Copy)]
pub struct CalSnapshot {
    /// This mic's measured raw voiced mean |sample| (blended across waves, fleet-synced per device+input) — the makeup's denominator. None until the first wave measures it.
    pub voiced: Option<f32>,
    /// This mic's measured quiet (fractional coarse units since 2026-09-15 — the fine floor): the seed's second rung when no voiced profile exists, ranked ABOVE the vendor sensitivity (Nick: "normalize on quiet" — the quiet is measured on this device, the vendor number is marketing). None until a wave measures it; a talkless wave still posts one.
    pub floor: Option<f32>,
}

/// Handle held by the UI's ActiveWave. Dropping it does NOT stop the engine — call `stop()` (teardown is an explicit edge).
pub struct EngineHandle {
    stop: Arc<AtomicBool>,
    pub muted: Arc<AtomicBool>,
    /// The engine thread — the keep transcode joins it first, because the post-hangup fill drain is still writing the spool after `stop()`.
    thread: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl EngineHandle {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Hand the engine thread's join handle to whoever must wait for the spool to go quiet (end_wave → the keep).
    pub fn take_thread(&self) -> Option<std::thread::JoinHandle<()>> {
        self.thread.lock().ok().and_then(|mut t| t.take())
    }
}

/// The FEC geometry at a rung — both ends derive it from the sealed payload's length, so it needs no negotiation. The symbol IS the window (max_packet_size = window, and windows are 8-aligned so raptorq's alignment rounding changes nothing): one source symbol, zero pad bytes — the MTU-padding trap (140-byte symbols carrying 26 real bytes at the floor) is dead.
fn oti(tier: usize) -> raptorq::ObjectTransmissionInformation {
    raptorq::ObjectTransmissionInformation::with_defaults(
        tier_window_bytes(tier) as u64,
        tier_window_bytes(tier) as u16,
    )
}

pub fn start(params: EngineParams) -> EngineHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let muted = Arc::new(AtomicBool::new(false));
    let handle = EngineHandle {
        stop: stop.clone(),
        muted: muted.clone(),
        thread: std::sync::Mutex::new(None),
    };
    let (sink_tx, sink_rx) = std::sync::mpsc::channel::<super::MediaIn>();
    let sink_gen = super::install_media_sink(sink_tx);
    if params.peer_addr != crate::network::status::RELAY_ADDR {
        super::set_media_sink_peer(sink_gen, params.peer_addr);
    }
    super::set_slot_tx_addr(params.slot, Some(params.peer_addr));
    // A group link's session is the group wave's: it opened it before the first link, and closes it after the last.
    if params.group.is_none() {
        // CLAIM the session (start_owned): against a live ringback session this is the click-free handover, and the ringback's own late stop becomes a no-op because the generation moved on.
        // A wave with no audio session sends nothing and plays nothing — say so, loudly, instead of running silent (field 2026-09-29: 0 pkts out for 30 s with no line naming why).
        if crate::platform::audio::start_owned().is_none() {
            crate::log("WAVE: audio session did NOT open — this wave has no microphone and no speaker (see the AUDIO line above)");
        }
        // The far channel plays BY NAME against true time from here (platform/audio.rs NAMED PLAYOUT) — after start_owned, whose queue hygiene resets it.
        crate::platform::audio::set_named_playout(true);
    }
    let release = params.group.as_ref().map(|g| (params.slot, g.slot_gen));
    match std::thread::Builder::new()
        .name("wave-engine".into())
        .spawn(move || {
            // THE RANK: a voice is live on this device for exactly as long as this thread runs, and bulk transfers give way for that long (network::rank).
            let _rank = crate::network::rank::realtime_begin();
            // ferros: the microphones are held for exactly as long, so the mic bead is lit only while a voice is live (platform::audio::ferros).
            #[cfg(target_os = "ferros")]
            let _mic = crate::platform::audio::mic_hold();
            // Android: the engine thread runs the 5ms capture→send cadence; at default priority both phones in the 2026-09-09 LAN wave produced 194 of 200 frames a second (the receiver underruns, the jitter target ratchets). URGENT_AUDIO's nice (-19) is what the platform grants an app's own audio threads.
            #[cfg(target_os = "android")]
            {
                let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, -19) };
                crate::logf!("WAVE: engine thread priority → -19 ({})", if rc == 0 { "ok" } else { "refused" });
            }
            run(params, stop, muted, sink_rx, sink_gen)
        }) {
        Ok(j) => *handle.thread.lock().unwrap() = Some(j),
        Err(_) => {
            crate::log("WAVE: engine thread spawn failed");
            teardown(sink_gen, release);
        }
    }
    handle
}

fn run(
    params: EngineParams,
    stop: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    sink_rx: std::sync::mpsc::Receiver<super::MediaIn>,
    sink_gen: u64,
) {
    let (tx_dir, rx_dir) = if params.we_are_origin {
        (Direction::OriginToAnswer, Direction::AnswerToOrigin)
    } else {
        (Direction::AnswerToOrigin, Direction::OriginToAnswer)
    };
    let mut tx_chain = StepChain::new(&params.secret, tx_dir);
    let mut rx_chain = StepChain::new(&params.secret, rx_dir);
    // Which far slot this engine owns (`far` — never `slot`, which names a frame inside a window everywhere below), whether it is a 1:1 wave (`solo` — it owns the session and every wave-wide global), and whether it is the group's lead link right now (a 1:1 wave always is).
    let far = params.slot;
    let solo = params.group.is_none();
    let release = params.group.as_ref().map(|g| (far, g.slot_gen));
    let lead_flag = params.group.as_ref().map(|g| g.lead.clone());
    let is_lead = || lead_flag.as_ref().map_or(true, |l| l.load(Ordering::Relaxed));
    // The group's one encode (GroupTx): where this link reads from, the last name it sent, and — while it is the lead — the rung its encoder runs at and, for a 1:1 wave, how far into the current window the encoder is.
    let group_tx = params.group.as_ref().map(|g| g.tx.clone());
    let grouped = group_tx.is_some();
    let mut tx_cursor = group_tx.as_ref().map_or(0, |g| g.cursor_now());
    let mut last_sent_k0 = i64::MIN;
    let mut enc_tier: usize = 0;
    let mut enc_fill = 0usize;

    // THE ARCHIVE ENCODER (the ordering fix, Nick 2026-09-12: "save the encoded stream… ideally before the duck(s)"): one high-end Opus encode of the CLEAN mic runs live beside the wire encoder — 10ms frames, VBR 160k, complexity 6 — and THAT is what the spool keeps. Plaid raw-PCM spooling dies (it ate ~5.5MB/min), the keep repackages these packets verbatim (no second lossy generation), and the ducking rides as a profile, not a second stream.
    let mut arch_enc = opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Audio).ok().map(|mut e| {
        crate::log_err!(e.set_vbr(true), "WAVE: archive encoder set_vbr");
        crate::log_err!(e.set_bitrate(opus::Bitrate::Bits(160_000)), "WAVE: archive encoder set_bitrate");
        crate::log_err!(e.set_complexity(6), "WAVE: archive encoder set_complexity");
        e
    });
    let mut arch_buf: Vec<i16> = Vec::with_capacity(480);
    // The receive twin: received plaid frames re-encode at the high rung before spooling (5ms — the RX grid stays on its lattice).
    let mut rx_arch_enc = opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Audio).ok().map(|mut e| {
        crate::log_err!(e.set_vbr(true), "WAVE: receive archive encoder set_vbr");
        crate::log_err!(e.set_bitrate(opus::Bitrate::Bits(160_000)), "WAVE: receive archive encoder set_bitrate");
        crate::log_err!(e.set_complexity(6), "WAVE: receive archive encoder set_complexity");
        e
    });
    let mut rx_arch_pkt = vec![0u8; 4000];
    let mut arch_meta: Option<(i64, u32, u8)> = None;
    let mut arch_pkt = vec![0u8; 4000];
    // Archive record index (window id, first slot, spool position) — the serve fallback for plaid windows, whose wire copies no longer spool (a plaid window is exactly one 10ms archive record).
    let mut arch_index: std::collections::VecDeque<(u32, u8, super::spool::RecordAt)> = std::collections::VecDeque::new();
    let mut arch_dec: Option<opus::Decoder> = None;
    let mut encoder = match opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::LowDelay) {
        Ok(mut e) => {
            crate::log_err!(e.set_vbr(false), "WAVE: wire encoder set_vbr"); // CBR — traffic-shape privacy (VBR leaks the speech envelope via packet sizes)
            crate::log_err!(e.set_bitrate(opus::Bitrate::Bits(TIER_RATES[0])), "WAVE: wire encoder set_bitrate"); // every wave starts at the ladder floor and climbs on evidence
            e
        }
        Err(e) => {
            crate::logf!("WAVE: opus encoder init failed: {}", e);
            teardown(sink_gen, release);
            return;
        }
    };
    // THE CODEC'S DELAY IS NEVER IN A NAME (docs/waves.md "Named playout"): the low-delay encoder looks ahead, so a decoded frame carries the input from `lookahead` samples BEFORE the grid name it rode under. Both ends build this encoder identically, so our own encoder's figure is the peer's (2.5 ms at 48 kHz). Plaid carries raw PCM and has none.
    let codec_delay: i64 = match encoder.get_lookahead() {
        Ok(n) if n >= 0 => n as i64,
        _ => (48_000 / 400) as i64, // the documented CELT low-delay lookahead, 2.5 ms, if the library will not say
    };
    crate::logf!("WAVE: codec delay {} samples — decoded frames play under the names of the input they carry", codec_delay);
    let mut decoder = match opus::Decoder::new(48_000, opus::Channels::Mono) {
        Ok(d) => d,
        Err(e) => {
            crate::logf!("WAVE: opus decoder init failed: {}", e);
            teardown(sink_gen, release);
            return;
        }
    };

    let mut spool = params
        .spool
        .as_ref()
        .and_then(|(k, p)| super::spool::SpoolWriter::create(k, p));
    if spool.is_none() {
        crate::log("WAVE: no spool — this wave is not being recorded");
    }
    let mut peer = params.peer_addr;
    // The plaid gate as the engine LIVES it: seeded by the spawn's read of the initial address, re-evaluated on every media re-point (see "PLAID FOLLOWS THE PATH").
    let mut plaid_allowed = params.plaid_allowed;
    let lan_prefixes = params.lan_prefixes.clone();
    // seq IS the window id — one datagram per window, no independent counter to drift.
    let mut window_id: u32 = 0;
    // The completed window's repair symbol (tier, bytes), waiting to piggyback on the NEXT window's datagram.
    // Repair symbols waiting to ship: window n's datagram carries the repair of window n−2 (2026-09-09, the Emma/Nick and Brittany/Nick LAN waves: losses came in consecutive PAIRS, and with the repair one datagram behind its source a two-datagram burst killed the window every time — 65 and 121 lost windows on a 5ms LAN). Two back, a two-datagram burst can never take both symbols of one window; a lost source now waits one extra window for its repair, and only when it was lost.
    let mut repair_queue: std::collections::VecDeque<(usize, u32, Vec<u8>)> = std::collections::VecDeque::new();
    // LOCK (docs/lock.md §5, docs/waves.md "One spool per identity"): the mic stream is slipped onto true time and cut on the absolute 5 ms grid; every frame from here on is NAMED by its grid sample `k0`, and a window by its first frame's number (k0 / FRAME, carried as u32 — the receiver unwraps it against its own clock).
    let mut aligner = super::align::Aligner::new();
    let mut window_fno: u32 = 0;
    let mut window_buf: Vec<u8> = Vec::with_capacity(tier_window_bytes(TIER_RATES.len() - 1));
    let mut frames_in_window = 0usize;

    // Ladder state: `tier` is what the CURRENT window encodes at, `pending_tier` is where the evidence says to go — switches land only on window boundaries because a window's slot geometry is fixed the moment its first frame lands.
    let mut tier: usize = 0;
    let mut pending_tier: usize = 0;
    let mut clean_rx_windows: u32 = 0;
    // Ladder hysteresis state: when the tier last moved (either way), when it last DROPPED, and the recent loss edges inside LOSS_WINDOW.
    let mut last_tier_change = std::time::Instant::now();
    let mut last_tier_drop: Option<std::time::Instant> = None;
    let mut recent_losses: std::collections::VecDeque<std::time::Instant> = std::collections::VecDeque::new();
    let (mut tier_ups, mut tier_downs) = (0u32, 0u32);
    // The TX level plan: the makeup denominator resolves ONCE, at engine start — stored per-input voiced profile (measured on past waves, fleet-synced) beats the vendor's reported sensitivity beats the CDD default. Fixed for the whole wave; never adapted inside one.
    let (cal_voiced, cal_src) = match params.cal.as_ref().and_then(|c| c.voiced).filter(|v| *v >= 8.0) {
        Some(v) => (v as i64, "stored"),
        // QUIET OUTRANKS THE VENDOR (Nick 2026-09-15, "normalize on quiet"): a stored fine floor × a nominal 20× speech-over-quiet seeds the makeup when no voiced profile exists yet — the quiet was MEASURED on this device where the sensitivity is a vendor claim (sign flips between vendors, ~10 dB off even when plausible). Bounded like the sensitivity estimate; the in-wave re-aim corrects it from real speech within seconds anyway.
        None => match params.cal.as_ref().and_then(|c| c.floor).filter(|f| *f > 0.05) {
            // WHY/PROOF: the floor is a LEARNED value from storage; the makeup it derives is held to the band a real mic can need, like the vendor figures below.
            Some(f) => (((f * 20.0).clamp(16.0, 512.0)) as i64, "floor-derived (stored quiet x 20)"),
            None => match crate::platform::audio::mic_sensitivity_dbfs() {
            // Only a PLAUSIBLE sensitivity is believed (field 2026-09-13 23:47: Nick's vendor reports ~−8 dBFS at 94 dB SPL — physically absurd — and the derived 2048 gave a 1.3× makeup, his voice at 66 on the wire). Real elements sit −25..−50 dBFS; outside that the report is garbage and the default carries until the first wave's measurement stores the truth.
            // WHY/PROOF: the sensitivity is the VENDOR's report (already known to be absurd on some phones — see above); the derived level is held to [16, 512], the band the makeup gain is sized for.
            Some(s) if (-50.0..=-25.0).contains(&s) => (((TX_CAL_VOICED as f32) * 10f32.powf((s - CDD_REF_SENS_DBFS) / 20.0)).clamp(16.0, 512.0) as i64, "sensitivity"),
            // Nick's vendor reports +37.0 where Emma's reports −37.0 — the HAL's sign convention is backwards. A positive magnitude in the plausible band is believed, negated.
            // WHY/PROOF: the same vendor-report bound as above.
            Some(s) if (25.0..=50.0).contains(&s) => (((TX_CAL_VOICED as f32) * 10f32.powf((-s - CDD_REF_SENS_DBFS) / 20.0)).clamp(16.0, 512.0) as i64, "sensitivity (vendor sign flipped)"),
            Some(_) => (TX_CAL_VOICED, "default (sensitivity implausible)"),
            None => (TX_CAL_VOICED, "default"),
            },
        },
    };
    // Clamped to qgain's 16× budget (field 2026-09-15, the crackling wave: Nick's stored voiced 45 — calibrated on quiet afternoon test waves — minted a 30.3× makeup against real speech at 165, wire ran ~6000 against the 2048 target, and every syllable's peaks sat on the rail; Brittany mirror-imaged it at 16.4× on voiced 83 vs 490). A too-low cap means a quiet wave and a rocker; a too-high makeup means crackle — quiet errs safe.
    let tx_makeup_uncapped: i64 = ((TX_WIRE_TARGET * 2 / 3) << 32) / cal_voiced;
    // mut for the ONE-TIME re-aim below — the profile aims the first seconds, this wave's own measurement aims the rest.
    // THE OPENING CAP (Nick 2026-10-02, after two waves opened 3x and 8x hot on stale calibrations and railed for their first twenty seconds): a stored or vendor figure may aim up to 8x until this wave's own re-aim has evidence; ten quiet seconds beat ten railed ones. (4x for one wave: Emma's correct 20x calibration opened 5x under, and the receiver's expander ate the quiet wire.)
    let mut tx_makeup_q32: i64 = tx_makeup_uncapped.min(TX_MAKEUP_OPENING_CAP * crate::wave::qgain::UNITY);
    // UNDER THE PHONE'S VOICE PROCESSING (Nick 2026-10-03, "build it"): the vendor's gain control owns the level, so the plan opens at unity, re-aims to 4x at most, and stores nothing — a level measured thru an AGC is not this mic's calibration (the first try stored 556 against a raw 50 and drove the peaks to three times the plan).
    let mut vendor_dsp = crate::platform::audio::VOICE_DSP_ACTIVE.load(Ordering::Relaxed);
    // Was the phone's processing in front of the mic at ANY point of this wave: then nothing it measured is this mic's calibration.
    let mut vendor_any = vendor_dsp;
    if vendor_dsp {
        tx_makeup_q32 = crate::wave::qgain::UNITY;
        crate::log("WAVE: level plan — the phone's voice processing is on: makeup opens at 1.0x, re-aims to 4.0x at most, the calibration is not updated; the duck and the receive loss stand down");
    }
    crate::logf!(
        "WAVE: level plan — makeup {} toward wire {} (cal voiced {}, {}{})",
        format!("{:.1}x", tx_makeup_q32 as f64 / crate::wave::qgain::UNITY as f64),
        TX_WIRE_TARGET,
        cal_voiced,
        cal_src,
        if tx_makeup_uncapped > tx_makeup_q32 {
            format!("; capped from {:.1}x", tx_makeup_uncapped as f64 / crate::wave::qgain::UNITY as f64)
        } else {
            String::new()
        }
    );
    let mut tx_stage = crate::wave::qgain::QGain::new(tx_makeup_q32);
    // This wave's own measurement of the raw mic (pre-makeup): a min-statistic floor and the voiced mean above it — posted at teardown as the NEXT wave's makeup denominator, blended and fleet-synced per input.
    // QUIET IS THE ANCHOR (Nick 2026-09-15, "normalize on quiet"): everything voiced is decided RELATIVE to this wave's own measured quiet, because the speech-over-quiet ratio is the one statistic the device's unknown input gain cancels out of. Two trackers, both in FULL 24-bit resolution (256 = one coarse unit — the integer floor was quantization-blind: two phones both said "floor 1" with speech at 90 and 22):
    // raw_floor_q8 — the min-statistic fine floor, stored per mic at teardown (the seed's quiet rung);
    // noise_est_q8 — a slow-rise / fast-fall room tracker, the voiced gate's bar (the min undershoots bursty room noise by 10×+ — HVAC, rustling — which is how noise at 19 coarse passed a floor-anchored gate and aimed 64× at silence).
    let mut raw_floor_q8: i64 = i64::MAX;
    let mut noise_est_q8: i64 = 0;
    let mut voiced_sum_q8: i64 = 0;
    // The re-aim's evidence: every voiced frame mean since the last decision (fresh evidence per step; cleared on fire and on a failed dynamics gate). Two steps per wave at most — the first from 4 s of speech, one correction if 8 s of later evidence proves it ≥2× wrong (field 2026-09-15 16:54–16:57: four waves in a row fired on 2 s of pre-conversation breath and handling at 7–25 coarse — "4–12× its quiet", the relative gate satisfied — and hit the 64× cap; the real speech that followed ran 53–115 and the wire sat 1.5–2× hot on the rail: "splotchy").
    let mut reaim_ring: Vec<i64> = Vec::with_capacity(4096);
    let mut reaim_steps: u8 = 0;
    // THE HOT-MIC GUARD's evidence (Nick 2026-10-29, Josh's wave: "It sounded 10x loud with a hard limiter on it … that should instantly fix itself down to 1:1"): the raw mean of every live frame this second, speech or not, while our speaker is quiet — no speech gate, because a mic hot enough to sit at its own room level never passes one.
    let mut hot_sum_q8: i64 = 0;
    let mut hot_frames: i64 = 0;
    let makeup_start_q32 = tx_makeup_q32;
    let mut reaim_history: Vec<(u32, u32, u32)> = Vec::new();
    let mut voiced_frames: i64 = 0;
    // `mut`: live route tracking below re-evaluates this on a mid-wave swap (the old engine cached it once — a BT headset connecting mid-wave kept ducking a route with no acoustic path).
    let mut route_ducks = !matches!(
        crate::platform::audio::route(),
        crate::platform::audio::AudioRoute::Headset
    );
    if is_lead() { crate::platform::audio::set_speaker_duck(route_ducks); }
    // THE INSTRUMENT (Nick 2026-10-02): development builds trace every render frame into the spool's render channel and print a trace line every 100 ms of render (see `profile`).
    let profile = super::profile_enabled() && is_lead();
    if is_lead() { crate::platform::audio::set_profile(profile); }
    // Trace-interval evidence: arrival ages (samples) since the last trace line, the gains the render walked toward, the frames traced.
    let (mut trace_age_min, mut trace_age_max) = (i64::MAX, i64::MIN);
    let (mut trace_gain_min, mut trace_gain_max) = (i64::MAX, i64::MIN);
    let mut trace_frames: u32 = 0;
    let mut trace_lines: u64 = 0;
    // The last L handed to playout — the clock-step detector's margin reads it.
    let mut play_target_last: i64 = i64::MIN;
    let mut reanchors: u32 = 0;

    let start_route = crate::platform::audio::route_id();
    let mut live_route = start_route.clone();
    // 1 s control cadence — since the chirp cut (2026-09-13 night) this drives only route tracking and the volume mirror refresh.
    let mut last_est = std::time::Instant::now();
    // Echo stats cadence: a line every ten seconds while a filter is armed (recent + lifetime ERLE, adapt ratio) — the field's view of the whitener at work.
    let mut last_echo_stats = std::time::Instant::now();
    let mut last_live_stats = std::time::Instant::now();
    let mut vol_lin_now: f32 = crate::platform::audio::current_volume_db()
        .map_or(1.0, |db| 10f32.powf(db / 20.0));

    // RX reassembly: per-window (tier, fountain decoder) + decoded-PCM stash, played strictly in window order (a hole is skipped, not synthesized — the dry playback queue renders the silence).
    let mut rx_decoders: std::collections::BTreeMap<u32, (usize, u32, raptorq::Decoder)> =
        Default::default();
    // Highest authenticated seq seen — the media re-point's forward-progress gate (see the RX loop).
    let mut rx_max_seq: Option<u32> = None;
    // When a packet last arrived from the address TX is aimed at (the follow rule below holds the path while this is fresh).
    let mut peer_heard_at = std::time::Instant::now();
    // Windows decoded and not yet walked by the in-order loss bookkeeping (their frames went to named playout the moment they decoded).
    let mut rx_done: std::collections::BTreeMap<u32, ()> = Default::default();
    let mut next_play: Option<u32> = None;

    let (mut pkts_out, mut pkts_in, mut windows_lost) = (0u64, 0u64, 0u64);
    // Plaid forensics: raw frames each way.
    let (mut raw_out, mut raw_in) = (0u64, 0u64);
    // L, THE TARGET LATENCY (docs/lock.md §7.1 as amended, Nick 2026-09-28) — no hardcoded timing anywhere:
    // FLOOR = the shortest arrival age among the last L_WINDOW received windows (the path's best case — timing is trusted: "trust the floor, it'll balance out").
    // CUTOFF = twice the floor: a window not here by then is LOST — never waited for, never counted toward L ("if we haven't received it in 2x that? Lost!").
    // L = the 1-in-L_WINDOW point among the ages inside the cutoff (with a full window, one of them may sit above L), plus the repair copy's slack. Jitter spreads ages toward the cutoff and L rises with it; anything past the cutoff is the repair copy's job.
    // The first arrival alone sets it, whatever it is; l walks to every new L by slips.
    let mut recent_ages: std::collections::VecDeque<i64> = std::collections::VecDeque::with_capacity(L_WINDOW);
    // The last L_WINDOW round trips in µs (a count, like the ages): their minimum is the budget line's network estimate.
    // THE STALL WATCHDOG (field 2026-09-30, Nick on X15 earbuds): a Bluetooth route change can leave the output stream "up" but never called back — Emma's frames piled up unplayed for two minutes and the mic sent silence, with no error from the HAL. The edge is the peer's audio ARRIVING: once 400 frames (2 s) have been queued since the speaker last rendered one, the streams are rebuilt.
    let mut rx_queued_frames: u64 = 0;
    let mut stall_mark: (usize, u64) = (crate::platform::audio::render_frames_total(), 0);
    let mut recent_rtt_us: std::collections::VecDeque<u32> = std::collections::VecDeque::with_capacity(L_WINDOW);
    // The per-wave LATENCY BUDGET (Nick 2026-09-28: "where do the milliseconds go"): the capture→send hold summed over sent windows, and the RX side's last floor, L before slack, and slack, plus the output latency sampled on the stats cadence — logged once at engine down.
    let (mut budget_cap_sum, mut budget_cap_n) = (0i64, 0i64);
    let (mut budget_floor, mut budget_core, mut budget_slack) = (0i64, 0i64, 0i64);
    let mut budget_out: Option<i64> = None;
    let mut window_k0: i64 = 0;
    // Loss-rate loop state: the 256-bit ring, its cursor, the integral, the last underrun count sampled, and the target we last set.
    let mut loss_bits = [0u64; LOSS_RING / 64];
    let mut loss_pos: u8 = 0;
    let mut loss_integ: f32 = 0.0;
    let mut last_underruns: usize = 0;
    let mut jitter_target: usize = TIER_FRAMES[0];
    // Link tail state: the peer's newest stamp + when it arrived (for the hold), and RTT statistics (min / EMA / max, sample count) over the wave and over the last stats window.
    let mut peer_stamp: Option<(u32, std::time::Instant)> = None;
    // Peer-loss governance state (see LINK_TAIL_V2): the tail byte's per-second baseline, the peer's max reported loss this local second, whether this peer speaks the byte at all, the last moment they reported loss, and the fill-ask pressure counter.
    let mut tail_lost_base: u64 = 0;
    let mut peer_loss_sec_max: u32 = 0;
    // The audio stepped down on a building queue this second: the drop clears the slope ring, so the video verdict would read the same second as calm and climb into the queue (2026-11-01, Nick and Emma: the beam reached 2560×1920 at 7.4 Mbit/s nine seconds after the audio found 680 kbit/s of room).
    let mut slope_dropped_sec = false;
    // The next datagram carries the latency tail (LINK_TAIL_V3) — raised on the 1 s cadence.
    let mut send_l_tail = true;
    let mut peer_loss_max_wave: u32 = 0;
    let mut peer_sends_loss = false;
    let mut last_peer_loss_at: Option<std::time::Instant> = None;
    // Delay-gradient state: the current 100 ms bucket's min RTT, its start, and the last ~1 s of bucket minima.
    let mut slope_bucket_min: u32 = u32::MAX;
    let mut slope_bucket_at = std::time::Instant::now();
    let mut slope_buckets: std::collections::VecDeque<u32> = std::collections::VecDeque::with_capacity(10);
    let mut last_slope_drop = std::time::Instant::now() - std::time::Duration::from_secs(10);
    let (mut rtt_min, mut rtt_max, mut rtt_ema, mut rtt_n) = (u32::MAX, 0u32, 0f32, 0u64);
    let (mut win_rtt_min, mut win_rtt_max, mut win_rtt_n) = (u32::MAX, 0u32, 0u64);
    // Round-trip samples since the last link verdict — none in a second, once the wave is up, is a blacked-out link (the beam verdict below).
    let mut verdict_rtt_n: u64 = 0;
    let mut win_losses_at = 0u32;
    // RX drop-reason tally — see the RX loop for why each is counted apart (addressing vs secret-desync diagnosis). Shape = opened fine but the payload geometry is wrong (truncation bug or a mixed-version peer).
    let (mut rx_seen, mut rx_drop_parse, mut rx_drop_shape, mut rx_drop_open) = (0u64, 0u64, 0u64, 0u64);
    // Recording-fill plane (see the FILL consts): its own chains + seq, the sent-frame index the peer's requests are served from, the arrived-window bits, the wanted set, the peer's requests we owe, and the drain state.
    let fill_root = super::keys::fill_secret(&params.secret);
    let mut tx_fill = StepChain::new(&fill_root, tx_dir);
    let mut rx_fill = StepChain::new(&fill_root, rx_dir);
    let mut fill_seq: u32 = 0;
    let mut tx_index: std::collections::VecDeque<SentFrame> = std::collections::VecDeque::new();
    let mut spool_reader: Option<super::spool::SpoolReader> = None;
    let mut rx_have: Vec<u64> = Vec::new();
    let mut wanted: std::collections::BTreeSet<u32> = Default::default();
    let mut wanted_cursor: u32 = 0;
    let mut serve_queue: std::collections::BTreeSet<u32> = Default::default();
    let mut peer_fills = false;
    let mut peer_windows: Option<u32> = None;
    let (mut peer_draining, mut peer_satisfied) = (false, false);
    let mut draining: Option<std::time::Instant> = None;
    let mut fill_hello_due = true;
    let mut last_req_tx = std::time::Instant::now() - FILL_REQ_LIVE;
    let mut last_fill_tx = std::time::Instant::now();
    let (mut fills_asked, mut fills_got_live, mut fills_got_drain, mut fills_nacked, mut fills_served, mut fills_served_drain) = (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    // Audio ENERGY readout — mean |sample| of what we CAPTURED (tx) and what we DECODED for playback (rx). A silent direction shows as ~0 here: near-zero tx = our mic content is dead (route/gain/AEC over-duck, NOT a permission miss — that path never reaches capture); non-zero rx that the user still didn't hear = a playback/route problem downstream. Separates "one side heard" into capture-silent vs playback-silent without guessing (field 2026-08-19).
    let (mut tx_energy, mut tx_frames, mut rx_energy, mut rx_frames) = (0u64, 0u64, 0u64, 0u64);
    // The silent-mic edge (mod.rs MIC_SILENT): consecutive unmuted captured frames that measured zero.
    let mut silent_run: u32 = 0;
    if is_lead() { super::MIC_SILENT.store(false, Ordering::Relaxed); }
    // Capture cadence forensics (2026-09-09: both phones, both waves, 191-194 of 200 frames a second, priority made no difference): the HAL-stamped span of captured frames against the count splits "the input delivers short" from "frames go missing on the way".
    let (mut cap_first_osc, mut cap_last_osc): (Option<i64>, i64) = (None, 0);
    // The wave screen's field reads what this engine sends and hears, frame by frame (wave::live).
    crate::wave::live::ensure_started(); // the ringback may have opened them already (our mic ripples while it rings out)
    if is_lead() { super::LAST_PEER_TIER.store(u32::MAX, Ordering::Relaxed); }
    if is_lead() { super::LAST_PEER_L_MS.store(u32::MAX, Ordering::Relaxed); }

    crate::logf!(
        "WAVE: engine up — tx {} → {}, ladder {}..{} kbps (start {}{}), floor window {} frames, repair {}, duck {}, route \"{}\" vol {}",
        if params.we_are_origin { "c>e" } else { "e>c" },
        peer,
        TIER_RATES[0] / 1000,
        TIER_RATES[TIER_RATES.len() - 1] / 1000,
        if plaid_allowed { ", plaid armed (LAN)" } else { ", plaid off (not a LAN path)" },
        TIER_RATES[0] / 1000,
        TIER_FRAMES[0],
        REPAIR_PACKETS,
        if route_ducks { "mic untouched, speaker ducks on the mic level" } else { "mic untouched, no duck — headset" },
        // Calibration substrate readout: WHICH output path + volume this wave runs on — the profile key the calibrated duck will look up, loggable now so field logs start naming routes before the calibration lands.
        crate::platform::audio::route_id(),
        crate::platform::audio::current_volume_db()
            .map(|db| format!("{db:.1}dB"))
            .unwrap_or_else(|| "?".into())
    );

    // NO CONNECT PROBE (Nick 2026-09-13 night: "Drop it! I'd connect right away"): the wave's first sound is the origin's voice — no chirp, no probe hold, TX from the first captured frame. The chirp existed to measure coupling/delay/floor for subtraction and prediction, all deleted under the level plan; vchirp/learn stay as modules for the calibration ritual and future loudspeaker work.
    let start_instant = std::time::Instant::now();
    // Drought baseline + stale-state drain: the UI measures receive drought against max(start, last rx), and a previous wave's redirect must never re-point this one. The ringback left LOCAL_SOURCE set — network audio owns the queue from the first pass.
    if solo { super::MEDIA_START_OSC.store(vsf::eagle_time_oscillations(), Ordering::Relaxed); }
    if solo { super::LAST_MEDIA_RX_OSC.store(0, Ordering::Relaxed); }
    if solo { super::take_peer_redirect(); }
    super::SLOT_LINKS.at(far).start_osc.store(vsf::eagle_time_oscillations(), Ordering::Relaxed);
    super::SLOT_LINKS.at(far).rx_osc.store(0, Ordering::Relaxed);
    crate::platform::audio::set_local_source(false);
    // THE CONNECT SWEEP (Nick 2026-09-29, wave/sweep.rs): one second of 10 Hz → 20 kHz over the wave on our own speaker — the connect indicator, and the mic's copy of it measures our speaker→mic path. Never held: TX runs from the first captured frame as before.
    // A group wave sweeps once, from its lead link: a link joining later is the same wave on the same speaker.
    if is_lead() {
        crate::platform::audio::play_overlay(super::sweep::up());
    }
    // The mic from the sweep's start: (first grid sample, samples) until it covers the sweep plus the lag scan; then the fit runs off-thread.
    let mut sweep_cap: Option<(i64, Vec<i16>)> = is_lead().then(|| (i64::MIN, Vec::new()));
    // One more try when a sweep's capture missed it (the mic was still coming up after a route change: Brittany's loudspeaker went unmeasured, 2026-10-03).
    let mut sweep_retry_left: u8 = 1;

    loop {
        // This link's ladder says where it wants the group's one encoder (GroupTx::rung takes the lowest).
        if let Some(g) = group_tx.as_ref() {
            g.want(far, pending_tier);
        }
        // STOP → DRAIN (recording fills): audio is over, but a fill-capable peer can still hand us the windows we lost — and wants ours. Both engines stay up on the fill plane until both are satisfied or the deadline passes. A peer that never spoke the fill plane ends the engine at once, exactly as before.
        if stop.load(Ordering::Relaxed) && draining.is_none() {
            // The far side is done from here: frames the render names and never gets are not this wave's misses (platform::audio::far_done).
            crate::platform::audio::far_done_slot(far);
            if peer_fills && spool.is_some() {
                draining = Some(std::time::Instant::now());
                crate::logf!("WAVE: draining — {} window(s) wanted so far, peer at {} window(s)", wanted.len(), peer_windows.map_or("?".to_string(), |w| w.to_string()));
            } else {
                break;
            }
        }
        if let Some(t0) = draining {
            // The tail joins the wanted set from the peer's FRESH count — the live count is up to ten seconds stale (the hello cadence), so nothing is 'satisfied' until the peer has been heard draining (field 2026-09-10: the hung-up-on side exited at 0 ms before asking for its tail, and the hanging-up side then waited the whole deadline for a heartbeat that never came).
            if let (Some(pw), Some(np), true) = (peer_windows, next_play, peer_draining) {
                let mut s = np;
                while s < pw && wanted.len() < FILL_WANTED_CAP {
                    if !have_get(&rx_have, s) && !rx_done.contains_key(&s) {
                        wanted.insert(s);
                    }
                    s = s.wrapping_add(1);
                }
            }
            let satisfied = peer_draining && wanted.is_empty();
            if (satisfied && peer_satisfied && serve_queue.is_empty()) || t0.elapsed() >= DRAIN_MAX {
                // Last words, twice: our satisfied heartbeat is what lets the peer's own drain close without waiting on its deadline.
                for _ in 0..2 {
                    let msg = FillMsg { draining: true, satisfied: wanted.is_empty(), windows: window_id, reqs: Vec::new(), fills: Vec::new() };
                    tx_fill.advance_to(StepChain::step_for_seq(fill_seq));
                    if let Some(wire) = packet::seal_fill(&tx_fill, fill_seq, &fill_encode(&msg)) {
                        // A gone media channel is caught, logged and stops the engine at the voice send; a fill message lost with it changes nothing.
                        super::send_media(wire, peer);
                    }
                    fill_seq = fill_seq.wrapping_add(1);
                }
                break;
            }
        }
        // ---- TX: mic → opus → window → fountain → sealed packets ----
        // Each captured frame carries the eagle time its first sample left the ADC (the HAL's clock on Android, the capture callback on desktop) — every mic stamp below reads THAT, never the drain moment.
        let mut aligned: Vec<(i64, Vec<i32>)> = Vec::new();
        for (cap_osc, cap_pos, frame) in crate::platform::audio::captured_frames_slot(far) {
            if draining.is_some() {
                continue; // audio is over — the mic is closed, anything left in the queue is not part of the wave
            }
            if cap_first_osc.is_none() {
                crate::log("WAVE: audio connected — voice from the first captured frame (the connect sweep plays over it)");
            }
            cap_first_osc.get_or_insert(cap_osc);
            cap_last_osc = cap_osc;
            if frame.len() != FRAME_SAMPLES {
                continue;
            }
            // The capture stamp is a (stream position, true time) pair for the aligner's rate fit; the aligner slips the stream onto true time and hands back whole grid frames.
            aligner.timestamp(cap_pos, cap_osc);
            aligner.push(&frame, cap_pos, &mut aligned);
        }
        // ONE ENCODE FOR THE GROUP (docs/group-media-scale.md, step 1b): in a group wave only the lead link runs the level plan and the encoder, and publishes every frame to the group's GroupTx; every link, the lead included, sends from there.
        // A 1:1 wave encodes inline, exactly as before — its frames go straight to the send below.
        let encoding = solo || is_lead();
        // The frames this pass sends: (grid name, the rung the encoder ran at, the wire frame's samples, its encoded bytes).
        let mut outgoing: Vec<(i64, usize, Vec<i16>, Vec<u8>)> = Vec::new();
        for (k0, frame) in aligned {
            if !encoding {
                continue; // the lead's encode carries this link; our copy of the microphone is only kept current for the day the lead passes to us
            }
            // The connect sweep's mic copy (raw 24-bit → 16-bit, before mute and makeup: this measures the room, it is never sent).
            if let Some((c0, buf)) = sweep_cap.as_mut() {
                if *c0 == i64::MIN {
                    *c0 = k0;
                }
                let at = (k0 - *c0).max(0) as usize; // WHY/PROOF: aligned frames only move forward; a frame before the first is none
                if buf.len() < at {
                    buf.resize(at, 0); // a gap in the capture reads as silence, keeping every sample at its grid place
                }
                buf.extend(frame.iter().map(|&s| (s >> 8) as i16));
                // WHY/PROOF: an overlay that never renders (no output device) never stamps its start; the tee must not grow for the whole wave — three seconds is past any sweep plus scan.
                if buf.len() > 3 * super::sweep::SWEEP_SAMPLES {
                    crate::log("WAVE: sweep — the sweep never reached the speaker; no measurement");
                    sweep_cap = None;
                } else if let Some(render_osc) = crate::platform::audio::overlay_start_osc() {
                    let render_k = vsf::grid::eagle_to_sample(render_osc);
                    let need = (render_k - *c0).max(0) as usize + super::sweep::SWEEP_SAMPLES + super::sweep::MAX_LAG;
                    if buf.len() >= need {
                        if let Some((c0, buf)) = sweep_cap.take() {
                            super::sweep::finish(buf, c0, render_k, crate::platform::audio::route_id());
                        }
                    }
                }
            }
            // 24-BIT CAPTURE (2026-09-14): `frame` arrives as i32 in the 24-bit domain; the makeup below consumes the extra 8 bits straight into the i16 wire (acc >> 40) — a calibrated mic's quiet signal is lifted, its dither is not. The frame that leaves this block is the i16 wire frame.
            let frame24 = frame;
            // MUTE TRANSMITS ZEROS, NOT ABSENCE (2026-09-08, the drought tick's contract): the CBR cadence never breaks — a muted stretch is invisible to a traffic observer, NAT pinholes stay held open, and the peer's receive-drought measurement can't mistake a long mute for a dead path. Zeroed BEFORE the energy tally so tx(mic) honestly reads what was transmitted.
            let mut frame24 = frame24;
            if muted.load(Ordering::Relaxed) {
                frame24.fill(0);
            }
            let mut frame: Vec<i16> = vec![0i16; frame24.len()];
            // THE LEVEL PLAN'S ONE MAP (see TX_MAKEUP_Q32): fixed makeup (Q32, remainder carried, i32 headroom kept thru the shaper) then the cubic rail — a shout tapers into the rail instead of squaring off. Wire and archive carry the SAME shaped calibrated signal: the wire copy is the good copy of every party.
            {
                // The calibration statistics stay in 16-bit units (the stored profiles, TX_CAL_VOICED and the plan constants all are): the 24-bit sum shifts down 8.
                let mean_q8 = crate::platform::audio::mean_abs_24(&frame24);
                if mean_q8 > 0 && mean_q8 < raw_floor_q8 {
                    raw_floor_q8 = mean_q8;
                }
                // The room tracker: seeded on the first live frame, RISES slowly (>>10 per frame, ~5 s to a louder room — a speech burst can only creep it, and any pause snaps it back), FALLS fast (>>2 per frame, ~50 ms to a quieter one).
                if mean_q8 > 0 {
                    if noise_est_q8 == 0 {
                        noise_est_q8 = mean_q8;
                    } else if mean_q8 > noise_est_q8 {
                        noise_est_q8 += ((mean_q8 - noise_est_q8) >> 10).max(1); // the algorithm: a rise under 1024 shifts to 0, and a floor that could not creep up by one would never rise at all
                    } else {
                        noise_est_q8 = mean_q8 + ((noise_est_q8 - mean_q8) >> 2);
                    }
                }
                // RELATIVE voiced gate: 3× the tracked quiet (and above 2 coarse units of absolute silence) — room noise cannot be 3× its own tracker, speech at the ear always is, and the device's unknown gain cancels out of the ratio. Far-quiet gating unchanged (00:15 field wave: echo must never calibrate the mic).
                if noise_est_q8 > 0 && mean_q8 > (noise_est_q8 * 3).max(512) && crate::platform::audio::emitted_level() < 128 {
                    voiced_sum_q8 += mean_q8;
                    voiced_frames += 1;
                    if reaim_steps < 2 && reaim_ring.len() < 4096 {
                        reaim_ring.push(mean_q8);
                    }
                }
                // Every live frame counts toward the hot-mic guard, our own speaker quiet so its echo is not mistaken for the mic.
                if mean_q8 > 0 && crate::platform::audio::emitted_level() < 128 {
                    hot_sum_q8 += mean_q8;
                    hot_frames += 1;
                }
                // The kernel at 24-bit: s24 · g(Q32) is Q40 against the i16 domain, so the shift is 40 and the carry keeps 40 bits. Budget: 2^23 · 2^39 (128× makeup) + carry < 2^63.
                let mut carry = tx_stage.take_carry();
                for (o, s) in frame.iter_mut().zip(frame24.iter()) {
                    let acc = *s as i64 * tx_makeup_q32 + carry;
                    carry = acc & 0xFF_FFFF_FFFF;
                    *o = crate::wave::qgain::cubic_rail(acc >> 40) as i16;
                }
                tx_stage.set_carry(carry);
            }
            // Rung switches land only between windows — a window's slot geometry is fixed at its first frame.
            // A group's one encoder runs at the lowest rung any of its links wants (GroupTx::rung), and moves only on the grid's eight-frame boundaries, where every link's window ends (every TIER_FRAMES entry divides eight).
            match group_tx.as_ref() {
                Some(g) => {
                    if frame_no(k0) % TIER_FRAMES[0] as u32 == 0 {
                        let r = g.rung();
                        if r != enc_tier {
                            enc_tier = r;
                            crate::log_err!(encoder.set_bitrate(opus::Bitrate::Bits(TIER_RATES[enc_tier])), "WAVE: wire encoder tier change set_bitrate");
                        }
                    }
                }
                None => {
                    if enc_fill == 0 && pending_tier != enc_tier {
                        enc_tier = pending_tier;
                        if enc_tier != RAW_TIER {
                            crate::log_err!(encoder.set_bitrate(opus::Bitrate::Bits(TIER_RATES[enc_tier])), "WAVE: wire encoder tier change set_bitrate");
                        }
                    }
                }
            }
            // Wire level: the health tally ("tx(mic)" now reads the PLAN level, comparable to the far side's rx tally), and the level the SPEAKER duck reads (post-makeup, so the duck's FULL constant is in plan units; muted zeros read as silence and never duck the speaker).
            let frame_sum = frame.iter().map(|s| s.unsigned_abs() as u64).sum::<u64>();
            // The field's TX side: exactly the frame the far side is getting.
            if is_lead() { crate::wave::live::push_tx(k0, &frame); }
            // SILENT MIC (field 2026-10-10): three seconds of unmuted zeros is a capture that is not capturing — a denied grant on a Mac hands silence with no error. An edge both ways, never a timer: the count is of frames.
            if muted.load(Ordering::Relaxed) {
                silent_run = 0;
            } else if frame_sum == 0 {
                silent_run += 1; // a u32 of 5-ms frames lasts 248 days of one wave
                if silent_run == MIC_SILENT_FRAMES {
                    if is_lead() { super::MIC_SILENT.store(true, Ordering::Relaxed); }
                    crate::logf!("WAVE: the microphone is SILENT — {} unmuted frames in a row measured zero (a denied grant hands silence with no error); the wave screen says so", MIC_SILENT_FRAMES);
                }
            } else {
                if silent_run >= MIC_SILENT_FRAMES {
                    if is_lead() { super::MIC_SILENT.store(false, Ordering::Relaxed); }
                    crate::log("WAVE: the microphone is live again");
                }
                silent_run = 0;
            }
            if is_lead() { crate::platform::audio::note_near_level(crate::platform::audio::mean_abs(&frame) as u32); }
            let enc = if enc_tier == RAW_TIER {
                // Plaid: the frame IS the payload — little-endian i16, no codec in the path.
                frame.iter().flat_map(|s| s.to_le_bytes()).collect()
            } else {
                let mut enc = vec![0u8; TIER_MAX_ENC[enc_tier]];
                match encoder.encode(&frame, &mut enc) {
                    Ok(n) => {
                        enc.truncate(n);
                        enc
                    }
                    Err(e) => {
                        crate::logf!("WAVE: opus encode error: {}", e);
                        continue;
                    }
                }
            };
            match group_tx.as_ref() {
                Some(g) => g.publish(k0, enc_tier, frame, enc),
                None => {
                    // The send below opens and closes this wave's windows on exactly these counts.
                    enc_fill += 1;
                    if enc_fill == TIER_FRAMES[enc_tier] {
                        enc_fill = 0;
                    }
                    outgoing.push((k0, enc_tier, frame, enc));
                }
            }
        }
        // Every group link sends what the lead published since it last looked, its own frames among them for the lead; once the wave is over nothing more goes out.
        if let (Some(g), None) = (group_tx.as_ref(), draining) {
            outgoing = g.since(&mut tx_cursor);
        }
        for (k0, ftier, pre_frame, fenc) in outgoing {
            // A name this link already sent never goes again (the lead passed, and the new lead's microphone can name a frame the old one already published).
            if k0 <= last_sent_k0 {
                continue;
            }
            last_sent_k0 = k0;
            let fno = frame_no(k0);
            // This link's rung for the frame: the encoder's, or plaid where this link's own ladder climbed there (a group's one encode never runs plaid, so the frame's samples ride bare).
            let link_tier = if group_tx.is_some() && pending_tier == RAW_TIER { RAW_TIER } else { ftier };
            let raw_bytes: Vec<u8>;
            let body: &[u8] = if link_tier == RAW_TIER && ftier != RAW_TIER {
                raw_bytes = pre_frame.iter().flat_map(|s| s.to_le_bytes()).collect();
                &raw_bytes
            } else {
                &fenc
            };
            let n = body.len();
            let proc_verdict: u8 = 0;
            tx_energy += pre_frame.iter().map(|s| s.unsigned_abs() as u64).sum::<u64>();
            tx_frames += 1;
            // A frame at another rung than the open window's closes that window first, cut short (only a group's lead changing hands does this); then the frame opens the next.
            let mut appended = false;
            loop {
                let close = if appended {
                    false
                } else if frames_in_window > 0 && link_tier != tier {
                    true
                } else {
                    if frames_in_window == 0 {
                        tier = link_tier;
                        if is_lead() { super::LAST_LINK_TIER.store(tier as u32, Ordering::Relaxed); }
                        window_fno = fno;
                        window_k0 = k0;
                    }
                    if tier == RAW_TIER {
                        raw_out += 1;
                    }
                    if let Some(w) = spool.as_mut() {
                        // The record's stamp is the frame's NAME in true time — the instant the microphone heard its first sample — never the moment it was spooled.
                        let osc = vsf::grid::sample_to_eagle(k0);
                        let gain_q8: u16 = 256;
                        // The archive stream: clean mic pairs encode once at the high rung, the ducking profile rides the record's proc fields (10ms resolution — the gain slews far slower than that).
                        // A group wave keeps ONE archive stream, the lead link's (docs/group-waves.md): packets from two encoders cannot be spliced, so the others write none, and the keep follows the lead as it passes.
                        if !is_lead() {
                            arch_buf.clear();
                            arch_meta = None;
                        } else {
                            if arch_buf.is_empty() {
                                arch_meta = Some((osc, window_id, frames_in_window as u8));
                            }
                            arch_buf.extend_from_slice(&pre_frame);
                            if arch_buf.len() >= 480 {
                                if let (Some(enc2), Some((osc0, wid0, slot0))) = (arch_enc.as_mut(), arch_meta.take()) {
                                    if let Ok(an) = enc2.encode(&arch_buf[..480], &mut arch_pkt) {
                                        if let Some(at) = w.append_seq_proc(super::spool::ARCH_CHAN | super::spool::PROC_FLAG, osc0, Some((wid0, slot0)), Some((gain_q8, proc_verdict)), &arch_pkt[..an]) {
                                            if arch_index.len() >= TX_INDEX_CAP {
                                                arch_index.pop_front();
                                            }
                                            arch_index.push_back((wid0, slot0, at));
                                        }
                                    }
                                }
                                arch_buf.clear();
                            }
                        }
                        // The wire copy spools ONLY when compressed (bit-exact fill service, small); a plaid window reconstructs from its archive record at serve time.
                        if tier != RAW_TIER {
                            if let Some(at) = w.append_seq(0, osc, Some((window_id, frames_in_window as u8)), body) {
                                if tx_index.len() >= TX_INDEX_CAP {
                                    tx_index.pop_front();
                                }
                                tx_index.push_back(SentFrame { seq: window_id, slot: frames_in_window as u8, tier: tier as u8, at });
                            }
                        }
                    }
                    window_buf.extend_from_slice(&(n as u16).to_le_bytes());
                    window_buf.extend_from_slice(body);
                    window_buf.resize((frames_in_window + 1) * tier_slot(tier), 0);
                    frames_in_window += 1;
                    appended = true;
                    // A group link's windows end on the grid (the frame before a multiple of the window's length), so the one encoder's rung moves between every link's windows at once.
                    frames_in_window == TIER_FRAMES[tier] || (group_tx.is_some() && fno.wrapping_add(1) % TIER_FRAMES[tier] as u32 == 0)
                };
                if close {
                    // A window cut short keeps its full geometry: the empty slots carry length zero, which the receiver skips.
                    window_buf.resize(TIER_FRAMES[tier] * tier_slot(tier), 0);
                    // PIGGYBACK BUNDLE (flag day, 2026-08-20): ONE datagram per window — sealed payload [ctrl:1][source(N)][repair(N−1)]. Halves the packet rate (per-packet header cost was 19% of the floor wire), and the window's two copies now ride datagrams one window APART, so a burst must kill two consecutive datagrams to lose audio — strictly better than the old back-to-back pair. Steady-state latency unchanged: the source still ships the instant the window closes; only loss RECOVERY waits one extra window. seq = window id (the nonce, the step index, everything); ctrl = tier_src:3 | rep_present:1<<3 | tier_rep:3<<4 — THREE-bit tier fields so the ladder can grow to 8 rungs (survival rung below, stereo rung above) WITHOUT another flag day; a rung switch between windows makes the two symbols different sizes, which is why the tiers ride explicitly at all.
                    // Plaid ships the window bare (no fountain, no repair — a lost datagram is a skipped 5 ms); every other rung is one source symbol + the repair of two windows back.
                    let (source, own_repair): (Vec<u8>, Vec<u8>) = if tier == RAW_TIER {
                        (window_buf.clone(), Vec::new())
                    } else {
                        let fec = raptorq::Encoder::new(&window_buf, oti(tier));
                        let pkts = fec.get_encoded_packets(REPAIR_PACKETS);
                        (pkts[0].data().to_vec(), pkts[1].data().to_vec())
                    };
                    // An empty entry is a plaid window's placeholder: it keeps the two-back spacing honest and never flags a repair.
                    let rep = if repair_queue.len() >= 2 { repair_queue.pop_front() } else { None };
                    let rep = rep.filter(|(_, _, r)| !r.is_empty());
                    let mut payload = Vec::with_capacity(9 + tier_window_bytes(tier) * 2);
                    let ctrl = tier as u8
                        | rep
                            .as_ref()
                            .map_or(0, |(rt, _, _)| 0b1000 | ((*rt as u8) << 4));
                    payload.push(ctrl);
                    // The windows' NAMES: the source window's first frame number, then the repaired window's.
                    payload.extend_from_slice(&window_fno.to_le_bytes());
                    if let Some((_, rf, _)) = &rep {
                        payload.extend_from_slice(&rf.to_le_bytes());
                    }
                    payload.extend_from_slice(&source);
                    if let Some((_, _, r)) = &rep {
                        payload.extend_from_slice(r);
                    }
                    // LINK TAIL: our stamp, the peer's newest stamp echoed, and how long we held it — the receiver subtracts the hold from its own round trip.
                    {
                        let now_us = start_instant.elapsed().as_micros() as u32; // the algorithm: a wrapping µs stamp, differences taken modulo 2^32
                        let (echo, hold) = match peer_stamp {
                            Some((st, at)) => (st, at.elapsed().as_micros().min(u16::MAX as u128) as u16), // saturates: the receiver skips a saturated hold rather than trust it
                            None => (0, 0),
                        };
                        // Capture → send on OUR clock: how long the window's first frame waited from the microphone to the wire.
                        budget_cap_sum += vsf::grid::eagle_to_sample(crate::network::time_base::now_osc()) - window_k0;
                        budget_cap_n += 1;
                        payload.extend_from_slice(&now_us.to_le_bytes());
                        payload.extend_from_slice(&echo.to_le_bytes());
                        payload.extend_from_slice(&hold.to_le_bytes());
                        // The peer-loss byte: OUR windows lost over the last second (the 1 s cadence resets the baseline) — what the peer's tier should answer to.
                        // `tail_lost_base` is a snapshot of this same monotone counter, so the difference is exact.
                        // WHY `.min(255)`: the peer-loss field is ONE BYTE on the wire, and a stalled cadence can span more than a second's windows (200 at the 5 ms rung, more after a stall).
                        // PROOF: the byte saturates at "at least 255 lost" rather than wrapping a heavy loss into a light one.
                        payload.push((windows_lost - tail_lost_base).min(255) as u8);
                        // Once a second, the latency tail: our l in whole ms (saturating — an l past 65 s is a broken stream, never a wrapped short one).
                        if send_l_tail {
                            send_l_tail = false;
                            let l_ms = crate::platform::audio::play_latency_slot(far).map_or(u16::MAX, |l| (l.max(0) / 48).min(u16::MAX as i64 - 1) as u16);
                            payload.extend_from_slice(&l_ms.to_le_bytes());
                        }
                    }
                    let seq = window_id;
                    tx_chain.advance_to(StepChain::step_for_seq(seq));
                    if let Some(wire) = packet::seal(&tx_chain, seq, &payload) {
                        if !super::send_media(wire, peer) {
                            crate::log("WAVE: media TX channel gone — engine stopping");
                            stop.store(true, Ordering::SeqCst);
                        }
                        pkts_out += 1;
                    }
                    // The repair symbol rides the NEXT window's datagram. The final window's repair never ships (the wave ended); its ~20-40ms tail is protected only by its source — accepted.
                    repair_queue.push_back((tier, window_fno, own_repair));
                    window_id = window_id.wrapping_add(1);
                    window_buf.clear();
                    frames_in_window = 0;
                }
                if appended {
                    break;
                }
            }
        }

        {
            let rendered = crate::platform::audio::render_frames_total();
            if rendered != stall_mark.0 {
                stall_mark = (rendered, rx_queued_frames);
            } else if rx_queued_frames - stall_mark.1 >= 400 && crate::platform::audio::has_render() && is_lead() {
                // Only a speaker that EXISTS can stall (field 2026-10-17, Emma's Arch box: no render device at all, and this rebuilt nothing every 2 s for the whole wave).
                crate::logf!("WAVE: the speaker stopped rendering — {} far frame(s) queued since its last frame; rebuilding the audio streams", rx_queued_frames - stall_mark.1);
                crate::platform::audio::rebuild_streams();
                stall_mark = (rendered, rx_queued_frames);
            }
        }
        // ---- The render trace: every frame the DAC got since the last pass → the spool's render channel; a trace line every 20 traced frames (100 ms of render), a COUNT edge, never a timer. ----
        if profile {
            for t in crate::platform::audio::take_render_trace() {
                trace_gain_min = trace_gain_min.min(t.gain_q32);
                trace_gain_max = trace_gain_max.max(t.gain_q32);
                trace_frames += 1;
                if let Some(w) = spool.as_mut() {
                    let gain_q8 = (t.gain_q32 >> 24).min(u16::MAX as i64) as u16; // Q32 → 8.8: unity 2^32 → 256
                    let mut le = Vec::with_capacity(t.pcm.len() * 2);
                    for v in &t.pcm {
                        le.extend_from_slice(&v.to_le_bytes());
                    }
                    w.append_seq_proc(super::spool::RENDER_CHAN | super::spool::RAW_FLAG, vsf::grid::sample_to_eagle(t.name), None, Some((gain_q8, t.missing.min(255) as u8)), &le);
                }
                if trace_frames % 20 == 0 {
                    trace_lines += 1;
                    let (_, depth, misses, late) = crate::platform::audio::jitter_stats_slot(far);
                    let (near, far_env) = crate::platform::audio::envelopes();
                    let permille = |g: i64| (g >> 22) * 1000 / 1024;
                    crate::logf!(
                        "WAVE: trace #{} — ages {}..{} ms, L {} ms, l {} ms, slips +{} −{}, waiting {}, misses {}, late {}, lost {}, gain {}..{}‰, near {}, far {}, knee {}, depth {}‰, tier {}, re-anchors {}",
                        trace_lines,
                        if trace_age_min == i64::MAX { -1 } else { trace_age_min / 48 },
                        if trace_age_max == i64::MIN { -1 } else { trace_age_max / 48 },
                        crate::platform::audio::play_target_slot(far).map_or(-1, |v| v / 48),
                        crate::platform::audio::play_latency_slot(far).map_or(-1, |v| v / 48),
                        crate::platform::audio::slips_slot(far).1,
                        crate::platform::audio::slips_slot(far).0,
                        depth,
                        misses,
                        late,
                        windows_lost,
                        permille(trace_gain_min),
                        permille(trace_gain_max),
                        near,
                        far_env,
                        crate::platform::audio::expand_knee(),
                        crate::platform::audio::duck_depth_permille(),
                        tier,
                        reanchors
                    );
                    trace_age_min = i64::MAX;
                    trace_age_max = i64::MIN;
                    trace_gain_min = i64::MAX;
                    trace_gain_max = i64::MIN;
                }
            }
        }
        // ---- RX: sealed packets → fountain windows → opus → speaker ----
        while let Ok((bytes, src, rx_at)) = sink_rx.try_recv() {
            // DROP-REASON TALLY (docs/waves.md diagnostics): every RX reject below is a silent `continue`, so a dead wave is indistinguishable at engine-down between "packets never reached this device" (addressing/NAT) and "packets arrived but won't decrypt" (basket-secret desync). Count them apart. Field 2026-08-19: a wave went Active but engine-down read "0 in" with zero other signal — this tally is the tripwire that says which half broke. `rx_seen` counts datagrams the recv-worker fast-path actually handed us (magic already matched), so `rx_seen > 0 && pkts_in == 0` = arrived-but-undecryptable = secret mismatch; `rx_seen == 0` = never arrived = look at the target address / relay.
            rx_seen += 1;
            let Some((header, sealed)) = packet::parse_header(&bytes) else {
                rx_drop_parse += 1;
                continue;
            };
            // FILL datagram: its own chain; carries the peer's window count + flags, their requests (we owe those windows), and served windows (ours to record).
            if header.fill {
                let Some(payload) = packet::open(&mut rx_fill, &header, sealed) else {
                    rx_drop_open += 1;
                    continue;
                };
                let Some(msg) = fill_decode(&payload) else {
                    rx_drop_shape += 1;
                    continue;
                };
                peer_fills = true;
                peer_windows = Some(msg.windows);
                peer_draining = msg.draining;
                peer_satisfied = msg.satisfied;
                // (The fill-ask count used to drive the off-LAN plaid probation drop; the raw rung is LAN-only now.) FILL_REQ_PER_PACKET asks
                for r in msg.reqs {
                    if serve_queue.len() < FILL_WANTED_CAP {
                        serve_queue.insert(r);
                    }
                }
                for (seq, tier_b, fno, bytes) in msg.fills {
                    if tier_b == FILL_NACK {
                        if wanted.remove(&seq) {
                            fills_nacked += 1;
                        }
                        continue;
                    }
                    let t = tier_b as usize;
                    if t >= TIER_RATES.len() || bytes.len() != tier_window_bytes(t) || have_get(&rx_have, seq) {
                        continue;
                    }
                    if let Some(w) = spool.as_mut() {
                        // A fill is named like the live window it replaces: the sender's frame number, so it slots at its microphone instant.
                        let win_k0 = unwrap_frame_no(fno) * super::align::FRAME;
                        for slot in 0..TIER_FRAMES[t] {
                            let osc = vsf::grid::sample_to_eagle(win_k0 + slot as i64 * super::align::FRAME);
                            let base = slot * tier_slot(t);
                            let n = u16::from_le_bytes(bytes[base..base + 2].try_into().unwrap()) as usize;
                            if n == 0 || n > TIER_MAX_ENC[t] || (t == RAW_TIER && n != RAW_FRAME_BYTES) {
                                continue;
                            }
                            let chan = 1 | super::spool::FILL_FLAG | if t == RAW_TIER { super::spool::RAW_FLAG } else { 0 };
                            w.append_seq(chan, osc, Some((seq, slot as u8)), &bytes[base + 2..base + 2 + n]);
                        }
                    }
                    have_set(&mut rx_have, seq);
                    wanted.remove(&seq);
                    if draining.is_some() {
                        fills_got_drain += 1;
                    } else {
                        fills_got_live += 1;
                    }
                }
                continue;
            }
            // No wave-id or direction check — both live in the key now: the AEAD below is the whole gate (a stale wave's straggler or a cross-direction packet just fails to open).
            let Some(payload) = packet::open(&mut rx_chain, &header, sealed) else {
                rx_drop_open += 1;
                continue; // wrong key/step/tamper — silence, never a guess
            };
            pkts_in += 1;
            if solo {
                super::LAST_MEDIA_RX_OSC.store(vsf::eagle_time_oscillations(), Ordering::Relaxed);
            }
            super::SLOT_LINKS.at(far).rx_osc.store(vsf::eagle_time_oscillations(), Ordering::Relaxed);
            // Authenticated source: the peer's address follows its packets (NAT rebind / future handoff, no signaling needed).
            // FORWARD-PROGRESS GATE (2026-09-07, the address-trust doctrine): the step ratchet already kills cross-step replays, but a CURRENT-step packet replayed from an attacker's address would open fine and re-point our TX — so only a strictly-newer seq may steer. An off-path attacker never has a newer authentic packet; an on-path one could already drop the stream, gaining nothing.
            let newer = rx_max_seq.map_or(true, |m| header.seq > m);
            if newer {
                let first = rx_max_seq.is_none();
                rx_max_seq = Some(header.seq);
                if src == peer {
                    peer_heard_at = std::time::Instant::now();
                }
                // A WORKING PATH IS KEPT (field 2026-11-30, Emma and the MacBook: the MacBook's packets arrived from its LAN v4 and its v6 by turns, and every turn re-pointed Emma's TX): the first packet aims TX, and after that TX follows a new source only once the path it is on has gone quiet for FOLLOW_AFTER_QUIET; packets from the other source are opened all the while.
                let quiet = peer_heard_at.elapsed() >= FOLLOW_AFTER_QUIET;
                if src != peer && src != crate::network::status::RELAY_ADDR && (first || quiet) {
                    crate::logf!("WAVE: peer media now from {} (was {}{})", src, peer, if first { "" } else { ", quiet" });
                    peer = src;
                    peer_heard_at = std::time::Instant::now();
                    if solo { super::set_wave_tx_addr(Some(peer)); }
                    super::set_slot_tx_addr(far, Some(peer));
                    super::set_media_sink_peer(sink_gen, peer);
                    // PLAID FOLLOWS THE PATH (field 2026-09-14 01:42, Emma/Nick: the answering side's engine started aimed at 0.0.0.0 — "plaid off — not a LAN path" — and stayed off for the whole wave after media re-pointed to the origin's LAN address; the origin ran plaid the other way). The gate is re-evaluated on every re-point: a LAN-class peer arms it, a WAN one disarms it (the ladder's next climb or drop honours the new answer).
                    let lan = lan_class(peer, &lan_prefixes);
                    if lan != plaid_allowed {
                        crate::logf!("WAVE: plaid {} — the path is now {}", if lan { "armed" } else { "off" }, if lan { "LAN-class" } else { "not LAN-class" });
                        plaid_allowed = lan;
                        if !lan && pending_tier == RAW_TIER {
                            // Raw PCM must not ride a WAN path: step down to the top codec rung at the next window boundary.
                            pending_tier = RAW_TIER - 1;
                            last_tier_change = std::time::Instant::now();
                        }
                    }
                }
            }
            // Bundle payload: [ctrl:1][source(seq)][repair(seq−1) if flagged]. seq IS the window id; the ctrl byte names both rungs (a rung switch between windows makes the two symbols different sizes, so length alone is ambiguous). The EXACT-length check is LOAD-BEARING: raptorq panics on mis-sized symbols, so nothing unchecked may reach a decoder.
            if payload.is_empty() {
                rx_drop_shape += 1;
                continue;
            }
            let ctrl = payload[0];
            let tier_src = (ctrl & 0b111) as usize;
            if is_lead() { super::LAST_PEER_TIER.store(tier_src as u32, Ordering::Relaxed); }
            let rep_present = ctrl & 0b1000 != 0;
            let tier_rep = ((ctrl >> 4) & 0b111) as usize;
            // Bounds-check BEFORE any geometry lookup: a rung this build doesn't know (a newer peer's future ladder entry) is a shape-drop, never an index panic — which also makes ADDING rungs a graceful degrade instead of a flag day.
            if tier_src >= TIER_RATES.len() || (rep_present && (tier_rep >= TIER_RATES.len() || tier_rep == RAW_TIER)) {
                rx_drop_shape += 1;
                continue;
            }
            let src_len = tier_window_bytes(tier_src);
            // [ctrl][fno src u32][fno rep u32 if flagged][source][repair if flagged][tail]
            let names = if rep_present { 8 } else { 4 };
            let expected = 1 + names + src_len + if rep_present { tier_window_bytes(tier_rep) } else { 0 };
            if payload.len() != expected && payload.len() != expected + LINK_TAIL && payload.len() != expected + LINK_TAIL_V2 && payload.len() != expected + LINK_TAIL_V3 {
                rx_drop_shape += 1;
                continue;
            }
            // Link tail (a pre-tail peer sends none, a v96 peer sends 10 bytes, a loss-byte peer 11 — every shape still parses): remember their stamp for our echo, and turn their echo of ours into an RTT sample.
            if payload.len() >= expected + LINK_TAIL {
                let t = &payload[expected..];
                let stamp = u32::from_le_bytes([t[0], t[1], t[2], t[3]]);
                let echo = u32::from_le_bytes([t[4], t[5], t[6], t[7]]);
                let hold = u16::from_le_bytes([t[8], t[9]]) as u32;
                peer_stamp = Some((stamp, rx_at));
                // The peer-loss byte: their receive of OUR transmit over their last second. >0 = our tier is too hot for the path RIGHT NOW.
                if t.len() >= LINK_TAIL_V3 {
                    let l_ms = u16::from_le_bytes([t[11], t[12]]);
                    if is_lead() { super::LAST_PEER_L_MS.store(if l_ms == u16::MAX { u32::MAX } else { l_ms as u32 }, Ordering::Relaxed); }
                }
                if t.len() >= LINK_TAIL_V2 {
                    peer_sends_loss = true;
                    let lost = t[10] as u32;
                    if lost > 0 {
                        peer_loss_sec_max = peer_loss_sec_max.max(lost);
                        peer_loss_max_wave = peer_loss_max_wave.max(lost);
                        last_peer_loss_at = Some(std::time::Instant::now());
                    }
                }
                if echo != 0 && hold != u16::MAX as u32 {
                    // WHY/PROOF: `rx_at` is the socket thread's stamp, and a datagram queued before the engine started carries one older than `start_instant` — that reads as 0 µs, not a panic in a std that reinstates it.
                    let now_us = rx_at.saturating_duration_since(start_instant).as_micros() as u32;
                    let rtt_us = now_us.wrapping_sub(echo).wrapping_sub(hold);
                    let rtt = (rtt_us + 500) / 1000; // the rest of the link logic reads whole ms
                    if rtt_us < 10_000_000 {
                        if recent_rtt_us.len() == L_WINDOW {
                            recent_rtt_us.pop_front();
                        }
                        recent_rtt_us.push_back(rtt_us);
                        rtt_min = rtt_min.min(rtt);
                        rtt_max = rtt_max.max(rtt);
                        rtt_ema = if rtt_n == 0 { rtt as f32 } else { rtt_ema + (rtt as f32 - rtt_ema) * 0.05 };
                        rtt_n += 1;
                        win_rtt_min = win_rtt_min.min(rtt);
                        win_rtt_max = win_rtt_max.max(rtt);
                        win_rtt_n += 1;
                        verdict_rtt_n += 1;
                        // Delay-gradient buckets: min per 100 ms; a stale ring (no samples for >1 s) restarts.
                        slope_bucket_min = slope_bucket_min.min(rtt);
                        let aged = slope_bucket_at.elapsed();
                        if aged >= std::time::Duration::from_secs(1) {
                            slope_buckets.clear();
                            slope_bucket_at = std::time::Instant::now();
                            slope_bucket_min = rtt;
                        } else if aged >= std::time::Duration::from_millis(100) {
                            if slope_buckets.len() >= 10 {
                                slope_buckets.pop_front();
                            }
                            slope_buckets.push_back(slope_bucket_min);
                            slope_bucket_at = std::time::Instant::now();
                            slope_bucket_min = u32::MAX;
                        }
                    }
                }
            }
            let fno_src = u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]);
            let fno_rep = if rep_present { u32::from_le_bytes([payload[5], payload[6], payload[7], payload[8]]) } else { 0 };
            let body = &payload[1 + names..expected];
            // Feed the source symbol to window seq, and the piggybacked repair to window seq−2 (two back for burst diversity — see repair_queue) — same per-symbol pipeline for both (dedup → fountain → slot walk → Opus → climb evidence).
            let mut inputs: [(u32, usize, u32, u32, &[u8]); 2] =
                [(header.seq, tier_src, 0, fno_src, &body[..src_len]), (0, 0, 1, 0, &[])];
            let n_inputs = if rep_present && header.seq > 1 {
                inputs[1] = (header.seq - 2, tier_rep, 1, fno_rep, &body[src_len..]);
                2
            } else {
                1
            };
            for &(wid, wtier, esi, wfno, sym) in inputs.iter().take(n_inputs) {
                let np = *next_play.get_or_insert(wid);
                if wid < np || rx_done.contains_key(&wid) {
                    continue; // already played or already decoded
                }
                // Plaid windows arrive whole — the symbol IS the window, no fountain state to keep.
                let decoded: Option<(usize, u32, Vec<u8>)> = if wtier == RAW_TIER {
                    if esi != 0 {
                        continue;
                    }
                    Some((RAW_TIER, wfno, sym.to_vec()))
                } else {
                    let ep = raptorq::EncodingPacket::new(raptorq::PayloadId::new(0, esi), sym.to_vec());
                    let entry = rx_decoders
                        .entry(wid)
                        .or_insert_with(|| (wtier, wfno, raptorq::Decoder::new(oti(wtier))));
                    let dtier = entry.0;
                    // A same-window symbol at a DIFFERENT rung can't happen from a healthy sender (rung switches land on window boundaries) — feeding it would panic the decoder, so it's a shape drop.
                    if dtier != wtier {
                        rx_drop_shape += 1;
                        continue;
                    }
                    let dfno = entry.1;
                    entry.2.decode(ep).map(|d| (dtier, dfno, d))
                };
                if let Some((dtier, dfno, data)) = decoded {
                    // The SENDER's name for this window's first frame, unwrapped against our clock — every frame below is spooled at the instant ITS microphone heard it, so both parties' channels line up at mic time.
                    let win_k0 = unwrap_frame_no(dfno) * super::align::FRAME;
                    // How old the window's first frame is on arrival — L's evidence.
                    let since_rx = (rx_at.elapsed().as_micros() as i64) * 48 / 1000; // samples since the socket saw the packet that completed it
                    let age = vsf::grid::eagle_to_sample(crate::network::time_base::now_osc()) - since_rx - win_k0;
                    // The repair copy rides two windows behind its source (repair_queue): L leaves room for it, or the backup would routinely land just after its slot and save nothing.
                    let repair_slack = 2 * TIER_FRAMES[dtier] as i64 * super::align::FRAME;
                    // A CLOCK STEP (Nick 2026-10-02, the Emma wave that played at 2x): an age under the floor by more than the whole jitter margin means the sender's names jumped ahead of our clock — no path delivers a frame before it was captured.
                    // The 1-in-256 window would hold the old L for seconds while l raced at two names a sample; instead the window restarts from THIS arrival (the first-arrival rule) and playout forgets its cursor (platform::audio::reanchor_playout).
                    if play_target_last != i64::MIN && !recent_ages.is_empty() && names_stepped(budget_floor, play_target_last, age) {
                        reanchors += 1;
                        crate::logf!(
                            "WAVE: clock step — this window's age {} ms sits under the floor {} ms by more than the margin; names jumped ahead, L restarts from this arrival and the cursor re-anchors (#{})",
                            age / 48,
                            budget_floor / 48,
                            reanchors
                        );
                        recent_ages.clear();
                        crate::platform::audio::reanchor_playout_slot(far);
                    }
                    // The window holds five seconds of arrivals at this rung (see L_WINDOW_FRAMES); a rung change resizes it at the next arrival.
                    let window_cap = (L_WINDOW_FRAMES / TIER_FRAMES[dtier]).max(L_WINDOW); // every TIER_FRAMES entry is at least 1
                    while recent_ages.len() >= window_cap {
                        recent_ages.pop_front();
                    }
                    recent_ages.push_back(age);
                    trace_age_min = trace_age_min.min(age);
                    trace_age_max = trace_age_max.max(age);
                    let l_core = target_latency(&recent_ages);
                    budget_floor = recent_ages.iter().copied().min().unwrap_or(0);
                    budget_core = l_core;
                    budget_slack = repair_slack;
                    // PLUS THE OUTPUT LEAD: a frame is read at its render CALLBACK, which runs the output lead ahead of the DAC instant l is measured at — so L must cover arrival + that lead, or a device with a deep output buffer (Emma's voice path, 220 ms) finds every frame already past (2026-09-29).
                    let ahead = crate::platform::audio::output_ahead().unwrap_or(0);
                    play_target_last = l_core + repair_slack + ahead;
                    crate::platform::audio::set_play_target_slot(far, play_target_last);
                    rx_decoders.remove(&wid);
                    for slot in 0..TIER_FRAMES[dtier] {
                        let base = slot * tier_slot(dtier);
                        let n = u16::from_le_bytes(data[base..base + 2].try_into().unwrap()) as usize;
                        if n == 0 || n > TIER_MAX_ENC[dtier] {
                            continue;
                        }
                        let body = &data[base + 2..base + 2 + n];
                        if dtier == RAW_TIER {
                            if n != RAW_FRAME_BYTES {
                                continue;
                            }
                            let pcm: Vec<i16> = body.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
                            // Received plaid compresses BEFORE it rests (the symmetric half of the ordering fix): high-end 5ms Opus into the spool instead of raw PCM — plaid now exists on the wire alone, and at N participants the receive side was N−1 plaid streams of disk.
                            if let Some(w) = spool.as_mut() {
                                let done = rx_arch_enc.as_mut().and_then(|e| e.encode(&pcm, &mut rx_arch_pkt).ok()).map(|an| {
                                    w.append_seq(1, vsf::grid::sample_to_eagle(win_k0 + slot as i64 * super::align::FRAME), Some((wid, slot as u8)), &rx_arch_pkt[..an]);
                                });
                                if done.is_none() {
                                    w.append_seq(1 | super::spool::RAW_FLAG, vsf::grid::sample_to_eagle(win_k0 + slot as i64 * super::align::FRAME), Some((wid, slot as u8)), body);
                                }
                            }
                            rx_energy += pcm.iter().map(|v| v.unsigned_abs() as u64).sum::<u64>();
                            rx_frames += 1;
                            raw_in += 1;
                            if draining.is_none() {
                                crate::wave::live::push_rx_slot(far, win_k0 + slot as i64 * super::align::FRAME, &pcm);
                                crate::platform::audio::queue_named_slot(far, win_k0 + slot as i64 * super::align::FRAME, pcm);
                                rx_queued_frames += 1;
                            }
                            continue;
                        }
                        if let Some(w) = spool.as_mut() {
                            w.append_seq(1, vsf::grid::sample_to_eagle(win_k0 + slot as i64 * super::align::FRAME), Some((wid, slot as u8)), body);
                        }
                        let mut pcm = vec![0i16; FRAME_SAMPLES];
                        match decoder.decode(body, &mut pcm, false) {
                            Ok(s) if s == FRAME_SAMPLES => {
                                rx_energy += pcm.iter().map(|v| v.unsigned_abs() as u64).sum::<u64>();
                                rx_frames += 1;
                                // Into named playout the moment it decodes: whether it is still in time is the speaker's question, answered by its name — the name of the INPUT it carries, the codec's lookahead behind the wire name.
                                if draining.is_none() {
                                    crate::wave::live::push_rx_slot(far, win_k0 + slot as i64 * super::align::FRAME - codec_delay, &pcm);
                                    crate::platform::audio::queue_named_slot(far, win_k0 + slot as i64 * super::align::FRAME - codec_delay, pcm);
                                    rx_queued_frames += 1;
                                }
                            }
                            Ok(_) | Err(_) => {}
                        }
                    }
                    // (The jitter target is the loss loop's, set in the play loop below; the arrival granularity is its floor.)
                    // Tell the jitter buffer the arrival granularity: a target below the window size structurally underruns between datagrams (the wave-start latency ratchet, field 2026-09-08).
                    rx_done.insert(wid, ());
                    have_set(&mut rx_have, wid);
                    wanted.remove(&wid);
                    // Receive-side cleanliness is the climb evidence (channel proxy — see the ladder comment): a full streak of completed windows earns one rung up.
                    clean_rx_windows += 1;
                    let now = std::time::Instant::now();
                    let held = now.duration_since(last_tier_change) >= CLIMB_HOLD
                        && last_tier_drop.map_or(true, |t| now.duration_since(t) >= DROP_HOLD);
                    // PEER-CLEAN gates every climb from a loss-byte peer: their receive of us, quiet for the hold (10 s for the raw rung) — our own clean rx says nothing about the direction this tier controls.
                    let peer_quiet = |d: std::time::Duration| !peer_sends_loss || last_peer_loss_at.map_or(true, |t| now.duration_since(t) >= d);
                    let next = pending_tier + 1;
                    let need = if next == RAW_TIER { PLAID_CLIMB_CLEAN_WINDOWS } else { CLIMB_CLEAN_WINDOWS };
                    // The raw rung is a LAN rung: nothing beyond 128 kbps off a LAN-class direct path, whatever the headroom says.
                    // NO PLAID UNDER LOSS (owner 2026-11-30: Emma's receive showed 53 lost windows of 256 and climbed to plaid 2.7 s later on one clean second): the raw rung also wants the whole loss ring clean.
                    let ring_clean = loss_bits.iter().all(|w| *w == 0);
                    let allowed = next < TIER_RATES.len() && (next != RAW_TIER || (plaid_allowed && ring_clean));
                    let peer_ok = if next == RAW_TIER { peer_quiet(std::time::Duration::from_secs(10)) } else { peer_quiet(CLIMB_HOLD) };
                    // Delay-gradient climb gate: a building queue (slope past calm) bars every climb — the earliest congestion signal there is.
                    let slope_calm = slope_buckets.len() < 5 || {
                        let (f, b) = (*slope_buckets.front().unwrap() as f32, *slope_buckets.back().unwrap() as f32);
                        (b - f) / ((slope_buckets.len() - 1) as f32 * 0.1) <= SLOPE_CLIMB_MS_PER_SEC
                    };
                    if clean_rx_windows >= need && held && allowed && peer_ok && slope_calm {
                        pending_tier = next;
                        clean_rx_windows = 0;
                        tier_ups += 1;
                        last_tier_change = now;
                        if pending_tier == RAW_TIER {
                            crate::log("WAVE: tier up → plaid (raw 48 kHz PCM, 768 kbps, one 5 ms frame per datagram)");
                        } else {
                            crate::logf!("WAVE: tier up → {} kbps", TIER_RATES[pending_tier] / 1000);
                        }
                    }
                }
            }
        }

        // ---- Play in strict window order; a hole with two later windows complete is LOST (skip — dry queue = silence). ----
        if let Some(np) = next_play {
            let mut np = np;
            loop {
                if rx_done.remove(&np).is_some() {
                    // The frames already went to named playout at decode; this walk is the loss bookkeeping (the loop, fills, the ladder) in window order. THE LEVEL PLAN: nothing adaptive on RX — the wire arrived at plan level, the speaker duck and the rocker are the only hands on it.
                    // Loss loop: a played window slot (an underrun since the last slot counts as lost — silence reached the ear either way).
                    let underruns = crate::platform::audio::jitter_stats_slot(far).2;
                    let lost = underruns > last_underruns;
                    last_underruns = underruns;
                    jitter_target = loss_loop_step(far, &mut loss_bits, &mut loss_pos, &mut loss_integ, lost, TIER_FRAMES[tier]);
                    np = np.wrapping_add(1);
                } else if rx_done.range(np..).nth(1).is_some() {
                    // Two completed windows beyond the hole — declare it lost, move on.
                    windows_lost += 1;
                    // …and ask for it back for the recording (the peer spooled what it sent).
                    if !have_get(&rx_have, np) && wanted.len() < FILL_WANTED_CAP {
                        wanted.insert(np);
                    }
                    let underruns = crate::platform::audio::jitter_stats_slot(far).2;
                    last_underruns = underruns;
                    jitter_target = loss_loop_step(far, &mut loss_bits, &mut loss_pos, &mut loss_integ, true, TIER_FRAMES[tier]);
                    // A HOLE PLAYS AS ITS OWN SILENCE (Nick 2026-09-25: "if it's not there, don't play it … no fade in either. honest and clean"): nothing is queued for it — named playout renders zeros for names it does not hold, at exactly their instants. No repeated frame, no fade-out, no fade-in.
                    // A lost window restarts the climb evidence; it is the AIMD drop edge only when losses cluster (LOSSES_TO_DROP inside LOSS_WINDOW) — one lost pair on a clean channel is noise, not congestion.
                    clean_rx_windows = 0;
                    let now = std::time::Instant::now();
                    recent_losses.push_back(now);
                    while recent_losses.front().is_some_and(|t| now.duration_since(*t) > LOSS_WINDOW) {
                        recent_losses.pop_front();
                    }
                    // Plaid drops on a loss RATE (the crispies are the deal); every Opus rung drops on a clustered pair — and never twice inside DROP_HOLD (2026-09-10: one burst of lost windows cascaded plaid → 128 → 64 → 32 → 16 in a single tick; one rung per burst is the rule).
                    // Plaid (a LAN rung now) tolerates the crispies — a loss RATE drops it; every Opus rung drops on a clustered pair.
                    let need = if pending_tier == RAW_TIER { PLAID_LOSSES_TO_DROP } else { LOSSES_TO_DROP };
                    let drop_held = last_tier_drop.map_or(true, |t| now.duration_since(t) >= DROP_HOLD);
                    // Against a loss-byte peer, OUR rx loss no longer drops OUR tier (the cross-wired loop that flapped Nick's innocent tx while his rx drowned) — the peer's byte drives the drop in the 1 s cadence below. A v96 peer keeps the old local governance.
                    if !peer_sends_loss && recent_losses.len() >= need && drop_from(pending_tier, tier, grouped) > 0 && drop_held {
                        // WHY/PROOF: the ladder's floor — a loss at the bottom rung stays at the bottom rung (0), never wraps to a rung that does not exist.
                        pending_tier = drop_from(pending_tier, tier, grouped).saturating_sub(DROP_RUNGS_ON_LOSS);
                        tier_downs += 1;
                        last_tier_change = now;
                        last_tier_drop = Some(now);
                        recent_losses.clear();
                        crate::logf!(
                            "WAVE: tier down → {} kbps ({} windows lost within {}s)",
                            TIER_RATES[pending_tier] / 1000,
                            need,
                            LOSS_WINDOW.as_secs()
                        );
                    }
                    rx_decoders.remove(&np);
                    np = np.wrapping_add(1);
                } else {
                    break;
                }
            }
            next_play = Some(np);
            // Prune stale fountain state behind the play head.
            rx_decoders.retain(|w, _| *w >= np);
        }

        // ---- FILL plane TX: requests for what we lost, the windows the peer asked for, and (draining) the flags that let both sides finish. ----
        {
            // Drain: the tail — every window from the play head to the peer's final count that never arrived — joins the wanted set as the peer's count becomes known.
            if let (Some(_), Some(pw), Some(np)) = (draining, peer_windows, next_play) {
                let mut s = np;
                while s < pw && wanted.len() < FILL_WANTED_CAP {
                    if !have_get(&rx_have, s) && !rx_done.contains_key(&s) {
                        wanted.insert(s);
                    }
                    s = s.wrapping_add(1);
                }
            }
            let req_every = if draining.is_some() { FILL_REQ_DRAIN } else { FILL_REQ_LIVE };
            let mut reqs: Vec<u32> = Vec::new();
            // Beyond the live horizon only the drain asks (see FILL_LIVE_HORIZON_MS).
            let live_fills_useful = draining.is_some() || rtt_n == 0 || rtt_ema <= FILL_LIVE_HORIZON_MS;
            if peer_fills && !wanted.is_empty() && live_fills_useful && last_req_tx.elapsed() >= req_every {
                // Round-robin thru the wanted set so a nack-less peer (or a lost request) never starves the rest.
                let mut it = wanted.range(wanted_cursor..).chain(wanted.range(..wanted_cursor));
                for _ in 0..FILL_REQ_PER_PACKET {
                    match it.next() {
                        Some(w) => reqs.push(*w),
                        None => break,
                    }
                }
                if let Some(last) = reqs.last() {
                    wanted_cursor = last.wrapping_add(1);
                }
                last_req_tx = std::time::Instant::now();
                fills_asked += reqs.len() as u64;
            }
            let mut fills: Vec<(u32, u8, u32, Vec<u8>)> = Vec::new();
            let mut budget = FILL_PACKET_BUDGET;
            while let Some(seq) = serve_queue.iter().next().copied() {
                let served = serve_window(&params, &mut spool_reader, &tx_index, seq).or_else(|| serve_window_from_archive(&params, &mut spool_reader, &arch_index, &mut arch_dec, seq));
                let cost = 9 + served.as_ref().map_or(0, |(_, _, b)| b.len());
                if cost > budget && !fills.is_empty() {
                    break;
                }
                serve_queue.remove(&seq);
                // WHY: the gate above lets the FIRST fill through even when it alone exceeds the budget — a window larger than the budget must still be servable.
                // PROOF: that fill spends the budget to zero; a plain subtraction would wrap it to ~2^64 and let every queued fill through.
                budget = budget.saturating_sub(cost);
                match served {
                    Some((t, fno, b)) => {
                        fills.push((seq, t, fno, b));
                        fills_served += 1;
                        if draining.is_some() {
                            fills_served_drain += 1;
                        }
                    }
                    None => fills.push((seq, FILL_NACK, 0, Vec::new())),
                }
            }
            let heartbeat = draining.is_some() && last_fill_tx.elapsed() >= FILL_HEARTBEAT;
            if fill_hello_due || heartbeat || !reqs.is_empty() || !fills.is_empty() {
                let msg = FillMsg {
                    draining: draining.is_some(),
                    satisfied: draining.is_some() && peer_draining && wanted.is_empty(),
                    windows: window_id,
                    reqs,
                    fills,
                };
                tx_fill.advance_to(StepChain::step_for_seq(fill_seq));
                if let Some(wire) = packet::seal_fill(&tx_fill, fill_seq, &fill_encode(&msg)) {
                    // A gone media channel is caught, logged and stops the engine at the voice send; a fill message lost with it changes nothing.
                    super::send_media(wire, peer);
                }
                fill_seq = fill_seq.wrapping_add(1);
                fill_hello_due = false;
                last_fill_tx = std::time::Instant::now();
            }
        }

        // Signal-plane re-anchor: an authenticated express Anchor named a fresh peer address (both-sides-moved heal) — re-point TX there. The media plane's own follow rule keeps refining from packet sources as usual.
        let redirect = if solo { super::take_peer_redirect() } else { super::take_slot_redirect(far) };
        if let Some(a) = redirect {
            // A path that has carried authenticated media is never yanked off by a signal (field 2026-09-12: the other side's rescue probe re-anchored a live LAN wave onto a dead IPv6 address). The media plane's own forward-progress rule still re-points TX when the PEER'S packets arrive from somewhere new — that is the heal that stays.
            if a != peer && rx_max_seq.is_none() {
                crate::logf!("WAVE: peer re-anchored via express → {} (was {})", a, peer);
                peer = a;
                if solo { super::set_wave_tx_addr(Some(peer)); }
                super::set_slot_tx_addr(far, Some(peer));
                super::set_media_sink_peer(sink_gen, peer);
            } else if a != peer {
                crate::logf!("WAVE: express named {} but media has flowed from {} — keeping the working path", a, peer);
            }
        }

        // Live readout once a second (the wave panel's stats line on every build); the log line keeps its 10 s cadence below.
        if last_live_stats.elapsed() >= std::time::Duration::from_secs(1) {
            last_live_stats = std::time::Instant::now();
            if rtt_n > 0 {
                if is_lead() { super::LAST_LINK_RTT_MS.store(rtt_ema.round().max(1.0) as u32, Ordering::Relaxed); } // WHY/PROOF: 0 is the published "no measurement yet"; a sub-millisecond LAN round trip publishes as 1
            }
            if is_lead() { super::LAST_LINK_LOSS.store(loss_bits.iter().map(|w| w.count_ones()).sum::<u32>(), Ordering::Relaxed); }
            if is_lead() { super::LAST_LINK_TARGET.store(jitter_target as u32, Ordering::Relaxed); }
            if is_lead() { super::LAST_LINK_TIER.store(tier as u32, Ordering::Relaxed); }
        }
        // Periodic link + echo stats (10s cadence on the engine loop — a measurement cadence, not UI timing).
        if last_echo_stats.elapsed() >= std::time::Duration::from_secs(10) {
            last_echo_stats = std::time::Instant::now();
            if let Some(o) = is_lead().then(crate::platform::audio::take_output_ahead_mean).flatten() {
                budget_out = Some(o);
            }
            fill_hello_due = true; // the fill plane's presence beacon — a peer learns we speak it from any fill datagram
            {
                let losses = loss_bits.iter().map(|w| w.count_ones()).sum::<u32>();
                let js = crate::platform::audio::jitter_stats_slot(far);
                if rtt_n > 0 {
                    if is_lead() { super::LAST_LINK_RTT_MS.store(rtt_ema.round().max(1.0) as u32, Ordering::Relaxed); } // WHY/PROOF: 0 is the published "no measurement yet"; a sub-millisecond LAN round trip publishes as 1
                }
                if is_lead() { super::LAST_LINK_LOSS.store(losses, Ordering::Relaxed); }
                if is_lead() { super::LAST_LINK_TARGET.store(jitter_target as u32, Ordering::Relaxed); }
                crate::logf!(
                    "WAVE: link — rtt {} ms (min {} max {}, {} samples this window), loss {}/256 ring ({} lost this window), jitter target {} depth {} underruns {}",
                    if win_rtt_n > 0 { format!("{:.0}", rtt_ema) } else { "?".to_string() },
                    if win_rtt_n > 0 { win_rtt_min.to_string() } else { "?".to_string() },
                    win_rtt_max,
                    win_rtt_n,
                    losses,
                    windows_lost - win_losses_at as u64, // a snapshot of the same monotone counter
                    jitter_target,
                    js.1,
                    js.2
                );
                // LOCK telemetry (docs/lock.md §8, on this 10 s cadence): the crystal the fit sees, how well the timestamps fit, how far off true time the named stream stands, and the slips it took to hold it there.
                let st = aligner.stats;
                let clk = crate::network::time_base::now_stamp();
                crate::logf!(
                    "WAVE: lock — adc {} ppm (fit residual {} µs), phase {} samples held ({} raw), slips +{} −{}, re-anchors {}, re-aligns {}, clock {} ±{} µs{}",
                    st.adc_ppm.map_or("?".to_string(), |p| format!("{p:+.1}")),
                    st.residual_ns / 1000,
                    format!("{:+.2}", st.phase_filtered),
                    format!("{:+.2}", st.phase_samples),
                    st.slips_inserted,
                    st.slips_deleted,
                    st.reanchors,
                    st.realigns,
                    clk.source.name(),
                    clk.uncertainty_ns / 1000,
                    if clk.degraded() { " (DEGRADED — grid alignment not guaranteed)" } else { "" }
                );
                win_rtt_min = u32::MAX;
                win_rtt_max = 0;
                win_rtt_n = 0;
                win_losses_at = windows_lost as u32;
            }
            let (spk_frames, spk_half, spk_mean) = crate::platform::audio::speaker_duck_stats();
            crate::logf!(
                "WAVE: echo — speaker mean gain {}‰ over {} render frames, {} at half or under; k {} volume {} wire {}",
                spk_mean,
                spk_frames,
                spk_half,
                format!("{:.4}", crate::platform::audio::duck_k_q16() as f64 / 65536.0),
                format!("{vol_lin_now:.3}"),
                tx_energy / (tx_frames.max(1) * FRAME_SAMPLES as u64) // WHY/PROOF: a wave that ended before its first frame sent reads silent, not a divide by zero
            );
        }
        // 1 s control cadence: the volume mirror refresh and live route tracking.
        vol_lin_now = crate::platform::audio::current_volume_db()
            .map_or(1.0, |db| 10f32.powf(db / 20.0));
        if last_est.elapsed() >= std::time::Duration::from_secs(1) {
            last_est = std::time::Instant::now();
            // THE HOT-MIC GUARD (Nick 2026-10-29): the re-aim learns only from frames that stand out as speech, so a mic already hot — its level IS its room level — kept the opening makeup for a whole wave, 8× into the rail ("10x loud with a hard limiter").
            // Each second: the wire this second's raw level would carry at the current makeup; past twice the target the makeup drops at once to the gain that puts it on target, and never below 1:1 — the guard takes boost away, it does not attenuate the mic.
            // WHY the count is checked: a second where our speaker never went quiet, or the mic delivered only silence, counts no frame, and the mean below would divide by zero.
            if hot_frames > 0 {
                let raw_q8 = hot_sum_q8 / hot_frames;
                if let Some(fit) = hot_mic_makeup(raw_q8, tx_makeup_q32) {
                    crate::logf!(
                        "WAVE: level plan hot mic — raw {} would put {} on the wire against {}; makeup {} → {}",
                        raw_q8 >> 8,
                        (raw_q8 * tx_makeup_q32) >> 40,
                        TX_WIRE_TARGET,
                        format!("{:.1}x", tx_makeup_q32 as f64 / crate::wave::qgain::UNITY as f64),
                        format!("{:.1}x", fit as f64 / crate::wave::qgain::UNITY as f64)
                    );
                    reaim_history.push(((raw_q8 >> 8) as u32, (tx_makeup_q32 * 10 / crate::wave::qgain::UNITY) as u32, (fit * 10 / crate::wave::qgain::UNITY) as u32));
                    tx_makeup_q32 = fit;
                }
                hot_sum_q8 = 0;
                hot_frames = 0;
            }
            // THE RE-AIM (Nick "Go", 2026-09-15): session-to-session speech levels swing ±14 dB on the same phone (490→99 and 45→165 in one night — position, effort, room), so a history-fixed makeup lands crackling-hot or whisper-quiet somewhere. Once THIS wave holds 4 s of speech-like far-quiet-gated voiced evidence, the makeup steps exactly onto the plan; one correction is allowed if 8 s of later evidence proves that step ≥2× wrong; then it is fixed for the wave — two calibration corrections from ground truth at most, never an AGC. The initial 16× profile cap does not bind a fresh measurement (a genuinely quiet mic may need more); the kernel budget (128×) does.
            let need = if reaim_steps == 0 { 800 } else { 1600 };
            if reaim_steps < 2 && reaim_ring.len() >= need {
                // DYNAMICS GATE: speech modulates — its loud frames run several times its median; breath, handling and room sit flat. A flat window is not speech however far above the quiet it sits: discard it and wait for evidence that moves.
                let mut sorted = reaim_ring.clone();
                sorted.sort_unstable();
                let p50 = sorted[sorted.len() / 2];
                let p90 = sorted[sorted.len() * 9 / 10];
                let measured_q8 = reaim_ring.iter().sum::<i64>() / reaim_ring.len() as i64;
                // 2× (was 2.5×): the 00:03 Kalispell wave (2026-09-17) rejected three windows of Nick's actual conversation at 2.0–2.5× — continuous talk without pauses modulates less over a 4 s window; the plausibility floor guards the first step against breath now, so the dynamics bar only needs to reject the truly flat.
                let speech_like = p90 >= p50 * 2;
                if !speech_like {
                    crate::logf!(
                        "WAVE: level plan re-aim — {} frames at {} look flat (p90/p50 {}/{}), not speech; waiting",
                        reaim_ring.len(),
                        measured_q8 >> 8,
                        p90 >> 8,
                        p50 >> 8
                    );
                    reaim_ring.clear();
                } else if reaim_steps == 0 && measured_q8 < 24 * 256 {
                    // FIRST-STEP PLAUSIBILITY (2026-09-15 17:40, Emma: voiced 14 with real modulation — the first tentative words before the phone reached her ear — aimed 64× and ran 18 s hot until the correction): no calibrated Unprocessed mic we have met puts conversational speech under 24 coarse (53–490 across four phones); a first step needs that much, the correction has 8 s of evidence and no floor.
                    crate::logf!(
                        "WAVE: level plan re-aim — {} frames at {} modulate like speech but sit under the plausibility floor for a first aim; waiting",
                        reaim_ring.len(),
                        measured_q8 >> 8
                    );
                    reaim_ring.clear();
                } else if measured_q8 > 0 && measured_q8 >= noise_est_q8 * 3 {
                    // WHY/PROOF: `measured_q8` is the live mic level — near-silence drives the ideal gain toward infinity and a shout toward zero; the makeup's range (−3 to +6 stops) is the design, so a pause never cranks the next word into the rail.
                    let ideal = (((TX_WIRE_TARGET * 2 / 3) << 40) / measured_q8)
                        .clamp(crate::wave::qgain::UNITY / 8, 64 * crate::wave::qgain::UNITY);
                    // Both steps fire past 1.5× off-aim (inside that band the rocker covers it); the correction is earned by its EVIDENCE (8 s against 4 s), not a wider band — the 42-minute Kalispell↔Southworth wave (2026-09-16): Theresa's greeting energy aimed the first step at 243, her conversation ran 143, and the 2× correction band let a 1.7× (−4.6 dB) quiet aim stand for the whole wave; Emma's quiet first words showed the same bias the other way.
                    let (num, den) = (3, 2);
                    if ideal * den >= tx_makeup_q32 * num || tx_makeup_q32 * den >= ideal * num {
                        crate::logf!(
                            "WAVE: level plan re-aim {} — this wave's voiced {} over {} frames ({}x its quiet, p90/p50 {}/{}), makeup {} → {}",
                            if reaim_steps == 0 { "(first)" } else { "(correction, final)" },
                            measured_q8 >> 8,
                            reaim_ring.len(),
                            measured_q8 / noise_est_q8.max(1), // WHY/PROOF: the noise estimate is 0 until the first frame seeds it
                            p90 >> 8,
                            p50 >> 8,
                            format!("{:.1}x", tx_makeup_q32 as f64 / crate::wave::qgain::UNITY as f64),
                            format!("{:.1}x", ideal as f64 / crate::wave::qgain::UNITY as f64)
                        );
                        reaim_history.push(((measured_q8 >> 8) as u32, (tx_makeup_q32 * 10 / crate::wave::qgain::UNITY) as u32, (ideal * 10 / crate::wave::qgain::UNITY) as u32));
                        tx_makeup_q32 = if vendor_dsp { ideal.min(4 * crate::wave::qgain::UNITY) } else { ideal };
                    }
                    reaim_steps += 1;
                    reaim_ring.clear();
                } else {
                    reaim_ring.clear();
                }
            }
            // PEER-LOSS TIER GOVERNANCE (the 1 s verdict): the max loss byte the peer reported this second is their receive of OUR transmit. ≥2 = the AIMD drop edge for OUR tier — the direction this tier actually controls.
            {
                let now = std::time::Instant::now();
                let drop_held = last_tier_drop.map_or(true, |t| now.duration_since(t) >= DROP_HOLD);
                // Radio loss vs congestion loss: flat delay = fades, and a lower tier would lose just as much — hold and let the fills carry it. Delay agreeing (ema over floor, or a building slope) = a queue = drop.
                let queue_agrees = (rtt_n > 0 && rtt_min != u32::MAX && rtt_ema - rtt_min as f32 > LOSS_BLOAT_CORROBORATION_MS)
                    || (slope_buckets.len() >= 5 && {
                        let (f, b) = (*slope_buckets.front().unwrap() as f32, *slope_buckets.back().unwrap() as f32);
                        (b - f) / ((slope_buckets.len() - 1) as f32 * 0.1) > SLOPE_CLIMB_MS_PER_SEC
                    });
                if peer_loss_sec_max >= LOSSES_TO_DROP as u32 && pending_tier > 0 && drop_held && !queue_agrees && peer_loss_sec_max < PEER_LOSS_CATASTROPHIC {
                    crate::logf!("WAVE: peer reported {} lost with a flat queue (ema {:.0} over floor {}) — radio loss, holding {} kbps", peer_loss_sec_max, rtt_ema, if rtt_min == u32::MAX { 0 } else { rtt_min }, TIER_RATES[pending_tier] / 1000);
                }
                if peer_loss_sec_max >= LOSSES_TO_DROP as u32 && drop_from(pending_tier, tier, grouped) > 0 && drop_held && (queue_agrees || peer_loss_sec_max >= PEER_LOSS_CATASTROPHIC) {
                    // WHY/PROOF: the ladder's floor — a loss at the bottom rung stays at the bottom rung (0), never wraps to a rung that does not exist.
                    pending_tier = drop_from(pending_tier, tier, grouped).saturating_sub(DROP_RUNGS_ON_LOSS);
                    tier_downs += 1;
                    last_tier_change = now;
                    last_tier_drop = Some(now);
                    clean_rx_windows = 0;
                    crate::logf!("WAVE: tier down → {} kbps (the peer reported {} lost in their last second — their receive governs our tier)", TIER_RATES[pending_tier] / 1000, peer_loss_sec_max);
                }
                // DELAY-GRADIENT DROP: the slope convicts a building queue and C = R/(1+s) names the rung — one right-sized jump, fired while the queue is still growing (see SLOPE_DROP_MS_PER_SEC).
                if slope_buckets.len() >= 5 && last_slope_drop.elapsed() >= std::time::Duration::from_secs(2) && drop_from(pending_tier, tier, grouped) > 0 {
                    let (f, b) = (*slope_buckets.front().unwrap() as f32, *slope_buckets.back().unwrap() as f32);
                    let slope_ms = (b - f) / ((slope_buckets.len() - 1) as f32 * 0.1);
                    if slope_ms > SLOPE_DROP_MS_PER_SEC {
                        let s = slope_ms / 1000.0;
                        let r = TIER_RATES[drop_from(pending_tier, tier, grouped)] as f32;
                        let budget = r / (1.0 + s) * SLOPE_CAPACITY_MARGIN;
                        let mut target = 0usize;
                        for (i, &rate) in TIER_RATES.iter().enumerate() {
                            if i != RAW_TIER && (rate as f32) <= budget {
                                target = i;
                            }
                        }
                        if target < drop_from(pending_tier, tier, grouped) {
                            tier_downs += 1;
                            pending_tier = target;
                            last_tier_change = now;
                            last_tier_drop = Some(now);
                            last_slope_drop = now;
                            clean_rx_windows = 0;
                            slope_buckets.clear();
                            slope_dropped_sec = true;
                            crate::logf!("WAVE: tier down → {} kbps (rtt slope {:.0} ms/s: the queue is building — capacity ≈ {:.0} kbps, one jump to the rung under it)", TIER_RATES[pending_tier] / 1000, slope_ms, r / (1.0 + s) / 1000.0);
                        }
                    }
                }
                // The beam's input: this second's verdict on this link's path (wave/mod.rs LINK_READINGS, every link under its own far slot) — congested on loss the queue corroborates or a building delay slope, clean on no reported loss and a calm slope.
                {
                    let slope_now = if slope_buckets.len() >= 5 {
                        let (f, b) = (*slope_buckets.front().unwrap() as f32, *slope_buckets.back().unwrap() as f32);
                        (b - f) / ((slope_buckets.len() - 1) as f32 * 0.1)
                    } else {
                        0.0
                    };
                    // A STANDING QUEUE AND A SILENT SECOND are congestion too (Nick and Jon 2026-10-27, a beam that held 1280×720 at 2.7 Mbit/s for three minutes over a path the audio measured at 40–110 kbit/s): the slope only sees a queue while it GROWS, so once it filled and round trips sat flat at 2–7 s over a 64 ms floor the verdict read calm — and in the 40 s with no samples at all the slope defaulted to 0, reading clean.
                    // Delay held well over the floor (the loss corroboration's own margin), or no round trip at all this second once the wave has seen one, is a full queue or a blackout, never clean.
                    let standing_queue = rtt_n > 0 && rtt_min != u32::MAX && rtt_ema - rtt_min as f32 > LOSS_BLOAT_CORROBORATION_MS;
                    let blacked_out = rtt_n > 0 && verdict_rtt_n == 0;
                    let congested = (peer_loss_sec_max >= LOSSES_TO_DROP as u32 && (queue_agrees || peer_loss_sec_max >= PEER_LOSS_CATASTROPHIC)) || slope_now > SLOPE_DROP_MS_PER_SEC || standing_queue || blacked_out || slope_dropped_sec;
                    let clean = peer_loss_sec_max == 0 && slope_now <= SLOPE_CLIMB_MS_PER_SEC && !standing_queue && !blacked_out && !slope_dropped_sec;
                    // Every link, lead or not: a group beam goes out on all of them and any one's queue is the shared uplink's.
                    // The queue is the round trip's average over its floor (an average never runs under the floor it is taken over, so the difference is never negative).
                    let (rtt_ms, queue_ms) = if rtt_n > 0 && rtt_min != u32::MAX { (rtt_ema.round().max(1.0) as u32, (rtt_ema - rtt_min as f32).round() as u32) } else { (0, 0) }; // WHY/PROOF: 0 is the published "no measurement yet"; a sub-millisecond LAN round trip publishes as 1
                    super::publish_link_reading(far, congested, clean, rtt_ms, queue_ms);
                    verdict_rtt_n = 0;
                    slope_dropped_sec = false;
                }
                peer_loss_sec_max = 0;
                tail_lost_base = windows_lost;
                send_l_tail = true;
            }
            let rid = crate::platform::audio::route_id();
            if rid != live_route && !rid.is_empty() {
                crate::logf!(
                    "WAVE: route swapped \"{}\" → \"{}\" — the speaker duck re-arms for the new route",
                    live_route,
                    rid
                );
                route_ducks = !matches!(
                    crate::platform::audio::route(),
                    crate::platform::audio::AudioRoute::Headset
                );
                if is_lead() { crate::platform::audio::set_speaker_duck(route_ducks); }
                // The new route gets its own sweep: the route-change indicator on the new transducer, and its coupling measured for the duck's depth (the prior set_speaker_duck just installed holds until the fit lands).
                if is_lead() {
                    crate::platform::audio::play_overlay(super::sweep::up());
                    sweep_cap = Some((i64::MIN, Vec::new()));
                }
                sweep_retry_left = 1;
                live_route = rid;
                // The input reopened with the route (the loudspeaker always takes the phone's processing): the level plan follows what is now in front of the mic — unity under the vendor's gain control, the stored plan on the raw feed — and the re-aim starts over on the new feed's evidence.
                let now_vendor = crate::platform::audio::VOICE_DSP_ACTIVE.load(Ordering::Relaxed);
                if now_vendor != vendor_dsp {
                    vendor_dsp = now_vendor;
                    vendor_any |= now_vendor;
                    tx_makeup_q32 = if now_vendor { crate::wave::qgain::UNITY } else { tx_makeup_uncapped.min(TX_MAKEUP_OPENING_CAP * crate::wave::qgain::UNITY) };
                    reaim_steps = 0;
                    reaim_ring.clear();
                    crate::logf!(
                        "WAVE: level plan — the mic is now {} with the route: makeup {}, the re-aim starts over",
                        if now_vendor { "thru the phone's voice processing" } else { "the unprocessed feed" },
                        format!("{:.1}x", tx_makeup_q32 as f64 / crate::wave::qgain::UNITY as f64)
                    );
                }
            }
            if is_lead() && super::sweep::UNCOVERED.swap(false, Ordering::Relaxed) && sweep_cap.is_none() && sweep_retry_left > 0 {
                sweep_retry_left -= 1;
                crate::log("WAVE: sweep — again, now that the mic is up");
                crate::platform::audio::play_overlay(super::sweep::up());
                sweep_cap = Some((i64::MIN, Vec::new()));
            }
        }

        // 1ms poll granularity (was 4ms): captured frames and just-arrived packets wait at most 1ms for their loop pass, shaving ~6ms off the round trip for the cost of a few more wakeups — cheap on a wave-dedicated thread.
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    if solo { crate::wave::live::stop(); }

    if solo { crate::platform::audio::set_profile(false); }
    crate::logf!(
        "WAVE: engine down — {} pkts out, {} in, {} windows lost, {} clock-step re-anchor(s), {} trace line(s)",
        pkts_out,
        pkts_in,
        windows_lost,
        reanchors,
        trace_lines
    );
    if peer_fills || fills_asked > 0 {
        crate::logf!(
            "WAVE: fills — asked {} ({} still wanted), got {} live + {} in the drain, {} nacked; served {} ({} in the drain); drain {} ms, peer {}",
            fills_asked,
            wanted.len(),
            fills_got_live,
            fills_got_drain,
            fills_nacked,
            fills_served,
            fills_served_drain,
            draining.map_or(0, |t| t.elapsed().as_millis()),
            if peer_satisfied { "satisfied" } else if peer_draining { "draining" } else { "silent" }
        );
    }
    if rtt_n > 0 {
        crate::logf!(
            "WAVE: link — rtt {} ms over the wave (min {} max {} ema {:.0}, {} samples); final jitter target {}",
            format!("{:.0}", rtt_ema),
            rtt_min,
            rtt_max,
            rtt_ema,
            rtt_n,
            jitter_target
        );
    }
    // THE LATENCY BUDGET (Nick 2026-09-28): where this side's milliseconds go, each on OUR clock except l (which carries the clock offset; the round trip = our l + their l cancels it). Pair it with the peer's line for the other direction.
    {
        let ms = |samples: i64| format!("{:.1}", samples as f64 / 48.0);
        let net = recent_rtt_us.iter().copied().min().map_or("?".to_string(), |u| format!("{:.1}", u as f64 / 2000.0));
        crate::logf!(
            "WAVE: latency budget — TX capture→send {} ms · RX network ≈ {} ms (min RTT/2) · jitter margin {} ms (L − floor) · repair slack {} ms · output {} ms (callback→DAC) · l {} ms (with clock offset)",
            if budget_cap_n > 0 { ms(budget_cap_sum / budget_cap_n) } else { "?".to_string() },
            net,
            ms(budget_core - budget_floor),
            ms(budget_slack),
            budget_out.map_or("?".to_string(), ms),
            crate::platform::audio::play_latency_slot(far).map_or("?".to_string(), ms),
        );
    }
    if raw_out > 0 || raw_in > 0 {
        crate::logf!("WAVE: plaid — {} raw frames out, {} in", raw_out, raw_in);
    }
    // The diagnostic that separates the two silent-failure worlds (see the RX loop): rx_seen=0 → media never arrived (target address / NAT / relay); rx_seen>0 with pkts_in=0 and rx_drop_open>0 → arrived but the basket secret didn't match (key derivation desync). Only logged when something was received or dropped, so a clean wave stays quiet.
    if rx_seen > 0 || rx_drop_parse > 0 || rx_drop_shape > 0 || rx_drop_open > 0 {
        crate::logf!(
            "WAVE: rx tally — seen {} → parse-drop {}, open-drop {}, shape-drop {}, decoded {}",
            rx_seen,
            rx_drop_parse,
            rx_drop_open,
            rx_drop_shape,
            pkts_in
        );
    }
    // CAPTURE/RENDER CADENCE (field 2026-09-08: Brittany's phone TX ran 15808 frames over a ~40s wave = 2x realtime, the phone trimmed half at playout = the scratchy; a device whose fast-path delivers double must NAME itself). Frames-per-second each way against the wave's wall-clock; a healthy 5ms path reads ~200.
    let wave_secs = start_instant.elapsed().as_secs_f64().max(0.001); // WHY/PROOF: rates below divide by the wave's length, and a wave torn down in the same instant has none
    crate::logf!(
        "WAVE: cadence — tx {} fps, rx {} fps over {}s (nominal 200)",
        format!("{:.0}", tx_frames as f64 / wave_secs),
        format!("{:.0}", rx_frames as f64 / wave_secs),
        format!("{:.1}", wave_secs)
    );
    if let Some(first) = cap_first_osc {
        let hal_secs = (cap_last_osc - first).max(0) as f64 / vsf::OSCILLATIONS_PER_SECOND as f64; // WHY/PROOF: two HAL stamps from different streams — the capture can report a last stamp before the first after a device reset
        crate::logf!(
            "WAVE: capture — {} frames over {}s of HAL time ({} fps by the HAL clock; 200 nominal)",
            tx_frames,
            format!("{hal_secs:.1}"),
            format!("{:.0}", if hal_secs > 0.0 { tx_frames as f64 / hal_secs } else { 0.0 })
        );
    }
    // Mean |sample| each way (0..32767). ~0 on a side = that direction carried silence; compare tx (our mic) vs rx (what we played) to place a "one-way heard" report at capture or playback.
    let tx_level = if tx_frames > 0 { tx_energy / (tx_frames * FRAME_SAMPLES as u64) } else { 0 };
    let rx_level = if rx_frames > 0 { rx_energy / (rx_frames * FRAME_SAMPLES as u64) } else { 0 };
    crate::logf!(
        "WAVE: audio level — tx(mic) {} over {} frames, rx(play) {} over {} frames",
        tx_level,
        tx_frames,
        rx_level,
        rx_frames
    );
    // Ladder + speaker-duck readout: where the wave ended up, how it moved, and how often the speaker was pulled down by a hot mic.
    let (spk_frames, spk_half, spk_mean) = crate::platform::audio::speaker_duck_stats();
    let fine_floor = if raw_floor_q8 == i64::MAX { None } else { Some(raw_floor_q8 as f32 / 256.0) };
    // THE LAST WAVE summary for the Wave settings page — one write, session-only.
    if is_lead() {
        let js = crate::platform::audio::jitter_stats_slot(far);
        *super::LAST_WAVE.lock().unwrap() = Some(super::LastWave {
            seconds: start_instant.elapsed().as_secs(),
            lan_path: params.plaid_allowed,
            rtt_floor_ms: if rtt_min == u32::MAX { 0 } else { rtt_min },
            rtt_ema_ms: rtt_ema.round() as u32,
            rtt_max_ms: rtt_max,
            windows_in: pkts_in,
            windows_lost,
            fills_got: fills_got_live + fills_got_drain,
            tier_end: tier,
            tier_ups,
            tier_downs,
            peer_lost_max: peer_loss_max_wave,
            makeup_start_x10: (makeup_start_q32 * 10 / crate::wave::qgain::UNITY) as u32,
            makeup_end_x10: (tx_makeup_q32 * 10 / crate::wave::qgain::UNITY) as u32,
            measured_voiced: if voiced_frames > 0 { (voiced_sum_q8 / voiced_frames >> 8) as u32 } else { 0 },
            reaims: reaim_history.clone(),
            underruns: js.2 as u64,
            trims: js.3 as u64,
        });
    }
    crate::logf!(
        "WAVE: level plan — makeup {} ({}, cal voiced {}); this wave measured voiced {} floor {} over {} frames",
        format!("{:.1}x", tx_makeup_q32 as f64 / crate::wave::qgain::UNITY as f64),
        cal_src,
        cal_voiced,
        if voiced_frames > 0 { (voiced_sum_q8 / voiced_frames >> 8).to_string() } else { "?".into() },
        fine_floor.map(|f| format!("{f:.2}")).unwrap_or_else(|| "?".into()),
        voiced_frames
    );
    // ≥3 s of voiced speech earns a full profile post; a wave with a measured quiet but no speech still posts its FLOOR alone (voiced 0 = the floor-only sentinel) — the quiet rung of the next wave's seed needs no one to have talked. The blend in settings owns the evidence weighting; the store is device-local in the fleet blob (survives uninstall, follows the device like zoom), keyed by route+input.
    if is_lead() && !vendor_any && (voiced_frames >= 600 || (fine_floor.is_some() && tx_frames >= 600)) {
        crate::wave::calibrate::post_learned(vec![crate::wave::calibrate::LearnedResult {
            result: crate::wave::calibrate::CalResult::Voice(crate::wave::calibrate::VoiceProfile {
                voiced: if voiced_frames >= 600 { (voiced_sum_q8 / voiced_frames) as f32 / 256.0 } else { 0.0 },
                floor: fine_floor.unwrap_or(0.0),
                mic_id: crate::platform::audio::mic_id(),
            }),
            windows: (voiced_frames.max(200) / 200) as u32,
            solid: voiced_frames >= 2400,
        }]);
    }
    crate::logf!(
        "WAVE: ladder — ended {}, {} up(s), {} down(s); speaker mean gain {}‰ over {} render frames, {} at half or under",
        if tier == RAW_TIER { "plaid (raw PCM)".to_string() } else { format!("{} kbps", TIER_RATES[tier] / 1000) },
        tier_ups,
        tier_downs,
        spk_mean,
        spk_frames,
        spk_half
    );
    if let Some(g) = group_tx.as_ref() {
        g.drop_want(far);
    }
    // The link's readings go before its far slot is released, so a link that claims the slot next never has its first verdict cleared.
    super::clear_link_reading(far);
    teardown(sink_gen, release);
    // tx_chain/rx_chain drop here — zeroized; the wave is cryptographically gone.
}

/// One step of the loss-rate loop: record this window slot (lost or played) in the 256-bit ring, compute the loss rate's error in stops against LOSS_SETPOINT, P + I it onto the jitter target above the arrival floor, and set the buffer's target. Returns the target set.
fn loss_loop_step(slot: usize, bits: &mut [u64; LOSS_RING / 64], pos: &mut u8, integ: &mut f32, lost: bool, floor_frames: usize) -> usize {
    let i = *pos as usize;
    let (w, b) = (i / 64, i % 64);
    if lost {
        bits[w] |= 1u64 << b;
    } else {
        bits[w] &= !(1u64 << b);
    }
    *pos = pos.wrapping_add(1);
    let losses = bits.iter().map(|x| x.count_ones()).sum::<u32>() as f32;
    let rate = (losses / LOSS_RING as f32).max(1.0 / 4096.0);
    let err_stops = (rate / LOSS_SETPOINT).log2();
    // WHY/PROOF: anti-windup — an integrator left free during a long outage winds past the cap and then takes as long to unwind after the link heals; bounding it to the output's own range is the PI controller, not a guard.
    *integ = (*integ + LOSS_KI * err_stops).clamp(0.0, JITTER_TARGET_CAP as f32);
    let floor = floor_frames as f32; // every TIER_FRAMES entry is at least 1
    // WHY/PROOF: the controller's output range — never below the measured jitter floor, never past the cap the buffer can hold.
    let target = (floor + LOSS_KP * err_stops + *integ).round().clamp(floor, JITTER_TARGET_CAP as f32) as usize;
    crate::platform::audio::set_jitter_target_slot(slot, target);
    target
}

/// The engine's own end: its sink goes, and a 1:1 wave closes the session it owns while a group link only lets go of its far slot (`release` = the slot and the generation it was claimed under).
fn teardown(sink_gen: u64, release: Option<(usize, u64)>) {
    super::clear_media_sink_gen(sink_gen);
    match release {
        Some((slot, gen)) => {
            if crate::platform::audio::release_slot(slot, gen) {
                super::set_slot_tx_addr(slot, None);
            }
        }
        None => crate::platform::audio::stop(),
    }
}

/// One frame this side SENT: where it sits in the spool, so the peer's request for its window can be served from disk.
/// A frame's number on the wire: its grid sample over the frame length, mod 2^32 (a u32 turns over every ~248 days at 200 frames a second — the receiver unwraps it against its own true clock).
/// Where a rung drop steps down from: the link's own wish, or in a group the rung it actually sends at when that is lower.
/// WHY/PROOF: a group's one encoder runs at the lowest rung any link wants (GroupTx::rung), so a clean link's wish climbs above what it sends; a loss on that link dropping from the wish would land at or above the encoder's rung and never reach it — the loss would go unanswered for as long as the wave runs.
fn drop_from(pending: usize, sending: usize, grouped: bool) -> usize {
    if grouped { pending.min(sending) } else { pending }
}

fn frame_no(k0: i64) -> u32 {
    k0.div_euclid(super::align::FRAME) as u32 // the algorithm: the wire keeps the low 32 bits
}

/// The full frame number nearest our own true time whose low 32 bits are `fno` — exact while sender and receiver agree on time to within ~124 days.
fn unwrap_frame_no(fno: u32) -> i64 {
    let now = vsf::grid::eagle_to_sample(crate::network::time_base::now_osc()).div_euclid(super::align::FRAME);
    let d = (fno as i64 - now).rem_euclid(1 << 32);
    now + if d >= 1 << 31 { d - (1 << 32) } else { d }
}

/// A clock step's signature (see the RX loop): an arrival age under the window's floor by more than the whole jitter margin (L − floor, never under eight frames). Ages only grow with delay; one this far UNDER the floor means the names moved.
fn names_stepped(floor: i64, target: i64, age: i64) -> bool {
    let margin = (target - floor).max(8 * super::align::FRAME);
    age < floor - margin
}

struct SentFrame {
    seq: u32,
    slot: u8,
    tier: u8,
    at: super::spool::RecordAt,
}

/// The FILL datagram's plaintext: `[flags u8][windows u32 LE][nreq u8][seq u32 LE × nreq][nfill u8][(seq u32 LE, tier u8, fno u32 LE, window bytes) × nfill]` — a `tier` of FILL_NACK carries neither frame number nor bytes.
struct FillMsg {
    draining: bool,
    satisfied: bool,
    /// Our source window count (the next seq we would send) — the peer's tail list runs up to it.
    windows: u32,
    reqs: Vec<u32>,
    /// (window seq, tier, the window's first frame number, window bytes).
    fills: Vec<(u32, u8, u32, Vec<u8>)>,
}

fn fill_encode(m: &FillMsg) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + m.reqs.len() * 4 + m.fills.iter().map(|(_, _, _, b)| 9 + b.len()).sum::<usize>());
    out.push((m.draining as u8) | ((m.satisfied as u8) << 1));
    out.extend_from_slice(&m.windows.to_le_bytes());
    out.push(m.reqs.len().min(255) as u8);
    for r in m.reqs.iter().take(255) {
        out.extend_from_slice(&r.to_le_bytes());
    }
    out.push(m.fills.len().min(255) as u8);
    for (seq, tier, fno, bytes) in m.fills.iter().take(255) {
        out.extend_from_slice(&seq.to_le_bytes());
        out.push(*tier);
        if *tier != FILL_NACK {
            out.extend_from_slice(&fno.to_le_bytes());
            out.extend_from_slice(bytes);
        }
    }
    out
}

fn fill_decode(b: &[u8]) -> Option<FillMsg> {
    let mut i = 0usize;
    let take = |i: &mut usize, n: usize| -> Option<&[u8]> {
        let s = b.get(*i..*i + n)?;
        *i += n;
        Some(s)
    };
    let flags = take(&mut i, 1)?[0];
    let windows = u32::from_le_bytes(take(&mut i, 4)?.try_into().ok()?);
    let nreq = take(&mut i, 1)?[0] as usize;
    let mut reqs = Vec::with_capacity(nreq);
    for _ in 0..nreq {
        reqs.push(u32::from_le_bytes(take(&mut i, 4)?.try_into().ok()?));
    }
    let nfill = take(&mut i, 1)?[0] as usize;
    let mut fills = Vec::with_capacity(nfill);
    for _ in 0..nfill {
        let seq = u32::from_le_bytes(take(&mut i, 4)?.try_into().ok()?);
        let tier = take(&mut i, 1)?[0];
        if tier == FILL_NACK {
            fills.push((seq, tier, 0, Vec::new()));
            continue;
        }
        if tier as usize >= TIER_RATES.len() {
            return None;
        }
        let fno = u32::from_le_bytes(take(&mut i, 4)?.try_into().ok()?);
        let bytes = take(&mut i, tier_window_bytes(tier as usize))?.to_vec();
        fills.push((seq, tier, fno, bytes));
    }
    if i != b.len() {
        return None;
    }
    Some(FillMsg { draining: flags & 1 != 0, satisfied: flags & 2 != 0, windows, reqs, fills })
}

fn have_get(bits: &[u64], w: u32) -> bool {
    bits.get((w / 64) as usize).is_some_and(|b| b & (1u64 << (w % 64)) != 0)
}

fn have_set(bits: &mut Vec<u64>, w: u32) {
    let i = (w / 64) as usize;
    if i >= bits.len() {
        if i >= (1 << 22) {
            return; // 2^28 windows — not a wave
        }
        bits.resize(i + 1, 0);
    }
    bits[i] |= 1u64 << (w % 64);
}

/// Rebuild the window bundle for `seq` from the frames we spooled for it: `(tier, first frame number, [len u16][frame] × TIER_FRAMES padded to the rung's slots)`. The frame number comes back off the spooled record's own stamp, which IS its grid name. None = not held (older than the index, or never sent).
fn serve_window(params: &EngineParams, reader: &mut Option<super::spool::SpoolReader>, index: &std::collections::VecDeque<SentFrame>, seq: u32) -> Option<(u8, u32, Vec<u8>)> {
    let first = index.partition_point(|f| f.seq < seq);
    if first >= index.len() || index[first].seq != seq {
        return None;
    }
    if reader.is_none() {
        let (key, path) = params.spool.as_ref()?;
        *reader = Some(super::spool::SpoolReader::open(key, path)?);
    }
    let r = reader.as_mut()?;
    let tier = index[first].tier as usize;
    if tier >= TIER_RATES.len() {
        return None;
    }
    let mut window = vec![0u8; tier_window_bytes(tier)];
    let mut any = false;
    let mut fno: Option<u32> = None;
    for f in index.range(first..).take_while(|f| f.seq == seq) {
        let slot = f.slot as usize;
        if slot >= TIER_FRAMES[tier] {
            continue;
        }
        let Some(rec) = r.read_at(f.at) else {
            continue;
        };
        fno.get_or_insert(frame_no(vsf::grid::eagle_to_sample(rec.osc)).wrapping_sub(slot as u32)); // the algorithm: frame numbers live mod 2^32
        if rec.bytes.len() > TIER_MAX_ENC[tier] {
            continue;
        }
        let base = slot * tier_slot(tier);
        window[base..base + 2].copy_from_slice(&(rec.bytes.len() as u16).to_le_bytes());
        window[base + 2..base + 2 + rec.bytes.len()].copy_from_slice(&rec.bytes);
        any = true;
    }
    any.then_some((tier as u8, fno?, window))
}

/// Plaid fills reconstruct from the ARCHIVE (whose wire copies never spool): a plaid window is exactly 2 frames = one 10ms archive record — decode it, split the halves, bundle at the RAW tier. Serve-time decode, and only on the pristine-path rung where losses are rare anyway.
fn serve_window_from_archive(params: &EngineParams, reader: &mut Option<super::spool::SpoolReader>, arch_index: &std::collections::VecDeque<(u32, u8, super::spool::RecordAt)>, dec: &mut Option<opus::Decoder>, seq: u32) -> Option<(u8, u32, Vec<u8>)> {
    let first = arch_index.partition_point(|(w, _, _)| *w < seq);
    if first >= arch_index.len() || arch_index[first].0 != seq {
        return None;
    }
    if reader.is_none() {
        let (key, path) = params.spool.as_ref()?;
        *reader = Some(super::spool::SpoolReader::open(key, path)?);
    }
    let r = reader.as_mut()?;
    if dec.is_none() {
        *dec = opus::Decoder::new(48_000, opus::Channels::Mono).ok();
    }
    let d = dec.as_mut()?;
    let tier = RAW_TIER;
    let mut window = vec![0u8; tier_window_bytes(tier)];
    let mut any = false;
    let mut fno: Option<u32> = None;
    for (_, slot0, at) in arch_index.range(first..).take_while(|(w, _, _)| *w == seq) {
        let Some(rec) = r.read_at(*at) else {
            continue;
        };
        fno.get_or_insert(frame_no(vsf::grid::eagle_to_sample(rec.osc)).wrapping_sub(*slot0 as u32)); // the algorithm: frame numbers live mod 2^32
        let mut pcm = vec![0i16; 480];
        crate::log_err!(d.reset_state(), "WAVE: resetting the serve decoder");
        let Ok(got) = d.decode(&rec.bytes, &mut pcm, false) else {
            continue;
        };
        if got < 480 {
            continue;
        }
        for half in 0..2usize {
            let slot = *slot0 as usize + half;
            if slot >= TIER_FRAMES[tier] {
                continue;
            }
            let base = slot * tier_slot(tier);
            window[base..base + 2].copy_from_slice(&(RAW_FRAME_BYTES as u16).to_le_bytes());
            for (i, sample) in pcm[half * 240..half * 240 + 240].iter().enumerate() {
                window[base + 2 + i * 2..base + 2 + i * 2 + 2].copy_from_slice(&sample.to_le_bytes());
            }
            any = true;
        }
    }
    any.then_some((tier as u8, fno?, window))
}

#[cfg(test)]
mod latency_target_tests {
    use super::*;

    fn window(ages: &[i64]) -> std::collections::VecDeque<i64> {
        ages.iter().copied().collect()
    }

    /// A clock step is an age UNDER the floor by more than the margin; jitter above the floor, however wild, is not one, and a small negative wobble inside the margin is not one either.
    #[test]
    fn clock_step_is_an_age_under_the_floor() {
        let ms = |v: i64| v * 48;
        assert!(!names_stepped(ms(50), ms(90), ms(400)), "a straggler is late, not a step");
        assert!(!names_stepped(ms(50), ms(90), ms(20)), "inside the margin: a wobble");
        assert!(names_stepped(ms(50), ms(90), ms(-6000)), "six seconds under the floor: the names jumped");
        assert!(names_stepped(ms(50), ms(90), ms(0)), "just past the margin counts");
        assert!(!names_stepped(ms(50), ms(55), ms(15)), "the margin never shrinks under eight frames (40 ms)");
        assert!(names_stepped(ms(50), ms(55), ms(9)), "and past those eight frames it is a step");
    }

    /// Nick's 1-in-256 (2026-09-28): a lone 4 s straggler among 5 ms arrivals is the one allowed above L and never moves it; spread below a full window raises L to the slowest; the first arrival alone sets it.
    #[test]
    fn one_in_256() {
        let ms = |v: i64| v * 48;
        assert_eq!(target_latency(&window(&[ms(2000)])), ms(2000), "the first latency we get, whatever it is");
        let mut a = vec![ms(5); 255];
        a.push(ms(4000));
        assert_eq!(target_latency(&window(&a)), ms(5), "one straggler per 256 sits above L");
        // Sender jitter (bursty capture): the spread is honoured, never discarded as loss.
        let b: Vec<i64> = (0..200).map(|i| ms(5) + (i % 5) * ms(4)).collect();
        assert_eq!(target_latency(&window(&b)), ms(21));
        // Two separate stragglers in a full window: the second one moves L.
        let mut c = vec![ms(5); 254];
        c.extend([ms(40), ms(5), ms(90)]);
        c.remove(0);
        assert_eq!(target_latency(&window(&c)), ms(40));
    }

    /// A QUEUE BURST COUNTS ONCE (Nick 2026-09-29): a spike delays twenty consecutive windows, released back to back (ages falling by a window each); the burst spends the one allowance and L stays at the path, not at the tail of the burst. A second, separate spike in the same window is what moves L.
    #[test]
    fn a_burst_counts_once() {
        let ms = |v: i64| v * 48;
        let mut a = vec![ms(40); 236];
        let burst: Vec<i64> = (0..20).map(|i| ms(300) - i * ms(10)).collect();
        a.splice(100..100, burst.iter().copied());
        assert_eq!(a.len(), 256);
        assert_eq!(target_latency(&window(&a)), ms(40), "the whole burst is one event");
        // A second burst later in the window: now the smaller spike's head sets L.
        let mut b = a.clone();
        for (k, i) in (180..190).enumerate() {
            b[i] = ms(200) - k as i64 * ms(10);
        }
        assert_eq!(target_latency(&window(&b)), ms(200));
    }

    /// The clock offset moves L by exactly itself and changes nothing else.
    #[test]
    fn l_moves_by_exactly_the_offset() {
        let ms = |v: i64| v * 48;
        let base: Vec<i64> = (0..200).map(|i| ms(4) + (i % 9) * 48).collect();
        let l0 = target_latency(&window(&base));
        for d in [ms(30), -ms(30), -ms(4)] {
            let shifted: Vec<i64> = base.iter().map(|a| a + d).collect();
            assert_eq!(target_latency(&window(&shifted)), l0 + d, "offset {d}");
        }
    }
}

#[cfg(test)]
mod fill_tests {
    use super::*;

    #[test]
    fn fill_message_round_trips_with_nacks_and_refuses_trailing_bytes() {
        let m = FillMsg {
            draining: true,
            satisfied: false,
            windows: 90_001,
            reqs: vec![7, 9, 4_000_000_000],
            fills: vec![(7, 0, 4_000_000_123, vec![3u8; tier_window_bytes(0)]), (9, FILL_NACK, 0, Vec::new()), (12, RAW_TIER as u8, 77, vec![5u8; tier_window_bytes(RAW_TIER)])],
        };
        let bytes = fill_encode(&m);
        let back = fill_decode(&bytes).unwrap();
        assert!(back.draining && !back.satisfied && back.windows == 90_001);
        assert_eq!(back.reqs, m.reqs);
        assert_eq!(back.fills, m.fills);
        let mut long = bytes.clone();
        long.push(0);
        assert!(fill_decode(&long).is_none());
        assert!(fill_decode(&bytes[..bytes.len() - 1]).is_none());
    }

    /// A frame number survives the wire's 32 bits: unwrapped against our clock it names the same frame, just behind now (a live window) or minutes back (a drain fill).
    #[test]
    fn frame_numbers_unwrap_to_the_frame_they_named() {
        let now_f = vsf::grid::eagle_to_sample(crate::network::time_base::now_osc()).div_euclid(super::super::align::FRAME);
        for back in [0i64, 12, 200 * 60 * 5, 200 * 3600 * 24] {
            let f = now_f - back;
            assert_eq!(unwrap_frame_no(frame_no(f * super::super::align::FRAME)), f, "{back} frames back");
        }
    }

    /// The codec delay the playout subtracts is the real one: a click encoded at input sample N of the wire encoder's configuration decodes at output sample N + lookahead — so naming a decoded frame `k0 − lookahead` puts every sample back under the name of the input it carries.
    #[test]
    fn decoded_audio_trails_its_input_by_exactly_the_lookahead() {
        let mut enc = opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::LowDelay).unwrap();
        enc.set_vbr(false).unwrap();
        enc.set_bitrate(opus::Bitrate::Bits(TIER_RATES[3])).unwrap();
        let look = enc.get_lookahead().unwrap() as usize;
        let mut dec = opus::Decoder::new(48_000, opus::Channels::Mono).unwrap();
        let click_at = 3 * FRAME_SAMPLES + 57;
        let input: Vec<i16> = (0..FRAME_SAMPLES * 12).map(|i| if i == click_at { 24_000 } else { 0 }).collect();
        let mut out = Vec::new();
        for f in input.chunks_exact(FRAME_SAMPLES) {
            let mut pkt = vec![0u8; TIER_MAX_ENC[3]];
            let n = enc.encode(f, &mut pkt).unwrap();
            let mut pcm = vec![0i16; FRAME_SAMPLES];
            dec.decode(&pkt[..n], &mut pcm, false).unwrap();
            out.extend_from_slice(&pcm);
        }
        let peak = (0..out.len()).max_by_key(|&i| (out[i] as i32).abs()).unwrap();
        assert_eq!(look, FRAME_SAMPLES / 2, "CELT low delay looks ahead 2.5 ms");
        assert!((peak as i64 - (click_at + look) as i64).abs() <= 2, "click in at {click_at}, out at {peak}, lookahead {look}");
    }

    #[test]
    fn have_bits_grow_on_demand() {
        let mut bits = Vec::new();
        assert!(!have_get(&bits, 700));
        have_set(&mut bits, 700);
        assert!(have_get(&bits, 700) && !have_get(&bits, 699) && !have_get(&bits, 701));
    }

    #[test]
    fn served_window_comes_back_off_the_spool_by_seq_with_its_frame_number() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("photon-fill-serve-test-{}.tmp", std::process::id()));
        let key = [3u8; 32];
        let mut w = super::super::spool::SpoolWriter::create(&key, &path).unwrap();
        let mut index = std::collections::VecDeque::new();
        // Two floor-rung windows (8 frames each), a remote frame in between, then a plaid window — every record stamped with its frame's grid name, as the engine spools them.
        let base_frame: i64 = 7_000_000_000;
        let stamp = |f: i64| vsf::grid::sample_to_eagle(f * super::super::align::FRAME);
        for seq in 0u32..2 {
            for slot in 0..TIER_FRAMES[0] {
                let at = w.append_seq(0, stamp(base_frame + seq as i64 * 8 + slot as i64), Some((seq, slot as u8)), &[seq as u8 + 1; 12]).unwrap();
                index.push_back(SentFrame { seq, slot: slot as u8, tier: 0, at });
            }
            w.append(1, 2, &[9; 12]);
        }
        let at = w.append_seq(super::super::spool::RAW_FLAG, stamp(base_frame + 16), Some((2, 0)), &[8; RAW_FRAME_BYTES]).unwrap();
        index.push_back(SentFrame { seq: 2, slot: 0, tier: RAW_TIER as u8, at });
        drop(w);
        let params = EngineParams { secret: [0; 32], we_are_origin: true, peer_addr: "127.0.0.1:1".parse().unwrap(), spool: Some((key, path.clone())), cal: None, plaid_allowed: false, lan_prefixes: Vec::new(), slot: 0, group: None };
        let mut reader = None;
        let (t, fno, win) = serve_window(&params, &mut reader, &index, 1).unwrap();
        assert_eq!(t, 0);
        assert_eq!(fno, frame_no((base_frame + 8) * super::super::align::FRAME), "the window's first frame, read back off its record's stamp");
        assert_eq!(win.len(), tier_window_bytes(0));
        for slot in 0..TIER_FRAMES[0] {
            let base = slot * tier_slot(0);
            assert_eq!(u16::from_le_bytes([win[base], win[base + 1]]), 12);
            assert_eq!(&win[base + 2..base + 14], &[2u8; 12]);
        }
        let (t, fno, win) = serve_window(&params, &mut reader, &index, 2).unwrap();
        assert_eq!(t as usize, RAW_TIER);
        assert_eq!(fno, frame_no((base_frame + 16) * super::super::align::FRAME));
        assert_eq!(u16::from_le_bytes([win[0], win[1]]) as usize, RAW_FRAME_BYTES);
        assert!(serve_window(&params, &mut reader, &index, 3).is_none());
        std::fs::remove_file(&path).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ONE LAN RULE (2026-11-01): the start and the re-point both call lan_class, so a global v6 on our own /64 is LAN on both ends of the decision; another /64, or a public v4, is not.
    #[test]
    fn lan_class_counts_our_own_v6_prefix_and_private_ranges() {
        let ours = [[0x2600, 0x100f, 0xa022, 0x802a]];
        let a = |s: &str| s.parse::<SocketAddr>().unwrap();
        assert!(lan_class(a("[2600:100f:a022:802a::5]:4383"), &ours), "a global v6 on our /64");
        assert!(!lan_class(a("[2600:100f:a020:deec::9]:4383"), &ours), "another /64");
        assert!(lan_class(a("192.168.1.2:4383"), &[]), "private v4");
        assert!(lan_class(a("[::ffff:192.168.1.2]:4383"), &[]), "mapped private v4");
        assert!(lan_class(a("[fe80::1]:4383"), &[]) && lan_class(a("[fd00::1]:4383"), &[]), "link-local and unique-local v6");
        assert!(!lan_class(a("97.7.22.8:4383"), &ours), "public v4");
    }

    /// Josh's wave (2026-10-29): a mic running raw ~4000 under the 8× opening makeup put ~32000 on the wire; the guard drops the makeup to 1:1 in one step, leaves a normal mic and an unboosted one alone, and only trims a shout to the target.
    #[test]
    fn the_hot_mic_guard_drops_boost_to_unity_and_never_attenuates() {
        let u = crate::wave::qgain::UNITY;
        let q8 = |v: i64| v << 8;
        assert_eq!(hot_mic_makeup(q8(4000), 8 * u), Some(u), "a hot mic falls straight to 1:1, never below");
        assert_eq!(hot_mic_makeup(q8(250), 8 * u), None, "a normal voice at 8× (~2000 on the wire) is left alone");
        let shout = hot_mic_makeup(q8(1000), 8 * u).expect("a sustained shout at 8× (~8000) trims");
        assert!(shout > u && shout < 8 * u, "a shout trims to the target, not to unity");
        assert_eq!(hot_mic_makeup(q8(4000), u), None, "at 1:1 there is no boost to take away");
    }

    #[test]
    fn loss_loop_holds_the_floor_when_clean_and_lifts_on_loss() {
        let mut bits = [0u64; LOSS_RING / 64];
        let (mut pos, mut integ) = (0u8, 0f32);
        let mut t = 0;
        for _ in 0..600 {
            t = loss_loop_step(0, &mut bits, &mut pos, &mut integ, false, 2);
        }
        assert_eq!(t, 2, "a clean link rests on the arrival floor");
        // Eight lost windows in a row: two stops over the setpoint → the target lifts at once and keeps climbing while the loss persists in the ring.
        for _ in 0..8 {
            t = loss_loop_step(0, &mut bits, &mut pos, &mut integ, true, 2);
        }
        assert!(t >= 4, "loss lifts the target, got {t}");
        let lifted = t;
        // 400 clean windows: the burst leaves the ring after 256 and the target is already falling; the integral bleeds out over the next few hundred and the floor returns. (At the 1/512 setpoint a burst is one stop further over than at 1/256, so the integral winds one stop higher while the burst sits in the ring and bleeds ~a third longer — 300 was the 1/256 number.)
        for _ in 0..400 {
            t = loss_loop_step(0, &mut bits, &mut pos, &mut integ, false, 2);
        }
        assert!(t < lifted, "clean windows shrink it back, got {t} (lifted {lifted})");
        for _ in 0..600 {
            t = loss_loop_step(0, &mut bits, &mut pos, &mut integ, false, 2);
        }
        assert_eq!(t, 2, "a clean link returns to the floor");
    }

    /// ONE ENCODE FOR THE GROUP (docs/group-media-scale.md, step 1b): the encoder runs at the lowest rung any link wants, plaid counting as the top coded rung; every link reads every frame once, from where it joined; a link that fell behind skips what is gone.
    #[test]
    fn the_group_encodes_once_at_the_lowest_wanted_rung() {
        let g = GroupTx::new();
        assert_eq!(g.rung(), 0, "no link yet: the bottom rung");
        g.want(1, 3);
        g.want(2, RAW_TIER);
        assert_eq!(g.rung(), 3, "a plaid link asks only for the top coded rung");
        g.want(3, 1);
        assert_eq!(g.rung(), 1, "the worst path sets the rung");
        g.drop_want(3);
        assert_eq!(g.rung(), 3, "and its leaving lifts it");
        let mut early = g.cursor_now();
        g.publish(0, 3, vec![1; FRAME_SAMPLES], vec![9; 4]);
        let mut late = g.cursor_now();
        g.publish(240, 3, vec![2; FRAME_SAMPLES], vec![8; 4]);
        let a = g.since(&mut early);
        assert_eq!(a.iter().map(|f| f.0).collect::<Vec<_>>(), vec![0, 240]);
        assert!(g.since(&mut early).is_empty(), "each frame is read once");
        assert_eq!(g.since(&mut late).iter().map(|f| f.0).collect::<Vec<_>>(), vec![240], "a link starts at the frame after it joined");
        let mut lagging = g.cursor_now();
        for i in 0..(GROUP_TX_FRAMES + 3) {
            g.publish(i as i64 * 240, 0, Vec::new(), Vec::new());
        }
        assert_eq!(g.since(&mut lagging).len(), GROUP_TX_FRAMES, "a link that fell behind gets what is still held");
    }

    /// In a group a loss drops from the rung the link actually sends at, never from a wish above it.
    #[test]
    fn a_group_drop_steps_from_the_sent_rung() {
        assert_eq!(drop_from(3, 1, true), 1);
        assert_eq!(drop_from(1, 3, true), 1);
        assert_eq!(drop_from(3, 1, false), 3, "a 1:1 wave's ladder is untouched");
    }

    /// Every rung's window length divides eight, so a group's encoder switching on eight-frame grid boundaries always lands between every link's windows.
    #[test]
    fn every_window_length_divides_the_rung_switch_boundary() {
        for &f in TIER_FRAMES.iter() {
            assert_eq!(TIER_FRAMES[0] % f, 0);
        }
    }

    #[test]
    fn plaid_window_is_one_bare_frame() {
        // The raw rung: one 5 ms frame per window, slot = 2 + 480 (+ pad to the 8-aligned 488), and the bytes come back as the identical samples with no codec in the path.
        assert_eq!(TIER_FRAMES[RAW_TIER], 1);
        assert_eq!(RAW_FRAME_BYTES, 480);
        assert!(RAW_FRAME_BYTES + 2 <= tier_slot(RAW_TIER));
        let frame: Vec<i16> = (0..FRAME_SAMPLES).map(|i| ((i as i32 * 137) % 65536 - 32768) as i16).collect();
        let mut window = Vec::new();
        window.extend_from_slice(&(RAW_FRAME_BYTES as u16).to_le_bytes());
        for s in &frame {
            window.extend_from_slice(&s.to_le_bytes());
        }
        window.resize(tier_window_bytes(RAW_TIER), 0);
        let n = u16::from_le_bytes(window[..2].try_into().unwrap()) as usize;
        let back: Vec<i16> = window[2..2 + n].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(back, frame);
    }

    #[test]
    fn tier_slots_fit_cbr_frames() {
        // CBR emits exactly rate/1600 bytes per 5ms frame; every rung's slot must hold that with margin, every window must be 8-aligned so raptorq's symbol is EXACTLY the window (unaligned would split + pad — the trap this design kills), and both rung indices must fit the ctrl byte's 3-bit fields.
        assert!(TIER_RATES.len() <= 8, "tiers ride 3-bit ctrl fields");
        for t in 0..TIER_RATES.len() {
            assert!(TIER_RATES[t] as usize / 1600 + 2 <= TIER_MAX_ENC[t], "rung {} slot too tight", t);
            assert_eq!(tier_window_bytes(t) % 8, 0, "rung {} window must be 8-aligned", t);
        }
    }

    #[test]
    fn every_rung_is_two_exact_packets_and_survives_either_loss() {
        // The stripped geometry: symbol = whole window → exactly 1 source + REPAIR_PACKETS packets, each carrying window-sized data with ZERO pad bytes, and the window reassembles from EITHER packet alone (the repair symbol alone must suffice — that's the loss story).
        for t in 0..TIER_RATES.len() {
            let data: Vec<u8> = (0..tier_window_bytes(t)).map(|i| (i * 7 + t) as u8).collect();
            let enc = raptorq::Encoder::new(&data, oti(t));
            let pkts = enc.get_encoded_packets(REPAIR_PACKETS);
            assert_eq!(pkts.len(), 1 + REPAIR_PACKETS as usize, "rung {}", t);
            for p in &pkts {
                assert_eq!(p.data().len(), tier_window_bytes(t), "rung {} symbol must be exactly the window", t);
                // The symbol id must fit the ctrl byte's 6 bits (it's 0 or 1 here).
                assert!(p.payload_id().encoding_symbol_id() < 64, "rung {}", t);
            }
            for lost in 0..pkts.len() {
                let mut dec = raptorq::Decoder::new(oti(t));
                let mut out: Option<Vec<u8>> = None;
                for (i, p) in pkts.iter().enumerate() {
                    if i == lost {
                        continue;
                    }
                    // Round-trip thru the wire packing: esi into the ctrl byte, symbol bytes raw, reconstructed exactly as the RX loop does.
                    let esi = p.payload_id().encoding_symbol_id();
                    let rebuilt = raptorq::EncodingPacket::new(
                        raptorq::PayloadId::new(0, esi),
                        p.data().to_vec(),
                    );
                    if let Some(d) = dec.decode(rebuilt) {
                        out = Some(d);
                        break;
                    }
                }
                assert_eq!(
                    out.expect("window must reassemble from the surviving packet"),
                    data,
                    "rung {} lost packet {}",
                    t,
                    lost
                );
            }
        }
    }
}
