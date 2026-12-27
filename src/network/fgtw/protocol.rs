use crate::types::DevicePubkey;
use std::net::{IpAddr, SocketAddr};
use vsf::schema::FromVsfType;
use vsf::VsfType;

/// FGTW protocol messages (VSF serialized)
#[derive(Debug, Clone)]
pub enum FgtwMessage {
    Ping {
        device_pubkey: DevicePubkey,
    },
    Pong {
        device_pubkey: DevicePubkey,
        peers: Vec<PeerRecord>,
    },
    FindNode {
        handle_proof: [u8; 32],
        requester_pubkey: DevicePubkey,
    },
    FoundNodes {
        devices: Vec<PeerRecord>,
    },
    Announce {
        handle_proof: [u8; 32],
        device_pubkey: DevicePubkey,
        port: u16,
    },
    Query {
        handle_proof: [u8; 32],
        requester_pubkey: DevicePubkey,
    },
    QueryResponse {
        devices: Vec<PeerRecord>,
    },
    /// P2P status ping - "are you online?"
    ///
    /// Like every signed kind below, a device-signed envelope ([`FgtwMessage::signed_bytes`]): the signature covers the whole file, stamp included, and the sender a reader sees is the device whose signature verified.
    /// `provenance_hash` in these kinds is the CORRELATOR a request chooses and its answer echoes (the `ask` field on the wire), no longer the header's hash, which is the content's own as in every other frame.
    ///
    /// Note: Avatar is fetched by handle, not exchanged in ping/pong.
    StatusPing {
        timestamp: i64,              // Eagle time oscillations (i64), from photon's own clock
        sender_pubkey: DevicePubkey, // Who is pinging (for response routing)
        provenance_hash: [u8; 32],   // The ping's correlator: BLAKE3(sender_pubkey || timestamp_oscillations)
    },
    /// P2P status pong - "yes I'm online"
    ///
    /// Section `pong`: `ask` (the ping's correlator, echoed: proves we saw it), `obs`, `enc`.
    ///
    /// - enc = the pairwise-sealed sensitive tail (sync records + display name + avatar pin); see [`seal_pong_sensitive`]
    ///
    /// The outer signature authenticates the frame but the frame used to be PLAINTEXT, leaking the display name, the 64-byte avatar pin (a bearer capability — key ‖ lookup, enough to fetch AND decrypt the avatar), and the per-conversation sync rows (conversation tokens + last-received times + counts + digests = who-talks-to-whom metadata) to any on-path observer and to the relay worker. The sensitive tail now rides ONLY inside `enc`, sealed under a pairwise key the two identities derive locally (friend: static identity DH; sibling: shared identity seed + device pair) — opaque to the relay and the path either way.
    ///
    /// Note: Avatar is fetched by handle, not exchanged in ping/pong. Storage key = BLAKE3(BLAKE3(handle) || "avatar")
    StatusPong {
        timestamp: i64,                 // Responder's current Eagle time oscillations (i64)
        responder_pubkey: DevicePubkey, // Who is responding
        provenance_hash: [u8; 32],      // The ping's correlator, echoed (proves we received it)
        /// The source address the responder observed this pong's ping arriving from — i.e. the requester's reflexive (public) address on the live UDP data socket. `None` from legacy peers. This is the peer-echoed STUN primitive: a node learns its own public address from any node whose pong it receives (see the traversal plan, P0), on the exact socket the data flows over — unlike fgtw.org's `cf-connecting-ip`, which only sees the TLS flow and is thus cone-NAT-only. Deliberately PLAINTEXT: it is the PINGER'S own address bootstrapping information and predates any pairing.
        observed_addr: Option<SocketAddr>,
        /// The pairwise-sealed sensitive tail, both directions of the new wire form. EMIT: `Some` = the pre-sealed [`seal_pong_sensitive`] blob to ride as `enc` (the builder holds the pairwise key, this codec stays key-free); `None` = no key for the pinging device yet, so the pong goes out with NO sensitive tail at all (presence still works; name/pin/sync arrive once keys are seeded). PARSE: `Some` = the raw `enc` blob for the caller to open with the RESPONDING device's key via [`open_pong_sensitive`]; `None` = legacy plaintext pong (fields above carry whatever it sent openly).
        sealed: Option<Vec<u8>>,
    },
    // NOTE: ClutchOffer, ClutchInit, ClutchResponse, ClutchComplete REMOVED Full 8-primitive CLUTCH uses ClutchOffer and ClutchKemResponse which are handled via build_clutch_offer_vsf() and parse_clutch_offer_vsf() See docs/clutch.md Section 4.2 for the slot-based ceremony protocol.
    /// Encrypted chat message
    ///
    /// Format: section "msg" with encrypted payload per docs/braid.md §9 (wire format)
    /// - conversation_token: smear_hash(sorted participant identity seeds) - privacy-preserving
    /// - prev_msg_hp: hash chain link to previous message (or first_message_anchor)
    /// - ciphertext: encrypted [x(text), hM(confirm_smear)] section
    ChatMessage {
        timestamp: i64,
        /// Privacy-preserving conversation token (smear_hash of sorted participant seeds)
        conversation_token: [u8; 32],
        /// The sender's LANE label (docs/lanes.md): random-at-mint, never pubkey-derived — any holder of the conversation's lane root derives the decrypting lane from this alone. REQUIRED: a frame without it is a pre-lane build's, undecryptable here by construction.
        lane: [u8; 32],
        prev_msg_hp: [u8; 32],
        ciphertext: Vec<u8>,
        sender_pubkey: DevicePubkey,
        /// The sender's public era tag (clutch::era_tag of the root this frame was encrypted under). Absent = a pre-era peer: the receiver treats it as its current era, exactly as before. Additive, name-keyed; old parsers never look for it.
        era: Option<u32>,
    },
    /// Message acknowledgment
    ///
    /// Confirms receipt of a message by eagle_time (no sequence numbers). Per docs/braid.md §9.2 (ACK):
    /// - acked_eagle_time: which message we're ACKing (i64 oscillations from their header)
    /// - plaintext_hash: proves we decrypted correctly (BLAKE3 of decrypted content)
    MessageAck {
        timestamp: i64,
        /// Privacy-preserving conversation token (smear_hash of sorted participant seeds)
        conversation_token: [u8; 32],
        /// Eagle time oscillations of the message being ACKed (from their VSF header)
        acked_eagle_time: i64,
        /// BLAKE3 hash of decrypted plaintext - proves we decrypted correctly
        plaintext_hash: [u8; 32],
        sender_pubkey: DevicePubkey,
    },
    /// Phonebook gossip REQUEST — "send me your peer list". The peers-are-FGTW mesh: when fgtw.org is unreachable (or just to stay fresh), ask known peers for their phonebook and merge by Eagle-time. Signed like a ping so the responder can authenticate + route the reply to `sender_pubkey`.
    PhonebookRequest {
        timestamp: i64,
        sender_pubkey: DevicePubkey,
        provenance_hash: [u8; 32], // BLAKE3(sender_pubkey || timestamp)
    },
    /// Phonebook gossip RESPONSE — our known peer records, each SELF-SIGNED (see PeerRecord). The receiver verifies + merge_peers each one, so trust rides the record, not this relay.
    PhonebookResponse {
        timestamp: i64,
        responder_pubkey: DevicePubkey,
        provenance_hash: [u8; 32], // echoes the request's provenance (proves we saw it)
        peers: Vec<PeerRecord>,
    },
    /// Avatar exchange REQUEST — "send me your avatar (directly)". Sent peer-to-peer to a MUTUAL contact (a completed CLUTCH ceremony = both added each other), so a friend's avatar comes from the friend, not a public lookup. The responder authenticates `sender_pubkey` against its own contacts and replies ONLY if that peer is a Complete contact — otherwise it stays silent and the requester falls back to FGTW (or nothing). Signed like a ping.
    AvatarRequest {
        timestamp: i64,
        sender_pubkey: DevicePubkey,
        provenance_hash: [u8; 32], // BLAKE3(sender_pubkey || timestamp)
    },
    /// Avatar exchange RESPONSE — the responder's OWN avatar as raw VSF bytes (the same AVIF-in-VSF blob stored in their vault / published to FGTW). Tens of KB, so PT fragments it transparently. The receiver decodes it the same way as an FGTW download. Signed over the avatar bytes' hash.
    AvatarResponse {
        timestamp: i64,
        responder_pubkey: DevicePubkey,
        provenance_hash: [u8; 32], // BLAKE3(avatar_vsf) — also what the signature covers
        avatar_vsf: Vec<u8>,
    },
    /// Address-reflection REQUEST (open-tier STUN) — "tell me the source address you see me at". Body-less + signed like a ping, but answerable by ANY node serving the directory (not just contacts) — this is the peer-echoed reflexive primitive that lets a node learn its own public address on the live UDP data socket without a central STUN server. Reveals only the requester's own address; the response is the same size (no amplification).
    Reflect {
        timestamp: i64,
        sender_pubkey: DevicePubkey,
        provenance_hash: [u8; 32], // BLAKE3(sender_pubkey || timestamp)
    },
    /// Address-reflection RESPONSE — echoes the source address the responder observed the [`FgtwMessage::Reflect`] arrive from, i.e. the requester's reflexive address.
    ReflectResponse {
        timestamp: i64,
        responder_pubkey: DevicePubkey,
        provenance_hash: [u8; 32], // echoes the request's provenance (proves we saw it)
        observed_addr: SocketAddr,
    },
    /// Hole-punch PROBE (friend tier) — a signed datagram fired at a peer's candidate address to open our NAT toward them and elicit an ack. Contact/fleet-gated like ping (only a friend's punch is answered). Body-less; the header `provenance_hash` is the fresh per-probe correlator the ack echoes back.
    PunchProbe {
        timestamp: i64,
        sender_pubkey: DevicePubkey,
        provenance_hash: [u8; 32], // fresh per-probe; the ack echoes it for correlation
    },
    /// Hole-punch ACK — the reply to a [`FgtwMessage::PunchProbe`]. Echoes the probe's provenance so the prober can match which candidate round-tripped (that `(local, remote)` pair is then validated), and carries `observed_addr` so the ack doubles as a reflexive echo.
    PunchProbeAck {
        timestamp: i64,
        responder_pubkey: DevicePubkey,
        provenance_hash: [u8; 32], // echoes the probe's provenance
        observed_addr: SocketAddr,
    },
}

/// Peer record - one device for a user handle.
///
/// Self-attesting: `signature` is the device's own Ed25519 signature over its other fields, made with the secret half of `device_pubkey` (an Ed25519 verifying key — see [`DevicePubkey`]). This is what lets a record propagate thru phonebook GOSSIP without trusting the relay: anyone can `verify()` it against the embedded `device_pubkey`, so a relaying peer can carry a device's entry but cannot forge or redirect its address without breaking the signature. FGTW-sourced records get the same treatment, so both sources of truth (the bootstrap server and peer gossip) are verifiable the same way. A record whose signature doesn't verify is dropped on merge.
#[derive(Debug, Clone)]
pub struct PeerRecord {
    pub handle_proof: [u8; 32], // Memory-hard PoW output (24MB, 17 rounds)
    pub device_pubkey: DevicePubkey, // Device's Ed25519 identity key (also the gossip signature key)
    pub ip: SocketAddr,              // Where to reach this device (public IP)
    pub local_ip: Option<std::net::IpAddr>, // LAN IP for hairpin NAT (peers behind same public IP)
    /// The port the device LISTENS on at `local_ip` (2026-10-15, Jon's two devices: every LAN candidate used to borrow the public port — the NAT's mapping, 49189 — and so could never connect). 0 = not stated (a record minted before the field); readers then assume PHOTON_PORT ([`PeerRecord::lan_port`]). Signed only when stated, so older records verify unchanged.
    pub local_port: u16,
    pub last_seen: i64,              // Eagle Time oscillations
    pub signature: [u8; 64], // Ed25519 sig by device_pubkey over signing_bytes(); [0;64] = unsigned
    /// OUR view of when this record was current (2026-09-25, Nick: "future dated peer records need to floor with known local time"): the signed `last_seen` floored to our own clock at the moment it reached us, then raised whenever WE hear from the device.
    /// LOCAL ONLY — never serialized, never signed, never gossiped. Freshness and newest-wins ordering read this, so a record dated in the future can neither outlive its expiry nor outrank an honest one, while the signed `last_seen` travels on untouched and still verifies.
    pub local_seen: i64,
}

/// Sync record for pong - tells peer our last received message timestamp per conversation Used for efficient resync: peer retransmits pending messages with eagle_time > last_received_ef6
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncRecord {
    /// Privacy-preserving conversation token (smear_hash of sorted participant seeds)
    pub conversation_token: [u8; 32],
    /// Eagle time oscillations of last message received from peer in this conversation Peer should retransmit any pending messages with eagle_time > this value
    pub last_received_osc: i64,
    /// Anti-entropy digest half 1: how many rows this side holds for the conversation (probe rows excluded — they never sync). 0 with a zero digest = legacy peer, no comparison.
    pub row_count: u32,
    /// Anti-entropy digest half 2: order-free XOR fold of blake3(timestamp ‖ content_hash) over the same rows. Digests equal ⇒ both sides provably hold the same message set; a mismatch triggers a FULL history walk (early-stop disabled) — heuristic cursor recovery left holes (the two greyed sends a peer never got, 2026-07-25).
    pub row_digest: [u8; 32],
    /// Per-lane contiguous heads: (lane_label, last_received_osc) for each of the peer's lanes WE'VE received on. A sending device looks up ITS OWN lane's head here to learn exactly what we're missing — the flat `last_received_osc` above is the max across lanes, which over-reports for a multi-device sender. Empty = a legacy peer (fall back to `last_received_osc`) or a peer who has received nothing here.
    pub lane_heads: Vec<([u8; 32], i64)>,
    /// The sender's current era for this conversation (index + public tag) — an additive `era` row in the sealed tail; 0/0 = a pre-era peer. Makes a stale era observable on the presence edge, BEFORE any frame fails (era ratchet stage 2).
    pub era_index: u64,
    pub era_tag: u32,
}

/// Convert SocketAddr to binary format for VSF Format:
/// - IPv4: 4 bytes (address) + 2 bytes (port big-endian) = 6 bytes
/// - IPv6: 16 bytes (address) + 2 bytes (port big-endian) = 18 bytes
pub(crate) fn socketaddr_to_bytes(addr: &SocketAddr) -> Vec<u8> {
    let mut bytes = Vec::new();

    // Add IP address bytes
    match addr.ip() {
        IpAddr::V4(ipv4) => {
            bytes.extend_from_slice(&ipv4.octets());
        }
        IpAddr::V6(ipv6) => {
            bytes.extend_from_slice(&ipv6.octets());
        }
    }

    // Add port (big-endian u16)
    bytes.extend_from_slice(&addr.port().to_be_bytes());

    bytes
}

/// Convert binary format back to SocketAddr Returns None if the format is invalid
pub(crate) fn bytes_to_socketaddr(bytes: &[u8]) -> Option<SocketAddr> {
    if bytes.len() == 6 {
        // IPv4: 4 bytes address + 2 bytes port
        let ip = IpAddr::V4(std::net::Ipv4Addr::new(
            bytes[0], bytes[1], bytes[2], bytes[3],
        ));
        let port = u16::from_be_bytes([bytes[4], bytes[5]]);
        Some(SocketAddr::new(ip, port))
    } else if bytes.len() == 18 {
        // IPv6: 16 bytes address + 2 bytes port
        let mut octets = [0u8; 16];
        octets.copy_from_slice(&bytes[0..16]);
        let ip = IpAddr::V6(std::net::Ipv6Addr::from(octets));
        let port = u16::from_be_bytes([bytes[16], bytes[17]]);
        Some(SocketAddr::new(ip, port))
    } else {
        None
    }
}

impl FgtwMessage {
    /// Serialize to proper VSF file
    pub fn to_vsf_bytes(&self) -> Vec<u8> {
        use vsf::VsfBuilder;

        let builder = VsfBuilder::new().creation_time_oscillations(vsf::eagle_time_oscillations());

        let result = match self {
            FgtwMessage::Ping { device_pubkey } => builder
                .add_section(
                    "fgtw",
                    vec![
                        ("msg_type".to_string(), VsfType::u(0, false)),
                        ("device_pubkey".to_string(), device_pubkey.to_vsf()),
                    ],
                )
                .build(),
            FgtwMessage::Pong {
                device_pubkey,
                peers,
            } => {
                // One native multi-value `peer` row per record (encode_peer_field — same row shape the phonebook + worker use). No counts, no numbered names.
                let mut section = vsf::VsfSection::new("fgtw");
                section.add_field_multi("msg_type", vec![VsfType::u(1, false)]);
                section.add_field_multi("device_pubkey", vec![device_pubkey.to_vsf()]);
                for peer in peers {
                    let (_, values) = encode_peer_field(peer);
                    section.add_field_multi("peer", values);
                }
                builder.add_section_direct(section).build()
            }
            FgtwMessage::FindNode {
                handle_proof,
                requester_pubkey,
            } => builder
                .add_section(
                    "fgtw",
                    vec![
                        ("msg_type".to_string(), VsfType::u(2, false)),
                        (
                            "handle_proof".to_string(),
                            VsfType::hP(handle_proof.to_vec()),
                        ),
                        ("requester_pubkey".to_string(), requester_pubkey.to_vsf()),
                    ],
                )
                .build(),
            FgtwMessage::FoundNodes { devices } => {
                // One native multi-value `device` row per record (the full encode_peer_field row — this path now carries local_ip + sig too, which the prefixed form dropped).
                let mut section = vsf::VsfSection::new("fgtw");
                section.add_field_multi("msg_type", vec![VsfType::u(3, false)]);
                for device in devices {
                    let (_, values) = encode_peer_field(device);
                    section.add_field_multi("device", values);
                }
                builder.add_section_direct(section).build()
            }
            FgtwMessage::Announce {
                handle_proof,
                device_pubkey,
                port,
            } => builder
                .add_section(
                    "fgtw",
                    vec![
                        ("msg_type".to_string(), VsfType::u(4, false)),
                        (
                            "handle_proof".to_string(),
                            VsfType::hP(handle_proof.to_vec()),
                        ),
                        ("device_pubkey".to_string(), device_pubkey.to_vsf()),
                        ("port".to_string(), VsfType::u(*port as usize, false)),
                    ],
                )
                .build(),
            FgtwMessage::Query {
                handle_proof,
                requester_pubkey,
            } => builder
                .add_section(
                    "fgtw",
                    vec![
                        ("msg_type".to_string(), VsfType::u(5, false)),
                        (
                            "handle_proof".to_string(),
                            VsfType::hP(handle_proof.to_vec()),
                        ),
                        ("requester_pubkey".to_string(), requester_pubkey.to_vsf()),
                    ],
                )
                .build(),
            FgtwMessage::QueryResponse { devices } => {
                // One native multi-value `device` row per record.
                let mut section = vsf::VsfSection::new("fgtw");
                section.add_field_multi("msg_type", vec![VsfType::u(6, false)]);
                for device in devices {
                    let (_, values) = encode_peer_field(device);
                    section.add_field_multi("device", values);
                }
                builder.add_section_direct(section).build()
            }
            _ => panic!("FgtwMessage::to_vsf_bytes on a signed frame: it goes out thru signed_bytes, with its device key"),
        };

        result.unwrap_or_else(|e| {
            crate::logf!("FGTW: Failed to build VSF message: {}", e);
            Vec::new()
        })
    }

    /// The bytes of a SIGNED frame (every kind from the status ping down), as a device-signed envelope: the signature covers the whole file, its stamp included (the security audit's NET-04 and NET-05, the one identity flag day of 2026-12-22).
    /// Signed by this process's installed device signer when `keypair` is this device's, else by `keypair` alone; the device a reader sees is the signer, and the variant's own key field is not consulted.
    /// Empty on a build failure, which is logged, as [`Self::to_vsf_bytes`] answers one.
    pub fn signed_bytes(&self, keypair: &crate::network::fgtw::Keypair) -> Vec<u8> {
        let built = match crate::network::fgtw::fleet::installed_signer_for(&keypair.public.to_bytes()) {
            Some(signer) => self.signed_with(signer),
            None => self.signed_with(keypair),
        };
        built.unwrap_or_else(|e| {
            crate::logf!("FGTW: Failed to build signed VSF message: {}", e);
            Vec::new()
        })
    }

    fn signed_with(&self, signer: &(impl fgtw::pq::FleetSigner + ?Sized)) -> Result<Vec<u8>, String> {
        // The correlator a request chooses and its answer echoes: a field of its own, since the header's provenance is now the content's, as in every other frame.
        let asked = |name: &str, ask: &[u8; 32]| {
            let mut section = vsf::VsfSection::new(name);
            section.add_field("ask", VsfType::hb(ask.to_vec()));
            section
        };
        let (section, timestamp) = match self {
            FgtwMessage::StatusPing { timestamp, provenance_hash, .. } => (asked("ping", provenance_hash), *timestamp),
            FgtwMessage::StatusPong { timestamp, provenance_hash, observed_addr, sealed, .. } => {
                // The reflexive echo stays plaintext (it is the PINGER'S own address, bootstrapping information that predates any pairing); the sensitive tail — sync rows, name, avatar pin — rides ONLY inside `enc` (see seal_pong_sensitive).
                let mut section = asked("pong", provenance_hash);
                if let Some(addr) = observed_addr {
                    section.add_field("obs", VsfType::hb(socketaddr_to_bytes(addr)));
                }
                // None = no key for the pinging device yet — presence still works, the tail arrives once keys are seeded.
                if let Some(blob) = sealed {
                    section.add_field("enc", VsfType::t_u3(vsf::Tensor::new(vec![blob.len()], blob.clone())));
                }
                (section, *timestamp)
            }
            FgtwMessage::ChatMessage { timestamp, conversation_token, lane, prev_msg_hp, ciphertext, era, .. } => {
                let mut section = vsf::VsfSection::new("msg");
                section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
                section.add_field("lane", VsfType::hb(lane.to_vec()));
                section.add_field("prev", VsfType::hp(prev_msg_hp.to_vec()));
                if let Some(e) = era {
                    section.add_field("era", VsfType::u(*e as usize, false));
                }
                section.add_field("data", VsfType::t_u3(vsf::Tensor::new(vec![ciphertext.len()], ciphertext.clone())));
                (section, *timestamp)
            }
            FgtwMessage::MessageAck { timestamp, conversation_token, acked_eagle_time, plaintext_hash, .. } => {
                let mut section = vsf::VsfSection::new("ack");
                section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
                section.add_field("time", VsfType::e(vsf::types::EtType::e6(*acked_eagle_time)));
                section.add_field("hash", VsfType::hb(plaintext_hash.to_vec()));
                (section, *timestamp)
            }
            FgtwMessage::PhonebookRequest { timestamp, provenance_hash, .. } => (asked("pb_req", provenance_hash), *timestamp),
            FgtwMessage::PhonebookResponse { timestamp, provenance_hash, peers, .. } => {
                // One multi-value `peer` field per record (parse_peer_from_field shape).
                let mut section = asked("pb_resp", provenance_hash);
                for peer in peers {
                    let (name, values) = encode_peer_field(peer);
                    section.add_field_multi(name, values);
                }
                (section, *timestamp)
            }
            FgtwMessage::Reflect { timestamp, provenance_hash, .. } => (asked("reflect", provenance_hash), *timestamp),
            FgtwMessage::ReflectResponse { timestamp, provenance_hash, observed_addr, .. } => {
                let mut section = asked("reflect_resp", provenance_hash);
                section.add_field("obs", VsfType::hb(socketaddr_to_bytes(observed_addr)));
                (section, *timestamp)
            }
            FgtwMessage::AvatarRequest { timestamp, provenance_hash, .. } => (asked("av_req", provenance_hash), *timestamp),
            FgtwMessage::AvatarResponse { timestamp, provenance_hash, avatar_vsf, .. } => {
                let mut section = asked("av_resp", provenance_hash);
                section.add_field("data", VsfType::t_u3(vsf::Tensor::new(vec![avatar_vsf.len()], avatar_vsf.clone())));
                (section, *timestamp)
            }
            // Punch messages encode in the shared fgtw::traverse module, so photon and every other consumer cannot drift.
            FgtwMessage::PunchProbe { timestamp, sender_pubkey, provenance_hash } => {
                return fgtw::traverse::PunchMessage::Probe { timestamp: *timestamp, sender_pubkey: *sender_pubkey.as_bytes(), ask: *provenance_hash }.to_vsf_bytes(signer);
            }
            FgtwMessage::PunchProbeAck { timestamp, responder_pubkey, provenance_hash, observed_addr } => {
                return fgtw::traverse::PunchMessage::ProbeAck { timestamp: *timestamp, responder_pubkey: *responder_pubkey.as_bytes(), ask: *provenance_hash, observed_addr: *observed_addr }.to_vsf_bytes(signer);
            }
            _ => return Err("an unsigned frame kind handed to signed_bytes".to_string()),
        };
        if ANCHOR_ONLY.contains(&section.name.as_str()) {
            fgtw::pq::signed_frame(section, signer.keypair(), timestamp)
        } else {
            fgtw::pq::signed_frame(section, signer, timestamp)
        }
    }

