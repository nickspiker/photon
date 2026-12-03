# Waves — the concrete design

A **wave** is voice: the sound wave, and the wave of a hand — a signal made with what you hold, and a motion the medium itself makes (docs/lexicon.md). A **beam** is video: the beam of light. Both are designed here; only the wave is built.

## Why not "call"

This is the only paragraph in the tree that uses the word, and it is here to retire it. A *call* is a circuit a third party holds open for you: their wires, their switch, their account, their audio. The whole social contract around it — that nobody kept a copy — was once a fact about magnetic tape being expensive, and it has been false for a generation. Data IS the storage medium now: a digital call is written down by whoever carries it, because carrying it and storing it are the same operation. The polite fiction survived the physics.

A wave has no carrier. The voice goes between the two fleets and lands nowhere else, and the recording — there is always a recording — belongs to the endpoints that made it, to keep or shred, like any other message they hold. That is a different object from a call, so it gets a different word. Where the platform's own API names still say `call` (`CATEGORY_CALL`, `STREAM_VOICE_CALL`, `ConnectionService`) they stay, because they are Android's names for Android's things, not ours.

**Status:** v1 BUILT 2026-08-18 (audio, 1:1, fleet-native). Media engine, in-lane signaling, basket keys, ring/answer/hangup, recording-by-default all landed on the dev line; field verification pending a publish. This doc is the design the code follows (the lanes.md tradition); it supersedes any earlier sketch.

Design settled in conversation with Nick. The thru-line: **waves fall out of the architecture** — signaling is a conversation event, media is an ephemeral plane, ring/answer reuse the attention machinery, and nothing is a timer.

## The three planes

A wave is three planes with different physics:

1. **Signaling — rides the lanes.** Offer/answer/decline/busy/hangup/taken are encrypted control ROWS (`RowControl::Wave`: the kind, the wave id and the offer/answer nonce and device as typed fields, never text) on the friendship lane. To every relay, queue, and wire observer a wave is indistinguishable from a text message. What that inherits, for free: fold trust, receive-anywhere (every answering device decrypts the offer → every device rings, any can answer), dedup, retransmit, and — critically — the offer's lane key falls out of the decrypt as the basket's doomed egg. Code: `wave/signal.rs`, dispatched in `conversation.rs` (RX) + `messaging.rs` (send-commit capture) + `wave_ui.rs` (state machine).

2. **Media — an ephemeral UDP plane, deliberately NOT the ratchet.** Per-message ratcheting is wrong physics for 100 packets/second, and a wave should be *more* forward-secret than messages. One non-VSF datagram in the whole system, stripped to a 5-byte clear header (2026-08-19): `[magic C7 | seq:4]` + XChaCha20-Poly1305 under the direction's step key, sealed payload = the BARE FEC symbol. Everything else was derivable or already proven by the AEAD and got deleted: step = seq/100, window = seq >> 1, symbol id = seq & 1, the ladder rung from the payload LENGTH (four rungs, four distinct window sizes), and direction + wave identity live in the key (a wrong-direction or stale-wave packet just fails to open). The magic byte sits in the HIGH half of ASCII — every other frame on the wire leads with plain ASCII ('R' for VSF, lowercase for PT), so one byte demuxes unambiguously. The recv worker checks the one magic byte before the entire parse ladder and routes matches raw to the engine — no PT ack, no StatusUpdate. Code: `wave/packet.rs`, `wave/engine.rs`, the fast path in `network/status.rs`.

3. **History — ONE row per wave (the wave card, 2026-09-09).** Every end edge mints the WAVE ROW at offer_osc+1 with a typed outcome (`WaveOutcome`: missed/busy/declined/answered/dropped, ranked so the sibling merge keeps the most-informed copy) and the live seconds; content is empty. A kept recording is an attachment-plane blob whose `wave.audio` row REFERENCES the wave row (`RefKind::Wave`) and carries a one-gross envelope thumbnail; the renderer folds it into the wave row's card, so a wave is one event in the stream however many devices minted its pieces. The content plane never existed to store the media.

## Keys — the dozen-egg basket (`wave/keys.rs`)

Nick: *"I don't ship one eggs, I ship a whole dozen."* A lone X25519 exchange would be one egg AND the only quantum-soft link in the system (everything else is symmetric/hash-based; a record-now-decrypt-later adversary gets nothing from the lanes). So the wave secret derives from what both fleets already hold, three independent lineages deep:

```
wave_secret = KDF("PHOTON_CALL_v1 wave secret",
                  lane_root ‖ history_key ‖ lane_key@offer_position
                  ‖ wave_id ‖ origin_nonce ‖ answer_nonce)
```

- `lane_root` — the era secret, ceremony-born, every device of both fleets.
- `history_key` — born at the same ceremony but OUTSIDE the ratchet (spaghettify over the pristine chains) — an independent lineage.
- `lane_key@offer_position` — **doomed material**: the ratchet destroys it as the lane advances past the offer, so it's the per-wave forward-secrecy egg. The origin captures it at the send COMMIT (matched by content); each answering device at decrypt, pre-advance. The offer *names* its lane position; behind devices ratchet forward to it, never back.
- Nonces are public uniquifiers riding the offer/answer rows.

**Per-direction subkeys** (`"c>e"` / `"e>c"`) keep the two streams off one keystream; the packet nonce is the global sequence number (unique per key by construction — a step spans exactly `PACKETS_PER_STEP` seqs).

**Intra-wave ratchet:** `ck_{i+1} = KDF(ck_i)` every 100 packets — **count-based, never a timer** — zeroizing the old step. A device compromised at minute 10 can't decrypt minute 1 of a recording. Teardown drops both `StepChain`s (their `Drop` zeroizes) — the wave is cryptographically GONE. A packet from a destroyed step decrypts to silence, never a rewind. The KAT (`wave_secret_known_answer`) is frozen from an independent computation — the mid-rollout compat tripwire.

## Codec + transport (`wave/engine.rs`)

