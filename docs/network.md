# network.md - Photon Network Architecture

## Transport Stack

```
┌─────────────────────────────────────────────────────────┐
│                    Application Layer                   │
│  CLUTCH offers, KEM responses, chat, pings, attachments│
└─────────────────────────────────────────────────────────┘
                           │
                           ▼
┌─────────────────────────────────────────────────────────┐
│                      VSF Layer                         │
│         Everything is self-describing VSF bytes        │
│         Magic: RÅ< (0x52 0xC3 0x85 0x3C)               │
└─────────────────────────────────────────────────────────┘
                           │
                           ▼
┌─────────────────────────────────────────────────────────┐
│                  PT (Photon Transport)                 │
│     Reliable delivery over UDP with 'a'-'z' streams    │
│              See PT.md for details                     │
└─────────────────────────────────────────────────────────┘
                           │
                           ▼
┌─────────────────────────────────────────────────────────┐
│                    Raw Transport                       │
│              UDP port 4383 (primary)                   │
│              TCP port 4383 (fallback)                  │
└─────────────────────────────────────────────────────────┘
```

## Port Usage

**Port 4383** - All Photon traffic (UDP + TCP dual-stack), fallback port 3546 if unable to bind to 4383, last case, AUTO!

- UDP: Primary transport, PT streams, LAN discovery broadcasts
- TCP: Fallback when UDP fails after retries

## Packet Discrimination (RX)

When bytes arrive on UDP port 4383:

```
Incoming bytes:
  │
  ├─ First byte 'a'-'z'? ──────────► PT DATA packet (stream chunk)
  │
  ├─ Starts with "RÅ<"? ──────────► Complete VSF packet, parse header:
  │     │
  │     ├─ Section "pt_spec" ─────► New inbound PT stream (SPEC)
  │     ├─ Section "pt_ack" ──────► ACK for our outbound stream
  │     ├─ Section "pt_nak" ──────► NAK, retransmit requested seqs
  │     ├─ Section "pt_ctrl" ─────► Flow control
  │     ├─ Section "pt_done" ─────► Transfer complete
  │     ├─ Section "pt_disc" ─────► LAN peer announcement
  │     └─ Other sections ────────► Application message (ping, chat, CLUTCH, etc.)
  │
  └─ Otherwise ───────────────────► Unknown, ignore
```

## LAN Discovery

Broadcast to `255.255.255.255:4383` for local peer discovery.

**Format**: Complete VSF file
- `hp` (provenance hash) = handle_proof (identity)
- Section `pt_disc` with `port` field

```rust
// Build
let packet = udp::build_lan_discovery(handle_proof, port);

// Parse
if let Some((handle_proof, ip, port)) = parse_lan_discovery(bytes, src_addr) {
    // Found local peer
}
```

**Example parsed pt_disc packet:**
```
 Version 5
 Backward compat 5
 Created 2025-DEC-13 8:53:42.284 PM
 Header size: 62 Bytes
 32-Byte BLAKE3 provenance hash hex
    A1B2C3D4E5F6071889ABCDEF01234567
    89ABCDEF0123456789ABCDEF01234567
 (pt_disc @62 6 Bytes 1 field)
>┓
 ┗━[
   ┗━ (u4 port : 4383)
   ]

Valid
```

## Message Types (All VSF)

| Message | Section Name | Typical Size | Notes |
|---------|--------------|--------------|-------|
| CLUTCH Full Offer | `clutch_offer` | ~548KB | Contains all KEM public keys |
| CLUTCH KEM Response | `clutch_kem` | ~17KB | Encapsulated shared secrets |
| CLUTCH Complete | `clutch_complete` | ~300B | Ceremony completion proof |
| Ping | `ping` | ~920B with the lattice egg | Keepalive, `ask` = its correlator |
| Pong | `pong` | the same and its sealed tail | Ping response, echoes `ask` |
| Chat Message | `msg` | Variable | Encrypted message content |
| LAN Discovery | `pt_disc` | ~158B | Local network broadcast |

### Signed frames (the flag day of 2026-12-22; security audit NET-04, NET-05)