    /// Deserialize from proper VSF file
    pub fn from_vsf_bytes(bytes: &[u8]) -> Result<Self, String> {
        // Check magic number FIRST (reject non-VSF immediately)
        if bytes.len() < 4 {
            return Err("Message too short".to_string());
        }

        if &bytes[0..3] != "RÅ".as_bytes() || bytes[3] != b'<' {
            return Err("Not a VSF file (invalid magic)".to_string());
        }

        // Use library's VsfHeader::decode() for proper VSF v4 parsing
        use vsf::file_format::VsfHeader;

        let (header, header_end) =
            VsfHeader::decode(bytes).map_err(|e| format!("Failed to parse VSF header: {}", e))?;

        // primary_section handles ALL section shapes in one place: anonymous near-form bodies get their name resolved from the header TOC, and HEADER-ONLY messages (ping, legacy pong, pb_req, av_req, reflect, punch — a name-only TOC entry with no body, the minimal-bytes wire form) come back as zero-field sections. This retired the hand-rolled "no '[' means look in the header" fast path and its allowlist — the knowledge lives in the vsf crate now, and every name dispatches thru the arms below regardless of shape.
        let section = header
            .primary_section(bytes, header_end)
            .map_err(|e| format!("Failed to parse section: {}", e))?;
        let section_name = section.name.clone();

        // Every kind from the status ping down is a device-signed envelope, taken only when its whole-file signature verifies (NET-04, NET-05): the signer the header names is then the sender, and the stamp is one the sender signed.
        // The form of before the flag day, a signature over a header hash alone, fails here and is not read.
        const SIGNED: [&str; 12] = ["ping", "pong", "msg", "ack", "pb_req", "pb_resp", "av_req", "av_resp", "reflect", "reflect_resp", "punch", "punch_ack"];
        if SIGNED.contains(&section_name.as_str()) {
            read_frame(bytes).map_err(|e| format!("{} verification failed: {}", section_name, e))?;
        }

        // Handle ping/pong format (a zero-field pong is the legacy header-only form: extract_sync_records defaults to none, observed_addr to None)
        if section_name == "ping" || section_name == "pong" {
            // Extract from header: timestamp, pubkey, provenance_hash, signature
            let timestamp = extract_header_timestamp(&header)?;
            let pubkey = extract_header_pubkey(&header)?;
            let provenance_hash = extract_ask(&section)?;

            if section_name == "ping" {
                return Ok(FgtwMessage::StatusPing {
                    timestamp,
                    sender_pubkey: pubkey,
                    provenance_hash,
                });
            } else {
                // Pong - parse the plaintext body: observed_addr + the sealed tail from an updated peer, plus the legacy plaintext sync/name/apin an old peer still emits (they keep working until updated; the caller opens `sealed` with the responder's pairwise key).
                let fields = section_fields_to_tuples(&section);
                let observed_addr = extract_observed_addr(&fields);
                let sealed = fields.iter().find_map(|(n, v)| match (n.as_str(), v) {
                    ("enc", VsfType::t_u3(tensor)) => Some(tensor.data.clone()),
                    _ => None,
                });

                return Ok(FgtwMessage::StatusPong {
                    timestamp,
                    responder_pubkey: pubkey,
                    provenance_hash,
                    observed_addr,
                    sealed,
                });
            }
        }

        // Address-reflection request: header-only (crypto in the header, the name is the message).
        if section_name == "reflect" {
            return Ok(FgtwMessage::Reflect {
                timestamp: extract_header_timestamp(&header)?,
                sender_pubkey: extract_header_pubkey(&header)?,
                provenance_hash: extract_ask(&section)?,
            });
        }

        // Hole-punch probe + ack: decoded by the shared fgtw::traverse module, the same module that encodes them, so the two directions cannot disagree about the format.
        if section_name == "punch" || section_name == "punch_ack" {
            return match fgtw::traverse::PunchMessage::from_vsf_bytes(bytes)? {
                Some(fgtw::traverse::PunchMessage::Probe {
                    timestamp,
                    sender_pubkey,
                    ask: provenance_hash,
                }) => Ok(FgtwMessage::PunchProbe {
                    timestamp,
                    sender_pubkey: DevicePubkey::from_bytes(sender_pubkey),
                    provenance_hash,
                }),
                Some(fgtw::traverse::PunchMessage::ProbeAck {
                    timestamp,
                    responder_pubkey,
                    ask: provenance_hash,
                    observed_addr,
                }) => Ok(FgtwMessage::PunchProbeAck {
                    timestamp,
                    responder_pubkey: DevicePubkey::from_bytes(responder_pubkey),
                    provenance_hash,
                    observed_addr,
                }),
                None => Err(format!("{section_name} did not decode as a punch message")),
            };
        }

        // Avatar request: header-only, same shape as reflect.
        if section_name == "av_req" {
            return Ok(FgtwMessage::AvatarRequest {
                timestamp: extract_header_timestamp(&header)?,
                sender_pubkey: extract_header_pubkey(&header)?,
                provenance_hash: extract_ask(&section)?,
            });
        }

        // Address-reflection response: header carries the signed provenance, the `obs` field the observed address.
        if section_name == "reflect_resp" {
            let timestamp = extract_header_timestamp(&header)?;
            let pubkey = extract_header_pubkey(&header)?;
            let provenance_hash = extract_ask(&section)?;
            let fields = section_fields_to_tuples(&section);
            let observed_addr = extract_observed_addr(&fields)
                .ok_or_else(|| "reflect_resp missing observed_addr".to_string())?;
            return Ok(FgtwMessage::ReflectResponse {
                timestamp,
                responder_pubkey: pubkey,
                provenance_hash,
                observed_addr,
            });
        }

        // NOTE: clutch_offer, clutch_init, clutch_resp, clutch_done deserialization REMOVED Full CLUTCH uses parse_clutch_offer_vsf() and parse_clutch_kem_response_vsf() which handle "clutch_offer" and "clutch_kem_response" sections

        // Handle msg (encrypted chat message) and ack (acknowledgment)
        if section_name == "msg" || section_name == "ack" {
            let timestamp = extract_header_timestamp(&header)?;
            let sender_pubkey = extract_header_pubkey(&header)?;

            let fields = section_fields_to_tuples(&section);

            // CHAIN format: conversation_token (privacy-preserving), no sequence numbers
            let conversation_token = extract_spaghetti_hash(&fields, "tok")?;

            if section_name == "msg" {
                // ChatMessage: tok (conversation_token), lane (sender lane label), prev (prev_msg_hp), data (ciphertext)
                let lane = extract_hash_hb(&fields, "lane")?;
                let prev_msg_hp = extract_hash_hp(&fields, "prev")?;
                let ciphertext = extract_data(&fields, "data")?;
                // Optional (2026-09-08): absent on pre-era builds. Read width-agnostic, never exact-match.
                let era = fields
                    .iter()
                    .find(|(n, _)| n == "era")
                    .and_then(|(_, v)| v.as_u64())
                    .and_then(|n| u32::try_from(n).ok());
                return Ok(FgtwMessage::ChatMessage {
                    timestamp,
                    conversation_token,
                    lane,
                    prev_msg_hp,
                    ciphertext,
                    sender_pubkey,
                    era,
                });
            } else {
                // MessageAck: tok (conversation_token), time (acked_eagle_time), hash (plaintext_hash) No sequence numbers, no weave (deferred)
                let acked_eagle_time = extract_eagle_time(&fields, "time")?;
                let plaintext_hash = extract_hash(&fields, "hash")?;
                return Ok(FgtwMessage::MessageAck {
                    timestamp,
                    conversation_token,
                    acked_eagle_time,
                    plaintext_hash,
                    sender_pubkey,
                });
            }
        }

        // Phonebook gossip request/response
        if section_name == "pb_req" || section_name == "pb_resp" {
            let timestamp = extract_header_timestamp(&header)?;
            let pubkey = extract_header_pubkey(&header)?;
            let provenance_hash = extract_ask(&section)?;

            if section_name == "pb_req" {
                return Ok(FgtwMessage::PhonebookRequest {
                    timestamp,
                    sender_pubkey: pubkey,
                    provenance_hash,
                });
            } else {
                // Each `peer` field is a positional multi-value record; decode with the production parser (the same one the FGTW peer list uses). A record that fails to decode is skipped rather than failing the whole response.
                let peers: Vec<PeerRecord> = section
                    .get_fields("peer")
                    .iter()
                    .filter_map(|f| crate::network::fgtw::bootstrap::parse_peer_from_field(f).ok())
                    .collect();
                return Ok(FgtwMessage::PhonebookResponse {
                    timestamp,
                    responder_pubkey: pubkey,
                    provenance_hash,
                    peers,
                });
            }
        }

        // Avatar exchange response — carries the responder's own avatar VSF bytes in `data`.
        if section_name == "av_resp" {
            let timestamp = extract_header_timestamp(&header)?;
            let pubkey = extract_header_pubkey(&header)?;
            let provenance_hash = extract_ask(&section)?;
            let fields = section_fields_to_tuples(&section);
            let avatar_vsf = extract_data(&fields, "data")?;
            return Ok(FgtwMessage::AvatarResponse {
                timestamp,
                responder_pubkey: pubkey,
                provenance_hash,
                avatar_vsf,
            });
        }

        // clutch_* sections are NOT parsed here — they have dedicated parsers (parse_clutch_offer / _kem_response / _complete) the receive loop tries directly. If one reaches this general parser it means an upstream branch didn't claim it; say so plainly instead of the misleading "unexpected section" error, which read as corruption when it was really just mis-routing (a sibling's clutch_complete proof falling thru the recv dispatch — the bug that stalled fleet weaves).
        if section_name.starts_with("clutch_") {
            return Err(format!(
                "{} is parsed by its dedicated parser, not FgtwMessage::from_vsf_bytes (recv-dispatch mis-route)",
                section_name
            ));
        }

        // Original fgtw section handling
        if section_name != "fgtw" {
            return Err(format!(
                "Expected 'fgtw', 'ping'/'pong', 'clutch_*', 'msg', 'ack', 'pb_*', or 'av_*' section, got '{}'",
                section_name
            ));
        }

        let fields = section_fields_to_tuples(&section);

        // Extract msg_type
        let msg_type = match get_field(&fields, "msg_type") {
            Some(vsf_val) => {
                u8::from_vsf_type(vsf_val).map_err(|e| format!("Invalid msg_type: {}", e))?
            }
            None => return Err("Missing msg_type".to_string()),
        };

        // Reconstruct message based on type
        match msg_type {
            0 => {
                // Ping
                let device_pubkey = extract_pubkey(&fields, "device_pubkey")?;
                Ok(FgtwMessage::Ping { device_pubkey })
            }
            1 => {
                // Pong
                let device_pubkey = extract_pubkey(&fields, "device_pubkey")?;
                let peers = peer_rows(&section, "peer");
                Ok(FgtwMessage::Pong {
                    device_pubkey,
                    peers,
                })
            }
            2 => {
                // FindNode
                let handle_proof = extract_hash(&fields, "handle_proof")?;
                let requester_pubkey = extract_pubkey(&fields, "requester_pubkey")?;
                Ok(FgtwMessage::FindNode {
                    handle_proof,
                    requester_pubkey,
                })
            }
            3 => {
                // FoundNodes
                let devices = peer_rows(&section, "device");
                Ok(FgtwMessage::FoundNodes { devices })
            }
            4 => {
                // Announce
                let handle_proof = extract_hash(&fields, "handle_proof")?;
                let device_pubkey = extract_pubkey(&fields, "device_pubkey")?;
                let port = match get_field(&fields, "port") {
                    Some(vsf_val) => {
                        u16::from_vsf_type(vsf_val).map_err(|e| format!("Invalid port: {}", e))?
                    }
                    None => return Err("Missing port".to_string()),
                };
                Ok(FgtwMessage::Announce {
                    handle_proof,
                    device_pubkey,
                    port,
                })
            }
            5 => {
                // Query
                let handle_proof = extract_hash(&fields, "handle_proof")?;
                let requester_pubkey = extract_pubkey(&fields, "requester_pubkey")?;
                Ok(FgtwMessage::Query {
                    handle_proof,
                    requester_pubkey,
                })
            }
            6 => {
                // QueryResponse
                let devices = peer_rows(&section, "device");
                Ok(FgtwMessage::QueryResponse { devices })
            }
            _ => Err(format!("Unknown message type: {}", msg_type)),
        }
    }
}

impl PeerRecord {
    pub fn new(handle_proof: [u8; 32], device_pubkey: DevicePubkey, ip: SocketAddr) -> Self {
        // Minted from photon's corrected clock (nunc), not the raw system clock — honest records then agree to nunc's accuracy instead of each phone's clock error.
        let now = crate::network::time_base::now_osc();
        Self {
            handle_proof,
            device_pubkey,
            ip,
            local_ip: None,
            local_port: 0,
            last_seen: now,
            signature: [0u8; 64],
            local_seen: now,
        }
    }

    /// Canonical bytes the device signs / a verifier checks: handle_proof ‖ device_pubkey ‖ ip ‖ local_ip ‖ last_seen, length-tagged so no field can bleed into the next (an injective framing, the same discipline the braid uses). IP/local_ip serialize via their `to_string()` so a v4 and its v4-mapped-v6 form sign distinctly — which is correct, they're different reachability facts. EXCLUDES `signature` itself. Anything in here that an attacker changes (e.g. the address) invalidates the signature, which is the whole point.
    fn signing_bytes(&self) -> Vec<u8> {
        let ip = self.ip.to_string();
        let local = self.local_ip.map(|a| a.to_string()).unwrap_or_default();
        let mut out = Vec::with_capacity(32 + 32 + ip.len() + local.len() + 8 + 16);
        out.extend_from_slice(b"PHOTON_PEER_RECORD_v0");
        out.extend_from_slice(&self.handle_proof);
        out.extend_from_slice(self.device_pubkey.as_bytes());
        out.extend_from_slice(&(ip.len() as u32).to_le_bytes());
        out.extend_from_slice(ip.as_bytes());
        out.extend_from_slice(&(local.len() as u32).to_le_bytes());
        out.extend_from_slice(local.as_bytes());
        out.extend_from_slice(&self.last_seen.to_le_bytes());
        if self.local_port != 0 {
            out.extend_from_slice(b"local_port");
            out.extend_from_slice(&self.local_port.to_le_bytes());
        }
        out
    }

    /// The port to try at `local_ip`: the one the device stated, else PHOTON_PORT (every device binds it unless it is taken) — never the public port, which is the NAT's and means nothing on the LAN.
    pub fn lan_port(&self) -> u16 {
        if self.local_port != 0 {
            self.local_port
        } else {
            crate::PHOTON_PORT
        }
    }

    /// The LAN candidate this record names, if any.
    pub fn lan_addr(&self) -> Option<SocketAddr> {
        self.local_ip.map(|ip| SocketAddr::new(ip, self.lan_port()))
    }

    /// Self-sign this record with the device's Ed25519 secret key. The secret MUST be the half of `device_pubkey`; callers pass their own device keypair (the one derived from the machine fingerprint), so a device only ever signs its OWN entry. Fills `signature` in place.
    pub fn sign(&mut self, signing_key: &ed25519_dalek::SigningKey) {
        use ed25519_dalek::Signer;
        let sig = signing_key.sign(&self.signing_bytes());
        self.signature = sig.to_bytes();
    }

    /// Verify the self-signature against the embedded `device_pubkey`. `true` only if the signature was made by the holder of that device's secret over THESE exact fields — so a gossiped record can be trusted without trusting the relay that carried it. An all-zero signature (legacy / unsigned FGTW record) verifies `false`.
    pub fn verify(&self) -> bool {
        use ed25519_dalek::{Signature, Verifier, VerifyingKey};
        let Ok(vk) = VerifyingKey::from_bytes(self.device_pubkey.as_bytes()) else {
            return false;
        };
        let sig = Signature::from_bytes(&self.signature);
        vk.verify(&self.signing_bytes(), &sig).is_ok()
    }
}

/// Encode one PeerRecord as a single multi-value `peer` field, in the exact POSITIONAL shape [`crate::network::fgtw::bootstrap::parse_peer_from_field`] reads — the production-proven encoding (FGTW peer lists decode thru it daily): `(peer: hP{handle_proof}, ke{device_pubkey}, t_u3{ip}, u4{port}, e6{last_seen}, t_u3{local_ip}, ge{sig})` The trailing `ge` self-signature lets the receiver verify each record independently of the relay. (The flat-named `peer_N_*` / `v_u3` style of the legacy DHT `extract_peer_list` is deliberately NOT used — it has a latent IP type mismatch and isn't exercised in production.)
pub(crate) fn encode_peer_field(peer: &PeerRecord) -> (String, Vec<VsfType>) {
    let (ip_octets, port) = match peer.ip {
        SocketAddr::V4(v4) => (v4.ip().octets().to_vec(), v4.port()),
        SocketAddr::V6(v6) => (v6.ip().octets().to_vec(), v6.port()),
    };
    // local_ip at index 5 (empty tensor when absent → parses back to None); sig at index 6.
    let local_octets: Vec<u8> = match peer.local_ip {
        Some(IpAddr::V4(v4)) => v4.octets().to_vec(),
        Some(IpAddr::V6(v6)) => v6.octets().to_vec(),
        None => Vec::new(),
    };
    let mut values = vec![
        VsfType::hP(peer.handle_proof.to_vec()),
        peer.device_pubkey.to_vsf(),
        VsfType::t_u3(vsf::Tensor::new(vec![ip_octets.len()], ip_octets)),
        VsfType::u4(port), // u4 = u16 — a port needs 16 bits (u3 is u8 and would truncate)
        VsfType::e(vsf::types::EtType::e6(peer.last_seen)),
        VsfType::t_u3(vsf::Tensor::new(vec![local_octets.len()], local_octets)),
        VsfType::ge(peer.signature.to_vec()),
    ];
    // The LAN port at index 7, only when stated: a reader that predates it reads indices 0..=6 and never looks further.
    if peer.local_port != 0 {
        values.push(VsfType::u4(peer.local_port));
    }
    ("peer".to_string(), values)
}

/// Convert VsfSection fields to (name, value) tuples for helper functions. Fields with no values are skipped; multi-value fields use only the first value.
fn section_fields_to_tuples(section: &vsf::VsfSection) -> Vec<(String, VsfType)> {
    section
        .fields
        .iter()
        .filter_map(|f| f.values.first().map(|v| (f.name.clone(), v.clone())))
        .collect()
}

/// Parse a VsfSection from VSF bytes after a header, resolving the section name from the header TOC when the body has no embedded name (small sections).
fn parse_section_after_header(
    data: &[u8],
    header: &vsf::VsfHeader,
    header_end: usize,
) -> Result<(vsf::VsfSection, String), String> {
    // Thin shim over the library's primary_section — TOC name resolution AND header-only sections live in the vsf crate now. Kept because ten parse fns share this (section, name) tuple shape.
    let section = header
        .primary_section(data, header_end)
        .map_err(|e| format!("Failed to parse section: {}", e))?;
    let name = section.name.clone();
    Ok((section, name))
}

fn get_field<'a>(fields: &'a [(String, VsfType)], key: &str) -> Option<&'a VsfType> {
    fields.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

// Helper functions for extracting fields from VSF
fn extract_hash(fields: &[(String, VsfType)], key: &str) -> Result<[u8; 32], String> {
    let hash_bytes = match get_field(fields, key) {
        Some(VsfType::hP(bytes)) => bytes,
        Some(VsfType::hb(bytes)) => bytes, // Blake3 hash (used in ACKs)
        _ => return Err(format!("Missing or invalid hash: {}", key)),
    };
    let mut arr = [0u8; 32];
    if hash_bytes.len() != 32 {
        return Err(format!("Hash {} must be 32 bytes", key));
    }
    arr.copy_from_slice(hash_bytes);
    Ok(arr)
}
fn extract_pubkey(fields: &[(String, VsfType)], key: &str) -> Result<DevicePubkey, String> {
    // DevicePubkey is Ed25519 (ke), not X25519 (kx)
    let pubkey_bytes = match get_field(fields, key) {
        Some(VsfType::ke(bytes)) => bytes,
        _ => return Err(format!("Missing or invalid pubkey: {}", key)),
    };
    let mut pubkey_arr = [0u8; 32];
    if pubkey_bytes.len() != 32 {
        return Err(format!("Pubkey {} must be 32 bytes", key));
    }
    pubkey_arr.copy_from_slice(pubkey_bytes);
    Ok(DevicePubkey::from_bytes(pubkey_arr))
}

// NOTE: extract_clutch_ephemeral removed - was only used by legacy ClutchOffer/Init/Response

/// Extract a bare 32-byte hash (hb type) — the lane label's wire form: random bytes, no provenance semantics.
fn extract_hash_hb(fields: &[(String, VsfType)], key: &str) -> Result<[u8; 32], String> {
    let bytes = match get_field(fields, key) {
        Some(VsfType::hb(b)) => b,
        _ => return Err(format!("Missing or invalid hash: {}", key)),
    };
    <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| format!("{} must be 32 bytes", key))
}

/// Extract a provenance hash (hp type) as [u8; 32]
fn extract_hash_hp(fields: &[(String, VsfType)], key: &str) -> Result<[u8; 32], String> {
    let hash_bytes = match get_field(fields, key) {
        Some(VsfType::hp(bytes)) => bytes,
        Some(VsfType::hb(bytes)) => bytes, // Also accept hb for backwards compat
        _ => return Err(format!("Missing or invalid provenance hash: {}", key)),
    };
    let mut arr = [0u8; 32];
    if hash_bytes.len() != 32 {
        return Err(format!("Provenance hash {} must be 32 bytes", key));
    }
    arr.copy_from_slice(hash_bytes);
    Ok(arr)
}

/// Extract a spaghetti hash (hg type) as [u8; 32]
fn extract_spaghetti_hash(fields: &[(String, VsfType)], key: &str) -> Result<[u8; 32], String> {
    let hash_bytes = match get_field(fields, key) {
        Some(VsfType::hg(bytes)) => bytes,
        _ => return Err(format!("Missing or invalid spaghetti hash: {}", key)),
    };
    let mut arr = [0u8; 32];
    if hash_bytes.len() != 32 {
        return Err(format!("Spaghetti hash {} must be 32 bytes", key));
    }
    arr.copy_from_slice(hash_bytes);
    Ok(arr)
}

/// Extract Eagle time as i64 oscillations from VSF e() type
fn extract_eagle_time(fields: &[(String, VsfType)], key: &str) -> Result<i64, String> {
    use vsf::types::EtType;
    match get_field(fields, key) {
        Some(VsfType::e(EtType::e6(v))) => Ok(*v),
        _ => Err(format!("Missing or invalid eagle time: {}", key)),
    }
}

fn extract_data(fields: &[(String, VsfType)], key: &str) -> Result<Vec<u8>, String> {
    match get_field(fields, key) {
        Some(VsfType::t_u3(tensor)) => Ok(tensor.data.clone()),
        _ => Err(format!("Missing or invalid data: {}", key)),
    }
}

/// Parse every native multi-value `name` row into a [`PeerRecord`] (the encode_peer_field shape, shared with the phonebook + worker). Unparseable rows drop individually — one bad record never poisons the list.
fn peer_rows(section: &vsf::VsfSection, name: &str) -> Vec<PeerRecord> {
    section
        .get_fields(name)
        .iter()
        .filter_map(|f| crate::network::fgtw::bootstrap::parse_peer_from_field(f).ok())
        .collect()
}

/// Extract sync records from pong message fields Format: sync_count, sync_0_tok, sync_0_ef6, sync_1_tok, sync_1_ef6, ...
fn extract_sync_records(section: &vsf::VsfSection) -> Result<Vec<SyncRecord>, String> {
    // One `sync` multi-value row per record: (hb conversation_token, e6 last_received). Values matched by TYPE MARKER within the row — no counts, no positions across rows. Zero rows = no records (a pong from a peer with no conversations).
    let mut records = Vec::new();
    for field in section.get_fields("sync") {
        let mut token: Option<[u8; 32]> = None;
        let mut osc: Option<i64> = None;
        let mut count: u32 = 0;
        let mut digest = [0u8; 32];
        for v in &field.values {
            match v {
                VsfType::hb(h) if h.len() == 32 => token = h.as_slice().try_into().ok(),
                VsfType::e(vsf::types::EtType::e6(t)) => osc = Some(*t),
                // The only unsigned in this record — width-agnostic, whatever the encoder chose.
                v if v.as_u64().is_some() => {
                    if let Some(c) = v.as_u64().and_then(|n| u32::try_from(n).ok()) {
                        count = c;
                    }
                }
                VsfType::hg(d) if d.len() == 32 => digest.copy_from_slice(d),
                _ => {}
            }
        }
        match (token, osc) {
            (Some(conversation_token), Some(last_received_osc)) => records.push(SyncRecord {
                conversation_token,
                last_received_osc,
                row_count: count,
                row_digest: digest,
                lane_heads: Vec::new(),
                era_index: 0,
                era_tag: 0,
            }),
            _ => return Err("sync row missing token or timestamp".to_string()),
        }
    }
    // Attach per-lane heads (a separate `lhead` row: hb token, hb lane, e6 tip) to their conversation. A row whose token matches no `sync` record is dropped — the record is the authority on which conversations exist.
    for field in section.get_fields("lhead") {
        let mut token: Option<[u8; 32]> = None;
        let mut lane: Option<[u8; 32]> = None;
        let mut tip: Option<i64> = None;
        for v in &field.values {
            match v {
                VsfType::hb(h) if h.len() == 32 && token.is_none() => {
                    token = h.as_slice().try_into().ok()
                }
                VsfType::hb(h) if h.len() == 32 => lane = h.as_slice().try_into().ok(),
                VsfType::e(vsf::types::EtType::e6(t)) => tip = Some(*t),
                _ => {}
            }
        }
        if let (Some(token), Some(lane), Some(tip)) = (token, lane, tip) {
            if let Some(rec) = records.iter_mut().find(|r| r.conversation_token == token) {
                rec.lane_heads.push((lane, tip));
            }
        }
    }
    // Era rows (2026-09-08, additive): hb token, u era_index, u era_tag. A legacy tail has none and the record stays 0/0.
    for field in section.get_fields("era") {
        let mut token: Option<[u8; 32]> = None;
        let mut nums: Vec<u64> = Vec::new();
        for v in &field.values {
            match v {
                VsfType::hb(h) if h.len() == 32 && token.is_none() => token = h.as_slice().try_into().ok(),
                v if v.as_u64().is_some() => nums.push(v.as_u64().unwrap_or(0)),
                _ => {}
            }
        }
        if let (Some(token), [idx, tag, ..]) = (token, nums.as_slice()) {
            if let Some(rec) = records.iter_mut().find(|r| r.conversation_token == token) {
                rec.era_index = *idx;
                rec.era_tag = u32::try_from(*tag).unwrap_or(0);
            }
        }
    }
    Ok(records)
}

/// Extract the peer-echoed reflexive address from a pong body, if present. Carried as an `obs` byte field holding [`socketaddr_to_bytes`] (6 bytes v4 / 18 bytes v6). Absent (legacy peers) or malformed → `None`, so this never fails a pong parse.
fn extract_observed_addr(fields: &[(String, VsfType)]) -> Option<SocketAddr> {
    match get_field(fields, "obs") {
        Some(VsfType::hb(bytes)) => bytes_to_socketaddr(bytes),
        _ => None,
    }
}