- **Opus RESTRICTED_LOWDELAY** (CELT-only, 2.5ms lookahead), **CBR on a channel-aware ladder** (2026-08-19): four rungs 16/32/64/128 kbps, every wave starts at the floor and climbs on receive-side cleanliness (~1s clean = +1 rung), drops two rungs on a lost window — AIMD on edges, never timers. Within a rung the wire is constant-size CBR (the VBR packet-size side channel — phrase-spotting on encrypted VoIP — stays closed forever); a rung switch only tells an observer what the network already shows. Opus bandwidth follows the rate (WB at the floor thru fullband at the top), 5ms frames thruout (the 2026-09-08 latency flag day: 5ms frames + 10ms top-rung windows halved the fill wait, the batch wait, and the jitter quantum in one move; window geometry per rung = 8/4/2/2 frames). No SILK prediction, no in-band FEC/PLC — loss repair is principled, not psychoacoustic guesswork.
- **RaptorQ** over a tier-sized window — 4 frames (40ms) at the floor, 2 frames (20ms) above — with the repair PIGGYBACKED (2026-08-20): ONE datagram per window carries [ctrl][source(N)][repair(N−1)], so the packet rate halves, a window's two copies ride 20-40ms apart (a burst must kill two CONSECUTIVE datagrams to lose audio — strictly better than the old back-to-back pair), and clean-path latency is untouched (the source still ships the instant its window closes; only loss RECOVERY waits one window). The ctrl byte names both symbols' rungs because a rung switch mid-bundle makes length alone ambiguous — (low rungs are genuinely cheap on the wire — no padding to the top rung's size). The symbol is exactly the window (windows are 8-aligned so raptorq's alignment changes nothing): 1 source + 1 repair = 2 packets per window, sealed payload = the bare symbol (window/esi/tier all derive — see the media-plane note above), and the window survives EITHER packet lost (p² loss odds — better than the old 3+2 spread AND ~3× fewer bytes). The receiver derives each window's slot walk + FEC geometry from the payload length, so mid-wave rung switches decode seamlessly. The RX shape check (payload length must be exactly that rung's window) is load-bearing: raptorq panics on mis-sized symbols. Wire totals per direction: ~46 kbps floor / ~281 kbps top on the meter with IPv4 (originally ~218/~364 before the strip series); slot headroom trimmed to hard-CBR+2; the fixed cost is 10 B/datagram — 5 header + 1 ctrl + a 4-byte SRTP-32-style truncated Poly1305 tag (Nick's ruling: integrity-only online game at 2⁻³² per attempt against a wave-lifetime key; the composition is hand-assembled RFC 8439 pinned bit-exact to the house AEAD by a KAT).
- **PLAID rung (2026-09-10, Nick: "stupid plaid mode")** — a fifth rung above 128 kbps carrying RAW 48 kHz mono 16-bit PCM: no codec, one 5 ms frame per datagram (ctrl + 2-byte length + 480 bytes, slot padded to 488), no repair symbol, ~860 kbps on the wire each way. Licensed only when the peer address is LAN-class (`EngineParams::plaid_allowed`, RFC 1918 / link-local / ULA), earned after 100 clean 10 ms windows, left only when 20 windows are lost inside the 2 s loss window (a 5 % rate — a lone burst stays on plaid and costs a crispy). The jitter target is capped at 6 frames (30 ms) while plaid runs: late is lost. A lost window is filled with the last played frame fading to silence over 5 ms (once per run of holes), never a synthesized guess. The spool tags raw frames with `RAW_FLAG` (0x80 on the channel byte); the recorder reads them as samples and the kept file is the usual Opus stereo transcode. What plaid buys is the codec's 2.5 ms lookahead + encode time and the CPU, not fidelity.
- **LOSS-RATE JITTER LOOP (2026-09-10, Nick: "assume packet loss and PID it to under 1/256, fill in the rest")** — the event ratchet (underrun +2, clean-streak decay, ceiling + gentle trims) is gone. A late window is a lost window, never waited for; the engine keeps a 256-slot ring (u8 cursor) of lost/played per window (an underrun since the previous slot counts as lost), measures the loss rate against 1/256, and drives the jitter TARGET with P (1 frame per stop) + a slow I (0.01 frame per stop per window), error in stops = log2(rate / setpoint) floored at −4 for a clean ring. Floor = the arrival granularity (window size), cap 24 frames. The render side kept priming, a one-sample splice and a stall guard until 2026-09-25, when NAMED PLAYOUT replaced all three (see "Named playout" below). Every bundle carries a 10-byte LINK TAIL — [our send stamp ms][echo of the peer's newest stamp][hold ms] — so an RTT is measured on every packet: the `WAVE: link —` line every 10 s (rtt ema/min/max, ring losses, target, depth, underruns) and at teardown.
- **V-CHIRP, HALF-SECOND IN A PADDED SECOND (2026-09-10, Nick: "same length but the duration half")** — the probe emits one second: a quarter second of silence, the half-second V sweep, a quarter second of silence. The lead pad gives the fit a clean room-floor pre-roll and the tail pad gives the echo room; the shorter sweep halves the anchor drift a short-running capture clock accumulates (3 dB less processing gain, the V's self-validation unchanged). The capture window stays 1.6 s, the lag scan a full second. The fit now also publishes a ROUGH SPECTRAL coupling per band (200-500 / 500-1.2k / 1.2k-3k / 3k-8k / 8k-20k Hz, median envelope ratio along the log sweep) in the `v-chirp —` line. ACTIVE PROFILING → CLEAN: the in-wave learner keeps measuring; a Usable estimate with g ≤ 0.02 over three windows retires the duck to its floor and drops the canceller (`learner reads the route CLEAN`), and coupling reappearing above twice that brings the duck back. The chirp is a seed; the learner is the truth.
- **Jitter/order:** RX plays in strict window order; a hole with two completed windows behind it is declared lost and skipped — the dry playback queue renders the silence.
- **Egress from the main socket** via a dedicated awaited tokio forwarder (the peer's NAT knows that port; the polled request queues would add tens of ms).
- **Address-follows-auth:** an AEAD-valid packet from a new source re-points TX — NAT rebinds and (future) device handoff need no signaling; the AEAD *is* the authorization.
- **Relay-pipe media is deferred.** No direct path → a signaling-only, silent wave, logged loudly; the transport-tier dot already tells the human they're on relay.

## Ring / answer — the attention machinery, inverted

- **Ring bypasses claim/attention suppression.** A wave is the one always-ring event: `ring_alert` fires the platform notification + the relationship chirp (same song as their messages) on every device that DIRECTLY decrypted the offer.
- **Answering is taking the ball.** First answer wins (the origin adjudicates; later answerers get `Taken`); every other device stops ringing the instant it sees the sibling's answer row via merge.
- **No ring timer.** Ringing stops on local answer/decline, a sibling's answer, or the origin's hangup — **the origin's patience is the timeout**, and an unanswered hangup mints the missed-wave row.
- **Ring requires DIRECT decrypt** — a signal arriving via sibling MERGE is history, not a doorbell: merge signals only ever STOP rings. This also kills the whole stale-offer-rings-days-later class (a woken device replays old signals and correctly rings for none).
- **Summary rows** are stamped `offer_osc + 1` on BOTH fleets (the offer row's wire timestamp is shared), so independently-minted copies merge-fold across every device.

## Recording — endpoint memory, not wire retention (`wave/spool.rs`)

**The card (`render.rs`, 2026-09-09).** The waveform IS the seek bar: ch0 (you) up from the centreline in your party colour, ch1 (them) down in theirs, played columns bright and the rest dim, a hairline playhead with elapsed/total in the header line. Tap the glyph to play/stop (or fetch the blob), press-and-drag the waveform to scrub (release = the seek edge, no timers), tap it to play from there. The envelope is computed at transcode (`record.rs`, every frame is decoded there anyway) by the ENVELOPE PYRAMID (2026-09-11): every sample streams into fixed-integer bins of 1024 samples (21.3 ms — at least one pitch period, so every bin is a true envelope value; the old ÷total grid gave sub-pitch bins whose ripple was the visible chunking), and when the write index would pass the 2^17-bin capacity, adjacent pairs merge (u64 sums of squares and counts ADD — bit-exact through any number of resizes) and the bin width doubles, so `env_len` is variable and a recording of any length fits. FOUR components per bucket, each in eighth-STOPS below full scale: amplitude (the bar's height) and the top three detail levels of the decimated binary sum tree that colour it — blue = pair difference (one value per 2 samples), green = difference of adjacent pair-sums ÷ 2 (per 4), red = of 4-sample sums ÷ 4 (per 8); adds and shifts, no FFT. The fine envelope rides the container header, the thumbnail (one gross of buckets per channel × 4, power-domain fold) rides the row so a sibling draws the shape before it holds the blob. The card folds in POWER (stops byte → linear → squared → box mean to the column width → root), maps height in stops above the party's floor, and colours by the three band energies JOINT-scale normalised in linear per party — one min..max across all three bands, so hue is honest spectral tilt; the two parties are fully independent passes (them up, us down), which is what keeps the halves visually distinct voices. The finished columns (height + colour) are cached per (recording, width, env_len, channel). Seek walks packet length prefixes to just before the target and primes the decoder — never a decode from zero. The stream filter pill in the top bar (all → waves → text) is one predicate in `chat_row_visible`, shared by the render and the jump walk.

Nick: recording by default, each party chooses keep-or-delete after. The wire story is untouched (media step-keys still zeroize as the wave runs; the ciphertext stream stays undecryptable forever). The recording is the endpoint keeping audio it already legitimately had:

- The engine spools the already-ENCODED frames both directions (~25MB/hour; "record" = not-discarding what Opus produced), each record sealed under a random per-wave **spool key** held only in the `SpoolTicket`.
- At hangup → `Ended` phase, Keep/Delete bar. **Delete** = drop the ticket (key zeroizes, file is garbage — instant true crypto-shred; an app-crash-before-decision is equivalent, the key lived nowhere else). **Keep** = decrypt once into a segment-structured VSF container and store as a content-addressed blob + a fleet-internal attachment row (local insert + sibling push, never chain-transmitted — the friend's fleet keeps its own recording).
- **Container is segment-structured from day one** (`[dir | osc | len | opus]`, eagle-stamped): notes/transcription later are annotation layers on one timeline, and mid-wave handoff produces a multi-segment wave the fleet reassembles.
- **This is §14.8 doctrine applied to media**: destruction = key death, never "we deleted the recording we never made."

**Recording fills (2026-09-10, Nick: "get the missing pieces the other party has… fill in as we go and only lose a second or so").** What one side lost is exactly what the other side SENT and spooled, so the recording never has to keep the wire's holes.
- Every spool record now names its wire window: `SEQ_FLAG` records carry `[seq u32][slot u8]` (the window seq the frame travelled in, its slot inside the window) for both the frames we sent and the frames we received. `FILL_FLAG` marks a remote frame that did not arrive live but was served afterwards; its stamp is when it landed, and the transcode slots it by seq beside the windows that did arrive (`record.rs` seq lattice — a lost window keeps its hole in the grid instead of being swallowed as burst jitter).
- The FILL plane (`packet.rs FILL_MAGIC 0xC8`, `keys.rs fill_secret`): its own step chains and seq space, so a fill datagram never shares a key+nonce with an audio window and a pre-fill peer just never sees a media packet in it. Payload: `[flags][our window count][requests][served windows]`. A peer proves it speaks the plane with any fill datagram (a hello rides the first window and every 10 s stats tick).
- Live: the play loop's lost-window declaration puts the seq in the wanted set; wanted seqs go out eight per datagram every 40 ms, round-robin. The peer serves them straight off its spool by seq (`SpoolReader` + the sent-frame index, so nothing is held in RAM) or nacks what it no longer holds; a served window is written to the spool as fill records. Fills never reach the ear — the hole was already heard — they are for the recording.
- **Raw mic in the spool (2026-09-10, Nick: "we only use plaid because it buys us latency… Opus per channel and mic RAW").** Every captured mic frame is spooled untouched (`PROC_FLAG` records: the frame before the canceller, the gain and the gate, plus the verdict the live path applied — gain in 8.8 fixed point and full/ducked/gated) beside the wire copy the peer actually heard. The keep builds the local channel from the raw records alone (wire copies only serve fills and old spools); the remote channel is what arrived. The archive container dates from the envelope-pyramid flag day, 2026-09-11: header + variable-length envelope, then one MONO Opus packet per channel per 10 ms slot at 128 kbps VBR — one lossy generation from a raw source, every party its own stream. Every superseded container's read support is deleted on its flag day, the house rule. The raw records are what an offline canceller, an un-duck, or a learner fit from real conversations will read; none of those exist yet.
- Drain: `stop()` no longer ends the engine when the peer speaks fills. The tail joins the wanted set only from the peer's FRESH window count (a draining heartbeat — the live count is up to ten seconds stale), "satisfied" needs the peer heard draining, and the exit sends two satisfied heartbeats first (field 2026-09-10: the hung-up-on side exited at 0 ms before asking for its tail and the other side waited the whole deadline). Audio is closed, both engines stay on the fill plane: the tail (every window from the play head to the peer's final window count) joins the wanted set, requests go out every 8 ms, served windows come back in ~1 KB datagrams, flags say `draining` and `satisfied`. Each side exits when both are satisfied and nothing is owed, or at `DRAIN_MAX` (2.5 s — a peer that vanished with the link must not hold the recording open). The keep transcode joins the engine thread before it reads the spool.

## The verbatim keep — PHWAVE9 (2026-09-17, renamed 2026-09-23)

Nick: *"Highest Opus or lower. If we have a packet? no need to fetch, regardless of quality. If we do not and it's completely void? re-fetch at highest of adjacent packets. Ours will be of whatever we sent it out, minus PCM plaid (plaid is only for latency)."*

The keep no longer transcodes anything. The spool already holds the archive: our clean mic as 10 ms archive packets (the live second encoder), the remote's wire packets as they arrived — 5 ms, at whatever rung the wire ran — and the fills the peer served, slotted by window seq. PHWAVE9 repacks exactly that: per 10 ms slot, channel 0 carries its one archive packet, every other channel its two 5 ms wire packets, byte for byte; a window that never arrived and was never filled is a zero-length packet and plays as silence (the decoder is left untouched, so the next real packet decodes in step). The header names each channel's packets-per-slot (`[sub u8 × nchan]` after the fixed header fields). The only decode at keep is the envelope pass; the only encode is a stray PCM fallback cell (a received plaid frame whose live re-encode failed). A 66-minute wave keeps in the time it takes to seal ~140 MB into the vault, not in minutes of encodes on a dozing phone.

Raw PCM never rests: our mic is archived as the clean Opus encode, received plaid is re-encoded at the high rung before it spools. Fills ask only for windows the play loop declared lost, and the peer serves the wire copy it sent (or, for a plaid window, its archive record) — so a held packet is never replaced by a "better" one and a void is filled at the quality of its neighbours. Late fills after the keep are not patched into the content-addressed blob (a re-hash would make every sibling fetch the whole recording again); they stay a future patch row.

**The 2026-09-23 flag day.** The container is byte-identical to what `PHCALL8` named; only the eight leading magic bytes changed, and every `PHCALL` read arm went with them — the house rule is that unknown magic is unknown magic. A recording kept before today does not open, and the KDF context strings (`PHOTON_WAVE_v1`, was `PHOTON_CALL_v1/v2`) moved on the same day, so a build on one side of it cannot signal or key with a build on the other. The whole fleet crosses together; the `wave_secret` KAT in `wave/keys.rs` is the tripwire.

**The 2026-09-24 flag day — a row's kind is a field.** The day before, renaming the signal rows' content marker from `photon-call` to `photon-wave` turned every stored signal into a visible bubble reading `photon-callhangup…` and let those rows ring the notifier, because what a row WAS lived inside a renameable string. Every control and attachment row now carries its kind and fields as typed VSF fields on every carrier (`types/row_control.rs`), with empty content; a pre-typed row is dropped on load and purged from the vault. Nothing rides the text but the human's words.

## The canonical wave — grid names, one copy, one truth (2026-09-24, the LOCK container)

Nick: *"treat it like a regular conversation and order it by eagle time proper, each frame of audio is aligned to the second boundary and are sorted on each end by handle proof… No mix stored, no reason, all sides need to hold the same copy when we're done. playback is when mix occurs."*

**THE WAVE IS THE FRAME SET, NEVER THE SAMPLES.** Decoded PCM is a rendering — device-local, shaped by whatever that device happened to lose, by its own PLC, its DAC drift loop and its AEC tap — so the moment PCM becomes the artifact, identity is unachievable by construction. The archive holds named frames; everything downstream of them is a view. This is the verbatim keep's rule carried to its conclusion.

**The name is the grid index.** Under LOCK a frame is named `k0` — samples since the Eagle epoch, `k0 % 960 == 0`, packet boundaries at multiples of 960 from the top of each Eagle second, 50 slots per second per channel. Both endpoints derive that name independently from their own clock; nobody negotiates an alignment and nothing carries a per-wave offset. Two archives of one wave stop being the same content under two local namings and become *the same rows*.

**Canonical order, so the hash means something.** Sort by grid index; within one index, by the capturing party's handle proof. Both sides compute the identical sequence with no exchange, so a content hash over that serialization NAMES the recording. Two devices compare hashes to know instantly whether they hold the same wave; if they differ, the held indices say exactly which spans to ask for.

**Identity is convergent, not static.** Fills are best-effort and two devices routinely hold different sets for a while. The hash is therefore a target, not an invariant: fills move both sides toward the union, and when coverage matches the hashes match and the copies are bit-identical permanently — because no device is ever allowed to invent a frame. A hole is a typed absence at a known rung, never silence.

**The sender's manifest is what "complete" means.** The spool already records every packet we attempted to send and the rung we were spooling at, so the sender declares the truth: first and last index, the rung per span, the frame set's root. A fill is served at the rung its neighbours had — the code rate tracks, so a filled hole carries no quality step — and any device can tell whether its copy is whole by comparing held indices against that manifest. A span both sides lost is lost forever, and the manifest says so plainly rather than hiding it under concealment.

**Reconstruction is a pure function of the frame set.** Decode runs in contiguous spans and a HOLE TERMINATES THE RUN — the next span starts on a reset decoder. Without that rule one lost packet poisons decoder state for every frame after it and two devices diverge forever over a single loss; with it, identical sets give identical output and different sets differ only inside the differing span. PLC belongs to playout and is never spooled: a device's guess must never become another device's truth on the next fill. The function touches no vault and no ambient state, so it runs off-thread by construction.

**Nothing is mixed at rest.** One channel per party, per-direction, exactly as captured. Mixing happens at playback. That is what keeps transcription, per-party levels and the card's two waveforms all reading the same stored bytes.

**Signature scope: one signature per party per wave, at the truing-up — NOT per packet.** Per-packet identity signatures buy nothing in flight (the media plane already authenticates: per-direction subkeys, the global sequence number as nonce) and the arithmetic is fatal — 64 bytes at 50 packets/second is 25.6 kbps, which at the sublight rung's 16 kbps is more signature than voice, on exactly the degraded links that push you down to that rung. Instead each party signs the root of its own channel's canonical frame set plus its manifest, once, when the wave trues up. Live fills ride the authenticated media plane; sibling-served fills ride the authenticated braid; after the truing-up every frame anyone holds is verifiable against a signed root forever. Before that signature a wave is a spool, not a recording — which is already the Keep/Delete ticket's semantics.

**Rows are SPANS, not frames.** A ten-minute wave is 60,000 frames across two channels, and one rārangi row per frame would put 60,000 pks in a catalog that re-encodes whenever the key set grows (2026-09-24: that catalog cost is exactly what made vault commits chronically slow). Store a contiguous run of frames as ONE row keyed by the run's first grid index. The conversation model, the anti-entropy digest and the history walk all then apply to waves unchanged — a fill becomes a backfill, the held row keys ARE the coverage map, and fleet replication carries the recording to every device by the machinery that already exists.

## One spool per identity, aligned at the microphone (2026-09-25)

Nick: *"we need to extend or contract our signal and align our frames with true time, we also need to pad the first frame or always start on a 2 second mark … one spool per identity is easiest rather than doing interleaving. treat as distinct vault objects, but they are now time aligned at instant of microphone recording on all parties for easy stereo export and playback without delay."*

- **The sender aligns, at the source.** Each device stamps its capture against true time (TrueClock, docs/lock.md §4–5) and runs a corrector that inserts or deletes single samples (the slip corrector; a fractional resampler later) so the sample captured nearest grid slot `k` is emitted AS sample `k`. Crystal drift never leaves the device; receivers correct only their own DAC.
- **Frames are named on the absolute grid.** The engine's frame is 5 ms (240 samples), so a frame's name is `k0` with `k0 % 240 == 0`, 200 per second from the top of every Eagle second (the spec's 20 ms packet is four of them). Nothing about a wave is relative to its start.
- **The first frame is padded, never waited for.** Capture begins mid-frame; the samples before the first captured one are zeros, so the first frame starts on its grid boundary and the wave starts the instant the human speaks. The 2-second sublight page needs no start rule of its own: pages sit on even Eagle seconds, and frames before the wave's first are simply not held (the 2026-09-24 page rule).
- **One spool per identity.** Each party's channel is its OWN vault object — the wave id plus the capturing party names it — holding that party's frames by `k0`. No interleaving, no per-record channel tag. The far party's channel is written under the names the SENDER gave its frames on the wire, never under our arrival time, so every party's copy of every channel lines up at the instant each microphone heard it.
- **Export and playback need no alignment step.** Stereo (or N-party) export places the channels side by side by `k0`; replay of a kept wave plays them together with no delay estimation. Mixing still happens only at playback.

## Named playout — honest holes (2026-09-25)

Nick: *"this duplicate, overlay, splice business has to go. If it's not there, don't play it, if it gets there late and we are still within the window, cue it up and start it late if the audio stack lets us. no fade in either. honest and clean. keeps it fast too."*

- **The far channel plays BY NAME against true time** (platform/audio.rs, docs/lock.md §7.2). Every render asks for the samples whose grid names belong at the DAC's true instant minus the playout latency L; a sample that is here plays, one that is not plays as zero, and a name whose instant has passed is never played — so a late frame still inside its window plays from wherever its time has reached (it starts late), and one wholly past is dropped at the door and counted.
- **Gone:** the fade-out that replayed the last frame into a hole, the up-ramp on the first frame after it, the one-sample splice that held queue depth, the stall guard that shed frames, and priming. Nothing is repeated, overlaid, faded or synthesized; a hole is exactly as long as the audio that is missing, and it clicks at its edges because that is what a hole sounds like.
- **L = the path floor + the loss loop's margin.** The floor is the smallest arrival-minus-capture age of a window's first frame over the last 30 s, so an offset between the two clocks is inside it (a peer whose clock is off still plays aligned — spec §7.5); the loss loop's 1/512 target now steers the margin above that floor. L steps only on a silent or empty frame: a longer L is a gap (never a replay), a shorter one passes over names whose time has gone.
- **The DAC's own drift** against true time surfaces as a rare one-sample gap or skip where a render's due names re-anchor — the receiver correcting only its own clock (spec §7.3), nothing done to the far audio.
- Local sources (the chirp, ringback, previews, kept-wave replay) play their queue verbatim: in order, exactly once, silence when dry.

## The rungs, by name (2026-09-11)

`engine::TIER_NAMES`, bottom to top: **sublight** (16 kbps), **light speed** (32), **ridiculous speed** (64), **ludicrous speed** (128), **plaid** (raw 48 kHz PCM, LAN only). The wave panel prints the live rung beside the round trip as a frequency in the current base, the loss ring and the buffer depth — on every build, from `LAST_LINK_*` which the engine refreshes once a second (the 10 s log line is unchanged).

## Surviving a network change mid-wave (2026-09-11)

Field: a deliberate LAN→WAN switch dropped a wave at the 30 s deadline while both phones were still reachable over the relay the whole time. Three things were wrong and all three are fixed.
- The engine's TX stayed pinned to the address the wave opened on. Re-pointing only ever happened on an inbound authenticated packet, which is exactly what a dead path cannot deliver — a deadlock. Now each anchor round during a drought aims media at the NEXT candidate endpoint (`reconnect_probe` walks `gather_peer_candidates`), which also opens our NAT for that path's return.
- Anchors went only to the wave's own addresses. An anchor now fans to every candidate the phonebook holds, like an offer.
- Anchors took the relay only when no validated path existed — but a stale path still reads as valid, so a moved peer got no relay copy at all. An anchor now ALWAYS sends its relay copy; it is fired precisely when the direct path is in doubt.

Media itself still has no relay carriage: while no candidate works, the wave is silent. A relayed media plane is its own design.

**No give-up (2026-10-15, Nick: "Reconnecting at 2s or longer, not 5 and I'd pull the 30s dropped. Should be able to wait forever if needed, could be an unattended beam that needs to stay live across network outages").** Two seconds without authenticated media starts the reconnect: anchors every 2 s on every candidate and the relay, addresses re-pushed, and the answer re-sent while the caller has never been heard. There is no deadline after that. A live wave or beam waits through any outage until a person ends it, and the first authenticated packet back resumes it.

## Express replay guard (2026-09-11)

An express frame is sealed under the friendship's era key, so it cannot be forged — but a captured one could be replayed by anyone on path, and an anchor's SOURCE ADDRESS is what re-aims media. Two gates in `drain_express_signals`: the nonce (24 random bytes, already on the wire) must not be one we have already opened — a bounded cache of the last 256, checked BEFORE the trial decrypt, so a replay costs nothing — and the stamp inside the seal must sit within `EXPRESS_MAX_SKEW_OSC` (30 s) of now. Generous because two devices anchor their eagle clocks independently and an offer's stamp is its row's, not its send moment; tight enough that a frame captured off the wire is worthless minutes later.

## Push reroute (2026-09-11)

When our own reflexive address changes we already republish our signed peer record to the seed. That is a pull for everyone else. `push_address_change` is the push for the few who are wrong immediately: the device we are in a wave with, plus any contact holding a validated path to where we no longer are. It rides the relay (a moved device can still reach it) and carries the ordinary self-signed `PeerRecord` inside an unsolicited `PhonebookResponse`, so the receiver's existing merge does the work: the record self-verifies, and only a strictly newer `last_seen` is adopted — replay-safe by the same rule gossip uses, and old builds already parse it.
On the receive side, a merged record for the device named by `wave::wave_peer_device()` re-aims media at once (`set_peer_redirect`), so a network change costs one relay round trip instead of a walk through the candidate list. The drought probe stays as the floor for a peer on an older build, or with no relay.

## A wave is with a DEVICE, not a contact (2026-09-11)

The field case that named it: the presence ring was green (a validated direct path) and the wave still carried zero packets each way. The validated path belonged to the CONTACT and pointed at the peer's MacBook, sitting on our own LAN, while the wave was with their phone on cellular. Green was honest — that contact really was reachable directly — and useless, because the media plane needs the address of the device that answered.
Everything the media plane picks is now device-scoped: the engine's opening address (`gather_device_candidates` for `ActiveWave::peer_device`, contact-level race only when no device is known), the drought probe's walk, and an anchor's target set. A contact-level address remains right for an OFFER, which rings every device by design.

## Why a WAN wave rang and carried nothing (2026-09-11)

Three faults stacked, each hiding the next.
1. The engine took the CONTACT's validated path, so a wave with a phone was aimed at that person's laptop on our own LAN. Fixed: every media-plane address is now device-scoped.
2. The candidate gather kept any usable private address, so a phone on a carrier network aimed at the peer's `192.168.x`. Fixed: the media plane uses the our-LAN-aware policy the retransmit and punch paths already used, and takes the sentinel (waiting for the peer's first packet) when nothing survives.
3. The one that mattered: a device on a home LAN learned its REFLEXIVE address from peers on that same LAN, so it believed its public address was its LAN address and published that everywhere — seed, gossip, and the push reroute. A peer on cellular therefore had no reachable address for it at all, while messaging kept working because PT reaches the home network's real public IP for other devices behind it. Fixed in fgtw: a private observation fills an empty slot but never displaces a public one.

Messaging masked all three: PT runs direct to the home network's public address at over a megabit, so only the wave failed.

## The port collision behind one router (2026-09-11, the swarm of failed WAN waves)

Two devices behind one home router both bind UDP 4383. The router can port-preserve only one of them on the outside: the desktop got `public:4383`, so the phone's outside mapping is `public:X` for some X nobody has been told. Everything that follows is about learning X.
- The phone can only learn X from a pong that crossed the router: a peer OUTSIDE (a phone on cellular) or a hairpinned ping at a sibling's public address. A same-LAN pong teaches only the LAN address — and until 2026-09-11 that LAN address was adopted as the REFLEXIVE and published as public, so the phone's record said `192.168.1.163` to the whole world (fixed in fgtw: public beats private, and the reflexive is forgotten on an interface change so the rule cannot pin a stale public address either).
- A private v4 that arrives in a record's PUBLIC field is now gated by the LAN policy like any LAN address (fgtw gather): a cellular phone no longer aims a wave at the peer's `192.168.x`.
- For the outside peer to pong, it must first be known to the phone. The push reroute's first cut targeted only contacts holding a direct path — the one set that did not need it. It now also pushes to every device of an online contact reached only by relay, and a push is answered with the receiver's own record, so one relay exchange leaves both sides holding each other. A pushed record for the device we are in a wave with re-aims media on arrival (this part was described on 2026-09-11 but had not actually landed until now).
Field expectation: after both phones update, the cellular phone's push lands on the home phone, the home phone pings the cellular address, the pong carries `public:X`, the reflexive is learned as public, the phone republishes and pushes, and the cellular phone aims at `public:X`. If the carrier NAT filters by port, the hairpin path is the fallback. Whether a home router hairpins is per router.

## Wave-time address exchange (2026-09-11 20:47, the first WAN wave to carry media both ways)

The chain above worked end to end in the field: the cellular phone's push landed, the home phone re-aimed at it, its packets opened its router (port-preserved after all, per flow), and both engines logged authenticated media from each other's real public address. It took 18 s from answer, because the cellular phone had forgotten its reflexive on a network move and relearned it only when a pong arrived on the backed-off presence cadence — and the people hung up the second it connected.
So a wave that starts with no reachable address for the answering device now does two things on its first tick (`wave_needs_addresses`, drained in `wave_drought_tick`): pushes whatever record we hold to that device (LAN-only if no reflexive yet — one-sided is enough, since the side holding a public address for the other sends first and the other engine follows the first authenticated packet), and forces a presence sweep with backoff reset so the pong that teaches our reflexive lands now; that edge pushes again with the public address.

## A network change mid-wave (2026-09-11 22:46, wifi off, cellular on)

The wave-time exchange fired only at engine start, so a wave already running sent anchors at the dead address for the whole 30 s deadline and never told the peer where we went. Two edges now do: Android's default-network callback (`nativeNetworkChanged` → `on_network_changed`: forget our LAN and reflexive addresses, reset the receive loop's copy, re-arm the reflect bootstrap, sweep presence, and mark the live wave's peer for a push) and the first drought tick (the same push + sweep as a wave that starts without a route). The push carries whatever we hold; the sweep's first pong from an outside peer relearns the public address, and that edge pushes again. The wave screen's ring reads `wave::wave_tx_addr()`, the engine's live transmit address, so the colour follows the path as it heals.

## The waveform's height and colour (2026-09-11 evening)

Height is the column's RMS amplitude, linear, against a fixed reference: −12 dBFS fills the band, louder clips. Nothing is normalised per channel or per recording, so a quiet talker draws short bars and two waves are comparable (the earlier render was stops relative to the channel's own peak over a ten-stop window — every recording peaked at full height and a column a thousandth as loud still stood at zero).
Colour is the spectral balance the AGB way: each band's power over the geometric mean of the three, the largest ratio pinning the brightest channel at full — hue carries timbre, brightness stays constant, a quiet column is as vivid as a loud one. The bands moved to where voice lives at keep time: the Haar tree now tracks seven levels, red is 188–750 Hz, green 750 Hz–3 kHz, blue 3–24 kHz (the first cut coloured 3–24 kHz only, which is why speech read dark and red). Same container, same four components; recordings kept before this carry the old band meaning and simply recolour.

## The earpiece without the voice pipeline (2026-09-12)

Route and latency are different axes. Latency is the stream's path: exclusive MMAP, low-latency mode, 96-frame bursts, a 4 ms buffer. Route is which transducer the audio policy attaches the stream to. Android couples them only thru the IN_COMMUNICATION audio mode, which wakes the vendor voice pipeline (the 80 ms floor of 2026-08-19) — and that mode is never entered. Instead the OUTPUT stream carries the voice-communication usage (a policy label, nothing more) and Kotlin's `setCommunicationDevice` (API 31) points this app's voice-usage streams at the built-in earpiece for the wave, cleared at hangup. Wired and Bluetooth routes are left where the OS put them. The volume mirror reads the voice stream at the earpiece's curve while routed. The proof of the trade is the `AAudio out up` line: Exclusive/LowLatency at 4 ms, or the vendor policy has intervened on that device.

## The replayed wave screen (2026-11-01)

Nick 2026-11-01: "The UI for playing back a wave isn't super great in the molecule. would be nice to have video too and make it uniform somehow" → "Wave screen replayed is good".
The wave card's Play opens a screen of its own (src/ui/photon_app/replay.rs), drawn over the conversation as the image viewer is: one tile per voice at any size (the live group screen's `face_tiles` grid), each face ringed by its own voice as the playback reaches it — the live wave's band powers (`LiveBands::frame_powers`, one rig per channel in the playback worker), so a replay colours exactly as the wave did — a scrub bar with the elapsed and total times, Play/Pause, and a tap on a face to leave that voice out of the mix (the playback's per-channel mute mask). Back returns to the conversation and the recording keeps playing on the card.
Each recording row names its voices in channel order (`AttachRef::parties`, the row field `fp`): a pair's is us then them, a group's is us then each link's far party in the order the keep merged the spools. A recording kept before the field reads as us and, in a pair, the other person; any channel past the named ones is "voice N".
Export works in a group too (it named the file from a pair's contact and so did nothing in a group).
**Beam video (built 2026-11-01).** Settings → Beam → "Save beam video" (`beam.save_video`, off by default, a beam key like the others): while it is on, a wave opens a sealed BEAM SPOOL (wave/spool.rs, its own `beamspool-` file in the runtime dir, u32 records — a keyframe passes the audio spool's u16) taking our camera's access units at the one fan-out point (`Outbound::send_frame`) and each receive slot's just before decode, every track self-described (Info, rotation) and named by its person. The keep (wave/beam_keep.rs) wraps them verbatim in one `beam.video` VSF document — a `track` section per camera, `frame` = [e time, u frame number, u gains × 4, v(b'm', the H.264 access unit)] — stored as a blob with a fleet-internal BeamVideo row (role 4) at +4 against the wave. On replay (wave/replay_video.rs) a worker decodes each track up to the moment the audio has reached and the tile shows the picture instead of the face; a move back re-decodes from the start (no keyframes to seek to). A crash mid-beam keeps the video like the audio (Nick 2026-11-01): the spool key is persisted in the device vault when the spool opens (`beam.spool.<id>`), launch recovery hands the beam spool to the same keep as its wave's audio (`recover_beam`), and the keep stores the document before it drops the spool and its register. A group wave's spools are not registered, its audio included, so a crash mid-group-wave still loses both.
Still to come: the card's lanes for more than two voices, and naming each channel in the VSF export.

## A wave is a call to Android (2026-11-01)

Nick 2026-11-01: "lets things ring me obnoxiously loud … I think it needs to be a setting … we default to Android call audio unless there's another way to tell android".
There is no other way: the in-communication audio mode, with voice-communication audio focus, is Android's only "this app is in a call" — it is what turns other apps' notifications and rings into the soft in-call tone and pauses their music, and Telecom's self-managed calls set the same mode underneath (Lumis takes the same two steps during a shot).
So the section above is now a choice, not a rule: the Wave page's "Treat waves as phone calls" (`waves.in_call`, device-local, default ON, Android only) enters the mode and takes the focus at the wave start, before Rust opens its streams, and leaves both at hangup (`enterCallAudio` / `leaveCallAudio` in PhotonConnectionService).
Off, a wave runs as before — the fast path, and other apps' sounds at full volume.
Whatever the setting, Photon's own chimes during a wave play once, two stops quieter, on the wave's voice stream, and a second wave's ring is one such chime, never a loop.
The `AAudio out up` line says what the mode cost on each device.

## A working path is never abandoned (2026-09-12 22:28)

Two phones on one LAN connected over the LAN, then one side's drought probe re-aimed it at the peer's global IPv6, the anchor carried that address across, and the other engine's express re-anchor followed — both left a live path for one the router does not route between its own clients. Two guards: the drought probe walks candidates only while no authenticated media has arrived on the wave (`LAST_MEDIA_RX_OSC == 0`), and the engine's express re-anchor applies only before the first authenticated packet (`rx_max_seq.is_none()`). After media has flowed, a drought means the peer stopped sending; the anchors still carry the search, and the media plane's forward-progress rule still re-points TX when the peer's own packets arrive from a new address.

## The gate is bounded, the prediction is provisional (2026-09-12 evening)

Field: Brittany could not hear Nick for the last fifteen seconds of a LAN wave, and the next wave was "bouncy" from her side. Transport was fine both times; Nick's mic was under the chirp's predicted echo (earpiece coupling 0.67, her play level 8,000) so the gate held it at 0.02, and the canceller that could have demoted the mute had disarmed as net harmful. Two guards in the engine: a run of Gate verdicts longer than `GATE_RUN_MAX` (half a second) demotes to the soft duck — that long under the prediction is a person talking, not echo — and when the canceller disarms the gate goes reactive (the measured far level) for the rest of the wave, since the prediction it was meant to verify is unverified. The structural answer is a subband canceller trained on the clean take; see the plan in memory.

## No connect probe (2026-09-13, night — after the level plan's first wave)

Nick: "Drop it! I'd connect right away." The V-CHIRP connect probe is out of the wave path: no chirp, no probe hold, voice TX from the first captured frame ("WAVE: audio connected — voice from the first captured frame (no probe)"). Every consumer of its measurement (coupling → canceller/predictive duck, delay → aligned envelope, floor → gate) was deleted under the level plan, and the probe's remaining cost was real: ~1.5-2.7 s of held TX at the start of every wave, plus a fitter that rejected twice running on Esme's phone. The in-wave learner left the engine with it (its estimate updated a variable that only printed). `vchirp` and `learn` remain as modules for the calibration ritual and the future loudspeaker coupling ceiling; the ringback keeps its own probe. Calibration sanity is now read passively: the voiced wire tally against the plan level says whether a mic is in spec.

## The level plan (2026-09-13, night)

Nick: "keep the levels fixed if the mic is calibrated and let the user listening do the volume adjustment with the rocker… calibrated mic level goes on the wire and in the archive." Bell's discipline, back: every wave transmits at one plan level, the earpiece rocker is the only variable, per wave.
- **Capture** is the `Unprocessed` preset — CDD-calibrated (94 dB SPL ≡ ~520 RMS), no vendor AGC (the default preset's AGC ramped 11→145 over twenty seconds: the silent first ten), no effects, deterministic from frame one. Field-measured calibrated voiced speech ≈ 78 mean |sample| (Nick 75, Esme 82).
- **TX** applies ONE fixed makeup (`TX_MAKEUP_Q32` ≈ 35×: (4096 × ⅔)/78 — the ⅔ folds in the shaper's 3/2 origin slope), Q32 with the carried remainder, then the cubic rail `y = (3x − x³) >> 1` (`qgain::cubic_rail`): odd, branchless, slope 0 exactly at the rails, 3rd-order-only distortion (the least-aliasing memoryless saturator), exactly invertible below the rails (`x = 2·sin(asin(y)/3)`) so a kept wave can be un-warped offline. The input clamp is load-bearing — beyond FS the cubic folds back. A shout tapers into the rail; it never squares off.
- **The shaped calibrated signal IS the wire and the archive.** The wire copy is the good copy of every party; a kept wave needs only its missed windows filled.
- **RX**: nothing adaptive. Decode → speaker duck (`SPEAKER_DUCK_MIC_FULL` 8192, plan units: talking halves the speaker, a shout silences it) → DAC. The rocker rides the OS voice stream, per wave. A quiet talker is quiet, like standing next to them.
- The RX normalizer (one afternoon, three field waves) is deleted, not demoted: its whole job was unknown mic levels, and calibration makes them known. Uncalibrated desktops ride the same fixed constant for now — a per-mic refinement (MicrophoneInfo sensitivity, chirp-verified) can sharpen `TX_CAL_VOICED` later.

## Every scale is integer with a carried remainder (2026-09-13, evening)

Nick: "cast to 64 bit, multiply by 2^32·gain, then bitshift to dst so we keep it int and it floors proper… carry the remainder rather than this garbage rounding business." `wave/qgain.rs` is the one primitive: `acc = s·g + carry; out = acc >> 32; carry = acc & 0xFFFF_FFFF` — the arithmetic shift floors uniformly (an `as` cast truncates toward zero, signal-correlated), the low mask is the residue exactly, the running sum is exact and the error is (1 − z⁻¹)-shaped out of the voice band. Unity is bit-exact passthrough. Saturation drops the carry (anti-windup). Budget: 24-bit sample × 16× gain + carry < 2^61.
Sites: the RX normalizer and the output pad are ONE composed Q32 stage per wave (the pad is 2^-4, an exact shift of the gain — the old `>>4` that dropped four bits off the quietest signal in the path is gone); the speaker duck's gain is pre-computed on the capture side (`SPEAKER_DUCK_MIC_FULL` is now 2048, a power of two, so it is a subtract and a shift — no division at the render pull) and the pull is load + kernel with a persistent carry; the chirp boost; the image box-fold carries its division remainder along the row. The control plane is integer too: level EMA `+= (mean−level)>>6`, gain slew `+= (want−g)>>4`, target 4096, voiced floor 64 — every knob a power of two. Floats remain only at synthesis (ringback/chirp generation) and the OS boundaries (cpal f32 capture, the volume-dB mirror), and those casts carry their fraction forward too.

## The mic is untouched, the speaker ducks (2026-09-13, later the same day)

Nick, on learning the linear duck still sat on the TX path: "Bad. That's bad. Mic needs untouched before it hits the wire, filtering is always done on the speaker side which is only temporary and that's done by what's currently coming out the mic… if the mic level gets hot, drop the speaker volume right before it gets played, do not keep record of post filtered values."
The engine's capture loop now carries nothing between the ADC and the encoder: no AGC, no canceller, no duck. The wire copy IS the good copy of every party, so a kept wave is complete once its missed windows are filled — no party ever needs another party's archive. The archive stream still spools the same frame with unity proc fields until the flag day that drops it (it is now a second encode of the wire copy).
The only echo control is the SPEAKER duck in `platform::audio::next_render_frame_at`: the render frame is scaled by `1 − near / SPEAKER_DUCK_MIC_FULL` (clamped to [0, 1]) right before the DAC, where `near` is the mean |sample| of the newest captured mic frame (the engine notes it per frame, muted zeros read as silence). No slew, no floor, no hold; the chirp (a local source) plays at full; a headset route disarms it. Nothing records the scaled frame — the learner's envelope tap and the reference ring read what was emitted, which is what they are for.
`SPEAKER_DUCK_MIC_FULL` (1500: the mic level at which the speaker is silent, half at half) is the one knob. The chirp still measures the route (coupling, delay, floor) for the learner and the log; nothing subtracts. The section below is the morning's step and is superseded.

## The duck is one linear map, the gate is gone (2026-09-13)

Field (Brittany/Nick wave c617a36f): "her hearing me clearly, then absolutely nothing for a while, then repeats". Nick's chirp read a coupling of 6.1 on the earpiece, his mic averaged 67 against her playback at 1534, and the gate's expected echo sat two orders above his voice; every sound from her end tripped the hard run, the bounded mute stepped to the duck, re-armed, and repeated for as long as her side had level. The canceller had disarmed (−1.5 dB), so the reactive fallback compared raw mic against half the rendered level with the same hopeless ratio.
Nick's law (2026-09-13): "map a gain based on the speaker output… a nice linear, no floors, no delays, straight up fast and no gate". The engine now does exactly that: `gain = 1 − emitted / DUCK_FAR_FULL` clamped to [0, 1], where `emitted` is the linear volume times the far envelope one acoustic delay ago (the chirp's delay when it measured one, the peak-hold render level otherwise), applied to the frame it was computed for, no slew, no floor, no hysteresis. The AGC's level gain still slews; the duck multiplies its result the same frame.
Gone: the predictive gate (`PredGate` stays in `learn.rs` for its tests only), the bounded hard run, the reactive fallback, the 0.15 soft floor, the 0.02 near-mute and the "gated" tally. Kept: the canceller's adapt gate (far talks alone), the chirp's delay and floor, and a seed-time warning when `g × volume` exceeds 0.3 (the earpiece driven into the mic is not a linear path; lower the rocker).
The one constant to tune is `DUCK_FAR_FULL` (800: emitted mean |sample| × linear volume at which the mic is fully ducked, half at half). The subband canceller and a near-aware gain (only once a filter has proven ≥ 6 dB) are the next steps on top of this, not instead of it.

## The instrument, the clock-step re-anchor, and the receive loop (2026-10-02, the Emma wave at 2x)

The Nick/Emma LAN wave of 2026-10-02 played Emma at twice speed for fifteen seconds and holed 16% of Nick's render frames, with zero xruns and a 5 ms round trip.
The log could say that ten seconds in, 1,159 of her frames sat in the playout queue named 5.8 seconds AHEAD of the cursor, and that the uncapped one-sample walk then raced through them at up to two names a sample; it could not say whether her names had stepped or her frames had waited.
Three things, built together:

- **The instrument.** In a development build (`wave::profile_enabled`) every render frame is traced as the DAC got it (`platform::audio::RenderTrace`: the name it started on, the composed gain, its holes, the PCM).
  The engine drains the trace each loop pass into the spool's RENDER channel (`spool::RENDER_CHAN`, raw PCM, the gain in the proc field's 8.8 and the holes in its verdict byte) and prints `WAVE: trace #n` every 20 traced frames, a count edge: arrival ages min..max, L, l, frames waiting, misses, late, lost, gain min..max, the followed near and far levels, the tier, re-anchors.
  The keep folds the render records into the container's PROFILE REGION as their own 10 ms Opus channel with per-slot gain and holes (`record::append_render_profile`, read back by `open_render_profile`), appended after the ducking profile with its length as the region's last four bytes: every reader before today skips the region whole, so playback and the fleet see the recording they always did.
  Export: the WAV gains a last channel, the far party AS PLAYED beside the far party AS RECEIVED; the VSF gains a `rendered` section with the packets, `gain_q8` and `holes` per slot.
  Listening to the two far channels against each other is the diagnosis: alike means the fault is upstream of this device, different means it is the playout or the render gains.
- **A clock step re-anchors.** No path delivers a frame before it was captured, so an arrival age under the window's floor by more than the whole jitter margin (L − floor, never under eight frames; `engine::names_stepped`) means the sender's names jumped ahead of our clock.
  The 1-in-256 window would have held the old L for seconds while l raced; now the window restarts from that arrival (the first-arrival rule, already doctrine) and playout forgets its cursor (`platform::audio::reanchor_playout`): the next render is the first frame again, exactly on the new L.
  One jump, by the first-arrival rule; ordinary jitter stays a one-sample walk.
  Logged as `WAVE: clock step`, counted on the engine-down line.
- **CONVICTED the same evening (0.110.5, the wave that warbled): the receive loop was AWAITING RELAY REPLIES.** Fifteen `RECV: the receive loop was away` lines on Nick's phone, 1.3 to 2.8 seconds each, every one right after a `RELAY: delivered for <Emma's device>` line: Emma's pings arrived over the relay pipe, and the pong went back through `relay_reply`, which awaited the relay's HTTP round trip inside the loop that receives every datagram.
  No media was received for those seconds; every frame behind the stall aged by that much, L chased the bursts, l walked after it at every zero crossing — the speed-up-slow-down.
  The relay reply (and the phonebook push answer, the other inline relay send) is its own task now; the loop goes straight back to the socket.
  The timing line keeps watch for whatever stalls it next, and names a transfer control packet apart from the rest.
  Also found: the Android dev APK is built without the `development` cargo feature, so the profile never armed; `profile_enabled` now reads the version's patch number (a dev line build is never x.y.0).
- **The instrument's own first bug (0.110.6, Jeff's keep).** The answering phone renders before any far frame is due, and those frames were traced under the cursor's UNSET name, i64::MIN, which `sample_to_eagle` wrapped into a garbage stamp; the keep took it as its base, every archive slot overflowed to zero, Jeff's own voice folded into one packet, his envelope went silent and the top half of Nick's card went blank.
  Fixed both ends: nothing is traced before the first named frame, and the keep's base is the wire channels' and the archive's earliest stamp, never a render record's.
  The keep logs its breakdown now (archive, render and wire records in; channels, slots and packet bytes out; the base).
- **The receive loop.** Nick's two loss bursts lined up to the second with bursts of transfer packets on the same socket (Emma's anchor fired on six paths, so every SPEC arrived six times, each accepted and logged twice).
  A SPEC whose stream and hash we already hold a transfer for is now answered with its ACK and nothing else (`PTManager::spec_known`); the loop times itself from one receive to the next and names any gap past 20 ms with the datagram kind it was handling (`RECV: the receive loop was away`); the socket asks the kernel for a 4 MiB receive buffer and logs what it got.
  The loop still handles transfers inline; moving them to their own task is the next step if the timing line convicts them.

## The Mac's voice processing unit (2026-10-03, "Go for it!")

`platform/audio_vpio.rs`: Apple's Voice Processing I/O unit, the one FaceTime uses, in front of the mic on macOS.
One unit owns both directions — our render frames go in on its speaker bus thru a render callback, the mic comes out of its mic bus already cancelled against what it played — which is the shape the Android backend already has: `next_render_frame_at` feeds the DAC, the input callback feeds `push_captured`, every frame stamped from the host time the unit hands each slice, mapped onto the boot clock exactly as the cpal path maps its callback delays.
Two things the Mac does better than the phone:

- **Its gain control is switched off** (the unit has the property; the phone's preset does not), so the calibrated level plan keeps running and the wave's measurement still posts as this mic's calibration. `VOICE_DSP_CANCELS` (the duck and the loss stand down) is now a separate switch from `VOICE_DSP_ACTIVE` (the level plan stands down): on the phone both come as one, on the Mac only the first is set.
- **The raw archive can stay raw** — macOS lets several clients read the same mic, so the cpal input could keep running beside the unit for the archive channel. Not built yet; the archive is the cancelled signal for now, as on the phone.

Chosen per route like Android: the built-in speakers always (anything not sniffed as a headset), a headset on the Wave page's say-so — and on the Mac that box defaults ON (Nick 2026-10-03: "the mic is basically touching the speaker on a MacBook"), so the unit runs everywhere unless unticked; the choice is made at session start from the output device's name, and a unit that refuses anything hands the wave to the plain cpal path with the reason logged.
Windows and Linux keep the plain cpal path with our own duck (no vendor canceller wired: Windows' would be the Media Foundation voice capture DSP, Linux has none on bare ALSA).
The FFI is hand-declared (a dozen functions, four structs, the constants) because the bindings crate needs the macOS SDK at build time, which a bare `cargo check` on the Linux build machine cannot offer; the osxcross recipe in scripts/release/publish/dev-macos-arm64.sh does, and the file cross-built clean under it.
To test: a Mac-to-phone wave on the Mac's speakers; the log should open with "voice processing unit up", the sweep's coupling says what the unit leaves of the chirp, and the latency budget's capture-to-send says what it costs.

## The preset follows the route (2026-10-03, three waves in a row)

Nick ran the comparison: earpieces with the phone's processing on, then the loudspeaker on both ends, then everything off.
Off "sounded the best and had the lowest latency, a smidge echo-ey but not terrible"; the vendor's echo cancellation "is basically perfect"; our own path on the loudspeaker "is legit unusable".
The logs agree on each point:

- The 350 → 120 ms was mostly Emma's ROUTE, not the processing: her earpiece is her phone's slow voice path (a 220 ms output lead), her loudspeaker the fast one. The processing itself costs about 50 ms on each phone that has it on.
- On the raw feed the loudspeaker measured 0.023 coupling on Nick's Pixel, which put the duck at three quarters depth and the loss at two stops: a chopped, echoing conversation. With the processing on, the same loudspeaker measured 0.0039 — the HAL's speakerphone profile engaged without the communication mode, on this phone at least.
- The calibration pollution from the first try was real and self-healing: the raw wave after opened at 2.5x from a stored 556, re-aimed to 49.8x in four seconds, and stored 26.

So the loudspeaker ALWAYS takes the phone's processing on Android (`platform::audio::voice_dsp_wanted`), and the earpiece and a headset take it only on the Wave page's say-so (the checkbox now reads "on the earpiece too").
A route change already rebuilds both streams, so the input reopens with the preset the new route wants; the engine reads what actually opened (`VOICE_DSP_ACTIVE`) and the level plan follows it mid-wave: unity under the vendor's gain control, the stored plan on the raw feed, the re-aim starting over on the new feed's evidence.
A wave that ran thru the processing at any point posts no calibration.
The checkbox exists on Android only; no other platform has a vendor path wired, and a control that can do nothing is not shown.

Open from the same logs: Emma's output lead read −127 ms after her route changes (the callback-to-DAC estimate went negative on a rebuilt stream), which pulls L under the truth and showed as 336 misses on her side.

## The phone's voice processing, done properly (2026-10-03, "build it")

Nick on the vendor path after one wave: "the OS one does sound significantly better".
Its cost, measured from both ends: the input opens Shared with a 60 ms buffer (the exclusive 4 ms one is lost), capture-to-send shows +5 ms and Emma's arrival ages show the other ~45 ms (the HAL stamps after its buffer, so the frames arrive named in her future), the vendor's gain control owns the level, and the archive is the processed signal — there is no raw tap beside it.
So where it is on, everything of ours that would fight it stands down:

- The level plan opens at 1.0x, re-aims to 4.0x at most, and posts no calibration (the first try stored a 556 measured thru the AGC against this mic's raw 50 and would have aimed the next raw wave 11x under).
- The duck and the receive loss sit at zero depth and unity whatever the sweep says; the sweep still runs and its coupling line is the number that says what the vendor's canceller left of the chirp on this route.
- Everything else is unchanged: named playout, the window, the walk, the expander on the far room.

Reliability device to device: the big VoIP stacks use the platform canceller where the hardware has one (Pixel, Samsung, most Qualcomm phones run it in the DSP, tuned per model) and keep their own software canceller for the rest (budget and MediaTek devices report one and may do little).
Routing to the loudspeaker should select the HAL's speakerphone profile on its own; some HALs only do so in the full communication mode (the 80 ms floor), and the sweep's loudspeaker coupling with the processing on says which kind a phone is.
macOS has the Voice Processing I/O unit (FaceTime's), Windows the Media Foundation voice capture DSP (software, everywhere), Linux nothing on bare ALSA — a canceller of our own on the wire copy, with the archive still raw, remains the one path that covers all three and the Android phones that only claim one.

## The echo arithmetic, and what a loudspeaker costs (2026-10-03, the Nick/Brittany wave)

With the warble gone the regular echo stood alone: each party hearing themselves back, a few hundred milliseconds later.
The trace and the sweeps give the number.
What you play on your speaker leaks into your mic at the sweep's COUPLING (Nick's earpiece 0.0005, Brittany's 0.0028, a loudspeaker about 0.25), and whatever leaks is then multiplied by your MAKEUP on the way to the wire (Nick 33.9x, Brittany 18.6x).
The echo return ratio is their product:

- Brittany's earpiece: 0.0028 × 18.6 = 0.052, so Nick hears himself at −26 dB, about four and a half stops under the plan level, roughly 350 ms later (two one-way latencies plus her playout). Clearly audible.
- Nick's earpiece: 0.0005 × 33.9 = 0.017, −35 dB. Faint.
- Brittany's loudspeaker: about 0.25 × 18.6 = 4.6. The echo on her wire is LOUDER than her own voice; with Nick's 0.017 the loop gain is 0.08, so no howl, but every word comes back at −6 dB with a 400 ms round trip — "very feedbackey".

The duck cannot touch any of this: it cuts the speaker while the NEAR talker speaks, and the echo returns while the near talker is silent.
Its depth from the coupling alone is right for its own job (it keeps a loudspeaker from chopping on its own echo now that k starts from the measured coupling); the echo is a separate problem.
Three ways to make −26 dB inaudible (it needs to reach about −45 dB):

1. A canceller on the mic path: an adaptive filter fed from the render reference ring, seeded with the sweep's delay and coupling, subtracting the predicted echo before the encoder. 20 to 30 dB where the path is linear (an earpiece is), less on a loudspeaker. This TOUCHES THE MIC before the wire, which the 2026-09-13 doctrine forbids ("mic needs untouched before it hits the wire"); the doctrine was written for level and gating, and a canceller is the one thing a mic path cannot do without. Nick's call.
2. The phone's own voice processing: the VoiceCommunication input preset puts the vendor's canceller, noise suppressor and gain control in front of our mic. Built as the Wave page's "Use this phone's own voice processing" (`waves.voice_dsp`, device-local, default off, next wave). The level plan's calibration means little under a vendor AGC; the re-aim adapts. The sweep's coupling and the latency budget say what it cancels and what it costs. (The AudioRecord loops before 2026-09-09 ran this source; MODE_IN_COMMUNICATION, the vendor voice MODE, was tried on 2026-08-19 and cost an 80 ms floor — this is the preset without the mode.) macOS has the same thing in the Voice Processing I/O unit; not wired.
3. Receive loss alone: to take Brittany's earpiece echo to −45 dB would mean playing Nick at a tenth; not a conversation.

Also this wave: Brittany's l sat 580 ms over L after two route changes — each rebuilt the output stream, the callback was away for half a second, and the cursor it left behind read as that much latency, which the paced walk then took the rest of the wave to shed.
A render gap of more than two frames, or a cursor more than 200 ms from L, now re-anchors by the first-arrival rule; between 20 and 200 ms the walk runs at two slips a frame; under 20 ms at one.
A sweep whose capture missed it (the mic still coming up after a route change) is re-armed once on that edge; her loudspeaker went unmeasured for want of it.

## The walk's pace, and a five-second window (2026-10-03, "is there an accumulator on the latency adjustment?")

Nick, on 0.110.9: "sounds a bit warbley, like the playback speed is oscillating, not really random… oscillating".
The trace lines showed it: on a clean LAN wave with four misses, L stepped 5 to 10 ms every second or two (36 to 56 ms on one side, 40 to 51 on the other), and l matched it in every 100 ms line.
A 5 ms step is 240 samples; walked inside 100 ms at one slip per zero crossing, that is a 5% speed change, a third of a semitone, every couple of seconds — the oscillation.
Two causes, two changes:

- **L's window spans five seconds at every rung.** The window was 256 WINDOWS, which on plaid (one frame per window) is 1.3 s: every Wi-Fi spike entered L and left it a second later, a sawtooth the walk then performed.
  The span is now 1024 frames (`L_WINDOW_FRAMES`), 5 s on every rung; the 1-in-256 allowance per arrival is unchanged.
- **The walk is paced.** Over audio, l takes at most one slip per 5 ms frame (`SLIPS_PER_FRAME`): 0.4%, seven cents, under the ear's notice, so a 10 ms move of L takes two and a half seconds and is inaudible.
  In digital silence, where a dropped or repeated zero costs nothing, the walk stays uncapped and l meets L at once (the 2026-09-28 rule, kept where it is free).
  A clock step still re-anchors by the first-arrival rule (one jump), never a walk.
- The trace line prints the slips.

So: no accumulator on L itself — it is still an order statistic over its window — but the window is long enough that spikes no longer sweep thru it in a second, and whatever L does, l follows it slowly enough not to be heard.

**The dead band (same day, the next wave).** With the pace cap in, the trace showed 400 slips a second with l and L a millisecond apart: L is re-set every window with the output lead's jitter in it, so the cursor sat a sample or two off its target every frame and the walk dropped one and repeated one, forever — a micro time-stretch under every word.
Within a millisecond of L (`WALK_DEAD_BAND`, 48 samples) the walk rests.

**350 ms over a LAN (same wave).** Emma's phone on its earpiece opens the output on the HAL's slow voice path (Shared, 960-frame bursts, a 40 ms buffer and a lead of ~220 ms from callback to ear: the 2026-09-29 finding), and L covers that lead; her l sat near 290 ms on the earpiece and 60 ms on the loudspeaker.
The round-trip readout is our l plus theirs, so 75 + 290.
That is her phone's voice path, not the network or the playout; the loudspeaker (the fast path) or a headset is the way around it on that device.

## The expander's knee follows the far room, the loss follows the coupling (2026-10-02, the quiet LAN wave)

With the duck at 3% depth on a clean LAN wave (zero loss, 7 ms round trip), both ends still heard underwater.
The trace's composed gain said why: the far voice sat around 250 to 350 plan units (both parties had opened 4x under their calibration) and the expander, with its fixed knee at 256, scaled half of every utterance by its own level.
A gain proportional to level over the speech range is a 2:1 expansion of the voice itself: tails and consonants sink, the result reads as muffled and underwater.
And the loss term, derived from the learned k, only moves on frames emitted above 256; a quiet wave never gives it one, so it sits at its seed's quarter for the whole wave.

- **The knee follows the far room.** The far level's floor is tracked as a slow-rise, fast-fall minimum (the mirror of the capture side's room tracker, in 8.8 units so the least step is 1/256 of a plan unit per frame); the knee is twice that floor, between 16 and the old 256.
  The room itself sits a stop down, anything a stop above it passes whole; the 256 ceiling still holds for a loud room.
  (Four times the floor for one wave: a far voice sent quiet, at three to five times its room, was expanded on every soft syllable — the last smidge of underwater on 0.110.8.)
- **Misses end with the far side.** The playout summary counted every frame the render named after the hangup as a miss (195 of a wave's 199); the engine's drain edge now freezes the count.
- **The loss follows the sweep.** `min(1, margin / coupling)`, never under a quarter, from the connect sweep's measured coupling (the same measurement that sets the duck's depth); a clean route loses nothing.
  The learned k stays for the duck's echo estimate only.
- **The opening cap is 8x**, not 4x: at 4x Emma's correct 20x calibration opened 5x under, which is what put the wire at the knee.
- The trace line prints the knee beside the far level.

## The duck's depth follows the measured coupling (2026-10-02, "why are we even suppressing anything")

The first Verizon wave with the trace lines live (0.110.6) showed the duck as the remaining chop: both phones on earpieces the sweep had measured CLEAN (coupling 0.0003 on one, nothing above the noise on the other), and still Jeff's render gain spent a third of every 100 ms at zero and most of it under half, because his mic sat at the plan level and the law halves the far voice there.
Nothing was coming back thru either route; the duck was suppressing the conversation.
Modern stacks cancel first, suppress the residual band by band, and duck full-band only as a last resort keyed to the echo that is there; ours had no canceller and a duck keyed to near speech alone.

- **Depth.** The duck law is unchanged (half at the plan level, silent at twice it); how much of it applies is now the route's DEPTH, set from the connect sweep's measured speaker→mic coupling (`platform::audio::set_duck_coupling`): zero for a route the sweep finds clean, the full law from a coupling of 1/32 up, linear between.
  A loudspeaker at 0.25 ducks in full; an earpiece at 0.0003 ducks nothing.
  Until the sweep lands, a prior by route kind: loudspeaker full, earpiece a quarter, headset none.
- **Every route gets its sweep.** A mid-wave route change plays the sweep again on the new transducer (the route-change indicator) and its fit sets the new depth.
- **The opening cap.** A wave may open at no more than 4x makeup from a stored or vendor figure; the re-aim's 16x budget is unchanged.
  Two waves had opened 3x and 8x hot on stale calibrations and railed for their first twenty seconds.
- The trace line carries the depth.

## The followers and the ramp (2026-10-02, the fishtank)

The Jeff/Nick wave of 2026-10-02 (both on Verizon, 104 ms round trip, zero loss, zero xruns) sounded underwater at both ends.
Two per cent of the 5 ms frames played as holes, but the render path had a second problem that no log line showed: each of its three gains (the duck, the loss, the expander) was computed once per 5 ms frame and multiplied into all 240 samples as one constant, a staircase with a step every 5 ms.
Worse, the detectors feeding two of them were raw 5 ms means of |sample|: on a 100 to 150 Hz voice that window spans under one pitch period, so the mean ripples at the pitch rate and the gains modulated the far voice at the near voice's pitch (the duck) or at its own (the expander).
Amplitude modulation at pitch rate with hard 5 ms steps is the recipe for "underwater".

Nick: "we're dealing in 5 ms timescales… we should be averaging more… I personally like doing a partial add, new = (7·old + target) >> 3. And the ramp too."

- **The followers** (`platform::audio::follow`): the duck's near level and the expander's far level each run a partial add, `(old + target) >> 1` on the way up (≈10 ms, a duck still catches an onset) and Nick's `(7·old + target) >> 3` on the way down (≈40 ms), so each detector sits across two or more pitch periods.
  The k learner keeps the raw frame: a minimum statistic wants the measurement, not its smoothing.
- **The ramp**: the render kernel walks from the gain the previous frame ended on to this frame's composed target, one Q32 increment per sample, and the next frame starts from where this one actually ended.
  The gain still updates every 5 ms; it no longer steps.
- Not changed: the laws themselves (the duck's slope, the loss bound, the expander's knee), the mic path (still untouched), and L.
  The capture of the rendered channel (what the DAC got, beside what the wire carried) is still the instrument that proves which gain was doing it; this is the fix the ear can judge first.

## The wave field (2026-09-28)

The active wave screen shows the wave as it happens: a square at the top holds both parties' avatars, theirs a third in from the top-right and ours a third in from the bottom-left, and every 5 ms frame of audio ripples out of the avatar that made it. The square is 24 layout units wide (ru, like the rest of the interface), narrowed only when a screen cannot hold it.

- **One second, avatar to avatar.** A ripple reaches exactly as far as the other avatar: from one avatar's edge to the other's near edge is one second of audio (200 frames, from a 256-frame ring), on every screen. Nothing is painted past that reach, so the paint visits only each row's covered span.
- **Age is area.** A pixel's audio age is its squared distance from the avatar divided by a constant, so there is no square root anywhere and every frame of audio covers the same screen area: the newest audio sits wide against the avatar and older audio packs toward the reach. Ages are precomputed per layout in 8.8 fixed point, and each pixel blends its two neighbouring frames by the fraction, so there are no steps between frames.
- **The card's colours.** Each frame carries the same four envelope powers the kept recording's card is built from (the band rig in `record.rs`, run live), and its hue comes from the same function (`agb_bytes`), so what the screen shows live is what the card shows afterwards.
- **Brightness is amplitude, 1:1, fading linearly.** A frame's light is its hue at full brightness times its amplitude (no log scale; the γ encode makes displayed brightness track amplitude), times a linear fade that reaches zero at the other avatar.
- **Both sides add** in linear light where the ripples overlap. A frame that never arrived paints nothing: a dark ring travelling outward.
- **TX** is exactly the frame the far side gets (after the level plan); **RX** is each frame under its name, rippling from the frame the speaker is playing now.
- **A fluor layer over the speckle.** Each field pixel is the colour at full brightness with its darkness premultiplied by opacity, and its opacity is its brightness; it composites under the avatars, text and buttons, and the screen's speckled background lands under it. The panel paints no backdrop of its own, and the window chrome stays on top.
- **Colours are computed once per frame** into a ring keyed by frame number; a paint only lays the ring out in age order.
- **The avatar rings take the field's age-0 colour:** the newest audio as its ripple leaves the avatar, at the usual fixed width. Under each avatar: the rung that voice is sent on. Centred between them: the round trip, mouth to ear and back (each side's measured playout latency, added). The sum is exact whatever the two clocks disagree by; a one-way split is not shown, because two ends alone cannot tell path asymmetry from clock offset (that needs an outside reference such as GPS).
- **The path colour** (LAN / radio / internet / relay) fills the top-left orb, solid, while the wave is up.
- **Frozen when nobody is looking:** unfocused or hidden window, or the phone's display off (the proximity blank at the ear included).

## One wave screen (2026-09-29)

Ringing in, ringing out and talking share one layout: the avatar square at the top, the name and status line under it, and one bottom row of three slots with the main action in the middle.

- **Who is shown:** each party appears once it is in the wave. Ringing out shows only our avatar; ringing in shows only theirs, with the relationship-coloured living circle breathing around it; answered, both, each with its level ring.
- **Bottom row:** ringing in, Reject (silent) · **Wave back** · Decline (tells them). Ringing out and talking, ‹ Contact (minimise) · **End wave** · the route (Android). The thumb that answers is already on End wave.
- **Minimised:** ‹ Contact (or Escape, Android's back) lands on the peer's conversation with the wave running behind a compact bar at the top of every screen: the status chip, a beam's live thumbnail at its left, and Hang up. The rest of the app is live underneath: back to the list, into anyone else's conversation, a pigeon sent, a file dropped. A tap on the chip or the thumbnail brings the full panel back wherever the person is; a wave ending while minimised leaves them on the screen they were on (looking at the panel, it lands them in the wave's conversation, where the recording appears).
- **Gone until they work:** + Handle, Beam toggle, Beam back.
- Placing a wave opens this screen at once; there is no intermediate screen or top bar.

## The connect sweep (2026-09-29)

Every wave opens with one second of log sweep, 10 Hz → 20 kHz, played on our own speaker OVER the wave. It is mixed in and never holds or replaces the wave (`platform/audio.rs` overlay, `wave/sweep.rs`). A connected wave ends with the same sweep reversed, and the audio session closes when it has left the speaker. Every octave takes the same time on a log sweep, so the part a phone carries is roughly the middle quarter second.

The opening sweep doubles as calibration. The mic's copy of it, matched against the template, gives our speaker→mic path in true time (acoustic flight plus any disagreement between the HAL's two timestamps) and its strength: `WAVE: sweep — speaker→mic … ms, coupling …`. That is the `a` in the echo arithmetic: our voice plays at the far DAC at our frame's name + their l and reaches their mic `a` later. It is the first measurement toward cancelling the far side's echo of us on our speaker.

## Export (2026-09-28)

A kept wave is Photon's own container (verbatim Opus packets per channel, holes as empty packets), so no other program plays it. Export decodes it, the same decode playback runs, and asks which flavour (`wave/export.rs`, `ExportFormat::ALL`, more can join):

- **WAV:** 48 kHz, 16-bit PCM, one channel per party (channel 0 the recorder's own voice), holes as silence. It is streamed to disk frame by frame, so memory stays bounded; a recording past a WAV's 4 GiB limit is refused rather than given a lying header.
- **VSF:** the recorded Opus packets themselves, not decoded (about a tenth of the WAV). A `wave` section carries `rate` and `start` (Eagle time of the first sample); then one section per channel, named by role (`self`, `peer`, never names or handles), with `packet_ms` (10 for the recorder's archive stream, 5 for the wire stream) and `opus`: every packet in order as its own `v('o', …)` value, a hole as an empty one, so its place in time is kept.

The file is named `wave-<local date>-<time>-<who>.<ext>` and lands where Save puts files: Downloads, or on Android the public Downloads/Photon.

## Explicitly deferred (v1 gaps)

- **Mid-wave handoff UX** — the keys are handoff-ready (any sibling derives the basket + joins the ratchet at the current step; address-follows-auth re-points the peer). The container is segment-ready. The UI + segment-reassembly + sibling blob-fetch of a kept wave are the follow-up.
- **FCM doorbell cold-wake ring** — v1 rings presence-online devices only; a killed-service phone misses the wave (the missed-wave row still lands). Doorbell wake is the fast-follow.
- **Relay-pipe media**, **group waves**, **beams** (video: the same container, another track), **local-only transcription**, **macOS VoiceProcessingIO**, **an in-house echo canceller** — SHIPPED 2026-09-08: chirp-seeded NLMS (wave/nlms.rs), born converged from the connect probe's measured impulse response, adaptation gated on far-talks-alone, duck demoted to residual suppressor while armed. RLS rejected on purpose (O(L²), numerically fragile, and its convergence advantage is void when the probe pre-converges the filter).

## The microphone grant on a Mac (2026-10-10)

macOS hands SILENCE, never an error, to an app with no Microphone grant (field: Jon's MacBook, 5627 captured frames all zero, the wave's own tally `tx(mic) 0`). So the wave start asks on purpose (platform/mic_permission.rs): undetermined → the system prompt; denied → the wave screen says so (`Msg::MicDenied`) and System Settings opens on the Microphone pane once per session, since macOS never re-prompts after a denial. The usage description rides the bare binary too (build.rs embeds macos/Info.plist as `__TEXT,__info_plist`) and Apple targets carry the stable self-signed identity (sign.sh), so a grant survives updates. Independently, the engine names a capture that measures zero for 600 unmuted frames (`MIC_SILENT`, `Msg::MicSilent`) — the one failure a user cannot diagnose from either end. Beams get the identical treatment for the camera when docs/beams.md stage 5 reaches the Mac.

## Echo (the hard part — physics, not architecture)

Layered escape, cheapest first: **(0)** most waves are on headsets — no acoustic path, bypass everything; **(1)** platform AEC where it exists — Android's `VOICE_COMMUNICATION` source engages the vendor canceller tuned for that exact device, better than anything generic we'd ship; **(2)** suppression-duck fallback (bare-ALSA Linux) — attenuate mic under far-end energy; **(3)** our own canceller, later, only if the field demands it, and then from our own log-corpus measurements (how the incumbents got good). The pipeline is **built for AEC before it has one**: every rendered frame lands in an eagle-stamped reference ring before the DAC (`platform/audio.rs`), so a future canceller gets an exact far-end reference — and we control both ends, so it's the decoded signal, not a guess at what a black-box stack played.

## Fleet lifecycle (2026-09-08 — after the sibling-hangup incident)

Three ownership rules, each convicted or confirmed in the field:

1. **Ring wants breadth, replies want precision.** The offer's express copy fans to every fold-trusted device endpoint of the answering side (the ding beats replication); every other signal targets the ONE peer device driving the wave — its express source + its own endpoint addresses. Multiple addresses of one device is a race; multiple devices was the 2026-09-08 bug (Brittany's answer reached Nick's non-waving sibling, whose crash-recovery branch hung the wave up 107ms after answer). `validated_path` is per-CONTACT, so it is only ever the no-better-knowledge fallback.
2. **Your fleet's state is announced by your own device, never the peer.** The answer row replicates fleet-wide: siblings stop their rings and light the presence chip ("wave in progress on <machine>") off their OWN fleet's row. Siblings observe, never destroy — the loud-kill on a strayed answer is licensed by `dialed_wave_ids` (only the device that dialed may kill), which is also precondition zero for join/switch-mid-wave later.
3. **Only the far end arbitrates races.** Two devices answering in the same instant can't self-order; the origin picks the first and `Taken`s the loser.

**Ring lease (2026-09-08).** The one place edges-not-timers can't hold: "stop ringing" on a NON-answering device has no delivered edge (its stop rode fleet replication, which drops — the desktop+mac forever-ring). So the ring is a LEASE on the offer heartbeat, not a UI timer: the origin re-expresses the offer every ~1s while Outgoing, and an answering side whose Ringing wave sees no beat for ~3s lapses it silently. The beat stops the instant the origin leaves Outgoing — answered by ANY of the answering side's devices, or hung up — so the offer stream drying up is the universal, loss-proof stop that reaches every ringing device at once WITHOUT any answerer-side replication. Instant stops (Hangup/Decline/sibling-answer) still fire on their edges; the lease is the floor under them. The lapse mints NO row: the origin signs the missed-wave record (its Outgoing-hangup MissedWaveRow), never the receiver (device sovereignty).

**Device-named signals.** Offer and Answer carry the originating/answering device pubkey as an optional 4th wire field (old rows parse with `None`; a garbled field degrades to `None`, never a dropped signal). It is routing + presence info gated thru `knows_device` — authentication stays with the AEAD/lane. The answering side routes its answer at the ORIGIN device's freshest endpoints instead of the offer's possibly-stale source address.

**Media liveness.** Packet arrival is the event stream; the drought tick is a measurement cadence on it (the learner-tick/RTO law, never UI timing). 5s of receive drought → "reconnecting" + express `Anchor` re-fires (an authenticated anchor's SOURCE address re-points the far engine's TX — the signal-plane heal for what address-follows-auth can't fix alone); 30s → honest teardown with a "dropped" summary row (the durable Hangup row converges a far end alive behind a dead path, and tombstones the chip). Mute transmits ZEROS, not absence: the CBR cadence never breaks, so a muted stretch is invisible on the wire, holds NAT pinholes, and can never read as a drought. Known gap: a simultaneous both-sides address change still needs a relay-carried anchor bearing the reflexive address — the direct anchor only heals paths where one side's address survived.