`ping`, `pong`, `msg`, `ack`, `pb_req`, `pb_resp`, `av_req`, `av_resp`, `reflect`, `reflect_resp`, `punch` and `punch_ack` are device-signed envelopes, the same as every newer frame: built by `fgtw::pq::signed_frame`, read only thru `vsf::verification::read_verified` (`fgtw::pq::open_frame`).
The signature covers the whole file, so no byte of a frame can be changed in flight: not a photon's ciphertext, lane or era, nor the stamp of anything.
The header's `hp` is the content's own provenance; the value a request chooses and its answer echoes rides as the `ask` field (`hb`, 32 bytes).
The form before this, a signature over a 32-byte header hash, is not read: a frame in it is dropped, never parsed, so every device moves at once.

Freshness is by the question, not the clock, wherever there is a question: a pong, a phonebook answer, a reflect answer and a punch ack count only against our own outstanding `ask`.
A stamp is judged (within 512 s of photon's own clock, `FRAME_FRESH_OSC`) only where a frame claims something unasked:

- a `ping` with a stale stamp is still answered, since the pong is what lets a device with a wrong clock see us, but it earns no presence; ours for that device then comes from its pong to our own ping;
- a `pb_req` or `av_req` with a stale stamp is dropped, since its answer (the phonebook, an avatar) goes where the request came from and is worth replaying for.

So two devices off the grid with clocks far apart still see each other and exchange photons; what they lose until a clock is set is the phonebook pull and the peer-to-peer avatar.
Stamps come from photon's own clock (`time_base::now_osc`), not the wall clock.

**Both eggs are checked** (owner, 2026-12-22). A frame carries Ed25519 and the signer's lattice egg; vsf verifies the first against the header's own key, and `fleet::frame_eggs` verifies the second against the bundle the signer declared in a chain held this session.
Every parser in `fgtw/protocol.rs` reads thru `read_frame`, the CLUTCH parsers thru `frame_eggs_ok`, so the check holds on every path a frame can come by.
A device that declared a lattice key and sends the anchor alone is refused: that is the stripped frame the second egg exists to close.
Six kinds go out with ONE egg, the anchor (`ANCHOR_ONLY`: `ping`, `pong`, `reflect`, `reflect_resp`, `punch`, `punch_ack`; owner, 2026-12-22): presence and path chatter on a cadence, where a forged frame buys a false presence or a wrong address for traffic that stays sealed, and the lattice egg was about 700 bytes on each.
A lattice egg found on one of them is still checked, so they can take the second egg back, senders first, with no flag day.
A device no held chain declares a bundle for stands on its anchor, as a stranger's opening frames must.
A frame under the lattice scheme the held bundle does not name is refused and raises the stale-fold notice, so that device's fleet is read again; the chain itself travels in `fleet_resp`, the one frame read on its anchor alone, since the chain proves itself and this is how the new chain reaches a reader holding the old one.
Each contact record in the vault keeps its member devices' declared bundles (`fleet_bundle`, written when a fold is adopted), so a contact's devices are held to both eggs from the launch; a bundle a chain gives during the session replaces the stored one.

## Sending Data

**One interface for everything:**

```rust
// Small or large, doesn't matter - PT handles it
let spec_bytes = pt_manager.send(peer_addr, vsf_bytes);
udp::send(&socket, &spec_bytes, peer_addr).await;
```

PT automatically:
- Assigns stream ID ('a'-'z')
- Shards into 1KB DATA packets if needed
- Handles ACKs, retries, exponential backoff
- Falls back to TCP after repeated failures

## Receiving Data

PT reassembles streams automatically. When complete:

```rust
if let Some(vsf_bytes) = pt_manager.take_inbound_data(peer_addr) {
    // vsf_bytes is the complete, verified VSF file
    // Parse and handle based on section name
}
```

## Integrity Chain

0. **Per-chunk**: Each DATA packet ACK'd with BLAKE3(chunk)
1. **Per-transfer**: COMPLETE packet contains BLAKE3(reassembled)
2. **VSF verification**: Magic bytes, provenance hash, signature (if signed)

Corruption at any layer is detected and corrected via retransmit.

## TCP Fallback

After `SPEC_MAX_RETRIES` (5) UDP failures with exponential backoff:

```
1s → 2s → 4s → 8s → 16s → TCP fallback
```

TCP uses length-prefixed framing: `[4-byte BE length][payload]`, needs converted to VSF spec with optional L prefix indicating message size