/// Read the display-name field (`name`, x text) from pong-shaped fields — shared by the legacy plaintext body and the sealed `pongsec` section, so both wire forms parse thru ONE reader.
fn extract_pong_name(fields: &[(String, VsfType)]) -> Option<String> {
    fields.iter().find_map(|(n, v)| match (n.as_str(), v) {
        ("name", VsfType::x(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    })
}

/// Read the avatar-pin field (`apin`, hR 64 bytes) from pong-shaped fields — shared like [`extract_pong_name`].
fn extract_pong_apin(fields: &[(String, VsfType)]) -> Option<[u8; 64]> {
    fields.iter().find_map(|(n, v)| match (n.as_str(), v) {
        ("apin", VsfType::hR(b)) if b.len() == 64 => {
            let mut p = [0u8; 64];
            p.copy_from_slice(b);
            Some(p)
        }
        _ => None,
    })
}

/// Add the sensitive pong fields — sync multi-rows + name + apin — to `section`, in exactly the shape the pong body used to carry them openly. The sole writer is now the sealed `pongsec` inner section, but keeping the row shape means the legacy plaintext parse path and the sealed path share [`extract_sync_records`] / [`extract_pong_name`] / [`extract_pong_apin`] unchanged.
/// The sealed pong tail as ONE named struct (2026-09-08, the tuple-churn fix): adding a field here + one encode line + one decode line is the WHOLE cost of the next `ftip` — no positional arity to chase thru call sites. `Default` + struct-update syntax is the construction idiom; readers use field access or `..` rest patterns, so new fields never break them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PongTail {
    pub sync_records: Vec<SyncRecord>,
    pub display_name: Option<String>,
    pub avatar_pin: Option<[u8; 64]>,
    /// The sender fleet's locked/reported-stolen devices.
    pub locked: Vec<[u8; 32]>,
    /// Build self-description — fleet-internal disclosure (sibling recipients only).
    pub about: Option<String>,
    /// Fold-freshness tip: the sender's membership-chain tip eagle time.
    pub fleet_tip: Option<i64>,
    /// The newest braid the sending build weaves (crypto::chain::BRAID_*). None = an older build (v1). Sealed with the rest: a capability is a build fingerprint, so only the paired device reads it.
    pub braid: Option<u8>,
    /// The sender identity's profile fields as its owner signed them (fgtw::profile, FLOWS.md "Profile"), beside the bare `name` / `apin` an older build still reads. Empty = an older build, or an owner who has set nothing yet.
    pub profile: Vec<fgtw::profile::ProfileRecord>,
    /// The newest signed release manifest the sender holds (network/peer_release.rs), so a peer holding a newer one hands it over. None = an older build, which could not read the hand-over.
    pub release: Option<crate::network::peer_release::ReleaseClaim>,
    /// The sender's whole phonebook as one hash (`PeerStore::digest`), so a friend whose book differs asks for it (every device keeps the whole phonebook while it fits, owner 2026-11-26). None = an older build.
    pub book: Option<[u8; 32]>,
    /// The sender's own carried document (network/fgtw/card.rs): its content digest and its signed stamp, so a holder of an older one asks for it and a holder of a newer one hands it back. None = an older build, or a device that has built none yet.
    pub card: Option<([u8; 32], i64)>,
}

fn add_pong_sensitive_fields(section: &mut vsf::VsfSection, tail: &PongTail) {
    let PongTail { sync_records, display_name, avatar_pin, locked, about, fleet_tip, braid, profile, release, book, card } = tail;
    // One native multi-value `sync` row per conversation record — (hb token, e6 last_received). No counts, no numbered names.
    for record in sync_records {
        section.add_field_multi(
            "sync",
            vec![
                VsfType::hb(record.conversation_token.to_vec()),
                VsfType::e(vsf::types::EtType::e6(record.last_received_osc)),
                // Anti-entropy digest (type-marker matched like the rest of the row; legacy parsers skip unknown markers): u5 row count + hg XOR-fold.
                VsfType::u(record.row_count as usize, false),
                VsfType::hg(record.row_digest.to_vec()),
            ],
        );
        // Per-lane heads as their own rows (hb token, hb lane, e6 tip) — a NEW field name, so a legacy peer that only reads `sync` skips them entirely. A sending device finds its own lane's exact tip here instead of the max-across-lanes value.
        for (lane, tip) in &record.lane_heads {
            section.add_field_multi(
                "lhead",
                vec![
                    VsfType::hb(record.conversation_token.to_vec()),
                    VsfType::hb(lane.to_vec()),
                    VsfType::e(vsf::types::EtType::e6(*tip)),
                ],
            );
        }
        // The era row (2026-09-08): another NEW field name a legacy peer skips. Only for conversations that have an era (a tag of 0 is "none").
        if record.era_tag != 0 {
            section.add_field_multi(
                "era",
                vec![
                    VsfType::hb(record.conversation_token.to_vec()),
                    VsfType::u(record.era_index as usize, false),
                    VsfType::u(record.era_tag as usize, false),
                ],
            );
        }
    }
    // Always-granted display name — only when set (absent parses back to None).
    if let Some(name) = display_name {
        if !name.is_empty() {
            section.add_field_multi("name", vec![VsfType::x(name.to_string())]);
        }
    }
    // Always-granted avatar pin (random key ‖ lookup, 64 bytes) — only when set.
    if let Some(pin) = avatar_pin {
        section.add_field_multi("apin", vec![VsfType::hR(pin.to_vec())]);
    }
    // REPORTED-STOLEN signal (device-trust-and-recovery.md): our fleet's locked-out devices, so a friend can refuse them too. Sealed like the rest of the tail; the receiver applies its own threshold (one report from a trusted fold member, since 1660a82f) before refusing anything — one compromised member must not be able to strand its siblings.
    for dev in locked {
        section.add_field_multi("lockd", vec![VsfType::hb(dev.to_vec())]);
    }
    // Per-device About — this build's version · commit · os arch, so the fleet page can answer "what is that device running?" without a bridge session. FLEET-INTERNAL by disclosure policy (Nick 2026-08-31): the caller passes Some only when the recipient is a chain-verified sibling — a build fingerprint is targeting information, and an authenticated FRIEND is still outside its audience. Sealing already bounds who can read; this bounds what we say.
    if let Some(a) = about {
        section.add_field_multi("abt", vec![VsfType::x(a.to_string())]);
    }
    // FOLD-FRESHNESS TRIPWIRE (the Jon incident, 2026-09-08): our own membership-chain TIP eagle time. A receiver whose stored fleet_members_ts for us is older knows its device-set copy has rotted and refetches the fold — the heal for a friend's silently-stale view of our fleet. e6 (signed), NEVER a u-width — the ek parse-death trap.
    if let Some(t) = fleet_tip {
        section.add_field_multi("ftip", vec![VsfType::e(vsf::types::EtType::e6(*t))]);
    }
    // BRAID CAPABILITY (2026-09-27): the newest braid this build weaves. A new field name an older parser skips; the receiver claims v2 in its next ceremony offer toward us only after reading it.
    if let Some(b) = braid {
        section.add_field_multi("brd", vec![VsfType::u(*b as usize, false)]);
    }
    // PROFILE RECORDS (2026-11-12, FLOWS.md "Profile" P1): one `prof` row per signed field, the record as its own wrapped value; a new field name an older parser skips, while the bare `name` / `apin` above stay for it.
    for rec in profile {
        section.add_field_multi("prof", vec![rec.to_value()]);
    }
    // RELEASE CLAIM (2026-11-19, network/peer_release.rs): the signed stamp of the newest release manifest held, e6; the field with no value says "I take release hand-overs and hold none yet". A new field name an older parser skips.
    // Public knowledge (the manifest is published), not this build's fingerprint, so it goes to friends as well as siblings.
    if let Some(claim) = release {
        let values = match claim {
            crate::network::peer_release::ReleaseClaim::Holds(stamp) => vec![VsfType::e(vsf::types::EtType::e6(*stamp))],
            crate::network::peer_release::ReleaseClaim::HoldsNone => Vec::new(),
        };
        section.add_field_multi("rel", values);
    }
    // PHONEBOOK DIGEST (2026-11-26): our whole book as one BLAKE3 hash (hb); a new field name an older parser skips.
    if let Some(d) = book {
        section.add_field_multi("book", vec![VsfType::hb(d.to_vec())]);
    }
    // CARRIED DOCUMENT CLAIM (2026-12-22): its content digest (hb) and its stamp (e6), each read by its marker; a new field name an older parser skips.
    if let Some((content, stamp)) = card {
        section.add_field_multi("card", vec![VsfType::hb(content.to_vec()), VsfType::e(vsf::types::EtType::e6(*stamp))]);
    }
}

/// Build + AEAD-seal a pong's sensitive tail under the PAIRWISE pong key: the per-conversation sync rows (who-talks-to-whom metadata), the display name, and the 64-byte avatar pin (a bearer capability). Plaintext is an inner `pongsec` VSF section (encode_encrypted — the headerless form made for exactly this), sealed with kete ChaCha20-Poly1305 like history pages and the log seal. The key comes from the caller's PongSealKeys map, derived on the UI thread — this codec never sees an identity seed.
pub fn seal_pong_sensitive(tail: &PongTail, key: &[u8; 32]) -> Result<Vec<u8>, String> {
    let mut inner = vsf::VsfSection::new("pongsec");
    add_pong_sensitive_fields(&mut inner, tail);
    kete::encrypt_bytes(&inner.encode_encrypted(), key)
}

/// AEAD-open + parse a pong's sealed sensitive tail: `(sync_records, display_name, avatar_pin)`. Wrong key (not yet seeded / re-attested peer), tamper, or malformed plaintext → `Err`; the caller treats that as a pong with no sensitive tail — presence still lands, nothing sensitive is trusted.
pub fn open_pong_sensitive(
    sealed: &[u8],
    key: &[u8; 32],
) -> Result<PongTail, String> {
    let plain = kete::decrypt_bytes(sealed, key)?;
    let mut ptr = 0;
    let section =
        vsf::VsfSection::parse(&plain, &mut ptr).map_err(|e| format!("pongsec parse: {}", e))?;
    if section.name != "pongsec" {
        return Err(format!("pongsec name mismatch: {}", section.name));
    }
    let sync_records = extract_sync_records(&section)?;
    let fields = section_fields_to_tuples(&section);
    let locked: Vec<[u8; 32]> = section
        .get_fields("lockd")
        .iter()
        .filter_map(|f| f.values.first())
        .filter_map(|v| match v {
            VsfType::hb(h) if h.len() == 32 => {
                let mut a = [0u8; 32];
                a.copy_from_slice(h);
                Some(a)
            }
            _ => None,
        })
        .collect();
    // Per-device About — the stage-1 accessor (absent from legacy tails ⇒ None).
    let about = section.text("abt").map(str::to_string);
    Ok(PongTail {
        sync_records,
        display_name: extract_pong_name(&fields),
        avatar_pin: extract_pong_apin(&fields),
        locked,
        about,
        // Fold-freshness tip — the stage-1 accessor: width-agnostic across the e-family, absent ⇒ None (legacy tail, no verdict).
        fleet_tip: section.eagle("ftip"),
        // Width-agnostic; a value past u8 is no braid this build knows and reads as absent.
        braid: section.get_field("brd").and_then(|f| f.values.first()).and_then(|v| v.as_u64()).and_then(|v| u8::try_from(v).ok()),
        // Each `prof` row read by its wrapped record's marker; a row that is no record this build knows (a newer field) is skipped. Verification is the receiver's: the codec only reads.
        profile: section
            .get_fields("prof")
            .iter()
            .flat_map(|f| f.values.iter())
            .filter_map(|v| fgtw::profile::ProfileRecord::from_value(v).ok())
            .collect(),
        // Present with a stamp: what the sender holds; present with none: it holds nothing yet; absent: an older build.
        release: section.get_field("rel").map(|_| match section.eagle("rel") {
            Some(stamp) => crate::network::peer_release::ReleaseClaim::Holds(stamp),
            None => crate::network::peer_release::ReleaseClaim::HoldsNone,
        }),
        // The sender's book digest, read by its marker; any other shape is an older or newer build's and reads as absent.
        book: section.get_field("book").and_then(|f| f.values.first()).and_then(|v| match v {
            VsfType::hb(h) if h.len() == 32 => <[u8; 32]>::try_from(h.as_slice()).ok(),
            _ => None,
        }),
        // The sender's carried document claim, each value by its marker; a row missing either reads as absent.
        card: section.get_field("card").and_then(|f| {
            let content = f.values.iter().find_map(|v| match v {
                // WHY: the tail came off the wire; a digest of another length is no claim this build reads.
                VsfType::hb(h) => <[u8; 32]>::try_from(h.as_slice()).ok(),
                _ => None,
            })?;
            Some((content, f.values.iter().find_map(|v| v.as_eagle())?))
        }),
    })
}

// Helper functions to extract from VsfHeader for simplified ping/pong format

fn extract_header_timestamp(header: &vsf::file_format::VsfHeader) -> Result<i64, String> {
    use vsf::types::EtType;
    match &header.creation_time {
        Some(VsfType::e(EtType::e6(v))) => Ok(*v),
        _ => Err("Invalid header timestamp".to_string()),
    }
}

fn extract_header_provenance(header: &vsf::file_format::VsfHeader) -> Result<[u8; 32], String> {
    match &header.provenance_hash {
        VsfType::hp(bytes) if bytes.len() == 32 => {
            let mut arr = [0u8; 32];
            arr.copy_from_slice(bytes);
            Ok(arr)
        }
        _ => Err("Invalid or missing header provenance hash".to_string()),
    }
}

/// The correlator of a signed frame: what a request chose and its answer echoes.
/// Read a device-signed frame: vsf's check (the provenance hash, the Ed25519 anchor over the whole file), then the lattice egg against the bundle its signer declared (`fleet::frame_eggs`).
/// Every parser in this file takes a frame thru here, so the second egg is checked on whichever path the frame came by: straight, over PT, over the relay, or inside another member's relay frame.
fn read_frame(bytes: &[u8]) -> Result<(vsf::file_format::VsfHeader, usize), String> {
    let read = vsf::verification::read_verified(bytes, None)?;
    let anchor_enough = read.0.fields.first().is_some_and(|f| ANCHOR_ONLY.contains(&f.name.as_str()));
    eggs_verdict(crate::network::fgtw::fleet::frame_eggs(bytes, anchor_enough))?;
    Ok(read)
}

/// The kinds sent with ONE egg, the Ed25519 anchor (owner, 2026-12-22): presence and path chatter, sent to every device of every contact on a cadence, where the lattice egg is about 700 bytes a frame.
/// What a forged one buys is a false presence or a wrong address for a device, and everything steered there is still sealed under keys the forger does not hold; forging one takes a break of Ed25519 at that moment, and nothing recorded today helps later.
/// Everything that carries content or changes state keeps both eggs.
const ANCHOR_ONLY: [&str; 6] = ["ping", "pong", "reflect", "reflect_resp", "punch", "punch_ack"];

/// The lattice half of a frame's check alone, for the CLUTCH parsers, whose header carries the ceremony id where vsf's verified read expects the content's provenance.
fn frame_eggs_ok(bytes: &[u8]) -> Result<(), String> {
    eggs_verdict(crate::network::fgtw::fleet::frame_eggs(bytes, false))
}

fn eggs_verdict(verdict: crate::network::fgtw::fleet::FrameEggs) -> Result<(), String> {
    use crate::network::fgtw::fleet::FrameEggs;
    match verdict {
        FrameEggs::Good => Ok(()),
        FrameEggs::Moved => Err("the signer moved its lattice key and the chain held for it is the old one".to_string()),
        FrameEggs::Bad(e) => Err(format!("lattice egg: {e}")),
    }
}

fn extract_ask(section: &vsf::VsfSection) -> Result<[u8; 32], String> {
    // WHY try_from: the field is a peer's bytes, and a correlator of another length is not one.
    match section.fields.iter().find(|f| f.name == "ask").and_then(|f| f.values.first()) {
        Some(VsfType::hb(bytes)) => <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| "ask is not 32 bytes".to_string()),
        _ => Err("Missing ask".to_string()),
    }
}

fn extract_header_pubkey(header: &vsf::file_format::VsfHeader) -> Result<DevicePubkey, String> {
    if let Some(ref pubkey) = header.signer_pubkey {
        match pubkey {
            VsfType::ke(bytes) if bytes.len() == 32 => {
                let mut arr = [0u8; 32];
                arr.copy_from_slice(bytes);
                return Ok(DevicePubkey::from_bytes(arr));
            }
            _ => {}
        }
    }
    Err("Invalid or missing header signer pubkey".to_string())
}


// Note: extract_header_avatar_id removed - avatar is now fetched by handle Storage key = BLAKE3(BLAKE3(handle) || "avatar")

// NOTE: compute_clutch_provenance and compute_clutch_complete_provenance REMOVED They were only used by the legacy ClutchOffer/ClutchInit/ClutchResponse/ClutchComplete Full CLUTCH uses ceremony_id as provenance (deterministic from handle_hashes)

// ============================================================================= VSF-WRAPPED CLUTCH MESSAGES (Full 8-Algorithm CLUTCH) =============================================================================

use crate::crypto::clutch::{ClutchCompletePayload, ClutchKemResponsePayload, ClutchOfferPayload};

// NOTE: ceremony_id is now computed deterministically via CeremonyId::derive() from sorted participant handle_hashes. No memory-hard hashing needed. See src/types/friendship.rs for the implementation.

/// Build a signed VSF ClutchOffer message (~548KB).
///
/// Uses VSF native key types for all 8 algorithms:
/// - kx: X25519 (32B)
/// - kp: P-384 (97B) and P-256 (65B) - size disambiguates
/// - kk: secp256k1 (33B compressed or 65B uncompressed)
/// - kf: FrodoKEM-976 (15632B)
/// - kn: NTRU-HRSS-701 (1138B)
/// - kl: Classic McEliece-460896 (~512KB)
/// - kh: HQC-256 (7285B)
///
/// The ceremony_id is deterministic from CeremonyId::derive(&[handle_hashes]). Both parties compute the same value independently - no echo needed.
///
/// Returns signed VSF bytes ready for transmission.
///
/// conversation_token: Privacy-preserving smear_hash of sorted participant identity seeds. Replaces handle_hashes to prevent identity correlation by network observers.
///
/// Note: The offer_provenance is computed deterministically from the public keys. This ensures both parties compute identical provenances regardless of timestamp. The ceremony_id is computed later from all parties' offer provenances via spaghettify. Returns (vsf_bytes, offer_provenance) - the signed VSF and the key-based provenance.
pub fn build_clutch_offer_vsf(
    conversation_token: &[u8; 32],
    payload: &ClutchOfferPayload,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
    send_time_osc: i64,
) -> Result<(Vec<u8>, [u8; 32]), String> {
    use vsf::VsfBuilder;

    // Build unsigned VSF with signature placeholder hp (provenance hash) will be auto-computed by sign_file from the content This hash is unique per offer due to timestamp and content
    use vsf::file_format::VsfSection;

    // Build section with multi-value field (matches keypairs.vsf format)
    let mut section = VsfSection::new("clutch_offer");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    // All 12 pubkeys as LABEL-VALUE pairs: every key is preceded by its `d` name, so decode is a lookup and never a position. The previous layout leaned on arrival order to tell two same-marker `kp` values apart (P-384 then P-256) — a third curve makes that unresolvable, and it was silent corruption waiting to happen either way.
    section.add_field_multi(
        "pubkeys",
        vec![
            VsfType::d(vsf::Ascii::lit("x25519")),
            VsfType::kx(payload.x25519_public.to_vec()),
            VsfType::d(vsf::Ascii::lit("p384")),
            VsfType::kp(payload.p384_public.clone()),
            VsfType::d(vsf::Ascii::lit("secp256k1")),
            VsfType::kk(payload.secp256k1_public.clone()),
            VsfType::d(vsf::Ascii::lit("p256")),
            VsfType::kp(payload.p256_public.clone()),
            VsfType::d(vsf::Ascii::lit("p521")),
            VsfType::kp(payload.p521_public.clone()),
            VsfType::d(vsf::Ascii::lit("frodo976")),
            VsfType::kf(payload.frodo976_public.clone()),
            VsfType::d(vsf::Ascii::lit("frodo1344")),
            VsfType::kf(payload.frodo1344_public.clone()),
            VsfType::d(vsf::Ascii::lit("ntru701")),
            VsfType::kn(payload.ntru701_public.clone()),
            VsfType::d(vsf::Ascii::lit("sntrup761")),
            VsfType::kn(payload.sntrup761_public.clone()),
            VsfType::d(vsf::Ascii::lit("mlkem1024")),
            VsfType::kn(payload.mlkem1024_public.clone()),
            VsfType::d(vsf::Ascii::lit("mceliece")),
            VsfType::kl(payload.mceliece_public.clone()),
            VsfType::d(vsf::Ascii::lit("hqc256")),
            VsfType::kh(payload.hqc256_public.clone()),
        ],
    );
    // Era-prior claim (stage 4): additive name-keyed fields an old parser never looks for.
    if let Some((tag, idx)) = payload.prior {
        section.add_field("prior_tag", VsfType::u(tag as usize, false));
        section.add_field("prior_idx", VsfType::u(idx as usize, false));
    }
    // Braid claim (2026-09-27): written only for v2, so an older peer's offer and ours stay byte-identical in layout when no claim is made.
    if payload.braid >= crate::crypto::chain::BRAID_V2 {
        section.add_field("braid", VsfType::u(payload.braid as usize, false));
    }

    // Stamp the PINNED send-time (Contact::clutch_round_started), NOT a fresh clock read — every re-send of this offer carries the identical time so the provenance is stable and the clutch never rotates.
    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(send_time_osc)
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build ClutchOffer VSF: {}", e))?;

    // Sign the file (computes file hash, signs it, patches ge)
    let signed = crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)?;

    // TIME-based provenance (this party's device key + its pinned send-time), the shared helper the receiver mirrors from the offer's creation_time header. Restores the original design; the old key-based hash rotated the ceremony on every re-key.
    let offer_provenance =
        crate::crypto::clutch::clutch_offer_provenance_full(device_pubkey, send_time_osc, payload.prior, payload.braid);

    Ok((signed, offer_provenance))
}

/// Decode a ClutchOffer's public keys from their LABEL-VALUE pairs. Shared by both parse entry points (recipient-checked and not) so the two can never drift.
fn decode_offer_pubkeys(
    fields: &[vsf::file_format::VsfField],
) -> Result<ClutchOfferPayload, String> {
    let pk_field = fields
        .iter()
        .find(|f| f.name == "pubkeys")
        .ok_or("ClutchOffer missing pubkeys")?;
    let mut labeled: crate::linear_map::LinearMap<&str, &VsfType> = crate::linear_map::LinearMap::new();
    let mut it = pk_field.values.iter();
    while let Some(v) = it.next() {
        if let VsfType::d(name) = v {
            if let Some(datum) = it.next() {
                labeled.insert(name.as_str(), datum);
            }
        }
    }
    let key_bytes = |name: &str| -> Result<Vec<u8>, String> {
        match labeled.get(&name) {
            Some(VsfType::kx(b)) | Some(VsfType::kp(b)) | Some(VsfType::kk(b))
            | Some(VsfType::kf(b)) | Some(VsfType::kn(b)) | Some(VsfType::kl(b))
            | Some(VsfType::kh(b)) => Ok(b.clone()),
            _ => Err(format!("ClutchOffer missing pubkey '{name}'")),
        }
    };
    let x25519_public: [u8; 32] = key_bytes("x25519")?
        .as_slice()
        .try_into()
        .map_err(|_| "ClutchOffer x25519 wrong size".to_string())?;
    Ok(ClutchOfferPayload {
        x25519_public,
        p384_public: key_bytes("p384")?,
        secp256k1_public: key_bytes("secp256k1")?,
        p256_public: key_bytes("p256")?,
        p521_public: key_bytes("p521")?,
        frodo976_public: key_bytes("frodo976")?,
        frodo1344_public: key_bytes("frodo1344")?,
        ntru701_public: key_bytes("ntru701")?,
        sntrup761_public: key_bytes("sntrup761")?,
        mlkem1024_public: key_bytes("mlkem1024")?,
        mceliece_public: key_bytes("mceliece")?,
        hqc256_public: key_bytes("hqc256")?,
        prior: {
            let u = |name: &str| fields.iter().find(|f| f.name == name).and_then(|f| f.values.first()).and_then(|v| v.as_u64());
            match (u("prior_tag"), u("prior_idx")) {
                (Some(t), Some(i)) => Some((t as u32, i)),
                _ => None,
            }
        },
        // Absent = v1 (an older sender, or a claim not made). A value that does not fit a u8 is not a braid this build knows: read as v1, and the provenance (which folds the claim) makes the round fail to match rather than weave something unagreed.
        braid: fields
            .iter()
            .find(|f| f.name == "braid")
            .and_then(|f| f.values.first())
            .and_then(|v| v.as_u64())
            .and_then(|v| u8::try_from(v).ok())
            .unwrap_or(crate::crypto::chain::BRAID_V1),
    })
}

/// Decode a ClutchKemResponse body from its LABEL-VALUE pairs. One decoder, both entry points (recipient-checked and not), so the two can never drift — and every value is found by NAME, so same-marker values (three `kn` ciphertexts, three `kp` curves) can never be transposed the way an order-based read allowed.
fn decode_kem_payload(
    fields: &[vsf::file_format::VsfField],
    target_hqc_pub_prefix: [u8; 8],
) -> Result<ClutchKemResponsePayload, String> {
    fn labeled<'a>(
        fields: &'a [vsf::file_format::VsfField],
        name: &str,
    ) -> crate::linear_map::LinearMap<&'a str, &'a VsfType> {
        let mut map = crate::linear_map::LinearMap::new();
        let Some(f) = fields.iter().find(|f| f.name == name) else {
            return map;
        };
        let mut it = f.values.iter();
        while let Some(v) = it.next() {
            if let VsfType::d(label) = v {
                if let Some(datum) = it.next() {
                    map.insert(label.as_str(), datum);
                }
            }
        }
        map
    }

    let cts = labeled(fields, "ciphertexts");
    let ct = |name: &str| -> Result<Vec<u8>, String> {
        match cts.get(name) {
            Some(VsfType::v(_, b)) => Ok(b.clone()),
            _ => Err(format!("ClutchKemResponse missing ciphertext '{name}'")),
        }
    };
    let ephs = labeled(fields, "ephemerals");
    let eph = |name: &str| -> Result<Vec<u8>, String> {
        match ephs.get(name) {
            Some(VsfType::kx(b)) | Some(VsfType::kp(b)) | Some(VsfType::kk(b)) => Ok(b.clone()),
            _ => Err(format!("ClutchKemResponse missing ephemeral '{name}'")),
        }
    };

    let x25519_ephemeral: [u8; 32] = eph("x25519")?
        .as_slice()
        .try_into()
        .map_err(|_| "ClutchKemResponse x25519 ephemeral wrong size".to_string())?;

    Ok(ClutchKemResponsePayload {
        frodo976_ciphertext: ct("frodo976")?,
        frodo1344_ciphertext: ct("frodo1344")?,
        ntru701_ciphertext: ct("ntru701")?,
        sntrup761_ciphertext: ct("sntrup761")?,
        mlkem1024_ciphertext: ct("mlkem1024")?,
        mceliece_ciphertext: ct("mceliece")?,
        hqc256_ciphertext: ct("hqc256")?,
        target_hqc_pub_prefix,
        x25519_ephemeral,
        p384_ephemeral: eph("p384")?,
        secp256k1_ephemeral: eph("secp256k1")?,
        p256_ephemeral: eph("p256")?,
        p521_ephemeral: eph("p521")?,
    })
}

/// Parse and verify a VSF ClutchOffer message.
///
/// Verifies:
/// 1. VSF format and magic bytes
/// 2. Ed25519 signature (header-level)
/// 3. conversation_token matches expected token for our conversation
///
/// Returns (payload, sender_pubkey, offer_provenance, conversation_token)
/// - offer_provenance: Deterministic hash of the offer's public keys (no timestamp)
/// - conversation_token: Privacy-preserving smear_hash of sorted participant identity seeds
pub fn parse_clutch_offer_vsf(
    vsf_bytes: &[u8],
    expected_conversation_token: &[u8; 32],
) -> Result<(ClutchOfferPayload, [u8; 32], [u8; 32], [u8; 32]), String> {
    // Verified read: is_original (content hp — the offer is built canonically by sign_file) + Ed25519 signature, un-skippable and in the right order. Replaces the separate verify_file_signature + bare decode pair.
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("ClutchOffer verification failed: {}", e))?;

    // Extract signer pubkey
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;

    // offer_provenance will be computed from keys after parsing (deterministic, no timestamp)

    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;

    if section_name != "clutch_offer" {
        return Err(format!(
            "Expected 'clutch_offer' section, got '{}'",
            section_name
        ));
    }

    let fields = &section.fields;

    // Extract conversation_token (single value field)
    let conversation_token: [u8; 32] = fields
        .iter()
        .find(|f| f.name == "tok")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::hg(bytes) if bytes.len() == 32 => {
                let mut arr = [0u8; 32];
                arr.copy_from_slice(bytes);
                Some(arr)
            }
            _ => None,
        })
        .ok_or("Missing or invalid conversation_token")?;

    // Verify conversation_token matches expected
    if &conversation_token != expected_conversation_token {
        return Err("ClutchOffer conversation_token mismatch".to_string());
    }

    let payload = decode_offer_pubkeys(&fields)?;

    // TIME-based provenance: mirror the sender's build formula from the offer's creation_time header + its signer device key. Must match crate::crypto::clutch::clutch_offer_provenance exactly or the two sides derive different ceremony_ids.
    let send_time_osc = extract_header_timestamp(&header)?;
    let offer_provenance =
        crate::crypto::clutch::clutch_offer_provenance_full(&sender_pubkey, send_time_osc, payload.prior, payload.braid);

    #[cfg(feature = "development")]
    {
        let prov_hex: String = offer_provenance
            .iter()
            .take(8)
            .map(|b| format!("{:02x}", b))
            .collect();
        crate::logf!(
            "CLUTCH: Received offer ({} bytes) offer_provenance={}... (key-based)",
            vsf_bytes.len(),
            prov_hex
        );
        crate::logf!("CLUTCH: Offer pubkeys (X25519: {}B, P-384: {}B, secp256k1: {}B, P-256: {}B, Frodo: {}B, NTRU: {}B, McEliece: {}B, HQC: {}B)", payload.x25519_public.len(), payload.p384_public.len(), payload.secp256k1_public.len(), payload.p256_public.len(), payload.frodo976_public.len(), payload.ntru701_public.len(), payload.mceliece_public.len(), payload.hqc256_public.len());
        crate::logf!(
            "CLUTCH: Parsed offer HQC pub[..8]={}", // `.min(8)` guards a short (forged / truncated) field — a bare `[..8]` panics the whole receiver task.
            hex::encode(&payload.hqc256_public[..payload.hqc256_public.len().min(8)])
        );
    }

    Ok((payload, sender_pubkey, offer_provenance, conversation_token))
}

/// Build a signed VSF ClutchKemResponse message (~31KB).
///
/// Uses VSF v() wrapped type for KEM ciphertexts:
/// - v(b'f', ...): FrodoKEM ciphertext
/// - v(b'n', ...): NTRU ciphertext
/// - v(b'l', ...): Classic McEliece ciphertext
/// - v(b'c', ...): HQC ciphertext
///
/// The ceremony_id is deterministic - both parties compute the same value.
///
/// conversation_token: Privacy-preserving smear_hash of sorted participant identity seeds.
pub fn build_clutch_kem_response_vsf(
    conversation_token: &[u8; 32],
    ceremony_id: &[u8; 32],
    payload: &ClutchKemResponsePayload,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    // Build section with multi-value fields (matches keypairs.vsf format)
    let mut section = VsfSection::new("clutch_kem_response");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    // Target HQC pub prefix for stale KEM response detection
    section.add_field(
        "target_hqc",
        VsfType::hb(payload.target_hqc_pub_prefix.to_vec()),
    );
    // PQC KEM ciphertexts as LABEL-VALUE pairs — same discipline as the offer's pubkeys: decoded by name, never by position.
    section.add_field_multi(
        "ciphertexts",
        vec![
            VsfType::d(vsf::Ascii::lit("frodo976")),
            VsfType::v(b'f', payload.frodo976_ciphertext.clone()),
            VsfType::d(vsf::Ascii::lit("frodo1344")),
            VsfType::v(b'f', payload.frodo1344_ciphertext.clone()),
            VsfType::d(vsf::Ascii::lit("ntru701")),
            VsfType::v(b'n', payload.ntru701_ciphertext.clone()),
            VsfType::d(vsf::Ascii::lit("sntrup761")),
            VsfType::v(b'n', payload.sntrup761_ciphertext.clone()),
            VsfType::d(vsf::Ascii::lit("mlkem1024")),
            VsfType::v(b'n', payload.mlkem1024_ciphertext.clone()),
            VsfType::d(vsf::Ascii::lit("mceliece")),
            VsfType::v(b'l', payload.mceliece_ciphertext.clone()),
            VsfType::d(vsf::Ascii::lit("hqc256")),
            VsfType::v(b'c', payload.hqc256_ciphertext.clone()),
        ],
    );
    // EC ephemeral pubkeys, likewise labeled.
    section.add_field_multi(
        "ephemerals",
        vec![
            VsfType::d(vsf::Ascii::lit("x25519")),
            VsfType::kx(payload.x25519_ephemeral.to_vec()),
            VsfType::d(vsf::Ascii::lit("p384")),
            VsfType::kp(payload.p384_ephemeral.clone()),
            VsfType::d(vsf::Ascii::lit("secp256k1")),
            VsfType::kk(payload.secp256k1_ephemeral.clone()),
            VsfType::d(vsf::Ascii::lit("p256")),
            VsfType::kp(payload.p256_ephemeral.clone()),
            VsfType::d(vsf::Ascii::lit("p521")),
            VsfType::kp(payload.p521_ephemeral.clone()),
        ],
    );

    // Build unsigned VSF with signature placeholder
    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .provenance_hash(*ceremony_id)
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build ClutchKemResponse VSF: {}", e))?;

    // Sign the file
    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse and verify a VSF ClutchKemResponse message.
///
/// Verifies:
/// 1. VSF format and magic bytes
/// 2. Ed25519 signature (header-level)
/// 3. conversation_token matches expected token for our conversation
///
/// Returns (payload, sender_pubkey, ceremony_id, conversation_token) conversation_token is the privacy-preserving smear_hash of sorted participant identity seeds.
pub fn parse_clutch_kem_response_vsf(
    vsf_bytes: &[u8],
    expected_conversation_token: &[u8; 32],
) -> Result<(ClutchKemResponsePayload, [u8; 32], [u8; 32], [u8; 32]), String> {
    // SPEC DEVIATION (messaging rework will resolve): this frame's hp carries the ceremony_id — application semantics, not content provenance — so is_original/read_verified would reject it by design. The scheme-1 signature below still covers the ENTIRE file (including that hp), so integrity + authorship ARE verified; only content-hp self-attestation is waived. Canonicalising means moving ceremony_id into a section field (wire change). Verify signature first
    if !vsf::verification::verify_file_signature(vsf_bytes)? {
        return Err("Invalid signature on ClutchKemResponse".to_string());
    }
    frame_eggs_ok(vsf_bytes)?;

    // Extract signer pubkey
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;

    // Parse header and section
    use vsf::file_format::VsfHeader;
    let (header, header_end) =
        VsfHeader::decode(vsf_bytes).map_err(|e| format!("Failed to parse header: {}", e))?;

    let ceremony_id = extract_header_provenance(&header)?;

    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;

    if section_name != "clutch_kem_response" {
        return Err(format!(
            "Expected 'clutch_kem_response' section, got '{}'",
            section_name
        ));
    }

    let fields = &section.fields;

    // Extract conversation_token (single value field)
    let conversation_token: [u8; 32] = fields
        .iter()
        .find(|f| f.name == "tok")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::hg(bytes) if bytes.len() == 32 => {
                let mut arr = [0u8; 32];
                arr.copy_from_slice(bytes);
                Some(arr)
            }
            _ => None,
        })
        .ok_or("Missing or invalid conversation_token")?;

    // Verify conversation_token matches expected
    if &conversation_token != expected_conversation_token {
        return Err("ClutchKemResponse conversation_token mismatch".to_string());
    }

    // Extract target HQC pub prefix for stale detection
    let target_hqc_pub_prefix: [u8; 8] = fields
        .iter()
        .find(|f| f.name == "target_hqc")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::hb(bytes) if bytes.len() >= 8 => {
                let mut arr = [0u8; 8];
                arr.copy_from_slice(&bytes[..8]);
                Some(arr)
            }
            _ => None,
        })
        .unwrap_or([0u8; 8]);

    // Ciphertexts + ephemerals arrive as LABEL-VALUE pairs; one shared decoder serves both parse entry points so the two can never drift.
    let payload = decode_kem_payload(&fields, target_hqc_pub_prefix)?;

    #[cfg(feature = "development")]
    {
        let hp_hex: String = ceremony_id
            .iter()
            .take(8)
            .map(|b| format!("{:02x}", b))
            .collect();
        crate::logf!(
            "CLUTCH: Received KEM response ({} bytes) ceremony_id={}...",
            vsf_bytes.len(),
            hp_hex
        );
        crate::logf!(
            "CLUTCH: KEM ciphertexts (Frodo: {}B, NTRU: {}B, McEliece: {}B, HQC: {}B)",
            payload.frodo976_ciphertext.len(),
            payload.ntru701_ciphertext.len(),
            payload.mceliece_ciphertext.len(),
            payload.hqc256_ciphertext.len()
        );
        crate::logf!(
            "CLUTCH: Parsed KEM response HQC ct[..8]={}, EC ephemerals: X25519 {}B, P384 {}B", // `.min(8)` guards a short field so a truncated/forged ciphertext can't panic the receiver.
            hex::encode(&payload.hqc256_ciphertext[..payload.hqc256_ciphertext.len().min(8)]),
            payload.x25519_ephemeral.len(),
            payload.p384_ephemeral.len()
        );
    }

    Ok((payload, sender_pubkey, ceremony_id, conversation_token))
}

/// Parse and verify a VSF ClutchOffer message WITHOUT recipient check.
///
/// This variant is used by the TCP receiver which doesn't know our conversation_token. The caller (app.rs) is responsible for verifying the message is addressed to them.
///
/// Verifies:
/// 1. VSF format and magic bytes
/// 2. Ed25519 signature (header-level)
///
/// Returns (payload, sender_pubkey, offer_provenance, conversation_token)
/// - offer_provenance: Deterministic hash of the offer's public keys (no timestamp)
pub fn parse_clutch_offer_vsf_without_recipient_check(
    vsf_bytes: &[u8],
) -> Result<(ClutchOfferPayload, [u8; 32], [u8; 32], [u8; 32]), String> {
    // Verified read: is_original (content hp — the offer is built canonically by sign_file) + Ed25519 signature, un-skippable and in the right order. Replaces the separate verify_file_signature + bare decode pair.
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("ClutchOffer verification failed: {}", e))?;

    // Extract signer pubkey
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;

    // offer_provenance will be computed from keys after parsing (deterministic, no timestamp)

    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;

    if section_name != "clutch_offer" {
        return Err(format!(
            "Expected 'clutch_offer' section, got '{}'",
            section_name
        ));
    }

    let fields = &section.fields;

    // Extract conversation_token (NO recipient check - caller verifies)
    let conversation_token: [u8; 32] = fields
        .iter()
        .find(|f| f.name == "tok")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::hg(bytes) if bytes.len() == 32 => {
                let mut arr = [0u8; 32];
                arr.copy_from_slice(bytes);
                Some(arr)
            }
            _ => None,
        })
        .ok_or("Missing or invalid conversation_token")?;

    let payload = decode_offer_pubkeys(&fields)?;

    // TIME-based provenance: mirror the sender's build formula from the offer's creation_time header + its signer device key. Must match crate::crypto::clutch::clutch_offer_provenance exactly or the two sides derive different ceremony_ids.
    let send_time_osc = extract_header_timestamp(&header)?;
    let offer_provenance =
        crate::crypto::clutch::clutch_offer_provenance_full(&sender_pubkey, send_time_osc, payload.prior, payload.braid);

    #[cfg(feature = "development")]
    crate::logf!(
        "CLUTCH: Parsed offer (no recipient check) HQC pub[..8]={} provenance={}...", // `.min(8)` guards a short field so a truncated/forged public key can't panic the receiver (offer_provenance is a fixed [u8;32], so its slice is always in-bounds).
        hex::encode(&payload.hqc256_public[..payload.hqc256_public.len().min(8)]),
        hex::encode(&offer_provenance[..8])
    );

    Ok((payload, sender_pubkey, offer_provenance, conversation_token))
}

/// Parse and verify a VSF ClutchKemResponse message WITHOUT recipient check.
///
/// This variant is used by the TCP receiver which doesn't know our conversation_token. The caller (app.rs) is responsible for verifying the message is addressed to them.
///
/// Verifies:
/// 1. VSF format and magic bytes
/// 2. Ed25519 signature (header-level)
///
/// Returns (payload, sender_pubkey, ceremony_id, conversation_token)
pub fn parse_clutch_kem_response_vsf_without_recipient_check(
    vsf_bytes: &[u8],
) -> Result<(ClutchKemResponsePayload, [u8; 32], [u8; 32], [u8; 32]), String> {
    // SPEC DEVIATION (messaging rework will resolve): this frame's hp carries the ceremony_id — application semantics, not content provenance — so is_original/read_verified would reject it by design. The scheme-1 signature below still covers the ENTIRE file (including that hp), so integrity + authorship ARE verified; only content-hp self-attestation is waived. Canonicalising means moving ceremony_id into a section field (wire change). Verify signature first
    if !vsf::verification::verify_file_signature(vsf_bytes)? {
        return Err("Invalid signature on ClutchKemResponse".to_string());
    }
    frame_eggs_ok(vsf_bytes)?;

    // Extract signer pubkey
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;

    // Parse header and section
    use vsf::file_format::VsfHeader;
    let (header, header_end) =
        VsfHeader::decode(vsf_bytes).map_err(|e| format!("Failed to parse header: {}", e))?;

    let ceremony_id = extract_header_provenance(&header)?;

    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;

    if section_name != "clutch_kem_response" {
        return Err(format!(
            "Expected 'clutch_kem_response' section, got '{}'",
            section_name
        ));
    }

    let fields = &section.fields;

    // Extract conversation_token (NO recipient check - caller verifies)
    let conversation_token: [u8; 32] = fields
        .iter()
        .find(|f| f.name == "tok")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::hg(bytes) if bytes.len() == 32 => {
                let mut arr = [0u8; 32];
                arr.copy_from_slice(bytes);
                Some(arr)
            }
            _ => None,
        })
        .ok_or("Missing or invalid conversation_token")?;

    // Extract target HQC pub prefix for stale detection
    let target_hqc_pub_prefix: [u8; 8] = fields
        .iter()
        .find(|f| f.name == "target_hqc")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::hb(bytes) if bytes.len() >= 8 => {
                let mut arr = [0u8; 8];
                arr.copy_from_slice(&bytes[..8]);
                Some(arr)
            }
            _ => None,
        })
        .unwrap_or([0u8; 8]);

    // Ciphertexts + ephemerals arrive as LABEL-VALUE pairs; one shared decoder serves both parse entry points so the two can never drift.
    let payload = decode_kem_payload(&fields, target_hqc_pub_prefix)?;

    #[cfg(feature = "development")]
    crate::logf!("CLUTCH: Parsed KEM response (no recipient check) HQC ct[..8]={} target_hqc[..8]={} EC ephemerals present", // `.min(8)` guards a short field so a truncated/forged ciphertext can't panic the receiver.
        hex::encode(&payload.hqc256_ciphertext[..payload.hqc256_ciphertext.len().min(8)]), hex::encode(&payload.target_hqc_pub_prefix));

    Ok((payload, sender_pubkey, ceremony_id, conversation_token))
}

// (The legacy per-type extract_* helpers that lived here — pre-canonical-scheme frame parsing — are deleted; every live parser reads via field_hash32/get_field/SectionBuilder.)

// ============================================================================= CLUTCH COMPLETE (Proof Exchange) =============================================================================

/// Build a signed VSF ClutchComplete message (~200 bytes).
///
/// Contains the eggs_proof hash for verification. Both parties send this after computing their eggs, and verify the peer's proof matches.
///
/// conversation_token: Privacy-preserving smear_hash of sorted participant identity seeds.
pub fn build_clutch_complete_vsf(
    conversation_token: &[u8; 32],
    ceremony_id: &[u8; 32],
    payload: &ClutchCompletePayload,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::VsfBuilder;

    // Build unsigned VSF with signature placeholder
    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .provenance_hash(*ceremony_id)
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section(
            "clutch_complete",
            vec![
                ("tok".to_string(), VsfType::hg(conversation_token.to_vec())),
                (
                    "eggs_proof".to_string(),
                    VsfType::hg(payload.eggs_proof.to_vec()),
                ),
            ],
        )
        .build()
        .map_err(|e| format!("Failed to build ClutchComplete VSF: {}", e))?;

    // Sign the file
    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse and verify a VSF ClutchComplete message.
///
/// Verifies:
/// 1. VSF format and magic bytes
/// 2. Ed25519 signature (header-level)
/// 3. conversation_token matches expected token for our conversation
///
/// Returns (payload, sender_pubkey, ceremony_id, conversation_token)
pub fn parse_clutch_complete_vsf(
    vsf_bytes: &[u8],
    expected_conversation_token: &[u8; 32],
) -> Result<(ClutchCompletePayload, [u8; 32], [u8; 32], [u8; 32]), String> {
    // SPEC DEVIATION (messaging rework will resolve): this frame's hp carries the ceremony_id — application semantics, not content provenance — so is_original/read_verified would reject it by design. The scheme-1 signature below still covers the ENTIRE file (including that hp), so integrity + authorship ARE verified; only content-hp self-attestation is waived. Canonicalising means moving ceremony_id into a section field (wire change). Verify signature first
    if !vsf::verification::verify_file_signature(vsf_bytes)? {
        return Err("Invalid signature on ClutchComplete".to_string());
    }
    frame_eggs_ok(vsf_bytes)?;

    // Extract signer pubkey
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;

    // Parse header and section
    use vsf::file_format::VsfHeader;
    let (header, header_end) =
        VsfHeader::decode(vsf_bytes).map_err(|e| format!("Failed to parse header: {}", e))?;

    let ceremony_id = extract_header_provenance(&header)?;

    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;

    if section_name != "clutch_complete" {
        return Err(format!(
            "Expected 'clutch_complete' section, got '{}'",
            section_name
        ));
    }

    let fields = section_fields_to_tuples(&section);

    // Extract conversation_token
    let conversation_token = extract_spaghetti_hash(&fields, "tok")?;

    // Verify conversation_token matches expected
    if &conversation_token != expected_conversation_token {
        return Err("ClutchComplete conversation_token mismatch".to_string());
    }

    // Extract eggs_proof
    let eggs_proof = extract_spaghetti_hash(&fields, "eggs_proof")?;

    let payload = ClutchCompletePayload { eggs_proof };

    #[cfg(feature = "development")]
    {
        let id_hex: String = ceremony_id
            .iter()
            .take(8)
            .map(|b| format!("{:02x}", b))
            .collect();
        crate::logf!(
            "CLUTCH: Received complete proof ({} bytes) ceremony_id={}... proof={}...",
            vsf_bytes.len(),
            id_hex,
            hex::encode(&payload.eggs_proof[..8])
        );
    }

    Ok((payload, sender_pubkey, ceremony_id, conversation_token))
}

/// Parse and verify a VSF ClutchComplete message WITHOUT recipient check.
///
/// This variant is used by the TCP receiver which doesn't know our conversation_token. The caller (app.rs) is responsible for verifying the message is addressed to them.
pub fn parse_clutch_complete_vsf_without_recipient_check(
    vsf_bytes: &[u8],
) -> Result<(ClutchCompletePayload, [u8; 32], [u8; 32], [u8; 32]), String> {
    // SPEC DEVIATION (messaging rework will resolve): this frame's hp carries the ceremony_id — application semantics, not content provenance — so is_original/read_verified would reject it by design. The scheme-1 signature below still covers the ENTIRE file (including that hp), so integrity + authorship ARE verified; only content-hp self-attestation is waived. Canonicalising means moving ceremony_id into a section field (wire change). Verify signature first
    if !vsf::verification::verify_file_signature(vsf_bytes)? {
        return Err("Invalid signature on ClutchComplete".to_string());
    }
    frame_eggs_ok(vsf_bytes)?;

    // Extract signer pubkey
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;

    // Parse header for ceremony_id
    use vsf::file_format::VsfHeader;
    let (header, header_end) =
        VsfHeader::decode(vsf_bytes).map_err(|e| format!("Failed to parse header: {}", e))?;

    let ceremony_id = extract_header_provenance(&header)?;

    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;

    if section_name != "clutch_complete" {
        return Err(format!(
            "Expected 'clutch_complete' section, got '{}'",
            section_name
        ));
    }

    let fields = section_fields_to_tuples(&section);

    // Extract conversation_token (NO recipient check - caller verifies)
    let conversation_token = extract_spaghetti_hash(&fields, "tok")?;

    // Extract eggs_proof
    let eggs_proof = extract_spaghetti_hash(&fields, "eggs_proof")?;

    let payload = ClutchCompletePayload { eggs_proof };

    #[cfg(feature = "development")]
    crate::logf!(
        "CLUTCH: Parsed complete proof (no recipient check) proof={}...",
        hex::encode(&payload.eggs_proof[..8])
    );

    Ok((payload, sender_pubkey, ceremony_id, conversation_token))
}

// ============================================================================ History recovery frames — hist_req / hist_page ============================================================================
//
// Standalone signed VSF frames for friend-assisted conversation backfill (newest-first cursor pagination). Both are built CANONICALLY (sign_file computes the content-hp provenance) and parsed via read_verified + parse_section_after_header — no raw decode sites, vsf-gate untouched. The page payload is an opaque AEAD blob sealed under the friendship history key (see network::history_pages); the wire leaks only the conversation token + blob size.

/// A parsed history request: "send me up to `limit` rows strictly OLDER than `before_osc`".
#[derive(Clone, Debug)]
pub struct HistoryRequestPayload {
    pub conversation_token: [u8; 32],
    /// Cursor: rows strictly older than this eagle-time. `i64::MAX` = head page.
    pub before_osc: i64,
    /// Requested row cap (server clamps to its own page maximum).
    pub limit: u32,
    /// Random request id, echoed in the page — correlates request↔response and dedups replays.
    pub request_id: [u8; 32],
    /// Header creation time (eagle oscillations) — the responder's staleness check.
    pub sent_osc: i64,
    /// The asker wants the page's relay copy too. None = an asker from before the flag, which always got one.
    pub relay_copy: Option<bool>,
}

/// Build a signed `hist_req` frame (~200 bytes).
/// Build a FRIEND KNOCK — the consent gate's opening move (2026-08-25): a few-hundred-byte signed "my add-intent exists", sent instead of the 548KB CLUTCH offer (eight KEM pubkeys — key material strangers must never receive). The token is the whole identity claim: only someone holding both party ids can mint it, so a recipient resolves the knocker by token-match against their own roster exactly like an offer — and a stranger's knock is unresolvable BY CONSTRUCTION, dropped un-remembered. Mutuality is discovered when a knock arrives from someone WE already added; the ceremony arms only then.
pub fn build_friend_knock_vsf(
    conversation_token: &[u8; 32],
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;
    let mut section = VsfSection::new("friend_knock");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build friend_knock VSF: {}", e))?;
    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `friend_knock`. Returns (conversation token, sender device pubkey). The caller authorizes by token-matching its OWN roster — signature validity alone is NOT authorization, and an unmatched token is a stranger to drop silently.
pub fn parse_friend_knock_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("friend_knock verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;
    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "friend_knock" {
        return Err(format!("Expected 'friend_knock' section, got '{}'", section_name));
    }
    let token = field_hash32(&section.fields, "tok", |v| matches!(v, VsfType::hg(_)))
        .ok_or("friend_knock missing tok")?;
    Ok((token, sender_pubkey))
}

/// What a device that does not own the ceremony saw and hands the owner on an era_pull (2026-11-13, Brittany's era split: the desktop saw her frames on an era it never held and only waited).
/// Additive fields on the `chain_pull`: an owner that predates them reads a plain era_pull.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OwnerAsk {
    /// The friend's own device wrote on this era, which the asker does not hold (`ftag`).
    pub friend_tag: Option<u32>,
    /// The friend's frames on the era the asker shares with the owner decrypt to garbage (`fork`).
    pub fork: bool,
}

/// Build a `chain_pull` — a sibling-to-sibling ASK for a friendship's chain state, fired by a device holding a Complete contact with NO chains (the freshly-added-device case) BEFORE it may declare wipe debris and re-key. A sibling holding the chains answers by clearing its push watermarks for that friendship (the normal chain_sync re-push serves everyone); a sibling without them answers `chain_pull_miss`.
pub fn build_chain_pull_vsf(
    conversation_token: &[u8; 32],
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
    held_era: Option<u64>,
    held_tag: Option<u32>,
) -> Result<Vec<u8>, String> {
    build_chain_pull_ask_vsf(conversation_token, device_pubkey, device_secret, held_era, held_tag, OwnerAsk::default())
}

/// A `chain_pull` that also hands the ceremony owner the evidence it should act on (`OwnerAsk`).
pub fn build_chain_pull_ask_vsf(
    conversation_token: &[u8; 32],
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
    held_era: Option<u64>,
    held_tag: Option<u32>,
    ask: OwnerAsk,
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;
    let mut section = VsfSection::new("chain_pull");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    // era_pull (2026-09-08): the requester HOLDS chains at this era and asks whether a sibling holds a NEWER one. Absent = the legacy ask (no chains at all).
    if let Some(e) = held_era {
        section.add_field("era", VsfType::u(e as usize, false));
    }
    // The asker's era TAG (2026-09-10): fresh ceremonies all mint index 0, so the index alone cannot tell "the same era" from "a different era at the same index" — a sibling that holds the asker's own tag answers miss instead of serving it back (the Esme/Nick "era_pull in flight" forever).
    if let Some(t) = held_tag {
        section.add_field("tag", VsfType::u(t as usize, false));
    }
    // The owner ask (2026-11-13): what a non-owner saw, for the ceremony owner to act on.
    if let Some(t) = ask.friend_tag {
        section.add_field("ftag", VsfType::u(t as usize, false));
    }
    if ask.fork {
        section.add_field("fork", VsfType::u0(true));
    }
    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build chain_pull VSF: {}", e))?;
    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `chain_pull`. Returns (conversation token, sender device pubkey). The receiver authorizes by sibling membership (knows_device), exactly like ckpt_req.
pub fn parse_chain_pull_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], [u8; 32], Option<u64>, Option<u32>, OwnerAsk), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("chain_pull verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;
    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "chain_pull" {
        return Err(format!("Expected 'chain_pull' section, got '{}'", section_name));
    }
    let token = field_hash32(&section.fields, "tok", |v| matches!(v, VsfType::hg(_)))
        .ok_or("chain_pull missing tok")?;
    let held_era = field_u64(&section.fields, "era");
    let held_tag = field_u64(&section.fields, "tag").map(|t| t as u32);
    let ask = OwnerAsk {
        friend_tag: field_u64(&section.fields, "ftag").and_then(|t| u32::try_from(t).ok()),
        fork: section.fields.iter().find(|f| f.name == "fork").and_then(|f| f.values.first()).is_some_and(|v| matches!(v, VsfType::u0(true))),
    };
    Ok((token, sender_pubkey, held_era, held_tag, ask))
}

// ── The fleet's frames between devices: the departure request, the membership chain and fan-out over the mesh (docs/peers-are-fgtw.md), and the binding request handed straight to a sponsor (docs/pairing-v2.md over the mesh). Their codec is fgtw's (`fgtw::protocol`, fgtw MIGRATION.md step 5, 2026-10-31) — one codec for photon, ferros and every other fleet client; these are photon's call shapes over it, the device's installed signer chosen as `sign_device_envelope` chooses it, stamped now. ──

/// The signer for an envelope from `device_pubkey`: the installed signer when this is that device, else the bare Ed25519 key from `device_secret` (`fleet::sign_device_envelope`'s rule).
fn envelope_signer(device_secret: &[u8; 32]) -> crate::network::fgtw::fleet::DeviceSigner {
    crate::network::fgtw::fleet::signer_for(&fgtw::keys::Keypair::from_seed(device_secret))
}

/// Build a `depart_req`: the LEAVING device's sibling-to-sibling removal request (bilateral removal, the mirror of the add ceremony): the stamp `t`, the device's consent eggs over `fgtw::fleet::departreq_signing_bytes(hp, device, t)`, the intent (1 new owner, 2 desk, 0 none on the wire) and this request's salt (32 fresh random bytes naming it; a denied salt is refused for good), signed by the same device key. Every fleet device that hears it asks its person, Approve or Deny (owner, 2026-11-10: no words); Approve countersigns and publishes the consented Remove chain op.
pub fn build_depart_req_vsf(
    t_osc: i64,
    consent_sig: &[u8],
    _device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
    intent: u8,
    salt: &[u8; 32],
) -> Result<Vec<u8>, String> {
    let req = fgtw::protocol::DepartReq { t: t_osc, consent_sig: consent_sig.to_vec(), intent, salt: *salt };
    fgtw::protocol::depart_req(&req, &envelope_signer(device_secret), vsf::eagle_time_oscillations())
}

/// Parse + verify a `depart_req`. Returns (consent_t, consent_sig, sender device pubkey = the leaving device, intent, salt). Intent 0 = a pre-intent build's request, which approve treats as desk. A request without a salt (a build from before 2026-11-10, which carried approval words) does not parse.
pub fn parse_depart_req_vsf(vsf_bytes: &[u8]) -> Result<(i64, Vec<u8>, [u8; 32], u8, [u8; 32]), String> {
    let (r, sender) = fgtw::protocol::parse_depart_req(vsf_bytes)?;
    Ok((r.t, r.consent_sig, sender, r.intent, r.salt))
}

/// Build a `depart_deny`: this device's person said Deny to the departure request of `leaver` named by `salt` and stamped `consent_t`, in fleet `handle_proof`. Sent to every fleet device (the leaver among them); each clears the request and refuses that salt and that stamp from then on.
pub fn build_depart_deny_vsf(handle_proof: &[u8; 32], leaver: &[u8; 32], salt: &[u8; 32], consent_t: i64, device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    fgtw::protocol::depart_deny(handle_proof, leaver, salt, consent_t, &envelope_signer(device_secret), vsf::eagle_time_oscillations())
}

/// Parse + verify a `depart_deny`. Returns (fleet handle proof, leaving device, the request's salt, its consent stamp, the device that denied). The caller checks the denier is a current member of our fleet.
pub fn parse_depart_deny_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], [u8; 32], [u8; 32], i64, [u8; 32]), String> {
    frame_eggs_ok(vsf_bytes)?;
    fgtw::protocol::parse_depart_deny(vsf_bytes)
}

/// Build a `fleet_req` — "send me the membership chain of handle `hp`". The answerer gates on knowing the asking device (a friend's or a sibling's), the chain being public but a 10–50 KB answer being amplification bait.
pub fn build_fleet_req_vsf(handle_proof: &[u8; 32], _device_pubkey: &[u8; 32], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    fgtw::protocol::fleet_req(handle_proof, &envelope_signer(device_secret), vsf::eagle_time_oscillations())
}

/// Parse + verify a `fleet_req`. Returns (handle proof asked for, sender device pubkey).
pub fn parse_fleet_req_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], [u8; 32]), String> {
    frame_eggs_ok(vsf_bytes)?;
    fgtw::protocol::parse_fleet_req(vsf_bytes)
}

/// Build a `fanout_req`: our sibling's state does not open under our key, so we ask it for its fan-out of `hp` if it is newer than the revision we hold (fgtw::protocol::fanout_req).
pub fn build_fanout_req_vsf(handle_proof: &[u8; 32], held_revision: u64, device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    fgtw::protocol::fanout_req(handle_proof, held_revision, &envelope_signer(device_secret), vsf::eagle_time_oscillations())
}

/// Parse + verify a `fanout_req`. Returns (handle proof, the revision the asker holds, the asking device).
pub fn parse_fanout_req_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], u64, [u8; 32]), String> {
    frame_eggs_ok(vsf_bytes)?;
    fgtw::protocol::parse_fanout_req(vsf_bytes)
}

/// Build a `bind_select` — "the person picked you to join fleet `hp`", from this sponsor to the joining device `joiner`; it binds nothing (fgtw::protocol::bind_select).
pub fn build_bind_select_vsf(handle_proof: &[u8; 32], joiner: &[u8; 32], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    fgtw::protocol::bind_select(handle_proof, joiner, &envelope_signer(device_secret), vsf::eagle_time_oscillations())
}

/// Parse + verify a `bind_select`. Returns (the fleet's handle proof, the selected joiner, the selecting sponsor).
pub fn parse_bind_select_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], [u8; 32], [u8; 32]), String> {
    frame_eggs_ok(vsf_bytes)?;
    fgtw::protocol::parse_bind_select(vsf_bytes)
}

/// Build a `fleet_resp` — the membership chain of handle `hp` (`MembershipBlob::to_vsf_bytes`): the answer to a `fleet_req`, and the push a sponsor sends after extending the chain. The chain is self-verifying; the carrier earns no trust.
pub fn build_fleet_resp_vsf(handle_proof: &[u8; 32], chain: &[u8], _device_pubkey: &[u8; 32], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    fgtw::protocol::fleet_resp(handle_proof, chain, &envelope_signer(device_secret), vsf::eagle_time_oscillations())
}

/// Parse + verify a `fleet_resp`. Returns (handle proof, the chain's bytes, sender device pubkey). The chain itself is NOT verified here — `fleet::adopt_chain_bytes` parses and folds it.
// The one fleet frame read on its Ed25519 anchor alone: it carries the chain, which proves itself op by op, and it is how a device whose lattice key moved gets the new chain to a reader still holding the old one (fleet::frame_eggs would refuse it on the old chain's word).
pub fn parse_fleet_resp_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], Vec<u8>, [u8; 32]), String> {
    fgtw::protocol::parse_fleet_resp(vsf_bytes)
}

/// Build a `rotation_push` — our Photon's rotation (fgtw::binding::Rotation) for identity `hp`, handed to a contact device (ferros PHOTON.md "How contacts keep trusting the person"). The rotation verifies itself against the chain the contact pinned; the carrier earns no trust.
pub fn build_rotation_push_vsf(handle_proof: &[u8; 32], rotation: &[u8], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    fgtw::protocol::rotation_push(handle_proof, rotation, &envelope_signer(device_secret), vsf::eagle_time_oscillations())
}

/// Parse + verify a `rotation_push`. Returns (handle proof, the rotation's bytes, sender device pubkey). The rotation itself is NOT verified here: the UI checks it against the chain it holds for `hp`.
pub fn parse_rotation_push_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], Vec<u8>, [u8; 32]), String> {
    frame_eggs_ok(vsf_bytes)?;
    fgtw::protocol::parse_rotation_push(vsf_bytes)
}

/// Build a `bind_req` — the JOINING device's binding request handed straight to a sponsor device it heard on the LAN, signed by the request's own device. The sponsor verifies the request exactly as a registry row (`BindRequest::verify` + freshness) and screens it with the words as always.
pub fn build_bind_req_vsf(req: &crate::network::fgtw::fleet::BindRequest, handle_proof: &[u8; 32], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    fgtw::protocol::bind_req(req, handle_proof, &envelope_signer(device_secret), vsf::eagle_time_oscillations())
}

/// Parse + verify a `bind_req` envelope. Returns (handle proof, the request, sender device pubkey). The request's own signatures are checked by the receiver (`BindRequest::verify` needs the identity pubkey); the envelope signer must be the request's device.
pub fn parse_bind_req_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], crate::network::fgtw::fleet::BindRequest, [u8; 32]), String> {
    frame_eggs_ok(vsf_bytes)?;
    fgtw::protocol::parse_bind_req(vsf_bytes)
}

/// Build a `fanout_resp` — a fan-out blob (`fanout_to_bytes`) for fleet `hp`, handed by the device that sealed it to the newcomer it was grown for and to the siblings. The receiver opens it with its own ira; a header the recovered key does not reproduce is refused.
pub fn build_fanout_resp_vsf(handle_proof: &[u8; 32], blob: &[u8], _device_pubkey: &[u8; 32], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    fgtw::protocol::fanout_resp(handle_proof, blob, &envelope_signer(device_secret), vsf::eagle_time_oscillations())
}

/// Parse + verify a `fanout_resp`. Returns (handle proof, blob bytes, sender device pubkey).
pub fn parse_fanout_resp_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], Vec<u8>, [u8; 32]), String> {
    frame_eggs_ok(vsf_bytes)?;
    fgtw::protocol::parse_fanout_resp(vsf_bytes)
}

/// Build an `fstate_push` — our fleet's sealed shared state, handed to a sibling device directly (the slot on fgtw.org is only its backup).
pub fn build_fstate_push_vsf(handle_proof: &[u8; 32], sealed: &[u8], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    fgtw::protocol::fstate_push(handle_proof, sealed, &envelope_signer(device_secret), vsf::eagle_time_oscillations())
}

/// Parse + verify an `fstate_push`. Returns (handle proof, sealed state, sender device pubkey). The sender's membership and the seal are the receiver's to check.
pub fn parse_fstate_push_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], Vec<u8>, [u8; 32]), String> {
    frame_eggs_ok(vsf_bytes)?;
    fgtw::protocol::parse_fstate_push(vsf_bytes)
}

/// Build an `alias_list`: the alias's device list as its slot document, handed to a sibling (fgtw.org's slot is the mirror).
pub fn build_alias_list_vsf(handle_proof: &[u8; 32], doc: &[u8], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    fgtw::protocol::alias_list(handle_proof, doc, &envelope_signer(device_secret), vsf::eagle_time_oscillations())
}

/// Parse + verify an `alias_list`: (handle proof, the slot document, the sender). The document is checked against the chain by the receiver.
pub fn parse_alias_list_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], Vec<u8>, [u8; 32]), String> {
    frame_eggs_ok(vsf_bytes)?;
    fgtw::protocol::parse_alias_list(vsf_bytes)
}

/// Build a `space_push`: the identity space sealed under the fleet key, handed to a fleet sibling.
pub fn build_space_push_vsf(handle_proof: &[u8; 32], sealed: &fgtw::space::Sealed, device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    fgtw::protocol::space_push(handle_proof, sealed, &envelope_signer(device_secret), vsf::eagle_time_oscillations())
}

/// Parse + verify a `space_push`: (handle proof, the sealed space, the sender).
pub fn parse_space_push_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], fgtw::space::Sealed, [u8; 32]), String> {
    frame_eggs_ok(vsf_bytes)?;
    fgtw::protocol::parse_space_push(vsf_bytes)
}

/// Parse + verify a `space_want`, a fleet device asking for our copy of the space: (handle proof, the asker's own copy's digest, the asker).
pub fn parse_space_want_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], [u8; 32], [u8; 32]), String> {
    frame_eggs_ok(vsf_bytes)?;
    fgtw::protocol::parse_space_want(vsf_bytes)
}

/// Build a `chain_pull_miss` — the negative answer to a `chain_pull`: this sibling holds NO chains for the token. The requester re-keys only when EVERY live sibling has answered miss; a sibling that has the chains never sends this (it re-pushes instead).
pub fn build_chain_pull_miss_vsf(
    conversation_token: &[u8; 32],
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;
    let mut section = VsfSection::new("chain_pull_miss");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build chain_pull_miss VSF: {}", e))?;
    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `chain_pull_miss`. Returns (conversation token, sender device pubkey).
pub fn parse_chain_pull_miss_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("chain_pull_miss verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;
    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "chain_pull_miss" {
        return Err(format!(
            "Expected 'chain_pull_miss' section, got '{}'",
            section_name
        ));
    }
    let token = field_hash32(&section.fields, "tok", |v| matches!(v, VsfType::hg(_)))
        .ok_or("chain_pull_miss missing tok")?;
    Ok((token, sender_pubkey))
}

pub fn build_history_request_vsf(
    conversation_token: &[u8; 32],
    before_osc: i64,
    limit: u32,
    request_id: &[u8; 32],
    relay_copy: bool,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("hist_req");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    section.add_field("before", VsfType::e(vsf::types::EtType::e6(before_osc)));
    section.add_field("limit", VsfType::u(limit as usize, false));
    section.add_field("rid", VsfType::hb(request_id.to_vec()));
    // Whether the answer should ALSO ride the relay: only when this asker has no proof the direct path answers (its last ask here expired unanswered, or no direct path is trusted). Absent = an older asker, served the relay copy as before.
    section.add_field("relay", VsfType::u0(relay_copy));

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build hist_req VSF: {}", e))?;

    // Canonical scheme-1: sign_file computes the content hp + ge over the whole file.
    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `hist_req` frame. Returns (payload, sender_pubkey). The caller authorizes the sender against the conversation's contact (known device + mutual) — signature validity alone is NOT authorization.
pub fn parse_history_request_vsf(
    vsf_bytes: &[u8],
) -> Result<(HistoryRequestPayload, [u8; 32]), String> {
    // Verified read: is_original (content hp) + Ed25519 signature, un-skippable and in order.
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("hist_req verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;

    let sent_osc = header_creation_oscillations(&header);

    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "hist_req" {
        return Err(format!(
            "Expected 'hist_req' section, got '{}'",
            section_name
        ));
    }
    let fields = &section.fields;

    let conversation_token = field_hash32(fields, "tok", |v| matches!(v, VsfType::hg(_)))
        .ok_or("hist_req missing tok")?;
    let before_osc = fields
        .iter()
        .find(|f| f.name == "before")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::e(vsf::types::EtType::e6(osc)) => Some(*osc),
            _ => None,
        })
        .ok_or("hist_req missing before")?;
    let limit = fields
        .iter()
        .find(|f| f.name == "limit")
        .and_then(|f| f.values.first())
        .and_then(|v| v.as_u64().and_then(|n| u32::try_from(n).ok()))
        .ok_or("hist_req missing limit")?;
    let request_id = field_hash32(fields, "rid", |v| matches!(v, VsfType::hb(_)))
        .ok_or("hist_req missing rid")?;
    let relay_copy = fields
        .iter()
        .find(|f| f.name == "relay")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::u0(b) => Some(*b),
            _ => None,
        });

    Ok((
        HistoryRequestPayload {
            conversation_token,
            before_osc,
            limit,
            request_id,
            sent_osc,
            relay_copy,
        },
        sender_pubkey,
    ))
}

/// Build a signed `hist_page` frame carrying the sealed page blob (typically 3–8KB; PT shards larger). `epoch_k` distinguishes the two seal families: `None` = friend-route page (sealed under the friendship history key, no epoch concept); `Some(k)` = fleet-route page sealed under the EPOCH hist_page key (`fleet_epoch_seal_key(epoch_k, b"hist_page")` — the B-arc re-seal), with `k` on the frame so the receiver picks the right epoch (it accepts its k and k−1 across a checkpoint crossing).
pub fn build_history_page_vsf(
    conversation_token: &[u8; 32],
    request_id: &[u8; 32],
    epoch_k: Option<u64>,
    sealer_key_fp: Option<u64>,
    sealed_blob: Vec<u8>,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("hist_page");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    section.add_field("rid", VsfType::hb(request_id.to_vec()));
    if let Some(k) = epoch_k {
        section.add_field("ek", VsfType::u(k as usize, false));
    }
    // SEALER KEY FINGERPRINT (2026-08-26, the era-divergence diagnosis field): 4 bytes of blake3(sealing key) so an open failure can say "theirs key#X vs ours key#Y" instead of an unattributed decrypt error — the 2026-08-21 wedge burned a field round for lack of exactly this. Reveals nothing about the key; optional, unknown-field-skipped by old parsers.
    if let Some(fp) = sealer_key_fp {
        section.add_field("skf", VsfType::u(fp as usize, false));
    }
    let blob_len = sealed_blob.len();
    section.add_field(
        "data",
        VsfType::t_u3(vsf::Tensor::new(vec![blob_len], sealed_blob)),
    );

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build hist_page VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `hist_page` frame. Returns ((conversation_token, request_id, epoch_k, sealed_blob), sender_pubkey). The blob is opaque here; the requester opens it with the friendship history key (`ek` absent) or the epoch hist_page key (`ek` present — fleet route). A SIBLING page without `ek` is a pre-epoch build's — the receive arm drops it loudly, no tolerant branch.
pub fn parse_history_page_vsf(
    vsf_bytes: &[u8],
) -> Result<(([u8; 32], [u8; 32], Option<u64>, Option<u64>, Vec<u8>), [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("hist_page verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;

    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "hist_page" {
        return Err(format!(
            "Expected 'hist_page' section, got '{}'",
            section_name
        ));
    }
    let fields = &section.fields;

    let conversation_token = field_hash32(fields, "tok", |v| matches!(v, VsfType::hg(_)))
        .ok_or("hist_page missing tok")?;
    let request_id = field_hash32(fields, "rid", |v| matches!(v, VsfType::hb(_)))
        .ok_or("hist_page missing rid")?;
    let epoch_k = field_u64(fields, "ek");
    let sealer_key_fp = field_u64(fields, "skf");
    let sealed = fields
        .iter()
        .find(|f| f.name == "data")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::t_u3(tensor) => Some(tensor.data.clone()),
            _ => None,
        })
        .ok_or("hist_page missing data")?;

    Ok((
        (conversation_token, request_id, epoch_k, sealer_key_fp, sealed),
        sender_pubkey,
    ))
}

/// Build a `chain_sync` frame — fleet chain-state replication ("if another device is ahead, I just catch up"). `sealed_chains` = the friendship's canonical chains VSF bytes (storage::friendship::chains_to_vsf_bytes) AEAD-sealed under the EPOCH chain_sync key (`fleet_epoch_seal_key(epoch_k, b"chain_sync")` — the B3 re-seal, 2026-08-12); `epoch_k` rides beside the blob so the receiver picks the right epoch (it accepts k and k−1 across a checkpoint crossing). The outer frame is device-signed like every sibling frame. Receiver: open, decode, adopt iff the embedded mutated_osc is NEWER than the local copy's.
/// To an ALIAS sibling (a Photon of ours outside the fleet, 2026-11-18) the blob seals instead under the key from the pair secret our sibling ceremony made with it (photon_app/alias.rs `alias_frame_key`, purpose b"chain_sync"), and `epoch_k` is 0: it opens by the pair, never by an epoch.
pub fn build_chain_sync_vsf(
    conversation_token: &[u8; 32],
    epoch_k: u64,
    sealed_chains: Vec<u8>,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("chain_sync");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    section.add_field("ek", VsfType::u(epoch_k as usize, false));
    let blob_len = sealed_chains.len();
    section.add_field(
        "data",
        VsfType::t_u3(vsf::Tensor::new(vec![blob_len], sealed_chains)),
    );

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build chain_sync VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `chain_sync` frame. Returns ((conversation_token, epoch_k, sealed_chains), sender_pubkey). The blob is opaque here; the receiver opens it with the epoch's chain_sync key (AEAD failure = drop). A frame without `ek` is a pre-epoch build's — the flag-day rejects it here, loudly, no tolerant branch.
pub fn parse_chain_sync_vsf(
    vsf_bytes: &[u8],
) -> Result<(([u8; 32], u64, Vec<u8>), [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("chain_sync verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;

    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "chain_sync" {
        return Err(format!(
            "Expected 'chain_sync' section, got '{}'",
            section_name
        ));
    }
    let fields = &section.fields;

    let conversation_token = field_hash32(fields, "tok", |v| matches!(v, VsfType::hg(_)))
        .ok_or("chain_sync missing tok")?;
    let epoch_k = field_u64(fields, "ek").ok_or("chain_sync missing ek (pre-epoch build)")?;
    let sealed = fields
        .iter()
        .find(|f| f.name == "data")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::t_u3(tensor) => Some(tensor.data.clone()),
            _ => None,
        })
        .ok_or("chain_sync missing data")?;

    Ok(((conversation_token, epoch_k, sealed), sender_pubkey))
}

/// Read a plain unsigned-integer field. MUST go thru `as_u64`, never a `VsfType::u(..)` match: the builder's auto-sized `u(n, false)` DECODES as the smallest concrete width (`u3`/`u4`/…), so a variant match never fires on a parsed frame — the exact-variant version of this helper silently rejected every wire `ek` (caught by the hist_page round-trip test, 2026-08-16).
fn field_u64(fields: &[vsf::file_format::VsfField], name: &str) -> Option<u64> {
    fields
        .iter()
        .find(|f| f.name == name)
        .and_then(|f| f.values.first())
        .and_then(|v| v.as_u64())
}

/// Build a `ckpt_root` frame — the checkpoint minter handing siblings the SECRET settled root for epoch `k`. `sealed_root` = the 32-byte root kete-sealed under `fleet_epoch_seal_key(epoch_{k-1}, b"ckpt_root")`: openable exactly by siblings current at the prior epoch, who then verify it against the chain op's public commitment and derive epoch_k themselves. Fleet-scoped (no conversation token); device-signed like every sibling frame.
pub fn build_ckpt_root_vsf(
    k: u64,
    fanout_epoch: u64,
    sealed_root: Vec<u8>,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("ckpt_root");
    section.add_field("ek", VsfType::u(k as usize, false));
    section.add_field("fe", VsfType::u(fanout_epoch as usize, false));
    let blob_len = sealed_root.len();
    section.add_field(
        "data",
        VsfType::t_u3(vsf::Tensor::new(vec![blob_len], sealed_root)),
    );

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build ckpt_root VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `ckpt_root` frame. Returns ((k, fanout_epoch, sealed_root), sender_pubkey).
pub fn parse_ckpt_root_vsf(vsf_bytes: &[u8]) -> Result<((u64, u64, Vec<u8>), [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("ckpt_root verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;
    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "ckpt_root" {
        return Err(format!(
            "Expected 'ckpt_root' section, got '{}'",
            section_name
        ));
    }
    let fields = &section.fields;
    let k = field_u64(fields, "ek").ok_or("ckpt_root missing ek")?;
    let fanout_epoch = field_u64(fields, "fe").ok_or("ckpt_root missing fe")?;
    let sealed = fields
        .iter()
        .find(|f| f.name == "data")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::t_u3(tensor) => Some(tensor.data.clone()),
            _ => None,
        })
        .ok_or("ckpt_root missing data")?;
    Ok(((k, fanout_epoch, sealed), sender_pubkey))
}

/// Build a `focus` frame — the fleet-wide active-clearer claim (notification design 2026-07-23): "MY screen shows conversation `tok` as of `osc`" (`act=1`) or the retraction of that claim (`act=0`). Fleet-scoped sibling frame, device-signed like the ckpt family; newest `osc` wins at every sibling, so a new device's claim displaces the old holder without coordination. The token is already relay-visible on chat/hist frames, so the claim adds only coarse viewed-now timing to the existing metadata surface.
pub fn build_focus_vsf(
    conversation_token: &[u8; 32],
    osc: i64,
    active: bool,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("focus");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    section.add_field("osc", VsfType::e(vsf::types::EtType::e6(osc)));
    section.add_field("act", VsfType::u(active as usize, false));

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build focus VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `focus` frame. Returns ((conversation_token, osc, active), sender_pubkey).
pub fn parse_focus_vsf(vsf_bytes: &[u8]) -> Result<(([u8; 32], i64, bool), [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("focus verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;
    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "focus" {
        return Err(format!("Expected 'focus' section, got '{}'", section_name));
    }
    let fields = &section.fields;
    let conversation_token = field_hash32(fields, "tok", |v| matches!(v, VsfType::hg(_)))
        .ok_or("focus missing tok")?;
    let osc = fields
        .iter()
        .find(|f| f.name == "osc")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::e(vsf::types::EtType::e6(t)) => Some(*t),
            _ => None,
        })
        .ok_or("focus missing osc")?;
    let active = field_u64(fields, "act").ok_or("focus missing act")? != 0;
    Ok(((conversation_token, osc, active), sender_pubkey))
}

/// Build an `attn` frame — the fleet ATTENTION-HOLDER announcement (2026-08-18): "the human's newest input is HERE as of `osc`". Broadcast only on the transition edge (a device that isn't the holder receives qualifying input), so frames flow only when the human physically moves between devices — zero frames while typing on the holder. Newest osc wins at every sibling (Lamport-bumped at the sender, so local input supersedes regardless of clock skew); both ding-suppression gates require holding attention.
pub fn build_attention_vsf(
    osc: i64,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("attn");
    section.add_field("osc", VsfType::e(vsf::types::EtType::e6(osc)));

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build attn VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify an `attn` frame. Returns (osc, sender_pubkey) — the holder is the signer.
pub fn parse_attention_vsf(vsf_bytes: &[u8]) -> Result<(i64, [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("attn verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;
    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "attn" {
        return Err(format!("Expected 'attn' section, got '{}'", section_name));
    }
    let osc = section
        .fields
        .iter()
        .find(|f| f.name == "osc")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::e(vsf::types::EtType::e6(t)) => Some(*t),
            _ => None,
        })
        .ok_or("attn missing osc")?;
    Ok((osc, sender_pubkey))
}

/// Build a `ckpt_req` frame — "my epoch spine ends at `have_k`; serve me forward". Fired on any epoch-sealed frame we can't open because its k is ahead of ours. A sibling ahead answers with `ckpt_state`.
pub fn build_ckpt_req_vsf(
    have_k: u64,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("ckpt_req");
    section.add_field("ek", VsfType::u(have_k as usize, false));

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build ckpt_req VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `ckpt_req` frame. Returns (have_k, sender_pubkey).
pub fn parse_ckpt_req_vsf(vsf_bytes: &[u8]) -> Result<(u64, [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("ckpt_req verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;
    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "ckpt_req" {
        return Err(format!(
            "Expected 'ckpt_req' section, got '{}'",
            section_name
        ));
    }
    let k = field_u64(&section.fields, "ek").ok_or("ckpt_req missing ek")?;
    Ok((k, sender_pubkey))
}

/// Build a `ckpt_state` frame — the whole current epoch state `(k ‖ epoch_k ‖ prev_epoch)` kete-sealed under the FLEET key, served sibling-to-sibling so a lagging or freshly-recovered device jumps straight to the head without replaying roots. The fleet-key seal is the same trust boundary the custody slot already grants; this frame is the fgtw-independent path for it.
pub fn build_ckpt_state_vsf(
    k: u64,
    sealed_state: Vec<u8>,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("ckpt_state");
    section.add_field("ek", VsfType::u(k as usize, false));
    let blob_len = sealed_state.len();
    section.add_field(
        "data",
        VsfType::t_u3(vsf::Tensor::new(vec![blob_len], sealed_state)),
    );

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build ckpt_state VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `ckpt_state` frame. Returns ((k, sealed_state), sender_pubkey).
pub fn parse_ckpt_state_vsf(vsf_bytes: &[u8]) -> Result<((u64, Vec<u8>), [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("ckpt_state verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;
    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "ckpt_state" {
        return Err(format!(
            "Expected 'ckpt_state' section, got '{}'",
            section_name
        ));
    }
    let fields = &section.fields;
    let k = field_u64(fields, "ek").ok_or("ckpt_state missing ek")?;
    let sealed = fields
        .iter()
        .find(|f| f.name == "data")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::t_u3(tensor) => Some(tensor.data.clone()),
            _ => None,
        })
        .ok_or("ckpt_state missing data")?;
    Ok(((k, sealed), sender_pubkey))
}

/// Build a `chain_reset` frame — the sibling fork repair (plans/fleet-plane phase 0). `sealed_nonce` is the 32-byte reset nonce AEAD-sealed under the FLEET key (kete::encrypt_bytes), so only a fleet member can mint or read one; the outer frame is device-signed like every sibling frame. Receiver semantics live in the app: rebuild the sibling 1:1 chains deterministically from the nonce, echo the same frame once, re-probe.
/// Build an `attach_blob` frame — a file attachment's sealed bytes travelling peer-to-peer over PT (friend transfers seal under the friendship history key, sibling transfers under the fleet key; the receiver picks by who signed). `content_hash` = blake3 of the PLAINTEXT file, the attachment row's identity; the receiver verifies it after opening the seal. No cloud at rest — PT's own TCP/relay ladder is the only fallback.
pub fn build_attach_blob_vsf(
    conversation_token: &[u8; 32],
    content_hash: &[u8; 32],
    sealed_blob: Vec<u8>,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("attach_blob");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    section.add_field("hash", VsfType::hb(content_hash.to_vec()));
    let blob_len = sealed_blob.len();
    section.add_field(
        "data",
        VsfType::t_u3(vsf::Tensor::new(vec![blob_len], sealed_blob)),
    );

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build attach_blob VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify an `attach_blob` frame. Returns ((conversation_token, content_hash, sealed_blob), sender_pubkey). The caller authorizes the sender against the conversation's contact — signature validity alone is NOT authorization.
pub fn parse_attach_blob_vsf(
    vsf_bytes: &[u8],
) -> Result<(([u8; 32], [u8; 32], Vec<u8>), [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("attach_blob verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;

    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "attach_blob" {
        return Err(format!(
            "Expected 'attach_blob' section, got '{}'",
            section_name
        ));
    }
    let fields = &section.fields;

    let conversation_token = field_hash32(fields, "tok", |v| matches!(v, VsfType::hg(_)))
        .ok_or("attach_blob missing tok")?;
    let content_hash = field_hash32(fields, "hash", |v| matches!(v, VsfType::hb(_)))
        .ok_or("attach_blob missing hash")?;
    let sealed = fields
        .iter()
        .find(|f| f.name == "data")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::t_u3(tensor) => Some(tensor.data.clone()),
            _ => None,
        })
        .ok_or("attach_blob missing data")?;

    Ok(((conversation_token, content_hash, sealed), sender_pubkey))
}

/// Build an `attach_manifest` frame (typed attachments Phase 1): the chunked blob's table of contents, sealed under the same relationship key as a blob. Sent ahead of the chunks, and served to a resuming fetcher that lacks it.
pub fn build_attach_manifest_vsf(
    conversation_token: &[u8; 32],
    content_hash: &[u8; 32],
    sealed_manifest: Vec<u8>,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    build_attach_data_frame("attach_manifest", conversation_token, content_hash, None, sealed_manifest, device_pubkey, device_secret)
}

/// Build an `attach_chunk` frame: one sealed chunk of a chunked blob, named by the whole-file hash and its index (the manifest names the chunk's own hash the receiver verifies against).
pub fn build_attach_chunk_vsf(
    conversation_token: &[u8; 32],
    content_hash: &[u8; 32],
    index: u32,
    sealed_chunk: Vec<u8>,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    build_attach_data_frame("attach_chunk", conversation_token, content_hash, Some(index), sealed_chunk, device_pubkey, device_secret)
}

fn build_attach_data_frame(
    name: &str,
    conversation_token: &[u8; 32],
    content_hash: &[u8; 32],
    index: Option<u32>,
    sealed: Vec<u8>,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;
    let mut section = VsfSection::new(name);
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    section.add_field("hash", VsfType::hb(content_hash.to_vec()));
    if let Some(i) = index {
        section.add_field("idx", VsfType::u(i as usize, false));
    }
    let len = sealed.len();
    section.add_field("data", VsfType::t_u3(vsf::Tensor::new(vec![len], sealed)));
    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build {name} VSF: {}", e))?;
    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

fn parse_attach_data_frame(
    name: &str,
    vsf_bytes: &[u8],
) -> Result<(([u8; 32], [u8; 32], Option<u32>, Vec<u8>), [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("{name} verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;
    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != name {
        return Err(format!("Expected '{name}' section, got '{}'", section_name));
    }
    let fields = &section.fields;
    let conversation_token = field_hash32(fields, "tok", |v| matches!(v, VsfType::hg(_))).ok_or(format!("{name} missing tok"))?;
    let content_hash = field_hash32(fields, "hash", |v| matches!(v, VsfType::hb(_))).ok_or(format!("{name} missing hash"))?;
    let index = field_u64(fields, "idx").map(|i| i as u32);
    let sealed = fields
        .iter()
        .find(|f| f.name == "data")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::t_u3(tensor) => Some(tensor.data.clone()),
            _ => None,
        })
        .ok_or(format!("{name} missing data"))?;
    Ok(((conversation_token, content_hash, index, sealed), sender_pubkey))
}

/// Parse + verify an `attach_manifest` frame → ((tok, hash, sealed_manifest), sender).
pub fn parse_attach_manifest_vsf(vsf_bytes: &[u8]) -> Result<(([u8; 32], [u8; 32], Vec<u8>), [u8; 32]), String> {
    let ((tok, hash, _, sealed), sender) = parse_attach_data_frame("attach_manifest", vsf_bytes)?;
    Ok(((tok, hash, sealed), sender))
}

/// Parse + verify an `attach_chunk` frame → ((tok, hash, index, sealed_chunk), sender).
pub fn parse_attach_chunk_vsf(vsf_bytes: &[u8]) -> Result<(([u8; 32], [u8; 32], u32, Vec<u8>), [u8; 32]), String> {
    let ((tok, hash, idx, sealed), sender) = parse_attach_data_frame("attach_chunk", vsf_bytes)?;
    let idx = idx.ok_or("attach_chunk missing idx")?;
    Ok(((tok, hash, idx, sealed), sender))
}

/// One `pigeon_chunk` frame, parsed: the transfer it belongs to, the slot, the sealed slot bytes, and the SELF-DESCRIPTION (2026-10-07) — the whole file's size and its name sealed under the same wire key — so the FIRST chunk to arrive can open the receiver's spool and arrival order stops mattering. `size` / `sealed_name` are None on a frame from a build before that (the receiver then needs the announcement row first).
pub struct PigeonChunkFrame {
    pub tok: [u8; 32],
    pub hash: [u8; 32],
    pub index: u32,
    pub sealed: Vec<u8>,
    pub size: Option<u64>,
    pub sealed_name: Option<Vec<u8>>,
}

/// Build a `pigeon_chunk` frame: one sealed chunk of a BRIDGE PIGEON (docs/PT.md "Pigeons, v2"). The SEPARATE section name keeps it off the attachment vault-install router. Every frame self-describes (`sz` = the whole file's plaintext size, `snm` = its name sealed under the wire key — never the name in clear), so a chunk that overtakes its announcement opens the spool instead of being dropped (field 2026-10-07: three of four chunks of a LAN drop beat the announcement and were lost).
pub fn build_pigeon_chunk_vsf(
    conversation_token: &[u8; 32],
    content_hash: &[u8; 32],
    index: u32,
    sealed_chunk: Vec<u8>,
    size: u64,
    sealed_name: Option<&[u8]>,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;
    let mut section = VsfSection::new("pigeon_chunk");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    section.add_field("hash", VsfType::hb(content_hash.to_vec()));
    section.add_field("idx", VsfType::u(index as usize, false));
    let len = sealed_chunk.len();
    section.add_field("data", VsfType::t_u3(vsf::Tensor::new(vec![len], sealed_chunk)));
    section.add_field("sz", VsfType::u(size as usize, false));
    if let Some(n) = sealed_name {
        section.add_field("snm", VsfType::hR(n.to_vec()));
    }
    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build pigeon_chunk VSF: {}", e))?;
    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `pigeon_chunk` frame → (frame, sender).
pub fn parse_pigeon_chunk_vsf(vsf_bytes: &[u8]) -> Result<(PigeonChunkFrame, [u8; 32]), String> {
    let ((tok, hash, idx, sealed), sender) = parse_attach_data_frame("pigeon_chunk", vsf_bytes)?;
    let index = idx.ok_or("pigeon_chunk missing idx")?;
    // The self-description rides beside the shared fields; re-read the section for it (the frame verified above).
    let (header, header_end) = read_frame(vsf_bytes).map_err(|e| format!("pigeon_chunk verification failed: {}", e))?;
    let (section, _) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    let size = field_u64(&section.fields, "sz");
    let sealed_name = section.fields.iter().find(|f| f.name == "snm").and_then(|f| f.values.first()).and_then(|v| match v {
        VsfType::hR(b) | VsfType::hb(b) => Some(b.clone()),
        _ => None,
    });
    Ok((PigeonChunkFrame { tok, hash, index, sealed, size, sealed_name }, sender))
}

/// Build a `pigeon_want` frame — the bridge host's REPAIR ASK (2026-10-07): the slots of this pigeon its spool still lacks, read off the zero-scan at the moment of asking and never stored anywhere (Nick: "no bitmap is needed since we store it encrypted" — the spool's sealed bytes ARE the receipt record). One `want` value per missing slot index; the sender seals and sends exactly those.
pub fn build_pigeon_want_vsf(
    conversation_token: &[u8; 32],
    content_hash: &[u8; 32],
    want: &[u32],
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;
    let mut section = VsfSection::new("pigeon_want");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    section.add_field("hash", VsfType::hb(content_hash.to_vec()));
    section.add_field_multi("want", want.iter().map(|i| VsfType::u(*i as usize, false)).collect());
    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build pigeon_want VSF: {}", e))?;
    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `pigeon_want` frame → ((tok, hash, missing slot indices), sender).
pub fn parse_pigeon_want_vsf(vsf_bytes: &[u8]) -> Result<(([u8; 32], [u8; 32], Vec<u32>), [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes).map_err(|e| format!("pigeon_want verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;
    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "pigeon_want" {
        return Err(format!("Expected 'pigeon_want' section, got '{}'", section_name));
    }
    let fields = &section.fields;
    let tok = field_hash32(fields, "tok", |v| matches!(v, VsfType::hg(_))).ok_or("pigeon_want missing tok")?;
    let hash = field_hash32(fields, "hash", |v| matches!(v, VsfType::hb(_))).ok_or("pigeon_want missing hash")?;
    let want: Vec<u32> = fields
        .iter()
        .filter(|f| f.name == "want")
        .flat_map(|f| f.values.iter())
        .filter_map(|v| v.as_u64())
        .filter_map(|n| u32::try_from(n).ok())
        .collect();
    Ok(((tok, hash, want), sender_pubkey))
}

/// Build a `fleet_bridge` frame: one document of the fleet's bridge (fgtw BRIDGE.md: a hello, a welcome, a request, an answer, a piece of a blob, a refusal) carried between two devices of one fleet.
/// The envelope is this carrier's own: its signature tells the receiver which device sent the document on every path (direct, a PT transfer, the relay), which the bridge's unsigned documents do not say for themselves.
/// It proves nothing the session does not prove again: the hello and the welcome carry their own eggs, and a request or an answer is 256 bits only the session's keys can make.
pub fn build_fleet_bridge_vsf(doc: &[u8], device_pubkey: &[u8; 32], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;
    let mut section = VsfSection::new("fleet_bridge");
    section.add_field("doc", VsfType::v(b'r', doc.to_vec()));
    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build fleet_bridge VSF: {}", e))?;
    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `fleet_bridge` frame → (the carried document, sender).
pub fn parse_fleet_bridge_vsf(vsf_bytes: &[u8]) -> Result<(Vec<u8>, [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes).map_err(|e| format!("fleet_bridge verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;
    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "fleet_bridge" {
        return Err(format!("Expected 'fleet_bridge' section, got '{}'", section_name));
    }
    let doc = section.fields.iter().find(|f| f.name == "doc").and_then(|f| f.values.first()).and_then(|v| match v {
        VsfType::v(b'r', b) => Some(b.clone()),
        _ => None,
    });
    Ok((doc.ok_or("fleet_bridge missing doc")?, sender_pubkey))
}

/// Build an `attach_req` frame — "send me the blob for this attachment row". Fired on tapping a pill whose blob hasn't arrived (offline race, or a fleet sibling that only holds the row). Any device holding the blob answers with an `attach_blob`.
pub fn build_attach_req_vsf(
    conversation_token: &[u8; 32],
    content_hash: &[u8; 32],
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    build_attach_req_want_vsf(conversation_token, content_hash, None, device_pubkey, device_secret)
}

/// An `attach_req` with an optional WANT bitmap (typed attachments Phase 1): bit i set = chunk i still wanted. Present = the requester holds the manifest and resumes; absent = send everything (manifest + chunks, or the whole small blob).
pub fn build_attach_req_want_vsf(
    conversation_token: &[u8; 32],
    content_hash: &[u8; 32],
    want: Option<&[u8]>,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("attach_req");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    section.add_field("hash", VsfType::hb(content_hash.to_vec()));
    if let Some(w) = want {
        section.add_field("want", VsfType::hR(w.to_vec()));
    }

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build attach_req VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify an `attach_req` frame. Returns ((conversation_token, content_hash, want bitmap), sender_pubkey). Same caller-side authorization rule as attach_blob.
pub fn parse_attach_req_vsf(vsf_bytes: &[u8]) -> Result<(([u8; 32], [u8; 32], Option<Vec<u8>>), [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("attach_req verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;

    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "attach_req" {
        return Err(format!(
            "Expected 'attach_req' section, got '{}'",
            section_name
        ));
    }
    let fields = &section.fields;

    let conversation_token = field_hash32(fields, "tok", |v| matches!(v, VsfType::hg(_)))
        .ok_or("attach_req missing tok")?;
    let content_hash = field_hash32(fields, "hash", |v| matches!(v, VsfType::hb(_)))
        .ok_or("attach_req missing hash")?;
    let want = fields.iter().find(|f| f.name == "want").and_then(|f| f.values.first()).and_then(|v| match v {
        VsfType::hR(b) => Some(b.clone()),
        _ => None,
    });

    Ok(((conversation_token, content_hash, want), sender_pubkey))
}

/// Build a `grp_relay` frame: a GROUP member hands another member's ORIGINAL chat frame (`inner`, byte for byte, signed by its author's device) to a member device that has not received it, while its author's own devices are away.
/// The wrapper is signed by the relaying device; the receiver verifies both, and a relayed frame never counts as presence for its author (it did not come from them).
pub fn build_grp_relay_vsf(conversation_token: &[u8; 32], inner: &[u8], device_pubkey: &[u8; 32], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("grp_relay");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    section.add_field("inner", VsfType::hR(inner.to_vec()));

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build grp_relay VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `grp_relay` frame. Returns ((conversation_token, inner frame bytes), relaying device pubkey). The inner frame is verified separately, as the chat frame it is.
pub fn parse_grp_relay_vsf(vsf_bytes: &[u8]) -> Result<(([u8; 32], Vec<u8>), [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes).map_err(|e| format!("grp_relay verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;
    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "grp_relay" {
        return Err(format!("Expected 'grp_relay' section, got '{}'", section_name));
    }
    let fields = &section.fields;
    let conversation_token = field_hash32(fields, "tok", |v| matches!(v, VsfType::hg(_))).ok_or("grp_relay missing tok")?;
    let inner = fields
        .iter()
        .find(|f| f.name == "inner")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::hR(b) => Some(b.clone()),
            _ => None,
        })
        .ok_or("grp_relay missing inner")?;
    Ok(((conversation_token, inner), sender_pubkey))
}

/// Build an `attach_have` frame — the receiver's confirmation that an attachment blob arrived, verified, and stored. Flips the sender's pill from "sending" to delivered; purely informational (no retransmit machinery keys off it — PT owns reliability).
pub fn build_attach_have_vsf(
    conversation_token: &[u8; 32],
    content_hash: &[u8; 32],
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("attach_have");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    section.add_field("hash", VsfType::hb(content_hash.to_vec()));

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build attach_have VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Build an `attach_none` frame — a server's answer to an `attach_req` for a blob it does not hold (Nick 2026-10-21: "I don't like timers"): every ask gets an answer, so the asker moves on at this edge instead of waiting out a silence.
pub fn build_attach_none_vsf(
    conversation_token: &[u8; 32],
    content_hash: &[u8; 32],
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("attach_none");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    section.add_field("hash", VsfType::hb(content_hash.to_vec()));

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build attach_none VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify an `attach_none` frame. Returns ((conversation_token, content_hash), sender_pubkey).
pub fn parse_attach_none_vsf(vsf_bytes: &[u8]) -> Result<(([u8; 32], [u8; 32]), [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("attach_none verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;

    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "attach_none" {
        return Err(format!("Expected 'attach_none' section, got '{}'", section_name));
    }
    let fields = &section.fields;
    let conversation_token = field_hash32(fields, "tok", |v| matches!(v, VsfType::hg(_)))
        .ok_or("attach_none missing tok")?;
    let content_hash = field_hash32(fields, "hash", |v| matches!(v, VsfType::hb(_)))
        .ok_or("attach_none missing hash")?;
    Ok(((conversation_token, content_hash), sender_pubkey))
}

/// Parse + verify an `attach_have` frame. Returns ((conversation_token, content_hash), sender_pubkey).
pub fn parse_attach_have_vsf(vsf_bytes: &[u8]) -> Result<(([u8; 32], [u8; 32]), [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("attach_have verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;

    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "attach_have" {
        return Err(format!(
            "Expected 'attach_have' section, got '{}'",
            section_name
        ));
    }
    let fields = &section.fields;

    let conversation_token = field_hash32(fields, "tok", |v| matches!(v, VsfType::hg(_)))
        .ok_or("attach_have missing tok")?;
    let content_hash = field_hash32(fields, "hash", |v| matches!(v, VsfType::hb(_)))
        .ok_or("attach_have missing hash")?;

    Ok(((conversation_token, content_hash), sender_pubkey))
}

/// The three have-set frames (device-removal safety, 2026-10-17): the LEAVING device's `holdings_ask` (the content hashes it holds), a sibling's `holdings_missing` (the subset of an ask or pull it does NOT hold), and the leaver's `holdings_pull` (the at-risk hashes it asks ONE sibling to fetch from it now).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldingsKind {
    Ask,
    Missing,
    Pull,
}

impl HoldingsKind {
    fn section(self) -> &'static str {
        match self {
            HoldingsKind::Ask => "holdings_ask",
            HoldingsKind::Missing => "holdings_missing",
            HoldingsKind::Pull => "holdings_pull",
        }
    }
}

/// Build a holdings frame of `kind`. Every kind carries a hash list kete-sealed under the fleet key (only a member can read what the fleet holds) and `n`, which pairs an answer with the ask or pull it answers; the frame is device-signed like every sibling frame.
pub fn build_holdings_vsf(
    kind: HoldingsKind,
    nonce: &[u8; 32],
    sealed_hashes: Vec<u8>,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new(kind.section());
    section.add_field("n", VsfType::hR(nonce.to_vec()));
    let blob_len = sealed_hashes.len();
    section.add_field("data", VsfType::t_u3(vsf::Tensor::new(vec![blob_len], sealed_hashes)));

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build holdings VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a holdings frame. Returns ((kind, nonce, sealed_hashes), sender_pubkey).
pub fn parse_holdings_vsf(vsf_bytes: &[u8]) -> Result<((HoldingsKind, [u8; 32], Vec<u8>), [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("holdings verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;
    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    let kind = match section_name.as_str() {
        "holdings_ask" => HoldingsKind::Ask,
        "holdings_missing" => HoldingsKind::Missing,
        "holdings_pull" => HoldingsKind::Pull,
        other => return Err(format!("Expected a holdings section, got '{}'", other)),
    };
    let fields = &section.fields;
    let nonce = fields
        .iter()
        .find(|f| f.name == "n")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::hR(b) => <[u8; 32]>::try_from(b.as_slice()).ok(),
            _ => None,
        })
        .ok_or("holdings missing n")?;
    let sealed = fields
        .iter()
        .find(|f| f.name == "data")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::t_u3(tensor) => Some(tensor.data.clone()),
            _ => None,
        })
        .ok_or("holdings missing data")?;
    Ok(((kind, nonce, sealed), sender_pubkey))
}

/// Build a `pigeon_ack` frame — the host's running word on a bridge pigeon: `got` chunks of `of` are in its spool. Fired on the landing edge of a chunk (thinned to at most sixty-four per pigeon plus the last), it is what draws the progress bar on the sender's row; purely informational, PT already carries the bytes.
pub fn build_pigeon_ack_vsf(
    conversation_token: &[u8; 32],
    content_hash: &[u8; 32],
    got: u32,
    of: u32,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("pigeon_ack");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    section.add_field("hash", VsfType::hb(content_hash.to_vec()));
    section.add_field("got", VsfType::u(got as usize, false));
    section.add_field("of", VsfType::u(of as usize, false));

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build pigeon_ack VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `pigeon_ack` frame → ((tok, hash, got, of), sender).
pub fn parse_pigeon_ack_vsf(vsf_bytes: &[u8]) -> Result<(([u8; 32], [u8; 32], u32, u32), [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("pigeon_ack verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;

    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "pigeon_ack" {
        return Err(format!("Expected 'pigeon_ack' section, got '{}'", section_name));
    }
    let fields = &section.fields;

    let conversation_token = field_hash32(fields, "tok", |v| matches!(v, VsfType::hg(_))).ok_or("pigeon_ack missing tok")?;
    let content_hash = field_hash32(fields, "hash", |v| matches!(v, VsfType::hb(_))).ok_or("pigeon_ack missing hash")?;
    let got = field_u64(fields, "got").and_then(|n| u32::try_from(n).ok()).ok_or("pigeon_ack missing got")?;
    let of = field_u64(fields, "of").and_then(|n| u32::try_from(n).ok()).ok_or("pigeon_ack missing of")?;

    Ok(((conversation_token, content_hash, got, of), sender_pubkey))
}

/// Build a `wfd_cred` frame — the Wi-Fi Direct group credential a pair pre-provisions over the normal channel (docs/offgrid.md). The blob is AEAD-sealed under the pair's wfd seal key (relationship-seed-derived), so the signed outer frame carries nothing readable to a third party; the recipient matches it to the friendship by the conversation token.
pub fn build_wfd_cred_vsf(
    conversation_token: &[u8; 32],
    sealed_cred: Vec<u8>,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("wfd_cred");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    let blob_len = sealed_cred.len();
    section.add_field(
        "data",
        VsfType::t_u3(vsf::Tensor::new(vec![blob_len], sealed_cred)),
    );

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build wfd_cred VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `wfd_cred` frame. Returns ((conversation_token, sealed_cred), sender_pubkey); the blob only opens with the pair's wfd seal key (AEAD failure = drop).
pub fn parse_wfd_cred_vsf(vsf_bytes: &[u8]) -> Result<(([u8; 32], Vec<u8>), [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("wfd_cred verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;

    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "wfd_cred" {
        return Err(format!("Expected 'wfd_cred' section, got '{}'", section_name));
    }
    let fields = &section.fields;
    let conversation_token = field_hash32(fields, "tok", |v| matches!(v, VsfType::hg(_)))
        .ok_or("wfd_cred missing tok")?;
    let sealed = fields
        .iter()
        .find(|f| f.name == "data")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::t_u3(tensor) => Some(tensor.data.clone()),
            _ => None,
        })
        .ok_or("wfd_cred missing data")?;
    Ok(((conversation_token, sealed), sender_pubkey))
}

/// Build an `addr_book` frame: our address book (network/addr_book.rs) sealed for one sibling under the key we share with it alone, in a device-signed envelope like every sibling frame.
pub fn build_addr_book_vsf(sealed_book: Vec<u8>, device_pubkey: &[u8; 32], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("addr_book");
    let blob_len = sealed_book.len();
    section.add_field("data", VsfType::t_u3(vsf::Tensor::new(vec![blob_len], sealed_book)));

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build addr_book VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify an `addr_book` frame. Returns (sealed book, sender pubkey); the book opens only under the key the sender shares with us.
pub fn parse_addr_book_vsf(vsf_bytes: &[u8]) -> Result<(Vec<u8>, [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes).map_err(|e| format!("addr_book verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;
    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "addr_book" {
        return Err(format!("Expected 'addr_book' section, got '{}'", section_name));
    }
    let sealed = section
        .fields
        .iter()
        .find(|f| f.name == "data")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::t_u3(tensor) => Some(tensor.data.clone()),
            _ => None,
        })
        .ok_or("addr_book missing data")?;
    Ok((sealed, sender_pubkey))
}

/// Build a `release_tell` frame: a signed release manifest (network/peer_release.rs) handed to a peer that holds an older one, byte for byte as the release key signed it, as a binary blob inside a device-signed envelope.
/// The envelope only names who handed it; the manifest's own eggs are what the receiver trusts.
pub fn build_release_tell_vsf(manifest: &[u8], device_pubkey: &[u8; 32], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("release_tell");
    section.add_field("manifest", VsfType::v(b'b', manifest.to_vec()));

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build release_tell VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `release_tell` frame's envelope. Returns (the manifest's bytes, sender pubkey); the manifest is verified by the receiver against the release key (peer_release::verify), never here.
pub fn parse_release_tell_vsf(vsf_bytes: &[u8]) -> Result<(Vec<u8>, [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes).map_err(|e| format!("release_tell verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;
    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "release_tell" {
        return Err(format!("Expected 'release_tell' section, got '{}'", section_name));
    }
    let manifest = section
        .fields
        .iter()
        .find(|f| f.name == "manifest")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::v(b'b', bytes) => Some(bytes.clone()),
            _ => None,
        })
        .ok_or("release_tell missing manifest")?;
    Ok((manifest, sender_pubkey))
}

pub fn build_chain_reset_vsf(
    conversation_token: &[u8; 32],
    sealed_nonce: Vec<u8>,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new("chain_reset");
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    let blob_len = sealed_nonce.len();
    section.add_field(
        "data",
        VsfType::t_u3(vsf::Tensor::new(vec![blob_len], sealed_nonce)),
    );

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build chain_reset VSF: {}", e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a `chain_reset` frame. Returns ((conversation_token, sealed_nonce), sender_pubkey); the blob only opens with the fleet key (AEAD failure = drop, non-member noise).
pub fn parse_chain_reset_vsf(vsf_bytes: &[u8]) -> Result<(([u8; 32], Vec<u8>), [u8; 32]), String> {
    let (header, header_end) = read_frame(vsf_bytes)
        .map_err(|e| format!("chain_reset verification failed: {}", e))?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes)?;

    let (section, section_name) = parse_section_after_header(vsf_bytes, &header, header_end)?;
    if section_name != "chain_reset" {
        return Err(format!(
            "Expected 'chain_reset' section, got '{}'",
            section_name
        ));
    }
    let fields = &section.fields;

    let conversation_token = field_hash32(fields, "tok", |v| matches!(v, VsfType::hg(_)))
        .ok_or("chain_reset missing tok")?;
    let sealed = fields
        .iter()
        .find(|f| f.name == "data")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::t_u3(tensor) => Some(tensor.data.clone()),
            _ => None,
        })
        .ok_or("chain_reset missing data")?;

    Ok(((conversation_token, sealed), sender_pubkey))
}

// ── Blind frames: friend-held storage of the OTP-blinded private identity secret S (crypto::blind). Four small signed frames, same canonical scheme as hist_req/hist_page (sign_file build, read_verified parse — vsf-gate compliant). blind_put deposits our 64-byte blind with a friend; blind_ack is the friend's DISK-COMMITTED confirmation (sent only after the serve-gate passed and the state persisted — this is what flips S Provisional→Live, so packet-ack transport delivery is NOT enough); blind_get asks a friend to serve our deposit back; blind_srv answers it, with found=0 as the explicit miss that drives probe-before-generate. ──

/// Which of the four blind frames arrived. One RX arm handles all four; the UI dispatches on this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlindFrameKind {
    Put,
    Ack,
    Get,
    Srv,
}

impl BlindFrameKind {
    fn section_name(self) -> &'static str {
        match self {
            BlindFrameKind::Put => "blind_put",
            BlindFrameKind::Ack => "blind_ack",
            BlindFrameKind::Get => "blind_get",
            BlindFrameKind::Srv => "blind_srv",
        }
    }
}

/// Parsed `blind_put` / `blind_get` / `blind_ack` / `blind_srv` common payload. `blob` is empty for get/ack and for a srv miss.
pub struct BlindFramePayload {
    pub conversation_token: [u8; 32],
    pub request_id: [u8; 32],
    /// The 64-byte blind blob (put, srv-hit); empty otherwise.
    pub blob: Vec<u8>,
    /// srv only: whether the friend held a deposit for the requesting device. true for every other frame.
    pub found: bool,
    /// Header creation time — staleness gate input (>10 min = replay, reject).
    pub sent_osc: i64,
}

/// Parse + verify ANY blind frame (one signature verification, then dispatch on section name). `None` = not a blind frame / failed verification — the RX loop falls thru to the next parser.
pub fn parse_any_blind_frame(
    vsf_bytes: &[u8],
) -> Option<(BlindFrameKind, BlindFramePayload, [u8; 32])> {
    let (header, header_end) = read_frame(vsf_bytes).ok()?;
    let sender_pubkey = vsf::verification::extract_signer_pubkey(vsf_bytes).ok()?;
    let sent_osc = header_creation_oscillations(&header);

    let (section, section_name) =
        parse_section_after_header(vsf_bytes, &header, header_end).ok()?;
    let kind = match section_name.as_str() {
        "blind_put" => BlindFrameKind::Put,
        "blind_ack" => BlindFrameKind::Ack,
        "blind_get" => BlindFrameKind::Get,
        "blind_srv" => BlindFrameKind::Srv,
        _ => return None,
    };
    let fields = &section.fields;

    let conversation_token = field_hash32(fields, "tok", |v| matches!(v, VsfType::hg(_)))?;
    let request_id = field_hash32(fields, "rid", |v| matches!(v, VsfType::hb(_)))?;
    let found = fields
        .iter()
        .find(|f| f.name == "found")
        .and_then(|f| f.values.first())
        .and_then(|v| v.as_u64())
        .map(|n| n != 0)
        .unwrap_or(true);
    let blob = fields
        .iter()
        .find(|f| f.name == "blob")
        .and_then(|f| f.values.first())
        .and_then(|v| match v {
            VsfType::t_u3(tensor) => Some(tensor.data.clone()),
            _ => None,
        })
        .unwrap_or_default();

    Some((
        kind,
        BlindFramePayload {
            conversation_token,
            request_id,
            blob,
            found,
            sent_osc,
        },
        sender_pubkey,
    ))
}

/// Build a signed blind frame. `section_name` ∈ {"blind_put","blind_ack","blind_get","blind_srv"}; `blob`/`found` per the frame semantics above.
fn build_blind_frame_vsf(
    section_name: &str,
    conversation_token: &[u8; 32],
    request_id: &[u8; 32],
    blob: Option<&[u8]>,
    found: Option<bool>,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    use vsf::file_format::VsfSection;
    use vsf::VsfBuilder;

    let mut section = VsfSection::new(section_name);
    section.add_field("tok", VsfType::hg(conversation_token.to_vec()));
    section.add_field("rid", VsfType::hb(request_id.to_vec()));
    if let Some(found) = found {
        section.add_field("found", VsfType::u(found as usize, false));
    }
    if let Some(blob) = blob {
        section.add_field(
            "blob",
            VsfType::t_u3(vsf::Tensor::new(vec![blob.len()], blob.to_vec())),
        );
    }

    let unsigned = VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .signed_only_eggs(VsfType::ke(device_pubkey.to_vec()), &crate::network::fgtw::fleet::envelope_slots(device_pubkey))
        .add_section_direct(section)
        .build()
        .map_err(|e| format!("Failed to build {} VSF: {}", section_name, e))?;

    crate::network::fgtw::fleet::sign_device_envelope(unsigned, device_pubkey, device_secret)
}

/// Parse + verify a blind frame of the expected section name. Returns (payload, sender_pubkey). Signature validity is NOT authorization — the caller gates on knows_device + is_mutual.
fn parse_blind_frame_vsf(
    expected: &str,
    vsf_bytes: &[u8],
) -> Result<(BlindFramePayload, [u8; 32]), String> {
    let (kind, payload, sender_pubkey) = parse_any_blind_frame(vsf_bytes)
        .ok_or_else(|| format!("{} parse/verification failed", expected))?;
    if kind.section_name() != expected {
        return Err(format!(
            "Expected '{}' section, got '{}'",
            expected,
            kind.section_name()
        ));
    }
    Ok((payload, sender_pubkey))
}

/// Deposit our blind with a friend: signed by the depositor device.
pub fn build_blind_put_vsf(
    conversation_token: &[u8; 32],
    request_id: &[u8; 32],
    blob: &[u8],
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    build_blind_frame_vsf(
        "blind_put",
        conversation_token,
        request_id,
        Some(blob),
        None,
        device_pubkey,
        device_secret,
    )
}

pub fn parse_blind_put_vsf(vsf_bytes: &[u8]) -> Result<(BlindFramePayload, [u8; 32]), String> {
    parse_blind_frame_vsf("blind_put", vsf_bytes)
}

/// Friend's disk-committed deposit confirmation (echoes the put's rid).
pub fn build_blind_ack_vsf(
    conversation_token: &[u8; 32],
    request_id: &[u8; 32],
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    build_blind_frame_vsf(
        "blind_ack",
        conversation_token,
        request_id,
        None,
        None,
        device_pubkey,
        device_secret,
    )
}

pub fn parse_blind_ack_vsf(vsf_bytes: &[u8]) -> Result<(BlindFramePayload, [u8; 32]), String> {
    parse_blind_frame_vsf("blind_ack", vsf_bytes)
}

/// Ask a friend to serve OUR deposit back (keyed friend-side by our device pubkey — the frame signer).
pub fn build_blind_get_vsf(
    conversation_token: &[u8; 32],
    request_id: &[u8; 32],
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    build_blind_frame_vsf(
        "blind_get",
        conversation_token,
        request_id,
        None,
        None,
        device_pubkey,
        device_secret,
    )
}

pub fn parse_blind_get_vsf(vsf_bytes: &[u8]) -> Result<(BlindFramePayload, [u8; 32]), String> {
    parse_blind_frame_vsf("blind_get", vsf_bytes)
}

/// Serve (or explicitly miss) a blind_get. A miss carries `found=0` and NO blob field (a zero-length tensor doesn't encode) — the explicit signal that lets a freshly-woven device conclude "no deposit exists" and generate S (probe-before-generate).
pub fn build_blind_srv_vsf(
    conversation_token: &[u8; 32],
    request_id: &[u8; 32],
    blob: Option<&[u8]>,
    device_pubkey: &[u8; 32],
    device_secret: &[u8; 32],
) -> Result<Vec<u8>, String> {
    build_blind_frame_vsf(
        "blind_srv",
        conversation_token,
        request_id,
        blob,
        Some(blob.is_some()),
        device_pubkey,
        device_secret,
    )
}

pub fn parse_blind_srv_vsf(vsf_bytes: &[u8]) -> Result<(BlindFramePayload, [u8; 32]), String> {
    parse_blind_frame_vsf("blind_srv", vsf_bytes)
}

/// Extract a 32-byte hash field of the given VSF flavor from section fields.
fn field_hash32(
    fields: &[vsf::file_format::VsfField],
    name: &str,
    flavor: impl Fn(&VsfType) -> bool,
) -> Option<[u8; 32]> {
    fields
        .iter()
        .find(|f| f.name == name)
        .and_then(|f| f.values.first())
        .filter(|v| flavor(v))
        .and_then(|v| match v {
            VsfType::hg(b) | VsfType::hb(b) | VsfType::hp(b) if b.len() == 32 => {
                let mut arr = [0u8; 32];
                arr.copy_from_slice(b);
                Some(arr)
            }
            _ => None,
        })
}

/// Header creation time in eagle oscillations (0 when the header omitted it).
fn header_creation_oscillations(header: &vsf::file_format::VsfHeader) -> i64 {
    match &header.creation_time {
        Some(VsfType::e(vsf::types::EtType::e5(t))) => *t as i64,
        Some(VsfType::e(vsf::types::EtType::e6(t))) => *t,
        Some(VsfType::e(vsf::types::EtType::e7(t))) => *t as i64,
        _ => 0,
    }
}

#[cfg(test)]
mod history_frame_tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    fn keypair(seed: u8) -> ([u8; 32], [u8; 32]) {
        let sk = SigningKey::from_bytes(&[seed; 32]);
        (sk.verifying_key().to_bytes(), [seed; 32])
    }

    #[test]
    fn hist_req_round_trips() {
        let (pubkey, secret) = keypair(7);
        let tok = [0xA1u8; 32];
        let rid = [0xB2u8; 32];
        let bytes = build_history_request_vsf(&tok, i64::MAX, 50, &rid, true, &pubkey, &secret).unwrap();
        let (payload, signer) = parse_history_request_vsf(&bytes).unwrap();
        assert_eq!(signer, pubkey);
        assert_eq!(payload.conversation_token, tok);
        assert_eq!(payload.request_id, rid);
        assert_eq!(payload.before_osc, i64::MAX);
        assert_eq!(payload.limit, 50);
        assert_eq!(payload.relay_copy, Some(true));
        assert!(payload.sent_osc > 0);
    }

    /// The consent knock: token + signer round-trip verified, and the frame stays a few hundred bytes — the whole point is that this travels where the 548KB offer no longer may.
    #[test]
    fn friend_knock_round_trips_and_stays_small() {
        let (pubkey, secret) = keypair(11);
        let tok = [0xC3u8; 32];
        let bytes = build_friend_knock_vsf(&tok, &pubkey, &secret).unwrap();
        assert!(bytes.len() < 1024, "knock must stay tiny, got {} bytes", bytes.len());
        let (token, signer) = parse_friend_knock_vsf(&bytes).unwrap();
        assert_eq!(token, tok);
        assert_eq!(signer, pubkey);
    }

    /// A flipped payload byte must fail verification — an unsigned or tampered knock never reaches the token-match.
    #[test]
    fn friend_knock_tamper_rejected() {
        let (pubkey, secret) = keypair(13);
        let mut bytes = build_friend_knock_vsf(&[0xD4u8; 32], &pubkey, &secret).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0x01;
        assert!(parse_friend_knock_vsf(&bytes).is_err());
    }

    #[test]
    fn hist_page_round_trips() {
        let (pubkey, secret) = keypair(9);
        let tok = [0xC3u8; 32];
        let rid = [0xD4u8; 32];
        let blob = vec![0x5Au8; 4096];
        let bytes =
            build_history_page_vsf(&tok, &rid, None, None, blob.clone(), &pubkey, &secret).unwrap();
        let ((ptok, prid, pek, _pskf, psealed), signer) = parse_history_page_vsf(&bytes).unwrap();
        assert_eq!(signer, pubkey);
        assert_eq!(ptok, tok);
        assert_eq!(prid, rid);
        assert_eq!(pek, None);
        assert_eq!(psealed, blob);
        // Fleet-route form: ek rides the frame and round-trips.
        let bytes =
            build_history_page_vsf(&tok, &rid, Some(7), Some(0xA1B2C3D4), blob.clone(), &pubkey, &secret).unwrap();
        let ((_, _, pek, pskf, _), _) = parse_history_page_vsf(&bytes).unwrap();
        assert_eq!(pek, Some(7));
        assert_eq!(pskf, Some(0xA1B2C3D4), "sealer key fp round-trips");
    }

    // Every sibling frame carrying an integer field round-trips thru a REAL encode+decode. These exist because the exact-variant `field_u64` rejected every wire `ek` (the builder's auto-sized `u` decodes as `u3`/`u4`/…): chain_sync + all three ckpt frames were silently parse-dead in the field until 2026-08-16, and no test walked the decode path.
    #[test]
    fn chain_sync_round_trips() {
        let (pubkey, secret) = keypair(11);
        let tok = [0xE5u8; 32];
        let blob = vec![0x3Cu8; 2048];
        let bytes = build_chain_sync_vsf(&tok, 5, blob.clone(), &pubkey, &secret).unwrap();
        let ((ptok, pek, psealed), signer) = parse_chain_sync_vsf(&bytes).unwrap();
        assert_eq!(signer, pubkey);
        assert_eq!(ptok, tok);
        assert_eq!(pek, 5);
        assert_eq!(psealed, blob);
    }

    #[test]
    fn focus_frame_round_trips() {
        let (pubkey, secret) = keypair(13);
        let tok = [0xABu8; 32];
        let bytes = build_focus_vsf(&tok, 123_456_789, true, &pubkey, &secret).unwrap();
        let ((ptok, posc, pact), signer) = parse_focus_vsf(&bytes).unwrap();
        assert_eq!((ptok, posc, pact, signer), (tok, 123_456_789, true, pubkey));
        let bytes = build_focus_vsf(&tok, 5, false, &pubkey, &secret).unwrap();
        let ((_, _, pact), _) = parse_focus_vsf(&bytes).unwrap();
        assert!(!pact);
    }

    #[test]
    fn attn_frame_round_trips() {
        let (pubkey, secret) = keypair(14);
        let bytes = build_attention_vsf(987_654_321, &pubkey, &secret).unwrap();
        let (posc, signer) = parse_attention_vsf(&bytes).unwrap();
        assert_eq!((posc, signer), (987_654_321, pubkey));
        // Negative osc must survive too (e6 is signed; a pre-epoch clock is broken but must not corrupt).
        let bytes = build_attention_vsf(-42, &pubkey, &secret).unwrap();
        let (posc, _) = parse_attention_vsf(&bytes).unwrap();
        assert_eq!(posc, -42);
    }

    #[test]
    fn ckpt_frames_round_trip() {
        let (pubkey, secret) = keypair(12);
        let root_blob = vec![0x77u8; 96];
        let bytes = build_ckpt_root_vsf(9, 41, root_blob.clone(), &pubkey, &secret).unwrap();
        let ((k, fe, sealed), signer) = parse_ckpt_root_vsf(&bytes).unwrap();
        assert_eq!((k, fe, sealed, signer), (9, 41, root_blob, pubkey));

        let bytes = build_ckpt_req_vsf(3, &pubkey, &secret).unwrap();
        let (k, signer) = parse_ckpt_req_vsf(&bytes).unwrap();
        assert_eq!((k, signer), (3, pubkey));

        let state_blob = vec![0x19u8; 120];
        let bytes = build_ckpt_state_vsf(6, state_blob.clone(), &pubkey, &secret).unwrap();
        let ((k, sealed), signer) = parse_ckpt_state_vsf(&bytes).unwrap();
        assert_eq!((k, sealed, signer), (6, state_blob, pubkey));
    }

    #[test]
    fn hist_req_bit_flip_rejected() {
        let (pubkey, secret) = keypair(7);
        let mut bytes =
            build_history_request_vsf(&[0xA1u8; 32], 1000, 10, &[0xB2u8; 32], false, &pubkey, &secret)
                .unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0x01;
        assert!(parse_history_request_vsf(&bytes).is_err());
    }

    #[test]
    fn blind_frames_round_trip() {
        let (pubkey, secret) = keypair(11);
        let tok = [0xE5u8; 32];
        let rid = [0xF6u8; 32];
        let blob = vec![0x42u8; 64];

        // put: carries the 64-byte blob
        let bytes = build_blind_put_vsf(&tok, &rid, &blob, &pubkey, &secret).unwrap();
        let (p, signer) = parse_blind_put_vsf(&bytes).unwrap();
        assert_eq!(signer, pubkey);
        assert_eq!(p.conversation_token, tok);
        assert_eq!(p.request_id, rid);
        assert_eq!(p.blob, blob);
        assert!(p.sent_osc > 0);
        // Cross-section parse must reject.
        assert!(parse_blind_get_vsf(&bytes).is_err());

        // ack: rid echo only
        let bytes = build_blind_ack_vsf(&tok, &rid, &pubkey, &secret).unwrap();
        let (p, _) = parse_blind_ack_vsf(&bytes).unwrap();
        assert_eq!(p.request_id, rid);
        assert!(p.blob.is_empty());

        // get: rid only
        let bytes = build_blind_get_vsf(&tok, &rid, &pubkey, &secret).unwrap();
        let (p, _) = parse_blind_get_vsf(&bytes).unwrap();
        assert_eq!(p.request_id, rid);

        // srv hit: found=1 + blob
        let bytes = build_blind_srv_vsf(&tok, &rid, Some(&blob), &pubkey, &secret).unwrap();
        let (p, _) = parse_blind_srv_vsf(&bytes).unwrap();
        assert!(p.found);
        assert_eq!(p.blob, blob);

        // srv miss: found=0, empty blob — the probe-before-generate signal
        let bytes = build_blind_srv_vsf(&tok, &rid, None, &pubkey, &secret).unwrap();
        let (p, _) = parse_blind_srv_vsf(&bytes).unwrap();
        assert!(!p.found);
        assert!(p.blob.is_empty());
    }

    #[test]
    fn blind_frame_bit_flip_rejected() {
        let (pubkey, secret) = keypair(11);
        let mut bytes = build_blind_put_vsf(
            &[0xE5u8; 32],
            &[0xF6u8; 32],
            &[0x42u8; 64],
            &pubkey,
            &secret,
        )
        .unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0x01;
        assert!(parse_blind_put_vsf(&bytes).is_err());
    }
}

#[cfg(test)]
mod phonebook_tests {
    use super::*;
    use crate::types::DevicePubkey;
    use ed25519_dalek::SigningKey;
    use std::net::SocketAddr;

    fn signed_peer(handle: u8, device: u8, ip: &str, last_seen: i64) -> PeerRecord {
        let sk = SigningKey::from_bytes(&[device; 32]);
        let pubkey = DevicePubkey::from_bytes(sk.verifying_key().to_bytes());
        let addr: SocketAddr = ip.parse().unwrap();
        let mut r = PeerRecord::new([handle; 32], pubkey, addr);
        r.last_seen = last_seen;
        // A real RFC1918 literal — this briefly read "<lan-ip>" (the log scrubber's token pasted into SOURCE), which can never parse; the test was permanently red.
        r.local_ip = Some("192.168.1.7".parse().unwrap());
        r.sign(&sk);
        assert!(r.verify());
        r
    }

    /// THE LAN PORT on the gossip record (2026-10-15, Jon): stated, it rides the field at index 7, is signed (a changed port no longer verifies), and becomes the LAN candidate's port; unstated, the record signs as before and the LAN side assumes PHOTON_PORT — never the public port.
    #[test]
    fn the_lan_port_rides_signed_and_old_records_still_verify() {
        let sk = SigningKey::from_bytes(&[4u8; 32]);
        let pubkey = DevicePubkey::from_bytes(sk.verifying_key().to_bytes());
        let mut r = PeerRecord::new([1u8; 32], pubkey, "174.45.252.101:49189".parse().unwrap());
        r.local_ip = Some("192.168.1.66".parse().unwrap());
        r.local_port = 3546;
        r.sign(&sk);
        assert!(r.verify());
        let (name, values) = encode_peer_field(&r);
        let back = crate::network::fgtw::bootstrap::parse_peer_from_field(&vsf::VsfField::with_values(name, values)).unwrap();
        assert_eq!((back.local_port, back.lan_addr()), (3546, Some("192.168.1.66:3546".parse().unwrap())));
        assert!(back.verify());
        let mut moved = back.clone();
        moved.local_port = 3547;
        assert!(!moved.verify(), "the LAN port is signed");
        let old = signed_peer(1, 5, "174.45.252.101:49189", 7);
        assert_eq!(old.local_port, 0);
        assert!(old.verify());
        assert_eq!(old.lan_addr(), Some(SocketAddr::new("192.168.1.7".parse().unwrap(), crate::PHOTON_PORT)));
    }

    #[test]
    fn phonebook_request_round_trips() {
        let sk = SigningKey::from_bytes(&[3u8; 32]);
        let msg = FgtwMessage::PhonebookRequest {
            timestamp: 12345,
            sender_pubkey: DevicePubkey::from_bytes(sk.verifying_key().to_bytes()),
            provenance_hash: [0xAB; 32],
        };
        let bytes = msg.signed_bytes(&crate::network::fgtw::Keypair::from_seed(&[7u8; 32]));
        match FgtwMessage::from_vsf_bytes(&bytes).expect("parse pb_req") {
            FgtwMessage::PhonebookRequest {
                timestamp,
                provenance_hash,
                ..
            } => {
                assert_eq!(timestamp, 12345);
                assert_eq!(provenance_hash, [0xAB; 32]);
            }
            other => panic!("expected PhonebookRequest, got {:?}", other),
        }
    }

    #[test]
    fn phonebook_response_round_trips_and_peers_still_verify() {
        let peers = vec![
            signed_peer(1, 11, "203.0.113.1:4383", 1000),
            signed_peer(2, 22, "[2001:db8::1]:4383", 2000),
        ];
        let resp = FgtwMessage::PhonebookResponse {
            timestamp: 999,
            responder_pubkey: DevicePubkey::from_bytes([7u8; 32]),
            provenance_hash: [0x11; 32],
            peers: peers.clone(),
        };
        let bytes = resp.signed_bytes(&crate::network::fgtw::Keypair::from_seed(&[7u8; 32]));

        match FgtwMessage::from_vsf_bytes(&bytes).expect("parse pb_resp") {
            FgtwMessage::PhonebookResponse { peers: got, .. } => {
                assert_eq!(got.len(), 2);
                for (a, b) in got.iter().zip(peers.iter()) {
                    assert_eq!(a.handle_proof, b.handle_proof);
                    assert_eq!(a.ip, b.ip);
                    assert_eq!(a.local_ip, b.local_ip);
                    assert_eq!(a.last_seen, b.last_seen);
                    // The signature survived the wire AND still verifies against the embedded pubkey — the whole point: trust travels with the record.
                    assert!(
                        a.verify(),
                        "peer record must still verify after wire round-trip"
                    );
                }
            }
            other => panic!("expected PhonebookResponse, got {:?}", other),
        }
    }

    #[test]
    fn avatar_request_round_trips() {
        let sk = SigningKey::from_bytes(&[5u8; 32]);
        let msg = FgtwMessage::AvatarRequest {
            timestamp: 54321,
            sender_pubkey: DevicePubkey::from_bytes(sk.verifying_key().to_bytes()),
            provenance_hash: [0x9A; 32],
        };
        let bytes = msg.signed_bytes(&crate::network::fgtw::Keypair::from_seed(&[7u8; 32]));
        match FgtwMessage::from_vsf_bytes(&bytes).expect("parse av_req") {
            FgtwMessage::AvatarRequest {
                timestamp,
                provenance_hash,
                ..
            } => {
                assert_eq!(timestamp, 54321);
                assert_eq!(provenance_hash, [0x9A; 32]);
            }
            other => panic!("expected AvatarRequest, got {:?}", other),
        }
    }

    #[test]
    fn avatar_response_round_trips_with_payload() {
        // A non-trivial payload (a stand-in for the AVIF-in-VSF avatar blob) must survive the wire byte-for-byte.
        let avatar_vsf: Vec<u8> = (0..5000u32).map(|i| (i % 256) as u8).collect();
        let resp = FgtwMessage::AvatarResponse {
            timestamp: 777,
            responder_pubkey: DevicePubkey::from_bytes([4u8; 32]),
            provenance_hash: [0x33; 32],
            avatar_vsf: avatar_vsf.clone(),
        };
        let bytes = resp.signed_bytes(&crate::network::fgtw::Keypair::from_seed(&[7u8; 32]));
        match FgtwMessage::from_vsf_bytes(&bytes).expect("parse av_resp") {
            FgtwMessage::AvatarResponse {
                timestamp,
                avatar_vsf: got,
                ..
            } => {
                assert_eq!(timestamp, 777);
                assert_eq!(
                    got, avatar_vsf,
                    "avatar payload must round-trip byte-for-byte"
                );
            }
            other => panic!("expected AvatarResponse, got {:?}", other),
        }
    }
}

#[cfg(test)]
mod pong_seal_tests {
    use super::*;
    use crate::types::DevicePubkey;

    fn sample_records() -> Vec<SyncRecord> {
        vec![
            SyncRecord {
                conversation_token: [0xA7u8; 32],
                last_received_osc: 123_456_789,
                row_count: 42,
                row_digest: [0x5Cu8; 32],
                era_index: 0,
                era_tag: 0,
                lane_heads: vec![([0x11u8; 32], 123_456_789), ([0x22u8; 32], 120_000_000)],
            },
            SyncRecord {
                conversation_token: [0xB8u8; 32],
                last_received_osc: 987_654_321,
                row_count: 0,
                row_digest: [0u8; 32],
                lane_heads: Vec::new(),
                era_index: 0,
                era_tag: 0,
            },
        ]
    }

    fn sealed_pong(sealed: Option<Vec<u8>>) -> FgtwMessage {
        FgtwMessage::StatusPong {
            timestamp: 55_555,
            responder_pubkey: DevicePubkey::from_bytes([9u8; 32]),
            provenance_hash: [0xEEu8; 32],
            observed_addr: Some("203.0.113.9:4383".parse().unwrap()),
            sealed,
        }
    }

    /// The chat frame's era tag rides as a name-keyed field: present → parses back; None → the field is ABSENT (a pre-era peer's frame) and parses as None. A legacy parser never looks for it, and every other field is untouched either way.
    #[test]
    fn chat_frame_era_tag_round_trips_and_is_absent_when_none() {
        let frame = |era: Option<u32>| FgtwMessage::ChatMessage {
            timestamp: 123_456_789,
            conversation_token: [7u8; 32],
            lane: [8u8; 32],
            prev_msg_hp: [9u8; 32],
            ciphertext: vec![1, 2, 3, 4],
            sender_pubkey: DevicePubkey::from_bytes([5u8; 32]),
            era,
        };
        let tagged = frame(Some(0xDEAD_BEEF)).signed_bytes(&crate::network::fgtw::Keypair::from_seed(&[7u8; 32]));
        let bare = frame(None).signed_bytes(&crate::network::fgtw::Keypair::from_seed(&[7u8; 32]));
        match FgtwMessage::from_vsf_bytes(&tagged).unwrap() {
            FgtwMessage::ChatMessage { era, lane, ciphertext, .. } => {
                assert_eq!(era, Some(0xDEAD_BEEF));
                assert_eq!(lane, [8u8; 32]);
                assert_eq!(ciphertext, vec![1, 2, 3, 4]);
            }
            other => panic!("wrong variant {other:?}"),
        }
        match FgtwMessage::from_vsf_bytes(&bare).unwrap() {
            FgtwMessage::ChatMessage { era, .. } => assert_eq!(era, None, "no tag = legacy = None"),
            other => panic!("wrong variant {other:?}"),
        }
        assert!(bare.len() < tagged.len(), "the field is genuinely absent, not zero-filled");
    }

    /// The pong tail's `era` row: a record with an era round-trips index + tag; a record without (tag 0) emits no row and parses back 0/0.
    #[test]
    fn pong_era_row_round_trips_and_legacy_stays_zero() {
        let key = [0x31u8; 32];
        let mut recs = sample_records();
        recs[0].era_index = 3;
        recs[0].era_tag = 0xABCD_0123;
        let sealed = seal_pong_sensitive(&PongTail { sync_records: recs.clone(), ..Default::default() }, &key).unwrap();
        let got = open_pong_sensitive(&sealed, &key).unwrap().sync_records;
        let r0 = got.iter().find(|r| r.conversation_token == recs[0].conversation_token).expect("record 0");
        assert_eq!((r0.era_index, r0.era_tag), (3, 0xABCD_0123));
        for r in got.iter().filter(|r| r.conversation_token != recs[0].conversation_token) {
            assert_eq!((r.era_index, r.era_tag), (0, 0), "an era-less record stays 0/0");
        }
    }

    /// era_pull: the held era rides as an additive field; the legacy chainless ask (None) parses as None.
    /// Stage 4: the era-prior claim rides the offer as additive fields, round-trips thru the no-recipient parser, folds into the provenance (a claimed round is a different round), and an unclaimed offer is unchanged.
    #[test]
    fn clutch_offer_prior_claim_round_trips_and_binds_the_provenance() {
        let signing = ed25519_dalek::SigningKey::from_bytes(&[11u8; 32]);
        let (pk, sk) = (signing.verifying_key().to_bytes(), signing.to_bytes());
        let keys = crate::crypto::clutch::generate_all_ephemeral_keypairs();
        let tok = [0x33u8; 32];
        let mut claimed = crate::crypto::clutch::ClutchOfferPayload::from_keypairs(&keys);
        claimed.prior = Some((0xDEAD_BEEF, 3));
        let plain = crate::crypto::clutch::ClutchOfferPayload::from_keypairs(&keys);
        let (bytes_c, prov_c) = build_clutch_offer_vsf(&tok, &claimed, &pk, &sk, 777).unwrap();
        let (bytes_p, prov_p) = build_clutch_offer_vsf(&tok, &plain, &pk, &sk, 777).unwrap();
        assert_ne!(prov_c, prov_p, "the claim is part of the round");
        let (got_c, _, prov_c2, _) = parse_clutch_offer_vsf_without_recipient_check(&bytes_c).unwrap();
        assert_eq!(got_c.prior, Some((0xDEAD_BEEF, 3)));
        assert_eq!(prov_c2, prov_c, "the receiver mirrors the claimed provenance");
        let (got_p, _, prov_p2, _) = parse_clutch_offer_vsf_without_recipient_check(&bytes_p).unwrap();
        assert_eq!(got_p.prior, None);
        assert_eq!(prov_p2, prov_p);
        assert_eq!(prov_p, crate::crypto::clutch::clutch_offer_provenance(&pk, 777), "unclaimed = the legacy provenance");
    }

    /// Braid claim (2026-09-27): a v2 claim round-trips, folds into the provenance (with or without a prior), and an unclaimed offer keeps the exact legacy provenance an older peer computes.
    #[test]
    fn clutch_offer_braid_claim_round_trips_and_binds_the_provenance() {
        use crate::crypto::chain::{BRAID_V1, BRAID_V2};
        let signing = ed25519_dalek::SigningKey::from_bytes(&[12u8; 32]);
        let (pk, sk) = (signing.verifying_key().to_bytes(), signing.to_bytes());
        let keys = crate::crypto::clutch::generate_all_ephemeral_keypairs();
        let tok = [0x34u8; 32];
        let plain = crate::crypto::clutch::ClutchOfferPayload::from_keypairs(&keys);
        assert_eq!(plain.braid, BRAID_V1, "fresh keys claim nothing");
        let mut v2 = plain.clone();
        v2.braid = BRAID_V2;
        let mut v2_prior = v2.clone();
        v2_prior.prior = Some((0xFEED_F00D, 2));
        let (bytes_p, prov_p) = build_clutch_offer_vsf(&tok, &plain, &pk, &sk, 888).unwrap();
        let (bytes_2, prov_2) = build_clutch_offer_vsf(&tok, &v2, &pk, &sk, 888).unwrap();
        let (bytes_2p, prov_2p) = build_clutch_offer_vsf(&tok, &v2_prior, &pk, &sk, 888).unwrap();
        assert_eq!(prov_p, crate::crypto::clutch::clutch_offer_provenance(&pk, 888), "no claim = the legacy provenance");
        assert_ne!(prov_2, prov_p, "a braid claim is part of the round");
        assert_ne!(prov_2p, prov_2);
        assert_ne!(prov_2p, crate::crypto::clutch::clutch_offer_provenance_claimed(&pk, 888, v2_prior.prior), "the braid folds in beside the prior");
        for (bytes, prov, braid, prior) in [(&bytes_p, prov_p, BRAID_V1, None), (&bytes_2, prov_2, BRAID_V2, None), (&bytes_2p, prov_2p, BRAID_V2, v2_prior.prior)] {
            let (got, _, prov_rx, _) = parse_clutch_offer_vsf_without_recipient_check(bytes).unwrap();
            assert_eq!((got.braid, got.prior), (braid, prior));
            assert_eq!(prov_rx, prov, "the receiver mirrors the sender's provenance");
        }
        use crate::crypto::clutch::agreed_braid;
        assert_eq!(agreed_braid(BRAID_V2, BRAID_V2), BRAID_V2);
        assert_eq!(agreed_braid(BRAID_V2, BRAID_V1), BRAID_V1);
        assert_eq!(agreed_braid(BRAID_V1, BRAID_V2), BRAID_V1);
        assert_eq!(agreed_braid(0, 0), BRAID_V1);
    }

    /// The pong's sealed tail carries the braid capability; an older tail has none.
    #[test]
    fn pong_tail_braid_round_trips() {
        let key = [0x5Au8; 32];
        let with = seal_pong_sensitive(&PongTail { braid: Some(crate::crypto::chain::BRAID_V2), ..Default::default() }, &key).unwrap();
        let without = seal_pong_sensitive(&PongTail::default(), &key).unwrap();
        assert_eq!(open_pong_sensitive(&with, &key).unwrap().braid, Some(crate::crypto::chain::BRAID_V2));
        assert_eq!(open_pong_sensitive(&without, &key).unwrap().braid, None);
    }

    /// The release claim round-trips the sealed tail in all three forms: a held stamp, held none (the field with no value), and absent (an older build, no claim at all).
    #[test]
    fn pong_tail_release_claim_round_trips() {
        use crate::network::peer_release::ReleaseClaim;
        let key = [0x5Au8; 32];
        let open = |release: Option<ReleaseClaim>| open_pong_sensitive(&seal_pong_sensitive(&PongTail { sync_records: sample_records(), release, ..Default::default() }, &key).unwrap(), &key).unwrap().release;
        assert_eq!(open(Some(ReleaseClaim::Holds(2_555_000_000_000_000_000))), Some(ReleaseClaim::Holds(2_555_000_000_000_000_000)));
        assert_eq!(open(Some(ReleaseClaim::HoldsNone)), Some(ReleaseClaim::HoldsNone));
        assert_eq!(open(None), None);
    }

    /// The phonebook digest round-trips the sealed tail, and an older build's tail carries none.
    #[test]
    fn pong_tail_book_digest_round_trips() {
        let key = [0x5Au8; 32];
        let open = |book: Option<[u8; 32]>| open_pong_sensitive(&seal_pong_sensitive(&PongTail { sync_records: sample_records(), book, ..Default::default() }, &key).unwrap(), &key).unwrap().book;
        assert_eq!(open(Some([7u8; 32])), Some([7u8; 32]));
        assert_eq!(open(None), None);
    }

#[test]
    fn pong_tail_card_claim_round_trips() {
        let key = [0x5Au8; 32];
        let open = |card: Option<([u8; 32], i64)>| open_pong_sensitive(&seal_pong_sensitive(&PongTail { sync_records: sample_records(), card, ..Default::default() }, &key).unwrap(), &key).unwrap().card;
        assert_eq!(open(Some(([9u8; 32], 2_555_000_000_000_000_000))), Some(([9u8; 32], 2_555_000_000_000_000_000)));
        assert_eq!(open(None), None, "an older build's tail claims no carried document");
    }

    /// A carried document crosses in a card_give whole and comes back the same bytes; a card_want names whose is asked for.
    #[test]
    fn card_frames_round_trip() {
        let kp = fgtw::keys::Keypair::from_seed(&[3u8; 32]);
        let (hp, who) = ([1u8; 32], [2u8; 32]);
        let doc = fgtw::card::build(&kp, &who, 500, false, None, &[fgtw::card::Field { label: "name".into(), value: vec![VsfType::x("Zinnia".into())], key: [4u8; 32] }], &[]).unwrap();
        let give = build_card_give_vsf(&hp, &doc, kp.secret.as_bytes()).unwrap();
        assert_eq!(parse_card_give_vsf(&give).unwrap(), (hp, doc, kp.public.to_bytes()));
        let want = build_card_want_vsf(&hp, &who, kp.secret.as_bytes()).unwrap();
        assert_eq!(parse_card_want_vsf(&want).unwrap(), (hp, who, kp.public.to_bytes()));
        assert!(parse_card_want_vsf(&give).is_err() && parse_card_give_vsf(&want).is_err());
    }

    /// The version exchange on the online edge: two devices' pongs carry their claims, the one holding the newer manifest hands it over in a release_tell that parses back to the same bytes and sender, the receiver verifies and holds it, and its next pong ends the exchange; an older build's claimless pong is never answered.
    #[test]
    fn the_online_edge_exchanges_release_manifests_once() {
        use crate::network::peer_release::{tests::{manifest, verify_test, TEST_SEED}, ReleaseClaim, Relay};
        let key = [0x5Au8; 32];
        let now = vsf::eagle_time_oscillations();
        let bytes = manifest(&TEST_SEED, now - 1, (0, 1 << 20, 0));
        let (desk, mac) = (ed25519_dalek::SigningKey::from_bytes(&[3u8; 32]), ed25519_dalek::SigningKey::from_bytes(&[4u8; 32]));
        let (desk_pk, mac_pk) = (desk.verifying_key().to_bytes(), mac.verifying_key().to_bytes());
        // The desktop polled the host and holds the release; the MacBook holds nothing.
        let mut at_desk = Relay::default();
        let mut at_mac = Relay::default();
        assert!(at_desk.take(verify_test(&bytes, now).unwrap(), None, crate::network::updates::our_version()).newer);
        // The MacBook comes online: its pong to the desktop's ping claims nothing held.
        let tail = seal_pong_sensitive(&PongTail { release: Some(ReleaseClaim::HoldsNone), ..Default::default() }, &key).unwrap();
        let claim = open_pong_sensitive(&tail, &key).unwrap().release.expect("a claim rides the tail");
        assert!(at_desk.heard(mac_pk, claim), "the desktop holds newer: it hands the manifest over");
        let frame = build_release_tell_vsf(&at_desk.held().unwrap().bytes, &desk_pk, &desk.to_bytes()).unwrap();
        let (got, sender) = parse_release_tell_vsf(&frame).unwrap();
        assert_eq!((got.as_slice(), sender), (bytes.as_slice(), desk_pk), "the manifest arrives byte for byte, named by the device that handed it");
        let taken = at_mac.take(verify_test(&got, now).unwrap(), Some(sender), crate::network::updates::our_version());
        assert!(taken.newer && taken.check_due.is_some(), "the MacBook verifies it, holds it, and its update check is due");
        // The MacBook's next pong claims the stamp: the desktop has nothing more to send, and the MacBook never hands it back.
        assert!(!at_desk.heard(mac_pk, ReleaseClaim::Holds(now - 1)));
        assert!(!at_mac.heard(desk_pk, ReleaseClaim::Holds(now - 1)));
        // An older build's tail carries no claim.
        let legacy = seal_pong_sensitive(&PongTail::default(), &key).unwrap();
        assert_eq!(open_pong_sensitive(&legacy, &key).unwrap().release, None);
        // A release_tell is a device-signed envelope: one byte changed and it does not parse.
        let mut touched = frame.clone();
        let at = touched.len() / 2;
        touched[at] ^= 1;
        assert!(parse_release_tell_vsf(&touched).is_err());
    }

    #[test]
    fn chain_pull_held_era_round_trips() {
        let signing = ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]);
        let (pk, sk) = (signing.verifying_key().to_bytes(), signing.to_bytes());
        let tok = [0x42u8; 32];
        let with = build_chain_pull_vsf(&tok, &pk, &sk, Some(5), Some(0xdead_beef)).unwrap();
        let without = build_chain_pull_vsf(&tok, &pk, &sk, None, None).unwrap();
        let (t1, p1, e1, g1, a1) = parse_chain_pull_vsf(&with).unwrap();
        assert_eq!((t1, p1, e1, g1, a1), (tok, pk, Some(5), Some(0xdead_beef), OwnerAsk::default()));
        let (_, _, e0, g0, a0) = parse_chain_pull_vsf(&without).unwrap();
        assert_eq!((e0, g0, a0), (None, None, OwnerAsk::default()), "the legacy ask carries no era, no tag and no owner ask");
        // The owner ask rides additive fields beside the era_pull's own.
        let ask = OwnerAsk { friend_tag: Some(0x8010_78d0), fork: true };
        let asked = build_chain_pull_ask_vsf(&tok, &pk, &sk, Some(13), Some(0x4325_596e), ask).unwrap();
        let (_, _, e2, g2, a2) = parse_chain_pull_vsf(&asked).unwrap();
        assert_eq!((e2, g2, a2), (Some(13), Some(0x4325_596e), ask));
    }

    #[test]
    fn about_is_disclosed_only_when_the_origin_grants_it() {
        // The disclosure policy (Nick 2026-08-31): About is fleet-internal. The builder writes `abt` iff the caller passed Some — a friend-bound tail (None) carries NO about field at all, and the sealed blob must not even contain the string.
        let key = [0x24u8; 32];
        let about = "v0.70.12 \u{b7} deadbeef1234 \u{b7} linux x86_64";
        let with = seal_pong_sensitive(&PongTail { sync_records: sample_records(), about: Some(about.into()), ..Default::default() }, &key).unwrap();
        let without = seal_pong_sensitive(&PongTail { sync_records: sample_records(), ..Default::default() }, &key).unwrap();
        let got = open_pong_sensitive(&with, &key).unwrap().about;
        assert_eq!(got.as_deref(), Some(about), "granted about must round-trip");
        let none = open_pong_sensitive(&without, &key).unwrap().about;
        assert!(none.is_none(), "ungranted about must be ABSENT, not empty");
        assert!(
            !without.windows(about.len()).any(|w| w == about.as_bytes()),
            "ungranted blob must not contain the fingerprint even sealed"
        );
    }

    /// The have-set frames round-trip both directions with the nonce and sealed bytes intact, and the section name alone tells an ask from an answer.
    #[test]
    fn holdings_frames_round_trip() {
        let kp = fgtw::keys::Keypair::from_seed(&[0x6Bu8; 32]);
        let pk = kp.public.to_bytes();
        for kind in [HoldingsKind::Ask, HoldingsKind::Missing, HoldingsKind::Pull] {
            let frame = build_holdings_vsf(kind, &[9u8; 32], vec![1, 2, 3, 4], &pk, kp.secret.as_bytes()).unwrap();
            let ((a, n, sealed), sender) = parse_holdings_vsf(&frame).unwrap();
            assert_eq!((a, n, sealed, sender), (kind, [9u8; 32], vec![1, 2, 3, 4], pk));
        }
        let other = build_attach_have_vsf(&[1u8; 32], &[2u8; 32], &pk, kp.secret.as_bytes()).unwrap();
        assert!(parse_holdings_vsf(&other).is_err());
    }

    /// "Not held here" round-trips, and is never mistaken for the delivered confirmation (nor the reverse).
    #[test]
    fn attach_none_round_trips_and_is_not_attach_have() {
        let kp = fgtw::keys::Keypair::from_seed(&[0x4Eu8; 32]);
        let pk = kp.public.to_bytes();
        let none = build_attach_none_vsf(&[1u8; 32], &[2u8; 32], &pk, kp.secret.as_bytes()).unwrap();
        assert_eq!(parse_attach_none_vsf(&none).unwrap(), (([1u8; 32], [2u8; 32]), pk));
        assert!(parse_attach_have_vsf(&none).is_err());
        let have = build_attach_have_vsf(&[1u8; 32], &[2u8; 32], &pk, kp.secret.as_bytes()).unwrap();
        assert!(parse_attach_none_vsf(&have).is_err());
    }

    /// The departure request and its deny through photon's call shapes over fgtw's codec: the signed build/parse round-trips with intent and salt surviving, a pre-intent request reads intent 0, and the deny names the fleet, the leaver, the salt, the stamp and the denier. The section's bytes against the hand codec are pinned in fgtw (protocol.rs `depart_req_matches_the_hand_codec_and_round_trips`).
    #[test]
    fn depart_req_and_deny_round_trip() {
        let kp = fgtw::keys::Keypair::from_seed(&[0x5Au8; 32]);
        let frame = build_depart_req_vsf(9_999, &[7u8; 64], &kp.public.to_bytes(), kp.secret.as_bytes(), 1, &[3u8; 32]).unwrap();
        let (t, cs, pk, it, salt) = parse_depart_req_vsf(&frame).unwrap();
        assert_eq!((t, cs.len(), pk, it, salt), (9_999, 64, kp.public.to_bytes(), 1, [3u8; 32]));
        let no_intent = build_depart_req_vsf(5, &[1u8; 64], &kp.public.to_bytes(), kp.secret.as_bytes(), 0, &[4u8; 32]).unwrap();
        let (_, _, _, it, salt) = parse_depart_req_vsf(&no_intent).unwrap();
        assert_eq!((it, salt), (0, [4u8; 32]));
        let deny = build_depart_deny_vsf(&[1u8; 32], &[2u8; 32], &[3u8; 32], 9_999, kp.secret.as_bytes()).unwrap();
        assert_eq!(parse_depart_deny_vsf(&deny).unwrap(), ([1u8; 32], [2u8; 32], [3u8; 32], 9_999, kp.public.to_bytes()));
        assert!(parse_depart_req_vsf(&deny).is_err());
        assert!(parse_depart_deny_vsf(&frame).is_err());
    }

    /// The fold-freshness tip: e6 signed round-trip (a negative osc survives — eagle times are signed, and the ek trap taught us width-typed reads die), and absence reads None (legacy sender = no verdict, never a zero sentinel).
    #[test]
    fn bind_req_and_fanout_resp_round_trip() {
        use crate::network::fgtw::fleet::{BindRequest, Egg};
        let kp = fgtw::keys::Keypair::from_seed(&[0x55u8; 32]);
        let hp = [0x66u8; 32];
        let req = BindRequest {
            device_pubkey: kp.public.to_bytes(),
            t: 123_456,
            device_sig: vec![Egg { scheme: fgtw::fleet::scheme::ED25519, sig: vec![9u8; 64] }],
            plate: None,
            plate_kind: fgtw::fleet::plate::UNSTATED,
            bundle: None,
            identity_sig: vec![8u8; 64],
            nfc_hash: [7u8; 32],
        };
        let frame = build_bind_req_vsf(&req, &hp, kp.secret.as_bytes()).unwrap();
        let (h, back, pk) = parse_bind_req_vsf(&frame).unwrap();
        assert_eq!((h, pk), (hp, kp.public.to_bytes()));
        assert_eq!(back, req, "the request must come back field for field");
        let blob = vec![0xCDu8; 3000];
        let f = build_fanout_resp_vsf(&hp, &blob, &kp.public.to_bytes(), kp.secret.as_bytes()).unwrap();
        let (h, b, pk) = parse_fanout_resp_vsf(&f).unwrap();
        assert_eq!((h, b, pk), (hp, blob, kp.public.to_bytes()));
    }

    #[test]
    fn fleet_req_and_resp_round_trip() {
        let kp = fgtw::keys::Keypair::from_seed(&[0x33u8; 32]);
        let hp = [0x44u8; 32];
        let req = build_fleet_req_vsf(&hp, &kp.public.to_bytes(), kp.secret.as_bytes()).unwrap();
        assert_eq!(parse_fleet_req_vsf(&req).unwrap(), (hp, kp.public.to_bytes()));
        // The chain rides as opaque bytes — a complete VSF document of its own; here any bytes, the parser does not look inside.
        let chain = vec![0xABu8; 20_000];
        let resp = build_fleet_resp_vsf(&hp, &chain, &kp.public.to_bytes(), kp.secret.as_bytes()).unwrap();
        let (h, ch, pk) = parse_fleet_resp_vsf(&resp).unwrap();
        assert_eq!((h, ch.len(), pk), (hp, 20_000, kp.public.to_bytes()));
        assert_eq!(ch, chain);
        assert!(parse_fleet_resp_vsf(&req).is_err(), "a req is not a resp");
    }

    #[test]
    fn ftip_round_trips_and_absent_reads_none() {
        let key = [0x51u8; 32];
        let with = seal_pong_sensitive(&PongTail { sync_records: sample_records(), fleet_tip: Some(-42), ..Default::default() }, &key).unwrap();
        let t = open_pong_sensitive(&with, &key).unwrap().fleet_tip;
        assert_eq!(t, Some(-42), "negative e6 must survive");
        let big = seal_pong_sensitive(&PongTail { sync_records: sample_records(), fleet_tip: Some(i64::MAX / 2), ..Default::default() }, &key).unwrap();
        let t = open_pong_sensitive(&big, &key).unwrap().fleet_tip;
        assert_eq!(t, Some(i64::MAX / 2));
        let without = seal_pong_sensitive(&PongTail { sync_records: sample_records(), ..Default::default() }, &key).unwrap();
        let none = open_pong_sensitive(&without, &key).unwrap().fleet_tip;
        assert!(none.is_none(), "absent ftip must read None — no verdict from a legacy tail");
    }

    #[test]
    fn sealed_pong_round_trips_and_wire_never_leaks() {
        let key = [0x42u8; 32];
        let records = sample_records();
        let name = "Ada Lovelace";
        let pin = [0x77u8; 64];
        let blob = seal_pong_sensitive(&PongTail { sync_records: records.clone(), display_name: Some(name.into()), avatar_pin: Some(pin), about: Some("v0.0.0 \u{b7} test \u{b7} os arch".into()), fleet_tip: Some(2_555_000_000_000_000_000), ..Default::default() }, &key).unwrap();
        let bytes = sealed_pong(Some(blob)).signed_bytes(&crate::network::fgtw::Keypair::from_seed(&[7u8; 32]));
        assert!(!bytes.is_empty());

        // The leak this fix exists for: none of the sensitive material may appear in the wire bytes — not the pin, not the name, not a conversation token.
        assert!(
            !bytes.windows(pin.len()).any(|w| w == &pin[..]),
            "avatar pin leaked in plaintext"
        );
        assert!(
            !bytes.windows(name.len()).any(|w| w == name.as_bytes()),
            "display name leaked in plaintext"
        );
        for r in &records {
            assert!(
                !bytes.windows(32).any(|w| w == &r.conversation_token[..]),
                "conversation token leaked in plaintext"
            );
        }

        match FgtwMessage::from_vsf_bytes(&bytes).expect("parse sealed pong") {
            FgtwMessage::StatusPong {
                observed_addr,
                sealed,
                ..
            } => {
                // Nothing of the tail rides in the open; the obs echo does.
                assert_eq!(observed_addr, Some("203.0.113.9:4383".parse().unwrap()));
                // The right pairwise key recovers everything.
                let tail = open_pong_sensitive(&sealed.expect("sealed tail present"), &key)
                    .expect("open with right key");
                assert_eq!(tail.sync_records, records);
                assert_eq!(tail.display_name.as_deref(), Some(name));
                assert_eq!(tail.avatar_pin, Some(pin));
                assert_eq!(tail.fleet_tip, Some(2_555_000_000_000_000_000), "fleet tip must round-trip thru the sealed tail");
            }
            other => panic!("expected StatusPong, got {:?}", other),
        }
    }

    #[test]
    fn sealed_pong_wrong_key_yields_absent_fields_not_error() {
        let blob = seal_pong_sensitive(
            &PongTail {
                sync_records: sample_records(),
                display_name: Some("Ada".into()),
                avatar_pin: Some([0x77u8; 64]),
                ..Default::default()
            },
            &[0x42u8; 32],
        )
        .unwrap();
        let bytes = sealed_pong(Some(blob)).signed_bytes(&crate::network::fgtw::Keypair::from_seed(&[7u8; 32]));
        // The pong itself still parses (presence must land) — only the tail refuses.
        match FgtwMessage::from_vsf_bytes(&bytes)
            .expect("pong parse must not fail on an unopenable tail")
        {
            FgtwMessage::StatusPong { sealed, .. } => {
                assert!(
                    open_pong_sensitive(&sealed.expect("tail rode the wire"), &[0x43u8; 32])
                        .is_err(),
                    "wrong key must not open the tail"
                );
            }
            other => panic!("expected StatusPong, got {:?}", other),
        }
    }

    #[test]
    fn tail_less_pong_round_trips() {
        // No pairwise key for the pinger → the pong goes out with no sensitive tail at all; presence still works.
        let bytes = sealed_pong(None).signed_bytes(&crate::network::fgtw::Keypair::from_seed(&[7u8; 32]));
        match FgtwMessage::from_vsf_bytes(&bytes).expect("parse tail-less pong") {
            FgtwMessage::StatusPong {
                sealed,
                ..
            } => {
                assert!(sealed.is_none());
            }
            other => panic!("expected StatusPong, got {:?}", other),
        }
    }
}

#[cfg(test)]
mod local_ip_absent_tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    /// A peer with NO local_ip must not poison the batch. `local_ip` is absent for any peer whose LAN address we never learned -- the common case -- and it encodes as a zero-length tensor. A vsf decoder bug routed that empty tensor into the multi-dim path, which then read the ',' delimiter after it as a shape; because one bad value fails the whole section, ONE such peer made the entire PhonebookResponse unparseable and the receiver silently dropped every peer in it.
    ///
    /// The existing round-trip test set `local_ip = Some(..)` on every fixture, so the absent case -- the one that actually dominates the wire -- was never exercised. It is now.
    #[test]
    fn phonebook_response_round_trips_a_peer_with_no_local_ip() {
        let sk = SigningKey::from_bytes(&[5u8; 32]);
        let pubkey = DevicePubkey::from_bytes(sk.verifying_key().to_bytes());
        let mut absent = PeerRecord::new([1u8; 32], pubkey, "203.0.113.9:4383".parse().unwrap());
        absent.last_seen = 1000;
        absent.local_ip = None;
        absent.sign(&sk);

        // Mixed batch: the absent-local_ip row sits FIRST, so if it over-reads it takes the signed row after it down too -- which is exactly how this presented in the field.
        let sk2 = SigningKey::from_bytes(&[22u8; 32]);
        let pk2 = DevicePubkey::from_bytes(sk2.verifying_key().to_bytes());
        let mut with_local = PeerRecord::new([2u8; 32], pk2, "198.51.100.4:4383".parse().unwrap());
        with_local.last_seen = 2000;
        with_local.local_ip = Some("192.168.1.7".parse().unwrap());
        with_local.sign(&sk2);
        let resp = FgtwMessage::PhonebookResponse {
            timestamp: 999,
            responder_pubkey: DevicePubkey::from_bytes([7u8; 32]),
            provenance_hash: [0x11; 32],
            peers: vec![absent.clone(), with_local.clone()],
        };

        match FgtwMessage::from_vsf_bytes(&resp.signed_bytes(&crate::network::fgtw::Keypair::from_seed(&[7u8; 32])))
            .expect("a batch must survive an absent local_ip")
        {
            FgtwMessage::PhonebookResponse { peers, .. } => {
                assert_eq!(peers.len(), 2, "both peers, not zero and not one");
                assert_eq!(peers[0].local_ip, None, "empty tensor parses back to None");
                assert_eq!(
                    peers[1].local_ip, with_local.local_ip,
                    "the row AFTER it is intact"
                );
                // The signature is over signing_bytes, which treats None as the empty string -- so a record with no local_ip still verifies, and can therefore still be merged.
                assert!(
                    peers[0].verify(),
                    "an absent local_ip must not break the self-signature"
                );
                assert!(peers[1].verify());
            }
            other => panic!("expected PhonebookResponse, got {other:?}"),
        }
    }
    /// A pigeon_chunk round-trips and is a DISTINCT frame from attach_chunk — the section name is what keeps a pigeon out of the vault-install router. Same key/index/bytes, different claim.
    #[test]
    fn pigeon_chunk_is_its_own_frame() {
        let kp = crate::network::fgtw::derive_device_keypair(b"pigeon-test-seed");
        let (pk, sk) = (*kp.public.as_bytes(), *kp.secret.as_bytes());
        let tok = [0x11u8; 32];
        let hash = [0x22u8; 32];
        let sealed = vec![0x5Au8; 4096];
        let frame = build_pigeon_chunk_vsf(&tok, &hash, 7, sealed.clone(), 1_000_000, Some(&[0x33u8; 50]), &pk, &sk).expect("build");
        let (f, signer) = parse_pigeon_chunk_vsf(&frame).expect("parse");
        assert_eq!((f.tok, f.hash, f.index, f.sealed), (tok, hash, 7, sealed));
        assert_eq!((f.size, f.sealed_name), (Some(1_000_000), Some(vec![0x33u8; 50])), "the frame self-describes");
        assert_eq!(signer, pk, "the signer is recoverable for the trust gate");
        // The router must not confuse the two: an attach parser rejects a pigeon frame and vice versa.
        assert!(parse_attach_chunk_vsf(&frame).is_err(), "a pigeon_chunk must not parse as attach_chunk — that is what keeps it off the vault-install path");
        // A repair ask round-trips its slot list, and is no other frame.
        let want = build_pigeon_want_vsf(&tok, &hash, &[0, 3, 1382], &pk, &sk).expect("want");
        let ((wtok, whash, slots), wsigner) = parse_pigeon_want_vsf(&want).expect("parse want");
        assert_eq!((wtok, whash, slots, wsigner), (tok, hash, vec![0, 3, 1382], pk));
        assert!(parse_pigeon_ack_vsf(&want).is_err() && parse_pigeon_chunk_vsf(&want).is_err());
    }

    /// A document of the fleet's bridge rides its frame unchanged, the frame names its sender, and it is no other frame: a refusal (a datagram) and a piece of a blob (a PT transfer) alike.
    #[test]
    fn a_fleet_bridge_frame_carries_its_document_and_names_its_sender() {
        let kp = crate::network::fgtw::derive_device_keypair(b"fleet-bridge-test-seed");
        let (pk, sk) = (*kp.public.as_bytes(), *kp.secret.as_bytes());
        let refusal = fgtw::bridge::refused(fgtw::bridge::Why::RemoteOff).expect("refusal");
        let piece = fgtw::bridge::blob_pieces(3, fgtw::bridge::BlobWay::Answer, &vec![0xA5u8; fgtw::bridge::PIECE_MOST]).expect("pieces").remove(0);
        for doc in [refusal, piece] {
            let frame = build_fleet_bridge_vsf(&doc, &pk, &sk).expect("build");
            assert_eq!(parse_fleet_bridge_vsf(&frame).expect("parse"), (doc.clone(), pk));
            assert!(fgtw::bridge::carries(&doc).is_some());
            assert!(parse_pigeon_want_vsf(&frame).is_err() && parse_pigeon_chunk_vsf(&frame).is_err());
            // One flipped byte of the carried document and the envelope no longer verifies.
            let mut bent = frame.clone();
            let at = bent.len() - 1 - (1 << 7);
            bent[at] ^= 1;
            assert!(parse_fleet_bridge_vsf(&bent).is_err());
        }
    }
}

#[cfg(test)]
mod grp_relay_tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    /// MEMBER RELAY's wire frame: the original frame rides byte for byte under the relayer's signature, and a changed byte anywhere is refused.
    #[test]
    fn a_relay_carries_the_original_frame_and_refuses_tampering() {
        let sk = SigningKey::from_bytes(&[9u8; 32]);
        let (pk, sec) = (sk.verifying_key().to_bytes(), sk.to_bytes());
        let token = [7u8; 32];
        let inner: Vec<u8> = (0..300u32).map(|b| (b % 251) as u8).collect();
        let framed = build_grp_relay_vsf(&token, &inner, &pk, &sec).expect("build");
        let ((tok, got), relayer) = parse_grp_relay_vsf(&framed).expect("parse");
        assert_eq!((tok, got.as_slice(), relayer), (token, inner.as_slice(), pk));
        let mut bent = framed.clone();
        let at = bent.len() - 40;
        bent[at] ^= 1;
        assert!(parse_grp_relay_vsf(&bent).is_err(), "a changed byte must not verify");
    }
}

/// Build an `avatar_want` — "send me your copy of friend `who`'s avatar", to a sibling device of ours (fgtw::protocol::avatar_want).
pub fn build_avatar_want_vsf(handle_proof: &[u8; 32], who: &[u8; 32], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    fgtw::protocol::avatar_want(handle_proof, who, &envelope_signer(device_secret), vsf::eagle_time_oscillations())
}

/// Parse + verify an `avatar_want`: (handle proof, the friend's party id, sender device pubkey).
pub fn parse_avatar_want_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], [u8; 32], [u8; 32]), String> {
    frame_eggs_ok(vsf_bytes)?;
    fgtw::protocol::parse_avatar_want(vsf_bytes)
}

/// Build a `card_want`: "send me the carried document of the person `who`" (fgtw::protocol::card_want).
pub fn build_card_want_vsf(handle_proof: &[u8; 32], who: &[u8; 32], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    fgtw::protocol::card_want(handle_proof, who, &envelope_signer(device_secret), vsf::eagle_time_oscillations())
}

/// Parse + verify a `card_want`: (the asker's handle proof, whose document, sender device pubkey).
pub fn parse_card_want_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], [u8; 32], [u8; 32]), String> {
    frame_eggs_ok(vsf_bytes)?;
    fgtw::protocol::parse_card_want(vsf_bytes)
}

/// Build a `card_give`: a carried document, whole (fgtw::protocol::card_give).
pub fn build_card_give_vsf(handle_proof: &[u8; 32], doc: &[u8], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    fgtw::protocol::card_give(handle_proof, doc, &envelope_signer(device_secret), vsf::eagle_time_oscillations())
}

/// Parse + verify a `card_give`: (the sender's handle proof, the carried document, sender device pubkey).
pub fn parse_card_give_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], Vec<u8>, [u8; 32]), String> {
    frame_eggs_ok(vsf_bytes)?;
    fgtw::protocol::parse_card_give(vsf_bytes)
}

/// Build an `avatar_give` — friend `who`'s avatar as we hold it, sealed for one sibling device (fgtw::protocol::avatar_give).
pub fn build_avatar_give_vsf(handle_proof: &[u8; 32], who: &[u8; 32], sealed: &[u8], device_secret: &[u8; 32]) -> Result<Vec<u8>, String> {
    fgtw::protocol::avatar_give(handle_proof, who, sealed, &envelope_signer(device_secret), vsf::eagle_time_oscillations())
}

/// Parse + verify an `avatar_give`: (handle proof, the friend's party id, the sealed avatar, sender device pubkey).
pub fn parse_avatar_give_vsf(vsf_bytes: &[u8]) -> Result<([u8; 32], [u8; 32], Vec<u8>, [u8; 32]), String> {
    frame_eggs_ok(vsf_bytes)?;
    fgtw::protocol::parse_avatar_give(vsf_bytes)
}

/// The flag day of 2026-12-22 (security audit NET-04, NET-05): every frame from the status ping down is a device-signed envelope, read only when its whole-file signature verifies.
#[cfg(test)]
mod signed_frame_tests {
    use super::*;
    use crate::network::fgtw::Keypair;
    use crate::types::DevicePubkey;

    fn key() -> Keypair {
        Keypair::from_seed(&[7u8; 32])
    }

    fn me() -> DevicePubkey {
        DevicePubkey::from_bytes(key().public.to_bytes())
    }

    /// The second egg is checked: once a chain held here declares a lattice key for a device, a frame from it must carry that key's egg and the egg must verify; the anchor alone is a stripped frame, and an egg of the other lattice scheme means our copy of its chain is the old one.
    #[test]
    fn a_frame_is_held_to_the_lattice_key_its_signer_declared() {
        use crate::network::fgtw::fleet::{self, FleetSigner, SigningBundle};
        let falcon = SigningBundle::derive(b"frame-egg-test-machine");
        let spirix = falcon.on_spirix().unwrap();
        let device = falcon.keypair().public.to_bytes();
        let ping = FgtwMessage::StatusPing { timestamp: 11, sender_pubkey: DevicePubkey::from_bytes(device), provenance_hash: [1; 32] };
        let photon = FgtwMessage::ChatMessage { timestamp: 13, conversation_token: [3; 32], lane: [4; 32], prev_msg_hp: [5; 32], ciphertext: vec![6; 48], sender_pubkey: DevicePubkey::from_bytes(device), era: Some(7) };
        let by_falcon = photon.signed_with(&falcon).unwrap();
        let by_spirix = photon.signed_with(&spirix).unwrap();
        let by_anchor = photon.signed_with(falcon.keypair()).unwrap();
        // A ping goes out with the anchor alone whatever the signer holds, and fits well inside half a kilobyte.
        let ping_sent = ping.signed_with(&falcon).unwrap();
        assert!(ping_sent.len() < 1 << 9, "a ping carries one egg ({} bytes)", ping_sent.len());
        // The device's own Ed25519 egg beside a Falcon egg made with some other key: what a holder of the Ed25519 key alone could build.
        struct Mixed(SigningBundle, SigningBundle);
        impl FleetSigner for Mixed {
            fn keypair(&self) -> &Keypair {
                self.0.keypair()
            }
            fn eggs(&self, msg: &[u8], schemes: fgtw::fleet::scheme::Mask) -> Vec<fgtw::fleet::Egg> {
                let mut eggs = self.0.keypair().eggs(msg, schemes);
                eggs.extend(self.1.eggs(msg, schemes).into_iter().filter(|e| e.scheme != fgtw::fleet::scheme::ED25519));
                eggs
            }
            fn bundle(&self) -> Option<fgtw::pq::KeyBundle> {
                self.0.bundle()
            }
        }
        let other = Mixed(falcon.clone(), SigningBundle::derive(b"frame-egg-test-other"));
        let by_other_falcon = photon.signed_with(&other).unwrap();
        // A ping built with a lattice egg all the same, a good one and a forged one: an egg that is there is checked.
        let ping_with = |signer: &dyn FleetSigner| {
            let mut section = vsf::VsfSection::new("ping");
            section.add_field("ask", VsfType::hb(vec![1; 32]));
            fgtw::pq::signed_frame(section, signer, 11).unwrap()
        };
        let (ping_good_egg, ping_forged_egg) = (ping_with(&falcon), ping_with(&other));

        // No chain held for the device: each stands on its Ed25519 anchor.
        for frame in [&by_falcon, &by_spirix, &by_anchor, &by_other_falcon] {
            assert!(FgtwMessage::from_vsf_bytes(frame).is_ok());
        }

        // Its chain is held, with the Falcon bundle declared.
        let mut chain = fgtw::fleet::MembershipBlob::genesis(&falcon, [0x51; 32], &[0x52; 32], 100);
        chain.declare(&falcon, 150);
        assert!(fleet::hold_chain(&chain));
        assert!(FgtwMessage::from_vsf_bytes(&by_falcon).is_ok());
        assert!(FgtwMessage::from_vsf_bytes(&by_anchor).is_err(), "the anchor alone is a stripped frame");
        assert!(FgtwMessage::from_vsf_bytes(&ping_sent).is_ok(), "a ping stands on its anchor");
        assert!(FgtwMessage::from_vsf_bytes(&ping_good_egg).is_ok());
        assert!(FgtwMessage::from_vsf_bytes(&ping_forged_egg).is_err(), "a lattice egg on a ping is checked when it is there");
        assert!(FgtwMessage::from_vsf_bytes(&by_other_falcon).is_err(), "a Falcon egg under another key is refused, good anchor or not");
        assert!(!fleet::take_moved().contains(&device));
        assert!(FgtwMessage::from_vsf_bytes(&by_spirix).is_err(), "an egg under a key the held chain does not name proves nothing");
        assert!(fleet::take_moved().contains(&device), "and the signer is owed a fresh read of its chain");
        assert!(FgtwMessage::from_vsf_bytes(&by_spirix).is_err());
        assert!(!fleet::take_moved().contains(&device), "raised once");

        // The chain with its Spirix Declare arrives: the device is held to the new key and its Falcon eggs count no more.
        chain.declare(&spirix, 300);
        assert!(fleet::hold_chain(&chain));
        assert!(FgtwMessage::from_vsf_bytes(&by_spirix).is_ok());
        assert!(FgtwMessage::from_vsf_bytes(&by_falcon).is_err());
        assert!(FgtwMessage::from_vsf_bytes(&by_anchor).is_err());
    }

    /// One of each signed kind.
    fn every_kind() -> Vec<FgtwMessage> {
        let obs: SocketAddr = "203.0.113.9:4383".parse().unwrap();
        vec![
            FgtwMessage::StatusPing { timestamp: 11, sender_pubkey: me(), provenance_hash: [1; 32] },
            FgtwMessage::StatusPong { timestamp: 12, responder_pubkey: me(), provenance_hash: [2; 32], observed_addr: Some(obs), sealed: Some(vec![9; 40]) },
            FgtwMessage::ChatMessage { timestamp: 13, conversation_token: [3; 32], lane: [4; 32], prev_msg_hp: [5; 32], ciphertext: vec![6; 48], sender_pubkey: me(), era: Some(7) },
            FgtwMessage::MessageAck { timestamp: 14, conversation_token: [3; 32], acked_eagle_time: 13, plaintext_hash: [8; 32], sender_pubkey: me() },
            FgtwMessage::PhonebookRequest { timestamp: 15, sender_pubkey: me(), provenance_hash: [9; 32] },
            FgtwMessage::PhonebookResponse { timestamp: 16, responder_pubkey: me(), provenance_hash: [9; 32], peers: Vec::new() },
            FgtwMessage::AvatarRequest { timestamp: 17, sender_pubkey: me(), provenance_hash: [10; 32] },
            FgtwMessage::AvatarResponse { timestamp: 18, responder_pubkey: me(), provenance_hash: [11; 32], avatar_vsf: vec![12; 64] },
            FgtwMessage::Reflect { timestamp: 19, sender_pubkey: me(), provenance_hash: [13; 32] },
            FgtwMessage::ReflectResponse { timestamp: 20, responder_pubkey: me(), provenance_hash: [13; 32], observed_addr: obs },
            FgtwMessage::PunchProbe { timestamp: 21, sender_pubkey: me(), provenance_hash: [14; 32] },
            FgtwMessage::PunchProbeAck { timestamp: 22, responder_pubkey: me(), provenance_hash: [14; 32], observed_addr: obs },
        ]
    }

    /// What a reader takes from a frame: its kind, stamp, sender and correlator.
    fn read(m: &FgtwMessage) -> (std::mem::Discriminant<FgtwMessage>, i64, DevicePubkey, Option<[u8; 32]>) {
        let d = std::mem::discriminant(m);
        match m {
            FgtwMessage::StatusPing { timestamp, sender_pubkey, provenance_hash }
            | FgtwMessage::PhonebookRequest { timestamp, sender_pubkey, provenance_hash }
            | FgtwMessage::AvatarRequest { timestamp, sender_pubkey, provenance_hash }
            | FgtwMessage::Reflect { timestamp, sender_pubkey, provenance_hash }
            | FgtwMessage::PunchProbe { timestamp, sender_pubkey, provenance_hash } => (d, *timestamp, sender_pubkey.clone(), Some(*provenance_hash)),
            FgtwMessage::StatusPong { timestamp, responder_pubkey, provenance_hash, .. }
            | FgtwMessage::PhonebookResponse { timestamp, responder_pubkey, provenance_hash, .. }
            | FgtwMessage::AvatarResponse { timestamp, responder_pubkey, provenance_hash, .. }
            | FgtwMessage::ReflectResponse { timestamp, responder_pubkey, provenance_hash, .. }
            | FgtwMessage::PunchProbeAck { timestamp, responder_pubkey, provenance_hash, .. } => (d, *timestamp, responder_pubkey.clone(), Some(*provenance_hash)),
            FgtwMessage::ChatMessage { timestamp, sender_pubkey, .. } | FgtwMessage::MessageAck { timestamp, sender_pubkey, .. } => (d, *timestamp, sender_pubkey.clone(), None),
            other => panic!("not a signed kind: {other:?}"),
        }
    }

    #[test]
    fn every_signed_kind_round_trips_with_its_stamp_sender_and_correlator() {
        for m in every_kind() {
            let bytes = m.signed_bytes(&key());
            assert!(!bytes.is_empty(), "{m:?} did not build");
            let back = FgtwMessage::from_vsf_bytes(&bytes).unwrap_or_else(|e| panic!("{m:?} did not parse: {e}"));
            assert_eq!(read(&back), read(&m));
        }
    }

    /// No byte of a frame can be changed and the frame still be taken: not the ciphertext, the lane or the era of a photon (NET-05), nor the stamp of anything (NET-04).
    #[test]
    fn a_changed_byte_anywhere_is_refused() {
        for m in every_kind() {
            let good = m.signed_bytes(&key());
            for at in 4..good.len() {
                let mut bad = good.clone();
                bad[at] ^= 1;
                assert!(FgtwMessage::from_vsf_bytes(&bad).is_err(), "byte {at} of {m:?} changed and the frame was still taken");
            }
        }
    }

    /// The sender a reader sees is the device that signed, whatever key the variant named.
    #[test]
    fn the_signer_is_the_sender() {
        let claimed = FgtwMessage::StatusPing { timestamp: 1, sender_pubkey: DevicePubkey::from_bytes([0xAA; 32]), provenance_hash: [1; 32] };
        match FgtwMessage::from_vsf_bytes(&claimed.signed_bytes(&key())).unwrap() {
            FgtwMessage::StatusPing { sender_pubkey, .. } => assert_eq!(sender_pubkey, me()),
            other => panic!("wrong variant {other:?}"),
        }
    }

    /// The form of before the flag day, a signature over the header's hash alone, is not read: a legacy frame is dropped, never parsed.
    #[test]
    fn the_header_signed_form_is_refused() {
        let hash = [0xCC; 32];
        for name in ["ping", "pong", "msg", "ack", "pb_req", "pb_resp", "av_req", "av_resp", "reflect", "reflect_resp", "punch", "punch_ack"] {
            let old = vsf::VsfBuilder::new()
                .creation_time_oscillations(44_444)
                .provenance_hash(hash)
                .signature_ed25519(key().public.to_bytes(), key().sign(&hash).to_bytes())
                .add_section(name, vec![])
                .build()
                .unwrap();
            assert!(FgtwMessage::from_vsf_bytes(&old).is_err(), "a header-signed {name} was read");
        }
    }

    /// An unsigned kind handed to the signed door, and a signed kind to the unsigned one, are both mistakes of ours and say so.
    #[test]
    #[should_panic(expected = "signed frame")]
    fn a_signed_kind_does_not_leave_unsigned() {
        let _ = FgtwMessage::StatusPing { timestamp: 1, sender_pubkey: me(), provenance_hash: [1; 32] }.to_vsf_bytes();
    }
}
