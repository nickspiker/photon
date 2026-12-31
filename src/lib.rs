// PHOTON SOURCE MAP — one readable line per file. Keep updated when files or major pub items change.
//
// lib.rs   — constants (PHOTON_PORT=4383, PHOTON_PORT_FALLBACK=3546, MULTICAST_PORT=4384, OSC_PER_SEC, KBUCKET_STALE_OSC=1h), always-on VSF logging sink (16 MiB + jittered 24–48h caps, name-scrubbed), and helpers: init_logging/log/log_at/clear_log/snapshot_log_bytes/log_size_bytes/read_log_from/install_log_bridge, LogRecord + parse_log_records (shared record decode: photonlog bin + the in-app Diagnostics viewer), fp(public_id) (non-PII log label), dozenal helpers (DOZENAL_NAMES, NumBase + num_base/dms_ui, dms_log/dms_age (an OSCILLATION count, floor glyphs)/dms_size/dms_length DMS doubling counts as a pure logarithm, next_fine_edge (the oscillation at which a live age's last digit next ticks — the wake edge), live_since (the since-opened counter, shared by render and tick), day_share_glyphs/next_day_share_edge/fraction_of_day/fmt_clock (time of day as a fixed-width SHARE of today, the inksurf clock; hex = seconds since midnight), local_datetime + fmt_when (an absolute stamp, always the whole date: dozenal `year month-glyph day weekday .share`, hex = the raw oscillation stamp), link_rtt_label (a round trip as a duration), doublings_of + dms_fine (a ratio's floored doubling count, and the four-digit fine form with fraction-of-a-doubling digits), the one-atom anchors LIGHT_METRES_PER_SECOND/PROTIUM_KG/HYDROGEN_LINE_KELVIN for the Base page's imagined speed/temperature/mass ladders, hex_seconds_ms/fmt_halves/unit_size hex-linear renders, fmt_mag (THE quantity render: every count a doubling count in dozenal, spirix lb + glyph-flagged digits, zero answered by spirix's own escape class), fmt_share (the other and only other form: a proportion as a radix point and its digits, integer base twelve so a third stays exactly .Tera), rep_reading + rep_support (reputation in log form: signed doublings of praise over dings with a +1 prior, and the doubling count of everyone who spoke), dozenal_glyphs UI / dozenal_spell read-aloud / dozenal_words camelCase log form, deglyph_for_log), jitter/jitter_dur (anti-thundering-herd 50–100% pad), module re-exports. main.rs  — winit event loop, window creation, tokio async runtime.
//
// crypto/
//   mod.rs          — pin_in_ram (mlock / VirtualLock a long-lived secret at a fixed address: the device secret, the blob name key, the fleet key's RAM copy) and no_core_dumps (RLIMIT_CORE 0, Linux not dumpable), both CSTV-08.
//   blind.rs        — friend-blinded private identity secret S (RAM-only, never persisted): PrivateS{None,Provisional,Live}, derive_blind_pad (per-device+friend OTP pad), make/open_blind_blob ((S⊕pad)‖check, fail-closed), s_check/s_id (tamper commitment + 4-byte tag epoch), seal/open_sibling_s (kete-AEAD S-transfer to a sibling).
//   chain.rs        — the braid: rolling-chain encryption (512-link, 16KB; see docs/braid.md). Chain, advance() (weaves ≤2 prior peer strands), BRAID_V1/V2 + strand_value/strand_bytes (v2 weaves a 32-byte value per strand), derive_salt, generate/verify_ack_proof, encrypt/decrypt_layers.
//   clutch.rs       — 8-algorithm parallel key ceremony: smear_hash, derive_conversation_token, derive_ceremony_instance, spaghettify, sibling_party_id (device-derived fleet-weave party id), offer provenance (prior + braid claims), agreed_braid.
//   era.rs          — the LIGHT ERA RATCHET: hybrid KEM (ML-KEM-1024 + X25519 + HQC-256) era_keygen/era_encapsulate/era_decapsulate, derive_era_fresh/derive_era_transcript/derive_era_keys (next era = KDF(old root ‖ old hk ‖ fresh ‖ transcript)), join_mint_secrets (a group join mint's nonce + fresh from the era it is answered in, so every answer in era N mints one N+1), EraSignal Init/Resp/Nudge row grammar, LIGHT_RATCHET_CADENCE_ROWS=256. EraDecapKeys — the GROUP-persisted decap bundle (export_decaps/era_decapsulate_molecule): a published bundle must open a wrap minted while the device slept.
//   handle_proof.rs — memory-hard handle attestation (~1s); re-exports ihi::handle_proof.
//   photon_keys.rs  — PhotonKeys: what the messenger holds of the person (its alias, the handle proof, the pinned identity key, the binding, the legacy seed until this device speaks the alias); ferros docs/PHOTON.md "Photon's own key: the migration".
//   log_seal.rs     — submitted logs sealed to the maintainer's log key alone (ephemeral X25519 + XChaCha20-Poly1305), filed under the handle proof; ferros docs/PHOTON.md M6.
//   self_verify.rs  — Ed25519 binary signature verification: AUTHOR_PUBKEY, SYSTEM_PUBKEYS, is_system_pubkey, verify_binary_hash, verify_file (update downloads — verify BEFORE exec).
//   shards.rs       — social recovery key sharding (TODO).
//
// network/
//   fgtw/           — Fractal Gradient Trust Web (the Kademlia pieces in node.rs are unused scaffolding; docs/phonebook-web.md). blob.rs, octopus.rs (the Octopus page's signed view / clear / nuke ops on fgtw.org), bootstrap.rs (load_bootstrap_peers), fingerprint.rs (derive_device_keypair/get_machine_fingerprint, select_desktop_root: the strict root priority, TPM papers then the machine identity; Keypair lives in the fgtw crate), node.rs (routing table/k-buckets), peer_store.rs (PeerStore).
//     protocol.rs   — VSF FGTW+CLUTCH frames: FgtwMessage, PeerRecord (self-signed), hist_req/hist_page (friend-history), friend_knock (consent-gate add-intent), chain_reset (sibling fork repair), blind_put/ack/get/srv (friend-blinded S), av_req/av_resp (P2P avatar), reflect/reflect_resp (STUN reflection), grp_relay (a group member hands another member's original signed frame to a member device that missed it), fleet_req/fleet_resp (a handle's membership chain asked for and carried over the mesh), bind_req (a joiner's binding request handed straight to a sponsor), fanout_resp (a fan-out handed to the newcomer and the siblings); seal/open_pong_sensitive (pong's sync rows + name + avatar pin AEAD-sealed as an inner `pongsec` section under the pairwise pong key — the obs echo alone stays plaintext); all via canonical sign_file + read_verified.
//     fleet.rs      — photon's binding to the fgtw crate (the pure logic lives there, shared by every app + the worker): PhotonTransport (pooled reqwest) + PhotonSealer (roster AEAD) injected into fgtw::client wrappers. Crate side: fgtw::fleet (MembershipBlob genesis/add/depart/fold — fold IS the auth rule: bilateral add via consent egg, self-signed departure only; BindRequest + bindreq_signing_bytes), fgtw::fanout (fleet-key seal/recover/rotate + fanout_needs_rotation, the §14.2 removal-rotates sentinel), fgtw::fstate (roster codec), fgtw::pair (masked device words). Photon wrappers: current_members[_with_ts|_verified], bind_device (consent-carrying), depart_device, bindreq_put/list/withdraw, rotate_fleet_key, push/pull_roster. The chains and fan-outs HELD on the device (peers-first, seed-last — docs/peers-are-fgtw.md Phase A′): held_chain/hold_chain/adopt_chain_bytes with fetch() serving the held copy when the seed is down, bind_device_held, make_bind_request/bindreq_post, fanout_grow_held/fanout_open_blob.
//     alias.rs      — Photon's alias where Photon carries FGTW (PHOTON.md steps 1-2): settle pulls the fleet's space (the vault keeps it), derives the person key from the identity seed (fgtw::person::derived; never minted, never read from the space), derives the alias (fgtw::alias::PHOTON_*), signs this device's binding; Prefs = the person's number base and language in that space (fgtw::prefs): set_prefs writes a choice, seed_prefs reads them for the UI and moves in what the fleet settings kept (dated pin), take_prefs hands them to the tick; join_list puts this device in the alias's device list at fgtw.org (ferros's Photon too, with the keys it was handed).
//     relay.rs      — the relay SEND half: send_via_relay[_sync] signs a `relay` VSF (recipient kx + payload v'r') and POSTs it to fgtw.org, where the PipeHub DO forwards it live down the recipient's WebSocket (no R2, no mailbox, no polling). The RECEIVE half is a WebSocket the status task holds open to fgtw.org/pipe?dev=<our device>; its first frame is the seed's signed challenge, which pipe_answer answers with our device key before the seed carries anything down it (fgtw::pipe's open handshake); each frame is injected into the receiver's select! tagged RELAY_ADDR so the whole data plane — CLUTCH, ping/pong presence, chat, acks — rides the real dispatch. See network/status.rs (pipe task + relay_reply).
//     card.rs       — the person's card and the document their contacts carry (fgtw::card): CardView = the card's facts for the UI (take_view), change/seed write them into the held space (seed moves in what the fleet settings kept, dated pin), build seals our own carried document and keeps it when it should replace the held one, take_own / take_contact keep one from elsewhere (a first document never replaces a held one: Took::HandBack), reread_contact reads a held one under newer era keys.
//   addr_book.rs    — the address book one Photon of a person hands another (an alias sibling cannot ask fgtw.org): AddrBook{records: signed PeerRecords, heard: HeardAddr hints}, encode/decode (one typed `addr_book` VSF document), seal/open under the sibling's key.
//   peer_release.rs — releases travel peer to peer (2026-11-19): ReleaseClaim (Holds(stamp)/HoldsNone, the pong tail's `rel`), HeldRelease, verify/verify_by (every release egg + a stamp not ahead of now), held_from_poll, Relay (held manifest + per-device claims: take/offer/heard/owed/untold/forget — each release crosses each link once). The `release_tell` frame lives in fgtw/protocol.rs.
//   clock_check.rs  — wall-clock sanity check via nunc-time consensus: spawn_clock_check, ClockJumpDetector, ClockCheckResult (offset/confidence/anchor in OSCILLATIONS, never seconds).
//   time_base.rs    — photon's OWN clock: the process TrueClock (true_clock.rs) over the suspend-counting boot clock — feed (precise nunc exchanges), adopt (consensus fallback), now_stamp/stamp_at/boot_of, so ordering survives a system clock the human sets wrong on purpose. adopt, now_osc, stamp_osc (never repeats, never regresses), offset_now.
//   true_clock.rs   — TrueClock (docs/lock.md §4): pure estimator — Exchange (boot, offset, delay) → per-5-min-bin min-delay filter → regression → Model (offset + rate_ppb, integer map), uncertainty + holdover growth, LockSource, 50 µs/s slew while a wave is live; Stamp { eagle, uncertainty_ns, source }.
//   handle_query.rs — handle attestation + lookup: HandleQuery (query/query_resume/search + try_recv*), QueryRequest, QueryResult{Success(AttestationData),AlreadyAttested,Error}, AttestationData{handle_proof, identity_seed, contacts, friendships, avatar_pixels, peers}.
//   history_pages.rs— key-agnostic history-backfill page codec (fleet phase reuses verbatim): seal/open_history_page (a `hist_page` head + one `row` section per row + one `mark` section per link, sealed with kete ChaCha20-Poly1305), HistoryRow, HistoryPagePlain, MAX_PAGE_ROWS=50, MAX_PAGE_BYTES=24KB.
//   http.rs         — shared pooled HTTP for FGTW: runtime (one persistent tokio), async_client, blocking.
//   inspect.rs      — network diagnostics + VSF disk I/O: vsf_write, vsf_read.
//   pairing_beacon.rs — pairing v2 proximity beacon transport seam (docs/pairing-v2.md, shadow mode): announce_guard/start_scan/stop_scan/on_uuid_heard/heard/set_waker (first hearing wakes the UI), HeardBeacon; couriers = bluer scan (Linux), PhotonBeacon JNI (Android), stubs elsewhere.
//   pt (the sibling crate ../pt, re-exported here as network::pt) — Photon Transport: PTManager, packets, transfer state, the per-path delay window, the rank (network::rank is pt::rank), and pt::log (the typed log values Photon's logf! captures with; lib.rs hands PT its sink in log_version).
//   pigeon.rs — bridge-pigeon receive (pigeons v2, 2026-10-07): PigeonReceiver over the zero-bitmap spool — open from the announcement OR the first self-describing chunk, a held COUNT (never a list), want() = the repair ask off the zero-scan, stalled() = REPAIR_AFTER/MAX_REPAIR_ASKS, rediscover() resumes a previous session's spools (the prelude names the sending device), finalize_inflight lands on a worker.
//   status.rs       — P2P ping/pong + CLUTCH orchestration: StatusChecker, StatusUpdate (Online/ChatMessage/ChainResetReceived/MessageAck/Clutch*/Avatar*/History*/BlindFrameReceived/LanPeerDiscovered/ReflexiveLearned), request structs (Message/Ack/PTSend/History/ClutchOffer/Kem/Complete/LanBroadcast); PongSealKeys (UI-derived pairwise pong-tail keys, device pubkey → key) + friend/sibling_pong_seal_key.
//   tcp.rs          — TCP fallback for large payloads: send, recv.
//   traverse/       — NAT traversal (reflexive discovery so far): reflexive.rs (ReflexiveState, quorum-adopted public addr from pong observed_addr + ReflectResponse); portmap.rs (NAT-PMP / PCP / UPnP mapping of our UDP port on the home gateway, posted as the reflexive seed).
//   udp.rs          — UDP socket utilities: send/send_sync, canon_socketaddr (::ffff:→v4), get_local_ip, own_interface_addrs (every up interface's reachable v4 + global/ULA v6, getifaddrs), get_broadcast_addr.
//   camera_avf.rs   — the Mac camera for beams: AVFoundation session + sample-buffer delegate (objc2 define_class) on its own dispatch queue, NV12 → I420 (h264::nv12_to_i420), labelled creative/assumed/srgb; the camera grant via mic_permission.
//   chameleon_plugin.rs — chameleon (VERICHROME's closed-source target scanner) opened at runtime with dlopen when a shipped build carries libchameleon beside photon's own library — never linked, so the public tree builds without it; scan(linear RGB) → XYZ→camera matrix + target provenance.
//   mic_permission.rs — the microphone grant on macOS (AVCaptureDevice status + request thru objc2/block2, System Settings deep link, at_wave_start sets wave::MIC_DENIED); a stub elsewhere.
//   wfd.rs          — Wi-Fi Direct bearer (docs/offgrid.md): universal_token (one static token names the app; the per-pair WfdCred credential is RETIRED since a398de44 — still parsed from a `wfd_cred` frame and kept in contact state, never minted), elect_go lower-pubkey tie-break, DNS-SD TXT tokens (wfd_token/build_txt_tokens/match_txt_tokens), WfdBearer state machine (Idle→Stranded→Forming→Up) + WfdPlatform trait (AndroidWfd via JNI, NullWfd elsewhere), platform event queue (push_event/drain_events), RELAY_REACHABLE flag fed by the pipe task. Frames ride the main UDP socket — this module is discovery + group bring-up only.
//
// wave/ — waves: voice, 1:1, fleet-native (docs/waves.md + docs/audio-paths.md): mod.rs (WavePhase, ActiveWave, media sink install/clear, OUTPUT_PAD_STOPS, media-liveness statics + peer redirect), qgain.rs (Q32 integer gain with a carried remainder — THE one sample-scaling primitive), engine.rs (per-wave media thread: 5ms Opus CELT CBR ladder → RaptorQ piggyback windows (8/4/2/2 frames per rung) → sealed datagrams; inline PID duck + side-aware gate; v-chirp probe phase holds both directions at start; mute transmits zeros; GroupTx — a group wave's one encode: the lead link publishes, every link sends, at the lowest rung any link wants, windows ending on the grid), vchirp.rs (V-chirp connect probe: template/frames, matched-filter fit + skew split + IR-tap export, Verdict mailbox, finish fit thread), nlms.rs (chirp-seeded NLMS echo canceller: RefRing + Nlms::cancel_frame, zero added latency, gated adaptation), learn.rs (in-wave passive learner: Learner, PredGate, blend_g), calibrate.rs (profile types + learned-result mailbox + env/quietest_run), ringback.rs (origin-side ring cadence + probe), measure.rs (the Wave page's "measure now" ritual — the engine's voiced/quiet measurement on a few seconds of speech, posted as a profile), keys.rs (StepChain), packet.rs (seal/open/parse_header), signal.rs (WaveSignal offer/answer/decline/busy/hangup/taken/anchor + device-named offer/answer + express seal/open + the GROUP express frame: group_express_key, seal_group_express / open_group_express, device-named and device-signed), spool.rs/record.rs/playback.rs (sealed wave recording + ended-screen preview), export.rs (a kept wave decoded to WAV or a VSF i16 tensor for Export), live.rs (the wave field's per-frame envelope rings), beam.rs (BEAMS, docs/beams.md — the video track's transport: BEAM_MAGIC datagrams under beam_secret StepChains, one encoded frame = one fountain object fragmented to SYMBOL_BYTES with self-describing symbol heads (frame_no, len, per-frame Gains), in-band Info (geometry/fps/codec/VSF characterization), BeamTx/BeamRx, Kind::KeyAsk (a receiver's ask for a picture to start from, on its own direction of the link) + KeyAsks (the sender's coalescing: one answer per burst, asks older than the last answer dropped), the beam-rx thread + take_frames mailbox), beam_ladder.rs (the beam's rungs: coded bands from the CAPTURE — the camera's frame and its exact halves at its own aspect, down to 120 wide, at most five (bands_for); Tuning — the user's frame-rate cap, bits per pixel, bitrate cap that lowers the top rung, and keep-detail shed order; rebuild on a camera switch keeps the detail; detail in half-stops, two stops of softness per band with a one-stop overlap — a band changes only on leaving its range, so teetering holds the lower — frame rate below the smallest band; steered by every live link's verdict (wave::LINK_READINGS, combined by beam_session's link watch); entry_bitrate for the ceiling; Plan{band, soft, fps, bitrate}), beam_scale.rs (the resampler: crop to the coded aspect (a rounding pixel — the bands share the capture's aspect), box-shrink to the effective size, Q8-linear grow to the coded size, any row/pixel strides — writes straight into a MediaCodec input Image), beam_colour.rs (the beam's integer receive chain: 601 YCbCr → the entry's transfer (γ2, sRGB, g2t) → light Q16 → one folded Q10 matrix with 1/gains (i64) → g2t encode table → blue-noise truncation to g2t Rec.2020 triples, the buffer's own encoding — an HDR beam's light past white kept; Characterization from a vsf ProfileEntry; the deterministic void-and-cluster tile), beam_hdr.rs (the HDR beam's send side: a phone's P010 HLG frame box-shrunk at 16 bits → HLG → light → g2t by one table, dithered, as 601 YCbCr at the coded size; fill_hlg_p010), beam_settings.rs (Settings → Beam: HDR, size cap, ladder Tuning; one generation counter the senders read on their frame edge; hdr_capable from the phone's camera probe), beam_keep.rs (a kept beam: the beam spool drained into one beam.video VSF document, H.264 as v(b'm'), and its reader), replay_video.rs (a kept beam decoded in step with its recording on the replay screen), beam_session.rs (a beam in a wave: the Receiver = beam-rx + a decode thread posting the newest Picture for the wave square and asking for a picture to start from when stuck (KeyNeed); PAIR_TX = the 1:1 wave's transport for the whole wave; the link watch (every link's verdict → the ladder, each link's measured RTT/queue and achieved throughput → NET_W, the ceiling the weakest link carries); the Sender = desktop camera → h264 → BeamTx, or the ENCODED feed the phone pushes thru push_encoded; the colour entry as a one-section VSF document, colour_bytes/colour_from_bytes; assumed_srgb_entry, can_send, bitrate_for; start_desktop_async opens the camera on a worker, retire/retire_opening stop senders off the UI thread in order, ask_camera_early prompts at the first beam intent), beam_calibrate.rs (the Calibrate button: the next full-size phone camera frame → linear RGB → chameleon on a worker → a chameleon/relative/unit entry, lumis's derivation; straight path only; lasts the app run; android_apply_calibration re-describes the beam), h264.rs (the desktop H.264 codec over Cisco OpenH264 — x86_64 Linux + macOS only, AVAILABLE false elsewhere; I420 Encoder/Decoder built at the rate actually encoded, a keyframe only at the start, a size change or a receiver's ask; has_idr/param_sets NAL scan).
//   align.rs — sender-side alignment to true time (docs/lock.md §5): RateFit (10 s ADC regression, adc_ppm, residual), apply_slip (flat-spot insert/delete, scored against the previous buffer's last sample), Aligner (PI rate loop realized as whole slips with anti-windup, one-step re-align past a frame, frames cut on the absolute 5 ms grid, first frame zero-padded); AlignStats for telemetry.
//   live.rs — the wave screen's live data: each 5 ms TX and RX frame reduced to the kept card's four envelope powers (record::LiveBands), two rings by frame name, snapshot() for the painter.
//
// platform/  — mod.rs (platform detection), x11_diag.rs (Linux: X protocol errors into the log, and each X socket's state at a panic — who closed the connection), audio.rs (wave capture/playback queues, named playout, the render gains; PartyTable + PARTIES — one row per far party, any number, claim_slot/release_slot; cpal on desktop), audio_aaudio.rs (Android AAudio streams), audio_vpio.rs (macOS Voice Processing I/O unit: echo cancellation in front of the mic), jni_android.rs (Android JNI bridge), autostart.rs (desktop login-item write/read/remove: HKCU Run / LaunchAgent plist / XDG autostart), control.rs (second-launch handoff channel: "show" surfaces the resident, "yield" makes a lifeline release the lock; the queues a local bridge's hello request and the root helper's grant request wait in), root.rs (Linux + macOS, root for remote commands: `dispatch` first in main, the install verb the administrator prompt runs as root, the helper that takes a fleet-signed grant and hands the command to sudo, request_install/request_remove on Photon's side; docs/bridge.md), desktop_notify.rs (generic "New message" system notification, hidden/unfocused-gated; a Linux click surfaces the window and opens its conversation), crash_native.rs (native-fault catcher: SEH filter / unix signal handlers write the panic hook's crash sidecar so segfaults ride the next log submission), locale.rs (os_language: first-launch language seed sniff — LC_* ladder / GetUserDefaultLocaleName), audio.rs (wave audio queues: HAL-stamped capture frames, adaptive jitter buffer, render reference/envelope rings; desktop cpal loops), audio_aaudio.rs (ANDROID device loops on AAudio, Rust-owned 2026-09-09: exclusive LOW_LATENCY streams with shared fallback, frames stamped from AAudioStream_getTimestamp, start/stop/ensure_input, stream-error rebuild off the callback thread), ferros_net.rs (ferros: UDP over the ip server's calls, the watch for the flags), ferros_http.rs (ferros: plain HTTP over the ip server's client TCP, one POST a connection, and the connection itself for a longer reader), ferros_ws.rs (ferros: a plain ws:// client over that connection, the relay's receive pipe), ws_frame.rs (the WebSocket frame codec, host-tested), ferros_ring.rs (ferros: a named port's send and receive rings shared with ip, ops 15 and 16, the layout restated with its magic as the tripwire), ferros_handle.rs (ferros: a region through its handle slot, dispatched over the table's 32, for masked code's shared runs and mailbox views).
//
// linear_map.rs — the AGENT.md replacements for HashMap/HashSet: LinearMap/LinearSet (linear search over a Vec, insertion-ordered — maps of tens: friends, devices, lanes, requests in flight) and SortedMap/SortedSet (binary search over a sorted Vec, key-ordered — keys that grow with history: blob hashes, rows, wave ids); all keep HashMap's method names.
//
// storage/ — ONE device vault via the kete crate; conversation content in the rarangi crate. The vault opens from the device secret alone at first launch (device scope: hash(thing|device) — binding, flags, capsule) and gains the identity scope at attest (hash(thing|device|person)). Every entry is addressed by a flat 32-byte key vault_key(domain, scope) = blake3_kdf("photon.storage.entry.v0", domain||scope), never a path — domain is a plain word ("avatar","state","chains",...), scope is the 32-byte identity the entry is about. Blobs are vault values at identity-keyed addresses (blob_store/load/present/delete; blob_store_many lands a batch of chunks under one vault commit). NO migration/import layer — the fleet is the backup (chain replication + history sync fill a fresh vault); every file in the primary/secondary photon dirs that isn't `<device token>.vsf`/the log is deleted at first vault open (census_sweep), the legacy `Photon/` sibling dirs wholesale with them. absent_ok(io::Result) turns a remove that found nothing into Ok and logs every other failure.
//   mod.rs        — kete re-exports (FlatStorage, StorageError, encrypt/decrypt_bytes, App, APP, android_vault_dirs), open_session_vault (THE session open), device_vault + install_device_secret + device_flag/set_device_flag (pre-identity device scope), retire_and_discard_device_vault (a wipe: the engine retired so stale handles err, then its files discarded thru kete), vault_key, blob_* (vault-backed), runtime_dir/runtime_artifact (lock + control socket), raw file helpers, photon_config_dir, isolate_test_storage.
//   cloud.rs      — FGTW cloud backup (contacts sync): CloudContact, CloudError, contacts_storage_key, contacts_encryption_key.
//   contacts.rs   — contact + conversation storage. Contact state keyed by contact.handle_hash (= party id: identity seed for friends, sibling pid for siblings); conversation content and state keyed by the participant-set conversation id. save/load_contact_list, save/load_contact_state, save/load_all_contacts, save/load_sibling_list + load_all_siblings + delete_sibling (fleet-sibling index), save/load_messages on a Conversation (rarangi rows keyed by eagle_time; carries content_hash/ack_hash/recovered), save_messages_page, load_message_page_before, save/load_conversation_state (unread + history cursor, with a legacy fallback read from old contact records). contact_state persists the roster LWW clock (roster_updated), blind deposits, and the folded fleet (fleet_member/fleet_folded_once/fleet_members_ts). CLUTCH keypairs/slots are memory-only no-ops.
//   record.rs     — typed reads from ONE record section (Rec: h32/h64/hp32/key32/bytes/text/uint/osc/wrapped/all) + verified_sections — the decoder half of one-section-per-record.
//   booted.rs     — the BOOTED LEDGER (2026-09-27): every contact this identity booted, {handle_proof, party_id, at}, one vault entry at vault_key("booted", vault_seed); note_boot / boot_outranks — re-emitted as roster tombstones and consulted before any path mints a contact.
//   drafts.rs     — compose DRAFTS, device-local, never synced (Nick 2026-09-25): Draft{text, links, reply_to/edit_of/react_to}, one vault entry at vault_key("drafts", vault_seed) = a complete VSF doc with a `draft` section per conversation and a `draft_link` section per tagged link; save_drafts / load_drafts.
//   friendship.rs — per-friendship chain STATE (the ratchet, not content) at vault_key("chains", friendship_id); v10 (2026-09-25): a `friendship_chains` scalar section + one `lane` / `pending` / `kem` section per record (the group flag and KEM custody on group blobs only). save/load/delete_friendship_chains, load_all_friendships.
//   spool.rs      — the ZERO-BITMAP SPOOL (Nick 2026-09-17): a pre-zeroed file receiving sealed chunks IS its own receipt bitmap — a 256-bit window of AEAD ciphertext is all-zero with probability 2^-256, so scanning zero windows reconstructs the have-set with no side state, no fsync ordering, and crash soundness by identity. SELF-DESCRIBING since the same day: a FIVE-SCALAR VSF prelude (name, whole hash, size, chunk size, seal overhead — the slot table derives, nothing else is stored) opens the file, judged by its own provenance hash rather than the zero rule — parse success IS the presence test, so the file at the spool path is the ONLY resume state. Verification is decoupled from transfer: land + ack on the hot path, ONE whole-file blake3 at finalize (AEAD tags verify each chunk as a side effect of decrypting), and fault localization on a mismatch is an interactive window-hash dialogue at link-tuned granularity, computed on demand, never stored. SpoolDesc, layout/create/resume/write_slot/read_slot/missing; the plaintext counterexample and the torn-prelude fail-closed are pinned tests.
//   wrapped.rs    — THE WRAPPED ORIGINAL (2026-10-17): an attachment's original byte-exact inside a deterministic, unsigned VSF document (`attach_orig`: `rh` = raw BLAKE3, `data` = vb payload; header time = the content's own time when known), named by the document's header hb — wrap/unwrap/verify (whole documents thru read_verified) + claims/StreamVerifier (the hb a first chunk claims; the hb over chunks, slot zeroed in the first). mod.rs: blob_load unwraps to the original, blob_load_wire serves the stored bytes, blob_store_wrapped, wrapper_landed_ok, blob_binds, and rewrap_raw_copies (the v146 pass that rebuilds a v122–145 row's wrapper from a raw copy).
//   group.rs      — group ROSTER custody at vault_key("molecule", molecule_id) (docs/molecules.md §5): roster_to/from_vsf_bytes (codec v3 — a `molecule_roster` head + one `genesis` / `member` / `leave` / `title` / `bundle` / `vouch` section per record; the SAME bytes are the wire envelope for offers/joins/records), save/load_roster, the group index at vault_key("molecules", vault_seed) (save/load_molecule_list, index_molecule, load_all_molecules — the flat vault's only enumeration), MoleculeLocal{muted, phase: MoleculePhase, offered, withdrawn} at vault_key("molecule-local", gid) (save/load_molecule_local — the mute and phase are this device's and never replicate; offered/withdrawn are the fleet's invite ledger, newest stamp wins: note_invite / sent_invite / clear_invite / stood_invites), park_offer_into (the newest offer row for a group stands, a duplicate never rings twice), BondOffer (a parked offer: sponsor, row_osc, snapshot — no secret) at vault_key("bond-offer", gid) + its index at vault_key("bond-offers", vault_seed) (park/unpark_bond_offer, load_all_offers).
//   front.rs — THE FRONT PAGE and FACES: two vault values a launch reads in one batch before anything else, copies rewritten whenever what they would draw changes. FrontPage = this device's window position, size and zoom + the list's rows as they draw (FrontRow: name, colour digest, unread, gradient seed, group pie, face key); Face = a listed friend's sealed avatar with its pin; encode/decode_page, encode/decode_faces, store_page / store_faces (written only when the held copy decodes to something else), load.
//   fleet_settings.rs — linked-settings layer (per-device maps + link-to-global, born linked; docs/global-vault.md): FleetSettings{global,devices,our_device}, effective/linked/set/set_link/merge_from, save/load_fleet_settings (vault "settings" entry via the fgtw::fstate codec).
//
// types/
//   contact.rs    — Contact (id, handle*, public_identity, fleet_members + fleet_folded_once/fleet_members_ts, roster_updated LWW clock, clutch_* ceremony state, consent_mutual gate + knocked_session, chain-weave flags, is_sibling, blind fields), plus ::new/new_sibling, knows_device/answerable_pubkeys (fold-respecting trust), init_clutch_slots, insert_message_sorted, clutch_status_detail. DeviceEndpoint: every address a device is known at (SeenAddr: address, AddrSource, last heard; at most DEVICE_ADDRS_MAX) with note/forget/public/lan/all/has; is_private_ip. Also PartySlot, ChatMessage (typed `control`/`file` beside the text; ident_bytes = the one row identity), HistoryRecovery, HandleText, ContactId, ClutchState, TrustLevel.
//   attach_head.rs — THE ATTACHMENT HEAD (flag day 2026-10-07): AttachHead { name, kind, dims, micro, preview } as a small off-chain VSF blob; a file photon is the original's hash + the head's hash (AttachRef.head, NOT identity — the braid must agree with older builds); hydrate() fills a row's runtime attach/preview/head_name, carries_inline_attach() gates every writer.
//   row_control.rs — a row's KIND as typed fields, never a content prefix (flag day 2026-09-24): RowControl (Probe/Delete/Wave/Era/Molecule) ↔ ControlSlots, AttachRef{hash,name,size,role,head,wrap,parties} (`hash` = `fh`, identity; `addr()` = `fw` or else `fh`, where the original rests and travels; `stored_names()` for a tombstone's shred) + AttachRole (File/WaveAudio/WaveEnv/BeamVideo), ident_typed (the one identity for row key/dedup/digest/braid), declare_row_fields/put_control/put_file/get_control/get_file (the section writer/reader the package and the express frame share).
//   device.rs     — DevicePubkey, ed25519_secret_to_x25519.
//   friendship.rs — CeremonyId (derive_base/derive), FriendshipId (derive/to_base64), FriendshipChains{friendship_id, conversation_token, chains, participants; group flag + molecule_kems custody, from_molecule_root — a group's chain state, no ceremony}.
//   molecule.rs   — MOLECULES (docs/molecules.md): MoleculeId (mint/from_nonce/token), MoleculeSignal control-row kinds (Offer/Join/Wrap/Records — typed as RowControl::Molecule; roster blobs in the package's gpl field, sealed secrets in its typed BondWrapWire fields, never the text), MemberRecord/LeaveRecord/GenesisRecord/TitleRecord/BundleRecord/VouchRecord + Roster (union merge, subject-signed newest-wins; standing = the A5 vouch-and-withdraw derivation: joined ∧ ¬left ∧ a live counting vouch; title() + display_title(), newest_bundle, standing_bundles, merge_all), MoleculePeer (scoped trust for group-token frames), partition_by_fold → FoldPartition (verify-or-withhold: every record judged against its SUBJECT's fold — verified / parked / refused), device_pubkey/sign_record/verify_record, found_atom → AtomBirth (genesis + founder member + founder self-vouch), join_record/vouch_record/title_record/bundle_record, StrandLedger (offer/seed/holds — weave-ref confluence: park on a missing strand, pull from the sender, DAG-terminating cascade).
//   handle.rs     — Handle{text,key}: new, to_handle_proof, username_to_handle_proof.
//   peer.rs       — Peer, ConnectionState, DhtAnnouncement.
//   seed.rs       — Seed([u8;32]).
//   shard.rs      — KeyShard, ShardId, DecryptedShard, RecoveryRequest, RecoveryApproval, ShardDistribution.
//
// ui/
//   release_notes.rs — RELEASE_NOTES.md compiled in (include_str): section("v87") / section("Upcoming") bullet lists, shipped_versions(); the Updates page shows the running version's section; deploy.sh rolls Upcoming → vN and renders the newest sections onto the website.
//   photon_app.rs      — the app root: the PhotonApp struct + shared helpers/types, with the method bodies in per-concern child modules under photon_app/ (each a further `impl PhotonApp` glob-importing the root). (The old app/compositing/drawing/text_* split was retired into fluor.)
//   photon_app/        — addr_book.rs (our address book to each alias sibling under its pair key: addr_book_push on its pair read, its online edge and an address change; take_addr_book verifies each record by its device and binds it to a sibling, a friend's fold or a group member's, merges newest-wins and punches; book_from/adopt_book), card.rs (the UI's share of the card and the carried document: card_text/card_default/set_card for the You page, owe + spawn_card_build on the edges that change ours, card_claimed/card_wanted/card_given for a pong's claim, an ask and a hand-over, card_tick adopting what the jobs left, person_card = the two cards on a person's page), alias.rs (the alias settle spawned and drained, the alias device list kept in the vault, alias siblings and their secret: fleet_members_held, alias_sibling_root), octopus.rs (the Octopus page: opened for one run by typing "Octopus" in the Diagnostics note; fgtw.org buckets, Clear, Nuke all, its activity log, this device's phonebook), ideas.rs (the Ideas page: anonymous gripes, their ids and statuses, everyone's public list ranked by likeness, the ideas ticker), driver.rs (FluorApp trait impl: lifecycle/events/tick; init_display = the UI-only startup half, core_init = the display-free one; driver/scroll_rig.rs = the ignored desktop render rig at the Pro's size: a fling ridden as the ferros host draws it, a conversation left at rest, one back-filled by history pages at rest, a cold launch's contact marks, each frame counted and held to the frame drawn whole; whole_frames_digest = blake3s of whole frames to run before and after a change meant to leave every pixel alone; layered_frame_is_the_flat_frame = the frame with its noise and chrome handed over as layers, held to the flat frame), lifeline.rs (headless pump: --lifeline mode runs core_init + advance_protocol with no fluor/winit, yields the instance lock to a full-UI launch — docs/headless-lifeline.md), headless_api.rs (photon-cli's local commands as every Photon answers them, with a window or without: status, contacts, conversations, messages by conversation or across all with a time range, send to any size; request and reply are complete VSF files, the conversation index a typed field — docs/headless-cli.md), view_api.rs (the view's commands on the same socket, answered only by a Photon with a window: what is on the glass, open a screen, scale, window size and place, scroll, and the frame as drawn or its hit map as a VSF image), render.rs (render_frame, the whole-frame paint), protocol.rs (advance_protocol pump), status.rs (check_status_updates drain), devices.rs (fleet add/join/roster/keys/lockout; the Add and Depart machines of fgtw::flow carried out: add_step/add_carry/add_note, depart_step/depart_carry/depart_note), join.rs (the new device's join: the Join machine of fgtw::flow carried out, join_look on the look-up's verdict, join_confirm the owner's yes and nothing out before it, join_step/join_carry/join_note, the watch thread that turns the joiner green), holdings.rs (device-removal safety: the Release card's have-set exchange — what exists only on this device, asked of every sibling under the fleet key; and rows_only_here, the Release warning's count of messages past every sibling's anti-entropy testimony, never a block), security.rs (the Security page on fgtw::security, the model ferros draws too: security_model gathers the facts from RAM, security_tap presses a row, a revoke or reinstate confirmed on the attest screen by confirm_by_attest, a shred or an unbind by the handle typed under its row, each act carried out with Photon's hooks), space.rs (keep an eighth of the disk free: below the floor recordings stop coming in and the oldest unstarred ones a sibling also holds are evicted; device-local space.evicted), keep.rs (what this device keeps: the Vault page's age and size limits for waves, beams and pigeons, this device's or the fleet's; past either the oldest unstarred bytes go here and join space.evicted, photon rows stay), ceremony.rs (CLUTCH spawns+checks+completion), conversation.rs (conv/contact state, braid RX, chain syncs, history pages; ask_frame_for_rows: the frame a page of rows asks for, none for rows above the screen, the list above the row for one landing on it; ci_of/cid = contact id ↔ row), manage.rs (contact Manage: the booted ledger's app half — Boot sticks — and clear waves / all history across our fleet), wave_field.rs (the wave screen's three bands — wave_layout: stage, info strip, dock, measured bottom up — the stage's square and group face_tiles; the field: audio ripples out of each avatar, age = squared distance / k — no sqrt, equal area per frame — per-pixel ages precomputed per layout, per-paint colour tables from agb_bytes, the two sides added in linear light, composited under the avatars; level_colour for the rings), drafts.rs (per-conversation compose drafts: set_active_conversation is THE door that stashes/restores the compose bar; drafts_tick loads, notices edits, writes on the 60 s deadline), messaging.rs (the ONE send path at any size, docs/conversations.md: send_row builds a row, PendingSend is the deferred queue keyed by conversation id, drain_pending_sends drains it, conversation_transmit sends on the conversation's chains to members_of → routes_for_conversation → route_for_member, resend_held_rows re-queues undelivered rows; probe/seal), sync.rs (pings, retransmits, replication, recovery, blind ops), launch.rs (attest flow), settings.rs (settings/profile/updates; the Beam page's per-device-or-fleet beam.* keys: load_beam_settings, on_beam_pill), attachments.rs (Save — the macOS save panel, SaveMiss; start_file_drag hands a held file to the host's drag-out; rewrap_gate runs the v146 re-wrap pass ahead of the replication sweep), fleet_bridge.rs (the fleet's bridge of fgtw BRIDGE.md as Photon carries it: on_fleet_bridge takes each document a sibling sent in a fleet_bridge frame; the host half (fb_hello, fb_ask, fb_run: offers, log, restart, shell.run, shell.reset behind device remote control); the operator half and the local door photon-cli asks thru (answer_fleet_bridge_doors, fb_door, fb_next), its hello sent both in the envelope and bare to the device's address so a ferros device answers too (fb_send_plain, on_fleet_bridge_plain, fb_operator_doc); drain_fleet_bridge answers the workers and drops every session when the attest ends), bridge.rs (remote terminal + the local bridge's signed hello: answer_bridge_signs and the three gates in sign_answer + unattended), tuhinga.rs (the tuhinga reader: a vsf::tuhinga flattened into display lines, folded and drawn in the text reader's pane, and the send-as-tuhinga question a Markdown attachment raises), replay.rs (the replayed wave screen: a kept recording on a screen of its own, one tile per voice ringed by its band powers or showing its kept beam, scrub, Play/Pause, per-voice mute), front.rs (the front page shown: load decodes the page and its faces on the vault worker ahead of the contacts, adopt_front hands the window its geometry and zoom before the first present and draws the list display-only (ReadyRow::Front, no taps) until finish_resume_load's drop_front; front_keep in the tick compares what the list would draw with what was written and hands a change to the front-writer thread), rows_load.rs (contacts first, rows after Ready: the vault worker's open_and_load_contacts hands the contacts and each conversation's summary (durable state + head rows) to finish_resume_load; the rows worker reads every conversation a page at a time, an opened one first; Conversation::rows_pending gates what reads rows as the whole, held frames/pages/persists release on each conversation's load edge, every-row sweeps on the last), peers.rs (peer records/store; own_address_set = the address set we publish; adopt_endpoint_into notes a record or set's every address), peer_release.rs (the signed release manifest to every peer whose pong claims less: release_told verifies a hand-over off the UI thread, take_release_checked holds it and makes the update check due, release_claimed answers a pong, release_pass_on on a newer manifest, siblings first), input.rs (send_event, layout, clipboard, textboxes, chords, wipe: the disk half on a worker, the contacts backup sweep, and wipe_exit_tick ending the process once both are done: Android signal -3 closes Photon, a desktop re-execs).
//                        era.rs (the era ratchet: friendship_repair — pure, table-tested, no destructive verdict — repair_dispatch, era_owner + recompute_ceremony_owners (computed owner on presence/fold/locked/roster edges), propose_light_ratchet / on_era_signal Init-Resp-Nudge, era_cutover_flush, arm_lockout_rekeys / lockout_rekey_step (a lockout re-keys every friendship by the light ratchet, one online friend at a time; a sign out re-keys nothing), arm_heavy_weave_for (a repair verdict, or a lockout toward a friend that cannot ratchet in band)).
//                        conv_panel.rs (the ONE conversation panel's behaviour at any size, docs/conversations.md Phase 1: open from the orb, leave by Back/Escape, the rail/pill/Bonds-row taps; the render arm is in render.rs), molecules.rs (MOLECULES, docs/molecules.md §10–§11: on_molecule_signal — the Offer parks a snapshot, Join sends record + bundle, the sponsor vouches/posts/wraps, install_bind_wrap / install_molecule_wrap; found_atom_with, found_self_atom (the conversation with only us in it, founded in place as a derived atom at boot by adopt_old_self_conversation), send_bond_offer, bind_offer, THE FLEET'S INVITES (share_invites_with_fleet / reshare_fleet_invites / adopt_fleet_invite: our outstanding and ended invites ride sibling page rows as outgoing Offer rows, invite_row / invite_of_row; reoffer_pending_bonds re-offers from any device on the invitee's online edge, invites_due), mint_molecule_era, on_molecule_ack (the per-member ledger, the minter's cutover, the leaver's zeroize edge), after_molecule_cutover (re-queue held rows + a fresh bundle), leave_molecule / rename_molecule / toggle_molecule_mute, drain_molecule_posts (the group's control-post queue; chat rides messaging.rs send_row), adopt_replicated_molecule (a sibling boots a group from replication), group_member_of / member_devices / member_granted_name (a member is a person, not a contact: the signing device resolves thru the roster to a contact or a MoleculePeer fold), fold_molecule_members (the RAM-only MoleculePeer folds fetched again on every load and group wave edge), merge_molecule_page_rows lives in conversation.rs). group_avatar.rs (GROUP AVATARS: a group's picture is an AvatarRecord in its roster naming an AV1-in-VSF blob members fetch like its files; set_molecule_avatar / remove_molecule_avatar, drain_group_faces, group_faces_tick decodes held pictures off the UI thread, scale / face_at keep one copy per drawn diameter). group_wave.rs (GROUP WAVES, docs/group-waves.md: the offer on the group's lane, a join per member device, start_group_wave / join_group_wave / leave_group_wave / on_group_wave_signal, one 1:1 engine per joined device pair on its own party of the one audio session (the lead link encodes once for all of them, engine::GroupTx), the per-link beam receivers and the beam fan, group_drought_tick, send_group_express / open_group_express_frame (the express copy of every group signal; the roll call goes to the newcomer alone, thru a linked member when we have no path to it), hand_on_targets / take_group_signal (a member already in hands a join or leave on to the joined devices that may have no path to its signer), ParkedGroupSignal / replay_parked_group_signals (a signal from a device no member fold names waits for the fold), device_addresses (a contact's candidates or the peer store's), the roll the wave screen paints (RollFace), and the group keep — finalize_group in wave/record.rs).
//                        root_conversion.rs (a device moving onto its new root: Android ANDROID_ID → Widevine under the ANDROID ROOT CONVERSION PIN, MIGRATION-EXPIRES: 2027-02-01; Linux and Windows machine identity → the TPM papers, docs/lifecycle.md. Owed + note_owed from the root selection, root_conversion_tick, sponsor, re-home, depart, restart).
//   avatar.rs          — avatar encode/upload/download, AVATAR_SIZE.
//   colour.rs, colour_convert.rs, display_profile.rs, lms2006so.rs — colour + display-profile conversion (VSF RGB → BT.2020, ICC).
//   chromatic_wave.rs  — the sine-modulated visible-spectrum bar (direct-pixel).
//   state.rs           — AppState{Launch,Ready,Searching,Conversation,AddDevice,Settings(SettingsPage),ConversationPanel(ConversationPage),Connected}, SettingsPage{You,Fleet,Security,Recovery,Appearance,Notifications,Updates,Diagnostics,About,…}, ConversationPage{Bonds,Stats,Manage,Person(party)} — one panel for every conversation at any size (docs/conversations.md).
//   settings_layout.rs — SettingsLayout (nav-rail vs content split). Checkbox is now fluor::widgets::Checkbox (first-class, alongside Button/Slider/Dropdown).
//   safe_layout.rs     — Photon round ferros's safe circle (ui::SafeCircle, told by the host or guessed from the panel): OrbLayout puts the orb at the circle's top under the camera and Wave and Beam on the shoulders of the arc thru its centre; soft_cap keeps sizes on the glass from 25% to 400% with no kink.
//   fonts.rs           — the bundled font set, one loader (load_bundled): Oxanium as ONE variable face with the dozenal digits (a committed artifact, provenance in fonts.rs), Noto Symbols/Math/Mono (mono symbol/arrow/box/currency coverage), Noto Arabic/Devanagari/Thai/Armenian/Georgian/Runic. No host fonts ever; CJK deliberately unbundled.
//   (tools/font-trim.rs — std-only rustc bitty-executable: cut a STATIC TrueType font to the Unicode blocks it owns without renumbering (or with --compact, renumbering only when no layout table survives to disagree); scripts/fonts/build.sh regenerates assets/Noto's trimmed Mono + Math from assets/Noto/sources.)
//   lang.rs            — THE language catalog (docs/languages.md): enum Msg (every user-facing string, semantic params), Lang{En,Es,Mi} + code/autonym/index, set_lang/lang statics (the language is the person's, in the identity space via fgtw::prefs; the OS locale shows until one is chosen), tr() dispatch; lang/en.rs, lang/es.rs, lang/mi.rs = one exhaustive match each (the compiler is the completeness checker; every numeral thru fmt_num).
//   keyboard.rs, mouse.rs — input handling.
//
// bin/  — photon-keygen.rs (signing-key gen), photon-signature-signer.rs (binary signing), test-device-key.rs (device-key diagnostic), photonlog.rs (VSF log reader).

/// Photon network ports - used for ALL network communication UDP: peer-to-peer status pings, CLUTCH ceremony, chat messages TCP: large payloads (full CLUTCH offers ~548KB, KEM responses ~17KB) FGTW: handle registration and peer discovery announcements Primary: 4383, Fallback: 3546 (both IANA unassigned)
pub const PHOTON_PORT: u16 = 4383;
pub const PHOTON_PORT_FALLBACK: u16 = 3546;

/// Multicast port for LAN peer discovery Separate from main port to avoid SO_REUSEADDR complexity 4384 is IANA unassigned
pub const MULTICAST_PORT: u16 = 4384;

/// Eagle Time: oscillations per second (hydrogen hyperfine transition)
pub const OSC_PER_SEC: i64 = vsf::OSCILLATIONS_PER_SECOND as i64;

/// A DEV LINE build, by its version: shipped versions are x.y.0 and dev builds carry a patch number (RELEASE_NOTES.md). The Android dev APK is built without the `development` cargo feature, so this — not the feature — is what "development build" means in the field.
pub fn is_dev_build() -> bool {
    env!("CARGO_PKG_VERSION_PATCH") != "0"
}


/// K-bucket stale entry eviction: 1 hour
pub const KBUCKET_STALE_OSC: i64 = 3_600 * OSC_PER_SEC;

// Logging - feature-gated, compiles to nothing without --features logging
// - Android: log::info!
// - Windows: %APPDATA%\photon\photon.log
// - Other: stdout

/// Severity of a structured log record. The discriminant IS the on-disk `lvl` value in the VSF log, so these numbers are wire-stable — append new levels at the end, never renumber.
#[derive(Clone, Copy)]
pub enum LogLevel {
    Trace = 0,
    Debug = 1,
    Info = 2,
    Warn = 3,
    Error = 4,
}

/// Retained for the desktop/Windows `main()` call site. The VSF file sink now opens LAZILY on the first log after the platform data dir is known (Android sets it partway thru JNI startup), so this is a no-op — kept only so existing callers compile.
pub fn init_logging() {}

/// Short, non-PII label for logs: the first 4 bytes of a PUBLIC id (handle_proof / device pubkey) as hex.
/// Log this instead of a plaintext handle — the durable log then carries pseudonymous identifiers, never names, so it stays diagnostic (you can correlate a fingerprint across a run) without leaking who anyone is.
/// The dozenal digit NAMES, digit 0..11 — Zil(0)/Zila(1)/Zilor(2)/Ter(3)/Tera(4)/Teror(5)/Lun(6)/Luna(7)/Lunor(8)/Stel(9)/Stela(10)/Stelor(11); the same set the Oxanium `+glyphs` face draws at 0x10..0x1B. UI shows the GLYPHS, logs/read-aloud show these WORDS. Never arabic.
pub const DOZENAL_NAMES: [&str; 12] = [
    "Zil", "Zila", "Zilor", "Ter", "Tera", "Teror", "Lun", "Luna", "Lunor", "Stel", "Stela",
    "Stelor",
];

/// THE DOZENAL RADIX POINT is a RAISED dot (Nick 2026-10-01: "decimal should be centered, not ."): U+00B7, which Oxanium carries. Every dozenal share and fine reading uses it; hex and arabic keep the baseline point of their own worlds.
pub const DOZENAL_POINT: char = '\u{00B7}';
/// THE SIGN OF A SIGNED DOUBLING COUNT is an ARROW, ALWAYS SHOWN (Nick 2026-10-01: "zil looks like −", and the bar and the fraction slash both read as a digit): `↑Ter` is a person on the length scale, `↓Tera` a coin, `↑Zila` praise outweighing dings two to one, `↓Zila` the other way round. Zero takes the up arrow — `↑Zil` is the unit itself — so a signed column always aligns. Unsigned scales (an age, a size, a count, a reputation's support) carry no arrow: there is nothing below their one. Oxanium lacks the arrows; the bundled Noto Symbols face in the fallback chain draws them.
pub const DMS_UP: &str = "\u{2191}";
pub const DMS_DOWN: &str = "\u{2193}";

/// The numeral base every number on screen renders in (binary at rest; the base is chosen at the render edge). Three choices (Nick 2026-09-09): dozenal is the house base, hexadecimal is the machine's, arabic decimal is the anatomical accident. The choice is the person's, kept in their identity space (fgtw::prefs) as the radix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum NumBase {
    Arabic = 10,
    Dozenal = 12,
    Hex = 16,
}

impl NumBase {
    pub fn from_radix(n: u64) -> Option<NumBase> {
        match n {
            10 => Some(NumBase::Arabic),
            12 => Some(NumBase::Dozenal),
            16 => Some(NumBase::Hex),
            _ => None,
        }
    }
    pub fn radix(self) -> u32 {
        self as u8 as u32
    }
}

/// Session mirror of the person's number base (the identity space's, fgtw::prefs; the Dozenal-page pills set it) — a static so render-edge formatters read the base without threading `&self` everywhere. Synced wherever the space's preferences are read or a pill flips it. Default dozenal.
pub static NUM_BASE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(NumBase::Dozenal as u8);

pub fn num_base() -> NumBase {
    NumBase::from_radix(NUM_BASE.load(std::sync::atomic::Ordering::Relaxed) as u64).unwrap_or(NumBase::Dozenal)
}

pub fn set_num_base(b: NumBase) {
    NUM_BASE.store(b as u8, std::sync::atomic::Ordering::Relaxed);
}

/// The base and language the HOST says this device shows (ferros: the device's own setting, which the person sets in ferros), over the identity space's; `None` where no host says (desktop, Android), and the space's number base and language decide.
static HOST_NUMERALS: std::sync::Mutex<(Option<NumBase>, Option<fgtw::text::Lang>)> = std::sync::Mutex::new((None, None));

/// The host's base and language, applied at once and kept over the fleet setting until the host says otherwise; the host calls it on its own edge (the person changed the setting).
pub fn set_host_numerals(base: Option<NumBase>, lang: Option<fgtw::text::Lang>) {
    if let Ok(mut g) = HOST_NUMERALS.lock() {
        *g = (base, lang);
    }
    if let Some(b) = base {
        set_num_base(b);
    }
    if let Some(l) = lang {
        crate::ui::lang::set_lang(l);
    }
}

/// The host's base, when it set one.
pub fn host_base() -> Option<NumBase> {
    HOST_NUMERALS.lock().ok().and_then(|g| g.0)
}

/// The host's language, when it set one.
pub fn host_lang() -> Option<fgtw::text::Lang> {
    HOST_NUMERALS.lock().ok().and_then(|g| g.1)
}

/// Is the base dozenal? The sites that are TWELVE-shaped (the clutch ladder's radix-point step, the zoom-per-gross, the digit cheat sheet, spelled digit names) key on this; everything merely numeric goes thru [`fmt_num`].
pub fn dozenal_ui() -> bool {
    num_base() == NumBase::Dozenal
}

/// Is the base hex? The LINEAR-only sites (the clock-off band, the viewer's stops) key on this.
pub fn hex_ui() -> bool {
    num_base() == NumBase::Hex
}

/// Hexadecimal render: plain uppercase 0-9 A-F — the machine's own digits, no house glyphs.
pub fn hex_glyphs(n: u32) -> String {
    format!("{n:X}")
}

/// Base-aware integer render for the UI: dozenal glyphs (Oxanium `+glyphs` face REQUIRED at the draw site), hex digits, or arabic decimal, per the base setting.
pub fn fmt_num(n: u32) -> String {
    match num_base() {
        NumBase::Dozenal => dozenal_glyphs(n),
        NumBase::Hex => hex_glyphs(n),
        NumBase::Arabic => n.to_string(),
    }
}

/// u64 twin of [`fmt_num`] for byte counts and other quantities that outgrow u32: same digits, same faces.
pub fn fmt_num64(n: u64) -> String {
    match num_base() {
        NumBase::Dozenal => dozenal_bytes(n.min(i64::MAX as u64) as i64),
        NumBase::Hex => hex_linear(n),
        NumBase::Arabic => n.to_string(),
    }
}

/// Signed HALVES (the viewer's exposure rides half-stop steps) as sign, whole, radix point and the base's own half digit: arabic .5, dozenal .6, hex .8 — exact in every base, no arabic leaking thru a float format. A whole value still prints its .0, so arabic stays byte-identical to the old `{:.1}`.
pub fn fmt_halves(halves: i32) -> String {
    let sign = match (halves < 0, dozenal_ui()) {
        (true, true) => DMS_DOWN,
        (false, true) => DMS_UP,
        (true, false) => "-",
        (false, false) => "+",
    };
    let mag = halves.unsigned_abs();
    let (half, point) = match num_base() {
        NumBase::Arabic => (5, '.'),
        NumBase::Dozenal => (6, DOZENAL_POINT),
        NumBase::Hex => (8, '.'),
    };
    format!("{sign}{}{point}{}", fmt_num(mag / 2), fmt_num(if mag % 2 == 1 { half } else { 0 }))
}

/// The unit'd sizes of the ledger bases (`n KiB`, `n MiB`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeUnit {
    KiB,
    MiB,
}

/// A size for a unit'd line: hex renders the LINEAR BIT COUNT with no unit (the base page's promise, the same as dms_size); dozenal and arabic keep the pre-divided count plus its symbol, byte-identical to the old catalog arms. KiB rounds up and MiB truncates, as those arms did.
pub fn unit_size(bytes: u64, unit: SizeUnit) -> String {
    match (num_base(), unit) {
        (NumBase::Hex, _) => dms_size(bytes),
        (_, SizeUnit::KiB) => format!("{} KiB", fmt_num64((bytes + 1023) / 1024)),
        (_, SizeUnit::MiB) => format!("{} MiB", fmt_num64(bytes >> 20)),
    }
}

/// THE LENGTH UNIT (Nick 2026-09-11): one wavelength of the hydrogen line, the distance light travels in one Eagle oscillation — c over `vsf::OSCILLATIONS_PER_SECOND`, 21.106 cm. The one length anchor that is a property of the universe rather than a king's foot, and it is already photon's clock.
pub const HYDROGEN_LINE_METRES: f64 = 299_792_458.0 / 1_420_407_826.0;

/// A length's doubling count from the hydrogen line: 0 is the unit itself, positive doubles, negative halves (a hand is −1, a person 3, the Moon 30, the Planck length −114, the observable universe 91).
pub fn length_doublings(metres: f64) -> i32 {
    doublings_of(metres / HYDROGEN_LINE_METRES)
}

/// THE ONE ANCHOR, stated (Nick 2026-09-30, "from first principles"): every scale counts doublings of a property of a single atom, hydrogen-1, whose hyperfine line is already photon's clock (`vsf::OSCILLATIONS_PER_SECOND` is defined on it). Time is its oscillation, length its wavelength, speed the light that connects the two, temperature the energy of its own photon with k_B = 1, mass the atom itself. A bit is the one unit that is not the atom's: information is dimensionless and needs no anchor.
/// The Base page's "let's imagine" ladders read these; nothing else in photon shows a speed, a temperature or a mass yet. When something does, it reads thru these constants.
pub const LIGHT_METRES_PER_SECOND: f64 = 299_792_458.0;
/// The ground-state neutral protium atom, proton plus bound electron in the lower hyperfine level — the same atom in the same state that defines the second. 1.00782503223 u.
pub const PROTIUM_KG: f64 = 1.00782503223 * 1.66053906660e-27;
/// The line photon's temperature, h·f / k_B with the exact SI h and k_B: about seven hundredths of a kelvin. Freezing sits just under Zila Zil, a room at Zila Zil, the Planck temperature at Stel Zilor, so the whole thermodynamic range is two positive digits.
pub const HYDROGEN_LINE_KELVIN: f64 = 6.62607015e-34 * 1_420_407_826.0 / 1.380649e-23;

/// A ratio's signed doubling count: floor(log2), the "five foot eleven" rule (Nick 2026-09-30) — the reading means AT LEAST this many doublings, for halvings too (a coin at −3.4 reads −Tera: it is at least a sixteenth of the unit). A ratio of nothing or less has no logarithm and reads as the bottom of the scale.
pub fn doublings_of(ratio: f64) -> i32 {
    if !(ratio > 0.0) {
        return i32::MIN;
    }
    ratio.log2().floor() as i32
}

/// A doubling count to FRACTION digits (Nick 2026-09-30: "four digits, with concrete examples"): the floor in dozenal glyphs, a radix point, then `frac` dozenal digits of the fraction of a doubling — each a twelfth, then a gross-th, of one doubling. `.Lun` is half a doubling (×√2), `.Tera` a third; one fraction digit resolves about six percent, two about half a percent.
/// The floor rule holds at the LAST digit: the thing is at least what is read. Both fraction digits are always drawn (unlike a share, where a trailing Zil is unearned): here the width IS the stated precision.
/// Only ratios of one and up get fraction digits — a sign-magnitude fraction under a floored integer part would read two ways, and nothing on the page needs a fine reading below its unit. A ratio below one renders in the plain signed form.
pub fn dms_fine(ratio: f64, frac: usize) -> String {
    if !(ratio >= 1.0) {
        return dms_doublings_glyphs(doublings_of(ratio));
    }
    let lb = ratio.log2();
    let whole = lb.floor();
    let mut out = dozenal_glyphs(whole as u32);
    out.push(DOZENAL_POINT);
    // Scale the fraction by 12^frac and take its digits, most significant first; floor at the last digit.
    let mut rem = ((lb - whole) * 12f64.powi(frac as i32)).floor() as u64;
    let mut digits = Vec::with_capacity(frac);
    for _ in 0..frac {
        digits.push(char::from(0x10 + (rem % 12) as u8));
        rem /= 12;
    }
    out.extend(digits.iter().rev());
    out
}

#[cfg(test)]
mod dms_fine_tests {
    use super::*;
    fn g(digits: &[u8]) -> String {
        digits.iter().map(|d| char::from(0x10 + d)).collect()
    }
    /// The Base page's own examples: three files is Zila.Luna (log2 3 = 1.585, and .585 of a doubling is seven twelfths); a megabyte and a half is Zila Stelor.Luna; Nick's child, 2^94.625 hydrogens, is Luna Stela.Luna Lun to four digits.
    #[test]
    fn fine_doublings_land_on_the_page_examples() {
        assert_eq!(dms_fine(3.0, 1), format!("{}{}{}", g(&[1]), DOZENAL_POINT, g(&[7])));
        assert_eq!(dms_fine(1.5 * 8_388_608.0, 1), format!("{}{}{}", g(&[1, 11]), DOZENAL_POINT, g(&[7])));
        // 2^94.63, not 2^94.625: powf then log2 can land a hair under the exact value, and .625 of a doubling is the last gross-th digit's own boundary. The rendered teenager is 51.2 kg, 2^94.627, for the same reason.
        assert_eq!(dms_fine(2f64.powf(94.63), 2), format!("{}{}{}", g(&[7, 10]), DOZENAL_POINT, g(&[7, 6])));
        // Exactly the unit: Zil point Zil Zil — the width is drawn even when the fraction is nothing.
        assert_eq!(dms_fine(1.0, 2), format!("{}{}{}", g(&[0]), DOZENAL_POINT, g(&[0, 0])));
        // Below the unit falls back to the signed plain form, never a sign-magnitude fraction.
        assert_eq!(dms_fine(0.3, 2), dms_doublings_glyphs(-2));
    }
    /// The anchors: light is Zil on the speed scale by definition, a room is Zila Zil on the temperature scale, a person Luna Stelor in hydrogens, the proton a hair under the atom.
    #[test]
    fn imagined_scales_read_as_designed() {
        assert_eq!(doublings_of(LIGHT_METRES_PER_SECOND / LIGHT_METRES_PER_SECOND), 0);
        assert_eq!(doublings_of(293.15 / HYDROGEN_LINE_KELVIN), 12);
        assert_eq!(doublings_of(273.15 / HYDROGEN_LINE_KELVIN), 11);
        assert_eq!(doublings_of(70.0 / PROTIUM_KG), 95);
        assert_eq!(doublings_of(1.67262192e-27 / PROTIUM_KG), -1);
        assert_eq!(doublings_of(0.0), i32::MIN);
    }
}

/// A signed doubling count in dozenal glyphs, the arrow always shown: the unit itself is ↑Zil, k doublings read ↑k, k halvings read ↓k — symmetric about the unit, a pure logarithm.
pub fn dms_doublings_glyphs(k: i32) -> String {
    if k >= 0 {
        format!("{DMS_UP}{}", dozenal_glyphs(k as u32))
    } else {
        format!("{DMS_DOWN}{}", dozenal_glyphs(k.unsigned_abs()))
    }
}

/// [`dms_doublings_glyphs`] spelled in digit words (the legend's second column).
pub fn dms_doublings_spell(k: i32) -> String {
    if k >= 0 {
        format!("{DMS_UP}{}", dozenal_spell(k as u32))
    } else {
        format!("{DMS_DOWN}{}", dozenal_spell(k.unsigned_abs()))
    }
}

/// A length in the current base: dozenal = signed doublings of the hydrogen line, hex = linear millimetres, arabic = metres. No caller in the app yet beyond the Base page's legend; the next length is one call.
pub fn dms_length(metres: f64) -> String {
    match num_base() {
        NumBase::Dozenal => dms_doublings_glyphs(length_doublings(metres)),
        NumBase::Hex => hex_linear((metres * 1000.0).round() as u64),
        NumBase::Arabic => format!("{metres:.3} m"),
    }
}

/// DMS — the doubling count, a PURE LOGARITHM: floor(log2 n). One unit reads Zil, two Zila, four Zilor, eight Ter (Nick 2026-09-11: "should it really be Zil? Not Zila" — the earlier bit-length form sat one digit above the log so that zero could be a digit; zero is a word now). None for zero, which has no logarithm.
pub fn dms_log(n: u64) -> Option<u32> {
    (n > 0).then(|| 63 - n.leading_zeros())
}

/// Do sizes and ages render BARE, without a unit word? Dozenal (DMS doublings) and hex (linear counts) do; arabic keeps the unit'd counts of the ledger world.
pub fn dms_ui() -> bool {
    num_base() != NumBase::Arabic
}

/// HEX is LINEAR (Nick 2026-09-10: "for coders"): ages are the plain seconds count in hex (a minute 3C, an hour E10), sizes the plain BIT count in hex (a megabyte 800000). Dozenal keeps the logarithmic DMS below.
/// An exact BYTE COUNT in the current base, its digits grouped from the right by narrow no-break spaces (threes, fours in hex) and the byte's symbol after (Nick 2026-11-17: the Vault page showed doublings, not bytes).
pub fn byte_count(n: u64) -> String {
    let digits: Vec<char> = fmt_num64(n).chars().collect();
    let group = if num_base() == NumBase::Hex { 4 } else { 3 };
    let mut out = String::new();
    for (i, c) in digits.iter().enumerate() {
        if i > 0 && (digits.len() - i) % group == 0 {
            out.push('\u{202F}');
        }
        out.push(*c);
    }
    out.push_str("\u{00A0}B");
    out
}

pub fn hex_linear(n: u64) -> String {
    format!("{n:X}")
}

/// A sub-second span in hex: SECONDS with a hexadecimal fraction, three hex digits (a quarter-millisecond step) — 66 ms reads 0.10E, twenty 0.052. The unit stays the second; only the digits change base.
pub fn hex_seconds_ms(ms: u64) -> String {
    let mut whole = ms / 1000;
    let mut frac = ((ms % 1000) * 4096 + 500) / 1000;
    if frac == 4096 {
        whole += 1;
        frac = 0;
    }
    format!("{whole:X}.{frac:03X}")
}

/// DMS SIZE (Nick 2026-09-09: "I say bits"): how many times a bit has doubled — floor(log2) of the size in BITS, so one byte is Ter (3), a kilobyte lands at Zila Zila (13), a megabyte at Zila Stelor (23), a gigabyte at Zilor Stel (33) — the same rule as the age, seconds swapped for bits. Rendered in the current base.
pub fn dms_size(bytes: u64) -> String {
    // WHY: `bytes` is often a peer's claim (an attachment's typed size arrives over the wire), so it can be any u64.
    // PROOF: bits = bytes × 8 overflows u64 above 2^61 bytes; saturating renders an absurd claim as the largest countable size instead of wrapping it to a small, plausible-looking one.
    let bits = bytes.saturating_mul(8);
    match num_base() {
        NumBase::Hex => hex_linear(bits),
        _ => match dms_log(bits) {
            Some(k) => fmt_num(k),
            None => crate::ui::lang::tr(crate::ui::lang::Msg::DmsEmpty).into_owned(),
        },
    }
}

/// THE AGE in the current base, from an OSCILLATION count (Nick 2026-09-30, "1 second is not Zil": time's Zil is one oscillation of the hydrogen line, no offset — a second is Zilor Lun of them, a landmark on the ladder, not a unit). Dozenal = the FLOOR doubling count in glyphs, no fraction (Nick 2026-10-01: "two digits after the decimal is overkill" under a message), so a live chip changes only at each doubling; hex = linear seconds (Nick 2026-09-11). The Base page's since-opened counter wants the fine form and calls [`dms_fine`] itself.
pub fn dms_age(osc: i64) -> String {
    let osc = osc.max(0); // WHY/PROOF: an age from a peer's stamp ahead of our clock is negative — it reads as now
    match num_base() {
        NumBase::Hex => hex_linear((osc / OSC_PER_SEC) as u64),
        _ => match dms_log(osc as u64) {
            Some(k) => fmt_num(k),
            None => crate::ui::lang::tr(crate::ui::lang::Msg::DmsNow).into_owned(),
        },
    }
}

/// The OSCILLATION COUNT at which a reading's LAST digit next changes: the next gross-th (frac = 2), twelfth (frac = 1) or whole doubling (frac = 0) above `osc`. A live age wakes at this edge and at no other time — the spacing is osc/208 for two digits, so a chip that blurs for three seconds repaints every third of a second after a minute and every seventeen seconds after an hour, with no timer anywhere.
pub fn next_fine_edge(osc: f64, frac: usize) -> f64 {
    let scale = 12f64.powi(frac as i32);
    if !(osc >= 1.0) {
        return 1.0;
    }
    let k = (osc.log2() * scale).floor() + 1.0;
    let next = 2f64.powf(k / scale);
    // Floating slack: a rounding that lands at or under `osc` would wake now and repaint for nothing; step one digit further.
    if next <= osc {
        2f64.powf((k + 1.0) / scale)
    } else {
        next
    }
}

/// TIME OF DAY as a SHARE of today (Nick 2026-10-01, the inksurf convention): Zil at midnight, Lun at noon, every digit a twelfth of the one before — two hours, ten minutes, fifty seconds, four seconds, a third of a second, a thirty-fifth. FIXED width, unlike [`fmt_share`]: a clock's trailing Zil is a position, not unearned precision, so `.Tera Lunor Zil` is 9:20:00 to fifty seconds and `.Tera Lunor` is 9:20 to ten minutes. The point is the only mark — a bare Lun Lun is a magnitude of seventy-eight doublings.
pub fn day_share_glyphs(fraction_of_day: f64, width: usize) -> String {
    // ONE floor, then integer digits: scaling digit by digit let float slop turn an exact 9:25:00 into 9:24:59.99 (a 5 where the 6 belongs). The epsilon is a millionth of the last digit — thirty nanoseconds of the day at six digits — so an exact boundary lands on its digit and nothing else moves.
    let scale = 12u64.pow(width as u32);
    let mut v = (fraction_of_day.rem_euclid(1.0) * scale as f64 + 1e-6).floor() as u64 % scale;
    let mut digits = Vec::with_capacity(width);
    for _ in 0..width {
        digits.push(char::from(0x10 + (v % 12) as u8));
        v /= 12;
    }
    let mut out = String::from(DOZENAL_POINT);
    out.extend(digits.iter().rev());
    out
}

/// The fraction of the day at which a `width`-digit share next changes: the next multiple of 12^−width. The live clock's wake edge.
pub fn next_day_share_edge(fraction_of_day: f64, width: usize) -> f64 {
    let unit = 12f64.powi(-(width as i32));
    (fraction_of_day.rem_euclid(1.0) / unit).floor() * unit + unit
}

/// The LOCAL wall clock for an oscillation stamp (the OS zone; a day is where the sun is). Returns the local date-time, or None for a stamp chrono cannot place.
pub fn local_datetime(osc: i64) -> Option<chrono::DateTime<chrono::Local>> {
    let (secs, nanos) = vsf::types::eagle_time::to_unix_ns(osc);
    chrono::DateTime::from_timestamp(secs, nanos).map(|d| d.with_timezone(&chrono::Local))
}

/// How far into the local day `t` is, as a fraction.
pub fn fraction_of_day(t: &chrono::DateTime<chrono::Local>) -> f64 {
    use chrono::Timelike;
    (t.num_seconds_from_midnight() as f64 + t.nanosecond() as f64 * 1e-9) / 86_400.0
}

/// THE CLOCK, live, in the current base: dozenal a six-digit share of today (the last digit ticks thirty-five times a second — Nick 2026-10-01, "something to visually count by"); hex the seconds since local midnight, linear (9:20:00 is 83E0); arabic the wall clock.
pub fn fmt_clock(t: &chrono::DateTime<chrono::Local>) -> String {
    use chrono::Timelike;
    match num_base() {
        NumBase::Dozenal => day_share_glyphs(fraction_of_day(t), 6),
        NumBase::Hex => hex_linear(t.num_seconds_from_midnight() as u64),
        NumBase::Arabic => t.format("%H:%M:%S").to_string(),
    }
}

/// The Base page's SINCE-OPENED counter in the current base: dozenal the fine form with two fraction digits (the odometer Nick asked to watch), hex and arabic whole seconds. Shared by the render and by tick()'s change check so the two can never disagree.
pub fn live_since(osc: i64) -> String {
    let osc = osc.max(0);
    match num_base() {
        NumBase::Dozenal => {
            if osc == 0 {
                crate::ui::lang::tr(crate::ui::lang::Msg::DmsNow).into_owned()
            } else {
                dms_fine(osc as f64, 2)
            }
        }
        NumBase::Hex => hex_linear((osc / OSC_PER_SEC) as u64),
        NumBase::Arabic => format!("{} s", osc / OSC_PER_SEC),
    }
}

/// WHEN a stamp was, absolute, in the current base — the line a tapped message shows under its live age, ALWAYS the whole date (Nick 2026-10-01: a bare share on its own line read as "a straight decimal with no context").
/// Dozenal: the inksurf convention, `year month-glyph day weekday .share` (months zero-indexed glyphs, weekdays WORDS because seven is coprime to twelve), spaces only, four share digits (four-second steps).
/// Hex: the raw stamp — oscillations since the Eagle epoch, in hex — the one true machine value, no calendar, no zone. Arabic: the ledger world's full date and clock.
pub fn fmt_when(osc: i64) -> String {
    use chrono::Datelike;
    if num_base() == NumBase::Hex {
        return hex_linear(osc.max(0) as u64);
    }
    let Some(t) = local_datetime(osc) else {
        return String::new();
    };
    match num_base() {
        NumBase::Arabic => t.format("%a %Y-%m-%d %H:%M:%S").to_string(),
        _ => {
            let weekday = crate::ui::lang::tr(crate::ui::lang::Msg::Weekday(t.weekday().num_days_from_monday()));
            format!(
                "{} {} {} {weekday} {}",
                dozenal_glyphs(t.year().max(0) as u32),
                dozenal_glyphs(t.month0()),
                dozenal_glyphs(t.day()),
                day_share_glyphs(fraction_of_day(&t), 4)
            )
        }
    }
}

#[cfg(test)]
mod clock_tests {
    use super::*;
    fn g(digits: &[u8]) -> String {
        digits.iter().map(|d| char::from(0x10 + d)).collect()
    }
    /// 9:20 is .Tera Lunor (four two-hour slices, eight ten-minute slices); 9:25:00 adds a Lun of fifties; noon is .Lun; the width is drawn whole.
    #[test]
    fn day_share_is_the_inksurf_clock() {
        let t920 = (9.0 * 3600.0 + 20.0 * 60.0) / 86_400.0;
        assert_eq!(day_share_glyphs(t920, 2), format!("{}{}", DOZENAL_POINT, g(&[4, 8])));
        assert_eq!(day_share_glyphs(t920 + 300.0 / 86_400.0, 3), format!("{}{}", DOZENAL_POINT, g(&[4, 8, 6])));
        assert_eq!(day_share_glyphs(0.5, 3), format!("{}{}", DOZENAL_POINT, g(&[6, 0, 0])));
        // The next edge of a two-digit share from 9:20 is 9:30.
        let edge = next_day_share_edge(t920 + 1.0 / 86_400.0, 2);
        assert!((edge * 86_400.0 - 9.5 * 3600.0).abs() < 1e-6);
    }
    /// A live age's next edge is strictly ahead, and a gross-th of a doubling apart: from 2^30 oscillations, the next two-digit edge is 2^(30 + 1/144).
    #[test]
    fn fine_edges_step_by_a_gross_th() {
        let osc = 2f64.powi(30);
        let next = next_fine_edge(osc, 2);
        assert!(next > osc);
        assert!((next.log2() - (30.0 + 1.0 / 144.0)).abs() < 1e-9);
        assert!(next_fine_edge(next, 2) > next);
    }
}

/// A QUANTITY as an exponential magnitude (Nick 2026-09-15: "everything as exponential magnitude when in dozenal, file sizes, times, all of it"), linear in hex and arabic.
///
/// This is the one render for every count in the UI, because a dozenal build has no count form left to confuse it with: peers, messages, devices, lines — all of them doublings, so a digit means the same thing wherever it appears. The mixed system is what needed a marker; the pure one does not. (The remaining second form is the SHARE — a leading radix point — which reads as a share precisely because the dot is there.)
///
/// The doubling count comes from spirix `lb` and the digits come out of spirix's formatter already in photon's glyph block (`{:#}`), so nothing transliterates ASCII in between — which matters because the same formatter also emits a base marker and escape tags that a post-hoc mapper would corrupt.
///
/// ZERO answers itself. `log2(0)` is negative infinity, and spirix classes every non-normal value as an escape rather than a digit, so a count of none arrives structurally distinct with no `Option` dance and no per-scale zero word invented for it. The caller substitutes whatever word its context wants; here it is the vault's existing "empty".
///
/// `frac` is how many digits wide to draw. One is enough to keep small counts apart — two and three both floor to Zila, but two is a bare Zila and three is Zila point Luna — while staying short enough for a chip.
pub fn fmt_mag(n: u64) -> String {
    match num_base() {
        NumBase::Dozenal => {
            let doublings = spirix::ScalarF6E4::from(n as f64).lb();
            // Ask spirix what CLASS the value is, rather than sniffing the rendered string: base twelve spells ten and eleven `A` and `B`, so a count of 1024 renders `+A` with no ascii digit in it and a string-shaped test would read it as nothing.
            // Zero is its own class here and is NOT normal — but `lb(1)` is exactly zero, one thing being no doublings at all, so it must render. The class that means "no quantity" is the infinity `lb(0)` returns, and only that becomes a word.
            if doublings.is_normal() || doublings.is_zero() {
                // spirix prints a leading '+' for positives; the sign is structure, and this magnitude is never negative because a count is never below one.
                return format!("{:#3.12}", doublings).trim_start_matches('+').to_string();
            }
            crate::ui::lang::tr(crate::ui::lang::Msg::DmsEmpty).into_owned()
        }
        NumBase::Hex => hex_glyphs(n.min(u32::MAX as u64) as u32),
        NumBase::Arabic => n.to_string(),
    }
}

/// A PROPORTION as a SHARE OF A WHOLE — the second and only other form: a radix point and the digits after it, so `.Lun` is a half. The dot is what announces it, which is why a share needs no other marker beside a magnitude.
///
/// Computed in INTEGER base twelve, deliberately not through a binary float. A third is exactly `.4` in dozenal — twelve divides by three — and that exactness is the entire dozenal argument; but no binary float holds a third, so dividing in one renders `.3ƐƐƐ…`, which is the same number and visibly contradicts the claim. Scaling by a power of twelve and taking digits keeps every fraction whose denominator divides twelve exactly where the argument says it lands.
///
/// Leading zeros after the point do not count toward the width, so a small share keeps its resolution: three-in-256 reads `.018` rather than rounding away to nothing.
pub fn fmt_share(part: u64, whole: u64) -> String {
    if whole == 0 {
        return crate::ui::lang::tr(crate::ui::lang::Msg::DmsEmpty).into_owned();
    }
    // A share is part of its whole — a caller holding more is holding a bug, and it fails here, loud, rather than reading as a plausible fraction. (Values that arrive from outside, like the platform's volume, are bounded where they enter.)
    assert!(part <= whole, "fmt_share: part {part} exceeds whole {whole}");
    // The WHOLE is not a fraction: a full share used to scale to 12^5, whose first digit is twelve, and a `.min(11)` clamp turned it into eleven twelfths (the rocker at full volume read .Ɛ); hex likewise read 0.FFF for all of it.
    if part == whole {
        return match num_base() {
            NumBase::Arabic => "100%".to_string(),
            NumBase::Hex => "1.000".to_string(),
            NumBase::Dozenal => format!("{}{DOZENAL_POINT}", char::from(0x11)),
        };
    }
    // Widened to u128, so no u64 part can overflow the scale — the math holds for every input, no saturation needed.
    let (p, w) = (part as u128, whole as u128);
    match num_base() {
        // Arabic keeps the ledger world's percent; hex keeps its linear fraction of the whole. part < whole, so each lands strictly below its ceiling.
        NumBase::Arabic => format!("{}%", p * 100 / w),
        NumBase::Hex => format!("0.{:03X}", p * 4096 / w),
        NumBase::Dozenal => {
            // 12^5 of headroom, then digits off the top. Two SIGNIFICANT digits — leading zeros are placeholders, not precision.
            let scaled = (p * 248_832 / w) as u64;
            let mut out = String::from(DOZENAL_POINT);
            let (mut rem, mut seen) = (scaled, 0u8);
            for place in (0..5).rev() {
                let unit = 12u64.pow(place);
                // scaled < 12^5 (part < whole), so every digit is a true dozenal digit, 0..=11.
                let digit = (rem / unit) as u8;
                rem %= unit;
                out.push(char::from(0x10 + digit));
                if digit != 0 {
                    seen += 1;
                }
                // Stop when the fraction is spent — a half is .Lun, never .Lun followed by a row of Zils pretending to be precision — or once two significant digits are out.
                if rem == 0 || seen == 2 {
                    break;
                }
            }
            // A share of nothing is a share all the same: one Zil after the point, never a bare dot.
            if out.len() == 1 {
                out.push(char::from(0x10));
            }
            out
        }
    }
}

/// A REPUTATION reading in LOG FORM (Nick 2026-09-30, "−1 being the same as reciprocal"): how many doublings the praise outweighs the dings by, `log2((P+1)/(N+1))`, signed, one fraction digit.
/// The +1 on each side is the honest prior: with nothing yet it reads Zil, and four spotless reviews read Zilor.Ter rather than infinite. A spotless record's reputation IS its evidence (r = log2(P+1)), and the gap under perfect is the same number with a minus — the reciprocal — so perfect is off the top of the scale, like light on the speed scale, and nobody gets there.
/// A ding halves the odds, so the first costs about a doubling whoever you are; the second .Luna, the third .Ter, then .Zilor, .Zila, then nothing visible — the size-add rule run backwards. That is why a ding is a scratch on a grade with a crowd behind it and half the standing of one with four people behind it.
/// The arrow is always shown: ↑ when praise outweighs or they are even, ↓ when dings do — rendered as the swapped pair, so ↓Zila·Ter means dings outweigh by Zila·Ter doublings, and the floor rule understates the magnitude on either side alike.
pub fn rep_reading(praise: u64, dings: u64) -> String {
    let (p, n) = (praise as f64 + 1.0, dings as f64 + 1.0);
    if p >= n {
        format!("{DMS_UP}{}", dms_fine(p / n, 1))
    } else {
        format!("{DMS_DOWN}{}", dms_fine(n / p, 1))
    }
}

/// What stands behind a reputation reading: the doubling count of everyone who spoke, for or against, with the same +1 prior — so it equals [`rep_reading`] exactly when the record is spotless, and "Zila.Ter of Zilor.Luna" says one ding on four reviews without a word.
pub fn rep_support(praise: u64, dings: u64) -> String {
    dms_fine(praise as f64 + dings as f64 + 1.0, 1)
}

#[cfg(test)]
mod rep_reading_tests {
    use super::*;
    fn g(digits: &[u8]) -> String {
        digits.iter().map(|d| char::from(0x10 + d)).collect()
    }
    /// The Base page's two restaurants: twenty thousand reviews read Zila Zilor.Ter and lose one doubling to a ding; four reviews read Zilor.Ter and lose half their standing; one for and four against is the minus of four for and one against; even is Zil; nothing yet is Zil of Zil.
    #[test]
    fn two_restaurants() {
        let fine = |whole: &[u8], frac: &[u8]| format!("{DMS_UP}{}{DOZENAL_POINT}{}", g(whole), g(frac));
        assert_eq!(rep_reading(20_000, 0), fine(&[1, 2], &[3]));
        assert_eq!(rep_reading(20_000, 1), fine(&[1, 1], &[3]));
        assert_eq!(rep_reading(4, 0), fine(&[2], &[3]));
        assert_eq!(rep_reading(4, 1), fine(&[1], &[3]));
        assert_eq!(rep_reading(1, 4), rep_reading(4, 1).replacen(DMS_UP, DMS_DOWN, 1));
        assert_eq!(rep_reading(4, 4), fine(&[0], &[0]));
        // Spotless: the reading is the evidence (the support carries no arrow — there is nothing below one person).
        assert_eq!(rep_reading(0, 0), format!("{DMS_UP}{}", rep_support(0, 0)));
        assert_eq!(rep_reading(20_000, 0), format!("{DMS_UP}{}", rep_support(20_000, 0)));
        assert_ne!(rep_reading(4, 1), format!("{DMS_UP}{}", rep_support(4, 1)));
    }
}

/// A ROUND TRIP as a DURATION in the current base: dozenal the doubling count of its oscillations, one fraction digit (66 ms reads Zilor Zilor.Lun; a LAN trip that rounds to no milliseconds reads as the one-millisecond floor); hex the plain seconds with a hex fraction; arabic the milliseconds. The frequency inversion is gone (2026-09-30): with time's Zil at one oscillation every span is positive, so a link is a time like any other.
pub fn link_rtt_label(rtt_ms: u32) -> String {
    match num_base() {
        NumBase::Dozenal => dms_fine(rtt_ms.max(1) as f64 * OSC_PER_SEC as f64 / 1000.0, 1), // WHY/PROOF: a LAN round trip rounds to 0 ms, and the log of nothing is the bottom of the scale
        // Hex is linear in SECONDS, the fraction in hex too (Nick 2026-09-11: "0.0001A is a valid duration in seconds in hex"): no decimal prefix smuggled back in.
        NumBase::Hex => hex_seconds_ms(rtt_ms as u64),
        NumBase::Arabic => format!("{rtt_ms} ms"),
    }
}

/// Render `n` in dozenal as reserved control-code bytes 0x10+digit — the Oxanium `+glyphs` face draws them as the dozenal digits. UI-only: terminals show garbage, so LOG paths use [`dozenal_words`] instead.
pub fn dozenal_glyphs(mut n: u32) -> String {
    if n == 0 {
        return char::from(0x10).to_string();
    }
    let mut digits = Vec::new();
    while n > 0 {
        digits.push(char::from(0x10 + (n % 12) as u8));
        n /= 12;
    }
    digits.iter().rev().collect()
}

/// Dozenal-glyph SERIALIZATION of a non-negative i64 — same byte convention as [`dozenal_glyphs`] (0x10..=0x1B = digits 0..11, most-significant first), widened for eagle times. THE encoding for numbers inside content-string markers (the reply/edit/react references): ASCII decimal never enters a row (AGENT.md — the `s{idx}_` concatenation shape is forbidden), and a client that predates a marker renders photon's own numerals instead of arabic droppings. Negative input clamps to zero (eagle times are non-negative; a clamped reference simply resolves to nothing).
pub fn dozenal_bytes(n: i64) -> String {
    let mut n = n.max(0) as u64; // WHY/PROOF: a negative has no dozenal digits here, and the u64 cast would wrap it to 2^64 − |n|
    if n == 0 {
        return char::from(0x10).to_string();
    }
    let mut digits = Vec::new();
    while n > 0 {
        digits.push(char::from(0x10 + (n % 12) as u8));
        n /= 12;
    }
    digits.iter().rev().collect()
}

#[cfg(test)]
mod dozenal_serialization_tests {
    /// The dozenal digit block: every digit is one glyph in 0x10..=0x1B, and a negative renders as zero.
    #[test]
    fn dozenal_bytes_stay_in_the_digit_block() {
        assert!(super::dozenal_bytes(7).chars().all(|c| (c as u32) >= 0x10 && (c as u32) <= 0x1B));
        assert!(super::dozenal_bytes(i64::MAX / 2).chars().all(|c| (c as u32) >= 0x10 && (c as u32) <= 0x1B));
        assert_eq!(super::dozenal_bytes(-5), super::dozenal_bytes(0));
    }
}

/// Spell `n` in dozenal digit words, space-separated ("Zilor Stela") — the read-aloud form.
pub fn dozenal_spell(mut n: u32) -> String {
    if n == 0 {
        return DOZENAL_NAMES[0].to_string();
    }
    let mut parts = Vec::new();
    while n > 0 {
        parts.push(DOZENAL_NAMES[(n % 12) as usize]);
        n /= 12;
    }
    parts.iter().rev().copied().collect::<Vec<_>>().join(" ")
}

/// Spell `n` in dozenal digit words, camelCase-concatenated ("ZilorStela") — the LOG/copy-paste form (double-click selects the whole value; terminals can't draw the glyph control codes).
pub fn dozenal_words(mut n: u32) -> String {
    if n == 0 {
        return DOZENAL_NAMES[0].to_string();
    }
    let mut parts = Vec::new();
    while n > 0 {
        parts.push(DOZENAL_NAMES[(n % 12) as usize]);
        n /= 12;
    }
    parts.iter().rev().copied().collect::<Vec<_>>().concat()
}

/// Transliterate any dozenal GLYPH control codes (0x10..0x1B) in a UI string into their camelCase digit words, for log emission — one string builder serves both surfaces.
pub fn deglyph_for_log(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let cp = c as u32;
        if (0x10..=0x1B).contains(&cp) {
            out.push_str(DOZENAL_NAMES[(cp - 0x10) as usize]);
        } else {
            out.push(c);
        }
    }
    out
}

pub fn fp(public_id: &[u8]) -> String {
    hex::encode(&public_id[..public_id.len().min(4)])
}

/// Base-flipping known answers. NUM_BASE is one process-wide atomic and cargo runs tests in parallel, so every test that sets a base holds the gate and restores the dozenal default on drop.
#[cfg(test)]
pub(crate) mod base_kat {
    use super::*;

    pub(crate) struct BaseGuard(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

    pub(crate) fn hold_base(b: NumBase) -> BaseGuard {
        static GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let g = GATE.lock().unwrap_or_else(|e| e.into_inner());
        set_num_base(b);
        BaseGuard(g)
    }

    impl Drop for BaseGuard {
        fn drop(&mut self) {
            set_num_base(NumBase::Dozenal);
        }
    }

    fn g(digits: &[u8]) -> String {
        digits.iter().map(|d| char::from(0x10 + d)).collect()
    }

    /// THE SHARE FORM, and why it is integer. Twelve divides by two, three, four and six, so those fractions land on a single exact digit — and that exactness IS the dozenal argument, the thing the reputation ladder and the Base page both claim in writing.
    /// A binary float cannot hold a third, so dividing in one renders .3ƐƐƐ… — the same number, and a visible contradiction of the claim on the page beside it. These assertions fail if anyone ever routes this through a float.
    #[test]
    fn a_share_is_exact_where_dozenal_promises_it() {
        let _g = hold_base(NumBase::Dozenal);
        assert_eq!(fmt_share(1, 2), format!("{}{}", DOZENAL_POINT, g(&[6])), "a half is .Lun");
        assert_eq!(fmt_share(1, 3), format!("{}{}", DOZENAL_POINT, g(&[4])), "A THIRD IS EXACTLY .Tera — the claim a float would break");
        assert_eq!(fmt_share(1, 4), format!("{}{}", DOZENAL_POINT, g(&[3])), "a quarter is .Ter");
        assert_eq!(fmt_share(1, 6), format!("{}{}", DOZENAL_POINT, g(&[2])), "a sixth is .Zilor");
        assert_eq!(fmt_share(2, 3), format!("{}{}", DOZENAL_POINT, g(&[8])), "two thirds is .Lunor");
        // Eleven twelfths, the share the old reputation ladder used to print beside this.
        assert_eq!(fmt_share(11, 12), format!("{}{}", DOZENAL_POINT, g(&[11])), "eleven twelfths is .Stelor");
        // A whole is not eleven twelfths: the full share reads as the whole one.
        assert_eq!(fmt_share(1000, 1000), format!("{}{DOZENAL_POINT}", char::from(0x11)));
    }

    /// A small share keeps its resolution: leading zeros are placeholders, not significant digits, so a loss rate does not round away to nothing — the one reading where "almost none" and "none" must not look alike.
    #[test]
    fn a_small_share_keeps_its_digits() {
        let _g = hold_base(NumBase::Dozenal);
        let tiny = fmt_share(3, 256);
        assert_eq!(tiny, format!("{}{}", DOZENAL_POINT, g(&[0, 1, 8])), "three in 256 is .Zil Zila Lunor");
        assert_ne!(tiny, fmt_share(0, 256), "almost none must not read as none");
        assert!(fmt_share(0, 256).starts_with(DOZENAL_POINT), "and none is still a share, not a bare dot");
    }

    /// EVERY QUANTITY IS A MAGNITUDE IN DOZENAL (Nick 2026-09-15). Sixteen peers reads Tera — the value that started this, because a linear dozenal sixteen renders `Zila Tera` and reads like two separate digits to anyone who has been thinking in doublings.
    /// The fraction is what keeps the small end honest: two and three both FLOOR to Zila, so a floored form would lose the difference exactly where a user is staring hardest.
    #[test]
    fn every_count_is_a_magnitude_in_dozenal() {
        let _g = hold_base(NumBase::Dozenal);
        assert_eq!(fmt_mag(1), g(&[0]), "one is Zil — no doublings yet");
        assert_eq!(fmt_mag(2), g(&[1]), "two is one doubling, Zila");
        assert_eq!(fmt_mag(4), g(&[2]), "four is Zilor");
        assert_eq!(fmt_mag(16), g(&[4]), "SIXTEEN IS TERA — the peers line that convicted the count form");
        assert_ne!(fmt_mag(2), fmt_mag(3), "two and three must stay apart; a floored form collapses them");
        assert!(fmt_mag(3).starts_with(&g(&[1])), "three is Zila and a fraction, not a different digit");
        // Ten and eleven are the base-twelve letters A and B in ascii, which is why normality is asked of spirix rather than sniffed from the rendered string.
        assert_eq!(fmt_mag(1024), g(&[10]), "a kibi of anything is Stela — ten doublings, not a misread nothing");
        assert_eq!(fmt_mag(2048), g(&[11]), "and eleven doublings is Stelor");
    }

    /// ZERO IS SPIRIX'S PROBLEM, not ours (Nick 2026-09-15: "zero is a single special case in spirix!"). `log2(0)` is negative infinity, which classes as an escape rather than a digit, so a count of none is caught by one normality question instead of a zero word invented per scale.
    #[test]
    fn a_count_of_none_is_a_word_not_a_glyph() {
        let _g = hold_base(NumBase::Dozenal);
        let none = fmt_mag(0);
        assert!(!none.chars().any(|c| ('\u{10}'..='\u{1b}').contains(&c)), "none must not render as a digit of the block — it is not a quantity");
        assert_ne!(none, fmt_mag(1), "none and one are the states most worth telling apart");
        assert!(!none.is_empty(), "and it must say something");
    }

    /// Hex and arabic keep counting linearly — the exponential form is the DOZENAL reading, not a global one.
    #[test]
    fn other_bases_still_count() {
        {
            let _g = hold_base(NumBase::Hex);
            assert_eq!(fmt_mag(16), "10", "sixteen in hex is one-zero, linear");
            assert_eq!(fmt_mag(0), "0");
        }
        let _g = hold_base(NumBase::Arabic);
        assert_eq!(fmt_mag(16), "16");
        assert_eq!(fmt_mag(0), "0");
    }

    #[test]
    fn hex_is_linear_everywhere() {
        let _g = hold_base(NumBase::Hex);
        assert_eq!(hex_linear(0), "0");
        assert_eq!(hex_linear(60), "3C");
        assert_eq!(dms_age(3600 * OSC_PER_SEC), "E10", "an hour of oscillations reads as its seconds");
        assert_eq!(dms_size(1 << 20), "800000");
        assert_eq!(link_rtt_label(20), "0.052", "seconds, the fraction in hex");
        assert_eq!(hex_seconds_ms(66), "0.10E");
        assert_eq!(hex_seconds_ms(1000), "1.000");
        assert_eq!(hex_seconds_ms(999), "0.FFC");
        assert_eq!(fmt_halves(3), "+1.8");
        assert_eq!(unit_size(1024, SizeUnit::KiB), "2000", "bits, no unit, like every other hex size");
        assert_eq!(fmt_num64(1 << 40), "10000000000");
        assert_eq!(dms_length(0.211), "D3", "millimetres");
    }

    #[test]
    fn dozenal_is_doublings() {
        let _g = hold_base(NumBase::Dozenal);
        assert_eq!(dms_age(3600 * OSC_PER_SEC), g(&[3, 6]), "an hour is forty-two doublings of one oscillation");
        assert_eq!(dms_age(1), g(&[0]), "one oscillation is the unit: Zil");
        assert_eq!(dms_age(0), "now", "zero has no logarithm and reads as a word");
        assert_eq!(dms_size(1 << 20), g(&[1, 11]), "a megabyte is twenty-three doublings of a bit");
        assert_eq!(dms_size(0), "empty");
        assert_eq!(link_rtt_label(20), format!("{}{DOZENAL_POINT}{}", g(&[2, 0]), g(&[9])), "a round trip is a duration: twenty milliseconds is twenty-four doublings and nine twelfths of one oscillation");
        assert_eq!(fmt_halves(3), format!("{DMS_UP}{}{DOZENAL_POINT}{}", g(&[1]), g(&[6])));
        assert_eq!(fmt_halves(-1), format!("{DMS_DOWN}{}{DOZENAL_POINT}{}", g(&[0]), g(&[6])));
        assert_eq!(unit_size(1024, SizeUnit::KiB), format!("{} KiB", g(&[1])));
        assert_eq!(fmt_num64(1 << 40), dozenal_bytes(1 << 40));
    }

    #[test]
    fn arabic_is_the_ledger_world() {
        let _g = hold_base(NumBase::Arabic);
        assert_eq!(dms_age(3600 * OSC_PER_SEC), "42");
        assert_eq!(link_rtt_label(20), "20 ms");
        assert_eq!(fmt_halves(3), "+1.5");
        assert_eq!(fmt_halves(2), "+1.0");
        assert_eq!(fmt_halves(-1), "-0.5");
        assert_eq!(unit_size(1024, SizeUnit::KiB), "1 KiB");
        assert_eq!(unit_size(1, SizeUnit::KiB), "1 KiB", "ceiling, as the old arm rounded");
        assert_eq!(unit_size(5 << 20, SizeUnit::MiB), "5 MiB");
        assert_eq!(fmt_num64(1 << 40), "1099511627776");
    }

    /// The length scale: a hand is one halving, a person three doublings, the Moon thirty, the Planck length −StelLun, the observable universe LunaLunor.
    #[test]
    fn lengths_count_doublings_of_the_hydrogen_line() {
        assert_eq!(length_doublings(HYDROGEN_LINE_METRES), 0);
        assert_eq!(dms_doublings_spell(0), format!("{DMS_UP}Zil"), "the unit itself reads ↑Zil: a pure logarithm, the arrow always shown");
        assert_eq!(dms_doublings_spell(length_doublings(0.19)), format!("{DMS_DOWN}Zila"));
        assert_eq!(dms_doublings_spell(length_doublings(1.7)), format!("{DMS_UP}Ter"));
        assert_eq!(dms_doublings_spell(length_doublings(3.844e8)), format!("{DMS_UP}Zilor Lun"));
        assert_eq!(dms_doublings_spell(length_doublings(1.616e-35)), format!("{DMS_DOWN}Stel Lun"));
        assert_eq!(dms_doublings_spell(length_doublings(8.8e26)), format!("{DMS_UP}Luna Luna"));
        let _g = hold_base(NumBase::Dozenal);
        assert_eq!(dms_length(1.7), format!("{DMS_UP}{}", g(&[3])));
        assert_eq!(dms_length(0.19), format!("{DMS_DOWN}{}", g(&[1])));
    }
}

#[cfg(test)]
mod log_seal_tests {
    use super::*;

    /// DMS sizes count doublings of a BIT (Nick 2026-09-09: "I say bits"), as a pure logarithm (2026-09-11): a bit is 0, a byte 3, a kilobyte 13, a megabyte 23, a gigabyte 33, and nothing has no digit.
    #[test]
    fn dms_size_counts_bit_doublings() {
        let _g = base_kat::hold_base(NumBase::Dozenal);
        let bits = |bytes: u64| dms_log(bytes * 8);
        assert_eq!(bits(0), None);
        assert_eq!(bits(1), Some(3));
        assert_eq!(bits(1024), Some(13));
        assert_eq!(bits(1 << 20), Some(23));
        assert_eq!(bits(1 << 30), Some(33));
        assert_eq!(dms_size(1), fmt_num(3));
    }

}

/// Stochastic pad for ANY periodic timer or age threshold: `base` scaled by a fresh random factor in [0.5, 1.0].
/// Re-roll on every use. A fixed interval makes every client (and every subsystem) wake on the same tick — a routine timer becomes a synchronised network cascade (the thundering herd), e.g. everyone re-announcing exactly on the hour. Jittering each period spreads the load and makes accidental alignment vanishingly unlikely; the cost is a fuzzy deadline, which time-based housekeeping never needs exact.
pub fn jitter(base: i64) -> i64 {
    (base as f64 * (0.5 + rand::random::<f64>() * 0.5)) as i64
}

/// [`jitter`] for `std::time::Duration` timers (sleeps, recv-timeouts, periodic loops).
pub fn jitter_dur(base: std::time::Duration) -> std::time::Duration {
    base.mul_f64(0.5 + rand::random::<f64>() * 0.5)
}

// Disabled: compiles to nothing without --features logging.
#[cfg(not(feature = "logging"))]
#[inline(always)]
pub fn log(_msg: &str) {}
#[cfg(not(feature = "logging"))]
#[inline(always)]
pub fn log_at(_level: LogLevel, _msg: &str) {}
#[cfg(not(feature = "logging"))]
#[inline(always)]
pub fn clear_log() {}
#[cfg(not(feature = "logging"))]
#[inline(always)]
pub fn snapshot_log_bytes() -> Option<Vec<u8>> {
    None
}
#[cfg(not(feature = "logging"))]
#[inline(always)]
pub fn log_size_bytes() -> u64 {
    0
}

/// Live size of the VSF log — the cheap "has anything been logged since?" probe (an atomic load + an uncontended lock, no I/O). File bytes PLUS the soft-mode RAM batch: records waiting in the batch are still records to submit, and counting only the file made the Submit pill grey out with a session's worth of unsent lines sitting in memory ("no logs to send"). The pill greys while this still equals the size captured at the last successful submit: identical size = identical bytes = a duplicate upload.
#[cfg(feature = "logging")]
pub fn log_size_bytes() -> u64 {
    #[cfg(target_os = "ferros")]
    return FERROS_LOG.lock().map(|r| r.1 as u64).unwrap_or(0);
    #[cfg(not(target_os = "ferros"))]
    {
    let pending = LOG_PENDING.lock().map(|p| p.len() as u64).unwrap_or(0);
    LOG_BYTES.load(std::sync::atomic::Ordering::Relaxed) + pending
    }
}

// The structured VSF log sink: one COMPLETE VSF record per line — {creation_time (Eagle), section "log" {lvl, msg}} — appended to `photon.log.vsf` in `log_dir()` (Android: external filesDir, pullable via `adb pull`; desktop: the OS temp dir — volatile diagnostics, see log_dir). The log is thus a stream of self-describing, Eagle-time-stamped, vsfinfo-inspectable records; read it with the `photonlog` bin. Opens lazily and RETRIES until the dir is ready — a plain Mutex<Option<File>>, NOT a OnceLock, precisely so a pre-data-dir failure isn't cached forever (the first Kotlin/JNI lines predate Android's data_dir; they buffer in LOG_PENDING below and flush when the file opens).
// Known filename (logging is a dev-build feature, so adb-pull discoverability beats filename privacy).
#[cfg(feature = "logging")]
static LOG_FILE: std::sync::Mutex<Option<std::fs::File>> = std::sync::Mutex::new(None);
/// The open log file's raw descriptor (unix), for the native-fault handler's last-gasp flush of the soft batch — a signal handler may write(2) but must not open or lock.
#[cfg(all(feature = "logging", unix))]
static LOG_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

// Records that arrive before the sink can open (Android: everything logged before the JNI data dir lands, including the Kotlin bridge's earliest lifecycle lines) — held as already-built VSF record bytes so their creation stamps stay true, drained into the file the moment it opens. Bounded so a never-initializing process can't grow it unbounded; overflow drops the newest record (the earliest lines are the ones worth keeping).
#[cfg(feature = "logging")]
static LOG_PENDING: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());
/// ferros: the log's records as built, newest last, with their bytes in all. There is no file there, so this ring in RAM is what the Diagnostics page submits (owner, 2026-12-13: "The Photon submit log on ferros should send it to fgtw.org bootstrap so I can troubleshoot"); it ends with the process, where the device's kept log still holds the console's lines.
#[cfg(all(feature = "logging", target_os = "ferros"))]
static FERROS_LOG: std::sync::Mutex<(std::collections::VecDeque<Vec<u8>>, usize)> = std::sync::Mutex::new((std::collections::VecDeque::new(), 0));
/// The most the ferros ring holds: 4 MiB, the soft batch's own cap; past it the oldest records go.
#[cfg(all(feature = "logging", target_os = "ferros"))]
const FERROS_LOG_CAP: usize = 1 << 22;
#[cfg(feature = "logging")]
// The pending buffer doubles as the SOFT-mode batch (see LOG_HARD), so the cap is sized for that role; the pre-data-dir case it originally served never nears it.
const LOG_PENDING_CAP: usize = 4 << 20;
/// Soft-mode batch: buffered records write thru in ONE chunk at this size — an idle session writes nothing, a busy one writes rarely and large (flash wear tracks write COUNT more than byte count).
const SOFT_LOG_FLUSH_BYTES: usize = 512 << 10;
/// Soft-mode batch AGE bound (2026-09-10: an ANR "close app" is a SIGKILL — no edge fires, and the 90 s before Nick's hang died in RAM twice in one afternoon): a batch older than this writes thru at the next record, whatever its size. Checked at write time, no timer; a session that logs nothing writes nothing.
#[cfg(feature = "logging")]
const SOFT_LOG_MAX_AGE_OSC: i64 = 30 * vsf::OSCILLATIONS_PER_SECOND as i64;
/// Eagle osc when the current soft batch received its first record (0 = empty).
#[cfg(feature = "logging")]
static LOG_BATCH_SINCE: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// Hard-logs deadline in Eagle oscillations (0 = soft). ON = write thru per record (crash-durable via the kernel page cache); OFF (the default) = records batch in RAM and reach disk on the EDGES — panic, app background, submission, threshold, arming — so steady-state logging costs the disk nothing.
/// DEVICE-LOCAL and SELF-EXPIRING: the Diagnostics checkbox arms THIS device for 24h (`LOG_AGE_TRIGGER_BASE_OSC`), because an investigation concerns one piece of hardware and nobody remembers to untick. Expiry is evaluated lazily at each write — no timer; the first record past the deadline simply batches again.
#[cfg(feature = "logging")]
static LOG_HARD_UNTIL: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// Arm (Some(arm_time_osc)) or disarm (None) hard logging. Arming is a flush edge — the batch drains so the durable record starts complete.
#[cfg(feature = "logging")]
pub fn set_hard_logs(armed_at: Option<i64>) {
    let deadline = armed_at
        .map(|t| t + LOG_AGE_TRIGGER_BASE_OSC)
        .unwrap_or(0);
    let was = LOG_HARD_UNTIL.swap(deadline, std::sync::atomic::Ordering::Relaxed);
    if deadline > was {
        flush_log_buffer();
    }
}
#[cfg(not(feature = "logging"))]
pub fn set_hard_logs(_armed_at: Option<i64>) {}

/// True while the 24h hard-logs window is open — the UI reads the checkbox state from here so sink and display can't disagree.
#[cfg(feature = "logging")]
pub fn hard_logs_active() -> bool {
    LOG_HARD_UNTIL.load(std::sync::atomic::Ordering::Relaxed) > vsf::eagle_time_oscillations()
}
#[cfg(not(feature = "logging"))]
pub fn hard_logs_active() -> bool {
    false
}

// Size cap for the VSF log: once the file passes 16 MiB, drop enough of the OLDEST whole records to bring it back to ~8 MiB.
// Trimming cuts only on record boundaries (the file is a stream of complete VSF records), so the result stays fully decodable by photonlog.
const LOG_CAP_BYTES: u64 = 16 << 20;
#[cfg(feature = "logging")]
const LOG_TRIM_TO_BYTES: u64 = 8 << 20;
// Live byte count of the open log file, so the cap check is a cheap atomic load instead of a stat per line; seeded from the file's size when it's first opened.
#[cfg(feature = "logging")]
static LOG_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
// Age cap with hysteresis + jitter: let the log reach ~2 days, THEN cut it back to ~the most recent 24h.
// Hysteresis avoids "persistent scrubbing" (a trim-at-exactly-24h rewrites the file on nearly every line of a steady low-volume log). Jitter avoids synchronised cascades: the trigger fires at a random 24–48h and the keep window is a random 12–24h, re-rolled each trim, so no two devices (and no two of our subsystems) trim on the same instant.
#[cfg(feature = "logging")]
const LOG_AGE_TRIGGER_BASE_OSC: i64 = 2 * 24 * 60 * 60 * vsf::OSCILLATIONS_PER_SECOND as i64; // jittered → 24–48h
#[cfg(feature = "logging")]
const LOG_AGE_KEEP_BASE_OSC: i64 = 24 * 60 * 60 * vsf::OSCILLATIONS_PER_SECOND as i64; // jittered → 12–24h
                                                                                       // The currently-chosen (jittered) trigger threshold; re-rolled on open and after each trim.
#[cfg(feature = "logging")]
static LOG_AGE_TRIGGER_OSC: std::sync::atomic::AtomicI64 =
    std::sync::atomic::AtomicI64::new(LOG_AGE_TRIGGER_BASE_OSC);
// Eagle-time of the OLDEST record in the open file, cached so the age check is a compare not a head-read per line; i64::MAX = unknown/empty (seeded on open, refreshed on trim).
#[cfg(feature = "logging")]
static LOG_OLDEST_OSC: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(i64::MAX);

/// Android-only override for where the VSF log goes — set from JNI to the EXTERNAL files dir (the shadow ring dir), which is adb-readable on a non-debuggable release dev APK where internal `files/` is not.
#[cfg(all(feature = "logging", target_os = "android"))]
static ANDROID_LOG_DIR: std::sync::OnceLock<String> = std::sync::OnceLock::new();
#[cfg(all(feature = "logging", target_os = "android"))]
pub fn set_android_log_dir(dir: String) {
    if !dir.is_empty() {
        // The first directory set wins; a later one is refused and dropped.
        drop(ANDROID_LOG_DIR.set(dir));
    }
}

/// Directory the VSF log file lives in. Android prefers the JNI-set external dir (pullable); everything else uses `photon_config_dir`.
#[cfg(not(feature = "logging"))]
pub(crate) fn log_dir() -> Option<std::path::PathBuf> {
    None // a silent build has no log and no crash sidecar
}
#[cfg(feature = "logging")]
pub(crate) fn log_dir() -> Option<std::path::PathBuf> {
    // Under `cargo test` the unit-test binary logs into a per-process scratch dir, never the live desktop sink: the loopback PT traffic and the failures a test provokes on purpose ("PIGEON: reassembled bytes do not match the announced hash") read exactly like field failures in the desktop day (2026-10-06/07).
    #[cfg(test)]
    {
        let dir = std::env::temp_dir().join(format!("photon-test-{}", std::process::id()));
        if std::fs::create_dir_all(&dir).is_ok() {
            return Some(dir);
        }
    }
    // Android stays on the external files dir: apps get no tmpfs (cacheDir is the SAME flash, so zero wear saved) and adb-readability on release APKs is load-bearing for diagnostics.
    #[cfg(target_os = "android")]
    if let Some(d) = ANDROID_LOG_DIR.get() {
        return Some(std::path::PathBuf::from(d));
    }
    // Desktop logs are VOLATILE by choice (user ruling 2026-08-01): diagnostics rarely need to survive a reboot or a temp clean, so they live in the OS temp dir — tmpfs (RAM, zero disk wear) on most Linux, per-user OS-cleaned temp on macOS/Windows. Per-user suffix because Linux /tmp is shared. Falls back to the config dir if temp isn't writable.
    #[cfg(not(any(target_os = "android", target_os = "ferros")))]
    {
        // A development stand-in device logs into its own data dir: two processes on the one temp log interleaved their records and raced its trim (2026-12-23).
        if storage::standin_tag().is_some() {
            return storage::photon_config_dir().ok();
        }
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_else(|_| "shared".into());
        let dir = std::env::temp_dir().join(format!("photon-{user}"));
        // CSTV-07: the temp root is every user's, so the directory must be ours, 0700, and no symlink; one that is not falls through to the config dir below. Windows' temp root is already the user's own.
        #[cfg(unix)]
        let usable = crate::storage::private_dir(&dir, unsafe { libc::getuid() }).unwrap_or(false);
        #[cfg(not(unix))]
        let usable = std::fs::create_dir_all(&dir).is_ok();
        if usable {
            // One-shot migration: drop the old persistent-dir log so it doesn't sit stale forever (records are ephemeral diagnostics — nothing worth carrying over).
            static OLD_LOG_SWEPT: std::sync::Once = std::sync::Once::new();
            OLD_LOG_SWEPT.call_once(|| {
                if let Ok(old) = crate::storage::photon_config_dir() {
                    // WHY: log_dir runs inside the log sink (ensure_log_open, trim), so logging this failure would re-enter the sink it serves.
                    let _ = std::fs::remove_file(old.join("photon.log.vsf"));
                }
            });
            return Some(dir);
        }
    }
    crate::storage::photon_config_dir().ok()
}

/// The log files' mode: owner-only, but group-readable on Android (see [`private_file`]).
#[cfg(unix)]
const LOG_FILE_MODE: u32 = if cfg!(target_os = "android") { 0o660 } else { 0o600 };

/// The log's files open owner-only (0600 when created) and never thru a symlink (CSTV-07): the log, its trim and the crash sidecar.
/// Android is the one exception, 0660: the files live in the app's external dir, which scoped storage already closes to every other app, and its group (ext_data_rw) is how adb reads the log of a phone that cannot submit one (a device mid-join, 2026-11-22: owner-only left the 8a's log unreadable).
fn private_file(opts: &mut std::fs::OpenOptions) -> &mut std::fs::OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(LOG_FILE_MODE).custom_flags(libc::O_NOFOLLOW);
    }
    opts
}

/// Open the sink (idempotent) and drain any buffered records into it FIRST so the file stays chronological; counters seed from post-drain metadata.
#[cfg(feature = "logging")]
fn ensure_log_open(guard: &mut Option<std::fs::File>) {
    use std::io::Write;
    if guard.is_some() {
        return;
    }
    let Some(dir) = log_dir() else { return };
    // WHY: this is the log sink opening itself under LOG_FILE; a failure here shows as the open below failing, and logging it would re-enter the sink.
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("photon.log.vsf");
    let mut opts = std::fs::OpenOptions::new();
    private_file(opts.create(true).append(true));
    // FILE_ATTRIBUTE_TEMPORARY (0x100): the cache manager keeps the contents in RAM and skips lazy writeback unless memory pressure forces it — the file still exists, survives process exit, and reads back for submission, it just avoids physically wearing the disk while it can. Windows' answer to the tmpfs macOS doesn't have.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.attributes(0x100);
    }
    // A log an earlier build created owner-only is written again in place under the Android mode: Android's external storage keeps a file's mode from its creation and ignores a chmod (the 8a, 2026-11-22).
    #[cfg(target_os = "android")]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(&path).is_ok_and(|m| m.permissions().mode() & 0o060 == 0) {
            // WHY: the sink re-creating its own file; a log line here would re-enter it, and a failed rewrite leaves the old log in place or starts a fresh one.
            if let Ok(bytes) = std::fs::read(&path) {
                let _ = std::fs::remove_file(&path);
                if let Ok(mut f) = private_file(std::fs::OpenOptions::new().create_new(true).write(true)).open(&path) {
                    let _ = f.write_all(&bytes);
                }
            }
        }
    }
    if let Ok(mut f) = opts.open(&path) {
        if let Ok(mut pending) = LOG_PENDING.lock() {
            if !pending.is_empty() {
                // WHY: the sink draining its own buffer under LOG_PENDING and LOG_FILE; logging the failure would re-enter both locks.
                let _ = f.write_all(&pending);
                pending.clear();
                pending.shrink_to_fit();
            }
        }
        let sz = f.metadata().map(|m| m.len()).unwrap_or(0);
        LOG_BYTES.store(sz, std::sync::atomic::Ordering::Relaxed);
        LOG_OLDEST_OSC.store(
            first_record_osc(&path).unwrap_or(i64::MAX),
            std::sync::atomic::Ordering::Relaxed,
        );
        LOG_AGE_TRIGGER_OSC.store(
            jitter(LOG_AGE_TRIGGER_BASE_OSC),
            std::sync::atomic::Ordering::Relaxed,
        );
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            LOG_FD.store(f.as_raw_fd(), std::sync::atomic::Ordering::Relaxed);
        }
        *guard = Some(f);
    }
}

/// Trim on EITHER cap: too big (16 MiB) or the oldest record past the jittered age trigger (24–48h). Reopens the handle on the trimmed file and re-rolls the trigger so successive trims never settle into a fixed cadence.
#[cfg(feature = "logging")]
fn trim_log_if_due(guard: &mut Option<std::fs::File>) {
    let total = LOG_BYTES.load(std::sync::atomic::Ordering::Relaxed);
    let now = vsf::eagle_time_oscillations();
    let oldest = LOG_OLDEST_OSC.load(std::sync::atomic::Ordering::Relaxed);
    let trigger = LOG_AGE_TRIGGER_OSC.load(std::sync::atomic::Ordering::Relaxed);
    let aged = oldest != i64::MAX && now - oldest > trigger;
    if total > LOG_CAP_BYTES || aged {
        if let Some((trimmed, new_size, new_oldest)) = trim_log_file(now) {
            *guard = Some(trimmed);
            LOG_BYTES.store(new_size, std::sync::atomic::Ordering::Relaxed);
            LOG_OLDEST_OSC.store(new_oldest, std::sync::atomic::Ordering::Relaxed);
            LOG_AGE_TRIGGER_OSC.store(
                jitter(LOG_AGE_TRIGGER_BASE_OSC),
                std::sync::atomic::Ordering::Relaxed,
            );
        }
    }
}

/// Write a panic verbatim to `photon.crash.txt`, touching NO shared lock. The panic hook cannot report thru the normal sink when the panic came from INSIDE it: `log::error!` takes LOG_PENDING and `flush_log_buffer` takes LOG_FILE, both non-reentrant, so the same thread re-locking them deadlocks — the process then dies to the OS watchdog with an empty log, which is exactly the signature of the 2026-08-07 phone death (hook installed, zero PHOTON PANIC lines). A fresh handle on its own path always writes.
pub fn write_crash_sidecar(text: &str) {
    use std::io::Write;
    let Some(dir) = log_dir() else { return };
    // WHY: the panic hook's sidecar touches no shared lock by design; a failure here shows as the open below failing, and there is nowhere safer to report it.
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = private_file(std::fs::OpenOptions::new().create(true).append(true))
        .open(dir.join("photon.crash.txt"))
    {
        // WHY: the panic hook's last resort: there is no sink left to report a failed crash write to.
        let _ = writeln!(f, "{}", text);
        let _ = f.flush();
    }
}

/// Fold last run's crash sidecar into THIS run's log, then delete it — a crash report is worthless if it never reaches a submission. Called once at startup, right after the hook is installed.
pub fn report_prior_crash() {
    let Some(dir) = log_dir() else { return };
    let path = dir.join("photon.crash.txt");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    // A sidecar that will not delete is reported again next run, so say so.
    crate::log_err!(std::fs::remove_file(&path), "removing the prior run's crash sidecar");
    // Bounded: a handler that re-entered (Android libsigchain, 2026-09-10) left fifty thousand identical lines; the report is the first few, plus the count.
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    for line in lines.iter().take(48) {
        logf!("PRIOR RUN DIED: {}", line);
    }
    if lines.len() > 48 {
        logf!("PRIOR RUN DIED: … {} more line(s) not shown", lines.len() - 48);
    }
}

/// NATIVE-FAULT FLUSH (2026-09-10, Nick's Scudo abort on Android: four minutes of the run before the crash were still in the soft batch and died with the process). Called from the signal handler: no allocation, no blocking lock — `try_lock` the batch and write(2) it to the already-open log fd. Best effort by nature: a fault that struck while the batch was locked leaves it unwritten.
#[cfg(all(feature = "logging", unix))]
pub fn crash_flush_pending() {
    let fd = LOG_FD.load(std::sync::atomic::Ordering::Relaxed);
    if fd < 0 {
        return;
    }
    let Ok(mut pending) = LOG_PENDING.try_lock() else {
        return;
    };
    let mut off = 0usize;
    while off < pending.len() {
        let n = unsafe { libc::write(fd, pending[off..].as_ptr() as *const libc::c_void, pending.len() - off) };
        if n <= 0 {
            break;
        }
        off += n as usize;
    }
    pending.clear();
}
#[cfg(not(all(feature = "logging", unix)))]
pub fn crash_flush_pending() {}

/// Fold last run's crash sidecar into this run's log and arm the native-fault handler — once the log directory is KNOWN. Android learns its directory at `nativeNetworkInit`, long after `JNI_OnLoad`, so the JNI_OnLoad call is a no-op there and the real arming happens from `NetworkContext::new` (the 2026-09-10 tombstone with no sidecar: the handler had never installed).
pub fn arm_crash_reporting() {
    report_prior_crash();
    platform::crash_native::install();
}

/// Drain the soft-mode RAM batch to disk — THE edge reaction (panic, app background, submission, threshold, hard-toggle). No-op when nothing is buffered.
#[cfg(feature = "logging")]
pub fn flush_log_buffer() {
    use std::io::Write;
    let Ok(mut guard) = LOG_FILE.lock() else {
        return;
    };
    ensure_log_open(&mut guard);
    let mut drained = 0usize;
    if let Some(f) = guard.as_mut() {
        if let Ok(mut pending) = LOG_PENDING.lock() {
            if !pending.is_empty() {
                if f.write_all(&pending).is_ok() {
                    drained = pending.len();
                }
                pending.clear();
                pending.shrink_to_fit();
            }
        }
    }
    if drained > 0 {
        LOG_BYTES.fetch_add(drained as u64, std::sync::atomic::Ordering::Relaxed);
        // A file born from this drain has no seeded oldest — these records are it.
        // WHY: Err means an oldest was already seeded, which this exchange leaves alone on purpose; the Result is Copy, so drop() would lint.
        let _ = LOG_OLDEST_OSC.compare_exchange(
            i64::MAX,
            vsf::eagle_time_oscillations(),
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
        );
        trim_log_if_due(&mut guard);
    }
}
#[cfg(not(feature = "logging"))]
pub fn flush_log_buffer() {}

#[cfg(feature = "logging")]
#[cfg_attr(target_os = "ferros", allow(unreachable_code))]
fn append_log_record(level: LogLevel, msg: &str, vals: &[LogValue]) {
    use std::io::Write;
    // ferros: the console is the log — there is no file there, and the vault log comes later — so the template goes out with its values filled in, each `{…}` taking the next value.
    #[cfg(target_os = "ferros")]
    {
        let mut out = String::with_capacity(msg.len() + 32);
        let mut vals_it = vals.iter();
        let mut rest = msg;
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            let Some(close) = rest[open..].find('}') else { break };
            match vals_it.next() {
                Some(LogValue::U(n)) => out.push_str(&n.to_string()),
                Some(LogValue::I(n)) => out.push_str(&n.to_string()),
                Some(LogValue::F(n)) => out.push_str(&n.to_string()),
                Some(LogValue::B(b)) => out.push_str(if *b { "true" } else { "false" }),
                Some(LogValue::T(s)) => out.push_str(s),
                Some(LogValue::Addr(a)) => out.push_str(&a.to_string()),
                Some(LogValue::Z(n)) => out.push_str(&n.to_string()),
                None => out.push_str(&rest[open..open + close + 1]),
            }
            rest = &rest[open + close + 1..];
        }
        out.push_str(rest);
        println!("{}", out);
    }
    // Build first so a buffered record carries the stamp of when it was LOGGED, not when the sink finally opened. `msg` is the pure-text template; each captured value rides as its own TYPED `val` field, in slot order — a number never stringifies into the record (numbers-binary-at-rest).
    let mut section = vsf::VsfSection::new("log");
    section.add_field_multi("lvl", vec![vsf::VsfType::u(level as usize, false)]);
    section.add_field_multi("msg", vec![vsf::VsfType::x(msg.to_string())]);
    for v in vals {
        let t = match v {
            LogValue::U(n) => vsf::VsfType::u(*n as usize, false),
            LogValue::Z(n) => vsf::VsfType::z(*n as usize),
            LogValue::I(n) => vsf::VsfType::i(*n as isize),
            LogValue::F(n) => vsf::VsfType::f6(*n),
            LogValue::B(b) => vsf::VsfType::u(*b as usize, false),
            LogValue::T(s) => vsf::VsfType::x(s.clone()),
            LogValue::Addr(a) => {
                let mut b = match a.ip() {
                    std::net::IpAddr::V4(v4) => v4.octets().to_vec(),
                    std::net::IpAddr::V6(v6) => v6.octets().to_vec(),
                };
                b.extend_from_slice(&a.port().to_le_bytes());
                // A 1-D tensor: the same `tn` bytes the vector type wrote (vsf 0.10).
                vsf::VsfType::t_u3(vsf::types::Tensor::new(vec![b.len()], b))
            }
        };
        section.add_field_multi("val", vec![t]);
    }
    let record = vsf::VsfBuilder::new()
        .creation_time_oscillations(vsf::eagle_time_oscillations())
        .provenance_only()
        .add_section_direct(section)
        .build();
    // ferros: the record joins the ring, the oldest leaving once it is over its cap.
    #[cfg(target_os = "ferros")]
    {
        if let (Ok(bytes), Ok(mut ring)) = (record, FERROS_LOG.lock()) {
            ring.1 += bytes.len();
            ring.0.push_back(bytes);
            while ring.1 > FERROS_LOG_CAP {
                let Some(old) = ring.0.pop_front() else { break };
                ring.1 -= old.len();
            }
        }
        return;
    }
    let Ok(mut guard) = LOG_FILE.lock() else {
        return;
    };
    // SOFT mode (the default, and hard mode past its 24h deadline): batch in RAM; the batch reaches disk on the edges (panic / background / submit / threshold / arming) via flush_log_buffer.
    if LOG_HARD_UNTIL.load(std::sync::atomic::Ordering::Relaxed) <= vsf::eagle_time_oscillations() {
        let over = if let (Ok(bytes), Ok(mut pending)) = (&record, LOG_PENDING.lock()) {
            let now = vsf::eagle_time_oscillations();
            if pending.is_empty() {
                LOG_BATCH_SINCE.store(now, std::sync::atomic::Ordering::Relaxed);
            }
            if pending.len() + bytes.len() <= LOG_PENDING_CAP {
                pending.extend_from_slice(bytes);
            }
            pending.len() >= SOFT_LOG_FLUSH_BYTES || now - LOG_BATCH_SINCE.load(std::sync::atomic::Ordering::Relaxed) >= SOFT_LOG_MAX_AGE_OSC
        } else {
            false
        };
        drop(guard);
        if over {
            flush_log_buffer();
        }
        return;
    }
    ensure_log_open(&mut guard);
    let Some(file) = guard.as_mut() else {
        // No sink yet (Android before the JNI data dir lands): hold the built record so the earliest lines aren't lost.
        if let (Ok(bytes), Ok(mut pending)) = (&record, LOG_PENDING.lock()) {
            if pending.len() + bytes.len() <= LOG_PENDING_CAP {
                pending.extend_from_slice(bytes);
            }
        }
        return;
    };
    if let Ok(bytes) = record {
        // WHY: this IS the log sink, under LOG_FILE; logging its own write failure would re-enter the lock it holds.
        let _ = file.write_all(&bytes);
        let _ = file.flush();
        LOG_BYTES.fetch_add(bytes.len() as u64, std::sync::atomic::Ordering::Relaxed);
        // `file`'s borrow of `guard` ends above; the trim reopens the handle on the trimmed file.
        trim_log_if_due(&mut guard);
    }
}

// Trim the log by dropping the oldest whole records — enough to get under `LOG_TRIM_TO_BYTES` AND to drop anything older than 24h — then reopen it for appending.
// The file is a stream of complete VSF records, so we cut only on record boundaries (never mid-record). Returns the reopened append handle, the kept byte count, and the new oldest-record time; None if the file couldn't be read/rewritten (the cap check just retries next line).
#[cfg(feature = "logging")]
fn trim_log_file(now_osc: i64) -> Option<(std::fs::File, u64, i64)> {
    use std::io::Write;
    let path = log_dir()?.join("photon.log.vsf");

    // Defence in depth (unix): hold an advisory lock across the read-truncate-rewrite, so even two processes sharing one log — which the single-instance lock already forbids — can't interleave a trim and clobber each other. LOCK_NB: if another process is mid-trim, skip and retry on the next line.
    #[cfg(unix)]
    let _trim_lock = {
        use std::os::unix::io::AsRawFd;
        let lf = private_file(std::fs::OpenOptions::new().create(true).write(true))
            .open(&path)
            .ok()?;
        if unsafe { libc::flock(lf.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return None;
        }
        lf // held until this fn returns (drop closes the fd → releases the lock)
    };

    // A file far past the cap is read from its TAIL only (resynced at the first header there): the front is dropped anyway, and reading it whole put hundreds of MB in a phone's RAM.
    let len = std::fs::metadata(&path).ok()?.len();
    let bytes = if len > 2 * LOG_CAP_BYTES {
        use std::io::{Read, Seek};
        let mut f = std::fs::File::open(&path).ok()?;
        f.seek(std::io::SeekFrom::Start(len - LOG_CAP_BYTES)).ok()?;
        let mut tail = Vec::with_capacity(LOG_CAP_BYTES as usize);
        f.read_to_end(&mut tail).ok()?;
        let start = resync_log_record(&tail, 0).unwrap_or(tail.len());
        tail.drain(..start);
        tail
    } else {
        std::fs::read(&path).ok()?
    };
    let age_cutoff = now_osc - jitter(LOG_AGE_KEEP_BASE_OSC); // keep a random 12–24h
    let (keep, new_oldest) = log_keep_offset(&bytes, LOG_TRIM_TO_BYTES, age_cutoff);
    let kept = &bytes[keep..]; // log_keep_offset returns an offset inside the buffer, or exactly its length
    let mut w = private_file(std::fs::OpenOptions::new().create(true).write(true).truncate(true))
        .open(&path)
        .ok()?;
    w.write_all(kept).ok()?;
    w.flush().ok()?;
    drop(w);
    let appender = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;
    Some((appender, kept.len() as u64, new_oldest))
}

// Pure boundary finder: the first whole-record boundary to keep so that `bytes[offset..]` is both within `trim_to_size` bytes AND free of records older than `age_cutoff_osc`.
// Records are appended in time order, so we drop from the front while a record is EITHER before the size-drop point OR older than the cutoff, stopping at the first record that satisfies both.
// Returns (keep_offset, oldest_kept_time) — the second value re-seeds LOG_OLDEST_OSC. Stops early on any decode error so a corrupt tail never causes a mid-record cut.
#[cfg(feature = "logging")]
fn log_keep_offset(bytes: &[u8], trim_to_size: u64, age_cutoff_osc: i64) -> (usize, i64) {
    let total = bytes.len();
    // WHY: the log on disk may already be smaller than the trim target.
    // PROOF: then there is nothing to drop by size — zero, where a plain subtraction would wrap to a near-2^64 drop and discard the whole log.
    let size_drop = (total as u64).saturating_sub(trim_to_size) as usize;
    let mut offset = 0usize;
    while offset < total {
        let rest = &bytes[offset..];
        let parsed = vsf::file_format::VsfHeader::decode(rest).ok().and_then(|(header, header_end)| {
            let mut ptr = 0usize;
            vsf::file_format::VsfSection::parse(&rest[header_end..], &mut ptr).ok()?;
            (header_end + ptr > 0).then_some((header, header_end + ptr))
        });
        let Some((header, rec)) = parsed else {
            // AN UNDECODABLE RECORD (a write torn by a kill, a flash hiccup): resync at the next header magic past it, dropping only the damage.
            // Stopping here instead kept the whole file on every trim, so a phone log passed 364 MB while each new line re-read and rewrote it (Nick's Pixel, 2026-10-24).
            // No magic after it = a torn TAIL: keep from here, a mid-record cut never happens.
            match resync_log_record(bytes, offset + 1) {
                Some(next) => {
                    offset = next;
                    continue;
                }
                None => return (offset, i64::MAX),
            }
        };
        let t = match &header.creation_time {
            Some(vsf::VsfType::e(et)) => et_to_osc_log(et),
            _ => i64::MIN, // no/odd timestamp → treat as ancient so it's eligible to drop
        };
        // Keep from the first record that is past the size-drop point AND fresh enough.
        if offset >= size_drop && t >= age_cutoff_osc {
            return (offset, t);
        }
        offset += rec;
    }
    (total, i64::MAX) // everything dropped → empty
}

// The next VSF header magic ("RÅ<") at or after `from`, the resync point past an undecodable log record.
#[cfg(feature = "logging")]
fn resync_log_record(bytes: &[u8], from: usize) -> Option<usize> {
    const MAGIC: &[u8] = &[0x52, 0xC3, 0x85, b'<'];
    bytes.get(from..)?.windows(MAGIC.len()).position(|w| w == MAGIC).map(|p| from + p)
}

// Eagle oscillations from a log record's creation-time field.
#[cfg(feature = "logging")]
fn et_to_osc_log(et: &vsf::types::EtType) -> i64 {
    use vsf::types::EtType;
    match et {
        EtType::e5(o) => *o as i64,
        EtType::e6(o) => *o,
        EtType::e7(o) => *o as i64,
        _ => i64::MIN,
    }
}

// The oldest (first) record's eagle-time in a log file, by decoding just its header. None if empty/unreadable.
#[cfg(feature = "logging")]
fn first_record_osc(path: &std::path::Path) -> Option<i64> {
    use std::io::Read;
    let mut buf = vec![0u8; 4096];
    let n = std::fs::File::open(path).ok()?.read(&mut buf).ok()?;
    if n == 0 {
        return None;
    }
    let (header, _) = vsf::file_format::VsfHeader::decode(&buf[..n]).ok()?;
    match &header.creation_time {
        Some(vsf::VsfType::e(et)) => Some(et_to_osc_log(et)),
        _ => None,
    }
}

/// Wipe the durable log (the `[]x` clean-relaunch chord, and any future privacy "clear logs" action).
/// Removes `photon.log.vsf` and drops the open handle so the next write reopens a fresh, empty file.
#[cfg(feature = "logging")]
pub fn clear_log() {
    if let Ok(mut guard) = LOG_FILE.lock() {
        if let Some(dir) = log_dir() {
            // WHY: this runs under LOG_FILE; logging the failure would re-enter the lock it holds.
            let _ = std::fs::remove_file(dir.join("photon.log.vsf"));
        }
        *guard = None;
        LOG_BYTES.store(0, std::sync::atomic::Ordering::Relaxed);
        LOG_OLDEST_OSC.store(i64::MAX, std::sync::atomic::Ordering::Relaxed);
    }
    #[cfg(all(feature = "logging", target_os = "ferros"))]
    if let Ok(mut ring) = FERROS_LOG.lock() {
        ring.0.clear();
        ring.1 = 0;
    }
    // The soft-mode batch goes with the file — a clear that left buffered records would resurrect them on the next flush.
    if let Ok(mut pending) = LOG_PENDING.lock() {
        pending.clear();
        pending.shrink_to_fit();
    }
}

/// Reads the current `photon.log.vsf` as raw bytes for submission (the "Submit" diagnostic action).
/// Submission is a flush edge: the soft-mode batch drains first so the snapshot carries everything up to this moment. `None` if the log has nothing or can't be read.
#[cfg(feature = "logging")]
pub fn snapshot_log_bytes() -> Option<Vec<u8>> {
    // ferros: the ring's records end to end, the same stream of whole VSF records a log file holds.
    #[cfg(target_os = "ferros")]
    return FERROS_LOG.lock().ok().map(|r| r.0.iter().flatten().copied().collect::<Vec<u8>>()).filter(|b| !b.is_empty());
    #[cfg(not(target_os = "ferros"))]
    {
    flush_log_buffer();
    let path = log_dir()?.join("photon.log.vsf");
    std::fs::read(&path).ok().filter(|b| !b.is_empty())
    }
}

#[cfg(all(test, feature = "logging"))]
mod log_cap_tests {
    use super::*;

    fn record(msg: &str) -> Vec<u8> {
        record_at(msg, vsf::eagle_time_oscillations())
    }

    fn record_at(msg: &str, osc: i64) -> Vec<u8> {
        vsf::VsfBuilder::new()
            .creation_time_oscillations(osc)
            .provenance_only()
            .add_section(
                "log",
                vec![
                    ("lvl".to_string(), vsf::VsfType::u(2, false)),
                    ("msg".to_string(), vsf::VsfType::x(msg.to_string())),
                ],
            )
            .build()
            .unwrap()
    }

    #[test]
    fn trim_cuts_on_a_record_boundary_and_stays_decodable() {
        // Build a stream of records and remember each record's start offset.
        let mut bytes = Vec::new();
        let mut starts = vec![0usize];
        for i in 0..50 {
            bytes.extend_from_slice(&record(&format!("message number {i}")));
            starts.push(bytes.len());
        }
        let trim_to = (bytes.len() / 3) as u64; // keep roughly the newest third
        let (keep, _oldest) = log_keep_offset(&bytes, trim_to, i64::MIN); // age disabled → size-only

        // The cut lands exactly on a record boundary...
        assert!(
            starts.contains(&keep),
            "cut at {keep} is not a record boundary"
        );
        assert!(keep > 0, "should have dropped something");
        // ...the kept tail is no larger than the target (we keep from the FIRST boundary past the drop point)...
        let kept = &bytes[keep..];
        assert!(kept.len() as u64 <= trim_to && !kept.is_empty());
        // ...and decodes cleanly as whole records right up to EOF (no half record left at the front).
        let mut off = 0usize;
        let mut n = 0;
        while off < kept.len() {
            let (_, he) = vsf::file_format::VsfHeader::decode(&kept[off..]).unwrap();
            let mut p = 0usize;
            vsf::file_format::VsfSection::parse(&kept[off + he..], &mut p).unwrap();
            off += he + p;
            n += 1;
        }
        assert_eq!(
            off,
            kept.len(),
            "kept tail must end exactly on a record boundary"
        );
        assert!(n > 0);
    }

    #[test]
    fn trim_resyncs_past_a_corrupt_record() {
        // Junk where a record should be, then valid records: the trim must skip the damage and keep cutting by size, never keep the whole file.
        let mut bytes = "RÅ<garbage that is no header".as_bytes().to_vec();
        let first_good = bytes.len();
        let mut starts = vec![first_good];
        for i in 0..40 {
            bytes.extend_from_slice(&record(&format!("message number {i}")));
            starts.push(bytes.len());
        }
        let trim_to = ((bytes.len() - first_good) / 4) as u64;
        let (keep, _oldest) = log_keep_offset(&bytes, trim_to, i64::MIN);
        assert!(starts.contains(&keep), "cut at {keep} is not a record boundary");
        assert!((bytes.len() - keep) as u64 <= trim_to, "the size cap still applies past the corrupt record");
    }

    #[test]
    fn no_trim_when_under_target() {
        let bytes = record("solo"); // one record, well under the size cap
        let (keep, _oldest) = log_keep_offset(&bytes, 16 << 20, i64::MIN); // age disabled
        assert_eq!(keep, 0, "nothing dropped");
    }

    #[test]
    fn age_cap_drops_records_older_than_cutoff() {
        // Ten "old" records at t=1000, then ten "new" at t=9000. Size is generous; only age should trim.
        let mut bytes = Vec::new();
        for i in 0..10 {
            bytes.extend_from_slice(&record_at(&format!("old {i}"), 1000));
        }
        let new_start = bytes.len();
        for i in 0..10 {
            bytes.extend_from_slice(&record_at(&format!("new {i}"), 9000));
        }
        // Cutoff between the two cohorts: drop everything older than 5000.
        let (keep, oldest) = log_keep_offset(&bytes, 64 << 20, 5000);
        assert_eq!(keep, new_start, "should drop exactly the old cohort");
        assert_eq!(oldest, 9000, "oldest kept record is the first new one");
        // The kept tail is all the new records, decodes clean to EOF.
        let kept = &bytes[keep..];
        let mut off = 0;
        while off < kept.len() {
            let (_, he) = vsf::file_format::VsfHeader::decode(&kept[off..]).unwrap();
            let mut p = 0;
            vsf::file_format::VsfSection::parse(&kept[off + he..], &mut p).unwrap();
            off += he + p;
        }
        assert_eq!(off, kept.len());
    }
}

// The structured VSF file is the ONE durable log — read it live with `photonlog -f`, off a phone with `adb pull`.
// No console mirror: stdout/logcat was redundant noise once everything lands in photon.log.vsf.
#[cfg(feature = "logging")]
pub fn log(msg: &str) {
    log_at(LogLevel::Info, msg);
}

#[cfg(feature = "logging")]
pub fn log_at(level: LogLevel, msg: &str) {
    append_log_record(level, msg, &[]);
}

// ── Structured logging (numbers-binary-at-rest): the record stores the message TEMPLATE as pure text and every interpolated value as a TYPED `val` field beside it — a number never stringifies into storage; photonlog/vsfinfo choose the display base at READ time. Use `logf!`/`logf_at!` (format!-shaped) instead of `log(&format!(...))`; a Result nobody can act on goes thru `log_err!` (logged on a power-of-two cadence per call site), never `let _ =`. ──

/// The typed log values and their capture, which live in `pt::log` so the transport's lines and Photon's are one vocabulary.
pub use pt::log::{Cap, CapDisplay, CapPrim, LogValue};

/// Where PT's lines go: Photon's structured log, at Info.
fn pt_log_sink(template: &str, vals: Vec<LogValue>) {
    log_structured(LogLevel::Info, template, vals);
}

/// Wrap a version-number component so `logf!` captures it as VSF `z` (the version type) rather than a plain `u`. `logf!("v{}.{}.{}", Ver(maj), Ver(min), Ver(pat))` renders normally and stores three `z` fields.
#[derive(Clone, Copy)]
pub struct Ver(pub u64);
impl std::fmt::Display for Ver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl CapPrim for Ver {
    fn to_log(self) -> LogValue {
        LogValue::Z(self.0 as u128)
    }
}

/// Render a template + captured values for a TERMINAL/console surface (photonlog shares the same walk). Slots `{}`/`{spec}` substitute values in order (spec is a rendering hint only); numbers render in current mixed arabic units per the display doctrine — the point is they were STORED binary. `{{`/`}}` are literal braces.
pub fn render_log_line(template: &str, vals: &[LogValue]) -> String {
    let mut out = String::with_capacity(template.len() + vals.len() * 8);
    let mut chars = template.chars().peekable();
    let mut next = 0usize;
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                // Consume to the closing brace (spec ignored at render).
                for s in chars.by_ref() {
                    if s == '}' {
                        break;
                    }
                }
                if let Some(v) = vals.get(next) {
                    match v {
                        LogValue::U(n) => out.push_str(&n.to_string()),
                        LogValue::Z(n) => out.push_str(&n.to_string()),
                        LogValue::I(n) => out.push_str(&n.to_string()),
                        LogValue::F(n) => out.push_str(&n.to_string()),
                        LogValue::B(b) => out.push_str(if *b { "true" } else { "false" }),
                        LogValue::T(s) => out.push_str(s),
                        LogValue::Addr(a) => out.push_str(&a.to_string()),
                    }
                }
                next += 1;
            }
            c => out.push(c),
        }
    }
    out
}

/// One decoded log record — the shared decode shape for the `photonlog` bin and the in-app Diagnostics log viewer.
#[derive(Clone, Debug)]
pub struct LogRecord {
    /// Record creation time, eagle oscillations (0 = the record carried none).
    pub osc: i64,
    /// Severity 0..=4 (TRACE..ERROR); u64::MAX = the record carried none.
    pub level: u64,
    /// The rendered message: the stored template with its typed `val` fields substituted at READ time (numbers live binary in the record; this is the display edge).
    pub msg: String,
    /// The record's raw bytes — one complete VSF document, so the in-app viewer can hand it to `vsf::inspect_vsf` for the coloured structural view. photonlog ignores it.
    pub raw: Vec<u8>,
}

/// Decode complete records from a `photon.log.vsf` byte stream (each record = one full VSF file: {creation_time (Eagle), section "log" {lvl, msg, val*}}). Returns the records plus the byte offset of the last COMPLETE record boundary — a half-written trailing record (mid-append) is left for the next pass instead of being mis-decoded. Shared by the `photonlog` bin and the in-app viewer, so the two surfaces can never drift.
pub fn parse_log_records(buf: &[u8]) -> (Vec<LogRecord>, usize) {
    use vsf::file_format::{VsfHeader, VsfSection};
    use vsf::types::EtType;
    use vsf::VsfType;
    let mut records = Vec::new();
    let mut off = 0usize;
    // TORN-RECORD RESYNC (field 2026-08-24): a kill mid-append leaves a half-record, and stopping at it hid THREE boots of records behind one tear — the file grew while every reader called it frozen. Garbage never decodes, so a failed record skips to the next record magic and the walk continues; a genuinely incomplete TAIL has no further magic, so the pass still ends with `consumed` at the last whole record exactly as before.
    let resync = |from: usize| -> Option<usize> {
        buf[from..]
            .windows(4)
            .position(|w| w == [0x52, 0xC3, 0x85, 0x3C])
            .map(|d| from + d)
    };
    while off < buf.len() {
        let rest = &buf[off..];
        let Ok((header, header_end)) = VsfHeader::decode(rest) else {
            match resync(off + 1) {
                Some(next) => {
                    off = next;
                    continue;
                }
                None => break, // incomplete tail — stop, retry next pass
            }
        };
        let mut ptr = 0usize;
        let Ok(section) = VsfSection::parse(&rest[header_end..], &mut ptr) else {
            match resync(off + 1) {
                Some(next) => {
                    off = next;
                    continue;
                }
                None => break,
            }
        };
        let rec = header_end + ptr;
        if rec == 0 {
            break;
        }
        let level = section
            .get_field("lvl")
            .and_then(|f| f.values.first())
            .and_then(|v| {
                use vsf::schema::FromVsfType;
                u64::from_vsf_type(v).ok()
            })
            .unwrap_or(u64::MAX);
        let template = section
            .get_field("msg")
            .and_then(|f| f.values.first())
            .and_then(|v| match v {
                VsfType::x(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let vals: Vec<LogValue> = section
            .get_fields("val")
            .iter()
            .filter_map(|f| f.values.first())
            .map(|v| match v {
                VsfType::z(n) => LogValue::Z(*n as u128),
                VsfType::f6(n) => LogValue::F(*n),
                VsfType::x(s) => LogValue::T(s.clone()),
                // Width-agnostic numeric arms (the doctrine, at last applied to our own log): writes auto-size, so a parsed number arrives as whatever concrete width its magnitude earned — the old exact `u(..)`/`i6` arms matched only one shape each and fell thru to the debug-string fallback for every other, including every value the auto-sizer ever shrank.
                v if matches!(v, VsfType::u(..) | VsfType::u3(_) | VsfType::u4(_) | VsfType::u5(_) | VsfType::u6(_) | VsfType::u7(_)) => {
                    LogValue::U(v.as_u64().unwrap_or(0) as u128)
                }
                v if v.as_i64().is_some() && !matches!(v, VsfType::e(_)) => {
                    LogValue::I(v.as_i64().unwrap_or(0) as i128)
                }
                VsfType::t_u3(vec) if vec.data.len() == 6 || vec.data.len() == 18 => {
                    let (ip_bytes, port_bytes) = vec.data.split_at(vec.data.len() - 2);
                    let port = u16::from_le_bytes([port_bytes[0], port_bytes[1]]);
                    let ip: std::net::IpAddr = if ip_bytes.len() == 4 {
                        std::net::Ipv4Addr::new(ip_bytes[0], ip_bytes[1], ip_bytes[2], ip_bytes[3])
                            .into()
                    } else {
                        let mut o = [0u8; 16];
                        o.copy_from_slice(ip_bytes);
                        std::net::Ipv6Addr::from(o).into()
                    };
                    LogValue::Addr(std::net::SocketAddr::new(ip, port))
                }
                other => LogValue::T(format!("{other:?}")),
            })
            .collect();
        let msg = if vals.is_empty() {
            template
        } else {
            render_log_line(&template, &vals)
        };
        let osc = match &header.creation_time {
            Some(VsfType::e(EtType::e6(o))) => *o,
            Some(VsfType::e(EtType::e5(o))) => *o as i64,
            Some(VsfType::e(EtType::e7(o))) => *o as i64,
            _ => 0,
        };
        records.push(LogRecord {
            osc,
            level,
            msg,
            raw: rest[..rec].to_vec(),
        });
        off += rec;
    }
    (records, off)
}

/// Read the on-disk log from byte `offset` to EOF — the in-app viewer's tail-follow read (a seek, not a whole-file copy). `None` = no log yet or nothing past the offset; a shrunken file (rotation/clear) also reads `None` here and the caller re-syncs from zero.
#[cfg(feature = "logging")]
pub fn read_log_from(offset: u64) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let path = log_dir()?.join("photon.log.vsf");
    let mut f = std::fs::File::open(&path).ok()?;
    let len = f.metadata().ok()?.len();
    if len <= offset {
        return None;
    }
    f.seek(SeekFrom::Start(offset)).ok()?;
    let mut out = Vec::with_capacity((len - offset) as usize);
    f.read_to_end(&mut out).ok()?;
    Some(out)
}
#[cfg(not(feature = "logging"))]
#[inline(always)]
pub fn read_log_from(_offset: u64) -> Option<Vec<u8>> {
    None
}

#[cfg(feature = "logging")]
pub fn log_structured(level: LogLevel, template: &str, vals: Vec<LogValue>) {
    append_log_record(level, template, &vals);
}
#[cfg(not(feature = "logging"))]
pub fn log_structured(_level: LogLevel, _template: &str, _vals: Vec<LogValue>) {}

/// Log this build's version + git commit — the FIRST line at startup, so every submitted log self-identifies its build. Ends the "which build is this device even running?" guesswork that stalled diagnosis (a device silently on an old build reads identically to one on the new build until you catch a behavioural tell). Version parts ride as VSF `z` (the version type), the commit as text — binary at rest, rendered at the edge. Called from both the desktop `main()` and the Android JNI entry so it fires on every platform.
pub fn log_version() {
    // Every entry point logs its version first, so this is where PT is told whose log it writes to.
    pt::log::set_sink(pt_log_sink);
    let major: u64 = env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap_or(0);
    let minor: u64 = env!("CARGO_PKG_VERSION_MINOR").parse().unwrap_or(0);
    let patch: u64 = env!("PHOTON_VERSION_PATCH").parse().unwrap_or(0);
    log_structured(
        LogLevel::Info,
        "photon v{}.{}.{} \u{00b7} commit {} \u{00b7} {} \u{00b7} {}",
        vec![
            LogValue::Z(major as u128),
            LogValue::Z(minor as u128),
            LogValue::Z(patch as u128),
            LogValue::T(env!("PHOTON_GIT_COMMIT").to_string()),
            // Platform/arch as the manifest keys spell them, plus the raw OS family — one file is one device+build, so this per-file banner (with the device fp already in the submission filename) gives every record its provenance without repeating bytes per record (binary-at-rest: no per-entry duplication).
            LogValue::T(network::updates::platform_id()),
            LogValue::T(format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)),
        ],
    );
}

/// This build's one-line self-description — "v0.69.1 · 61040fe53ad8 · linux x86_64" — for the fleet page's per-device About. Rides the sealed pong tail (typed optional field, unknown-field-skip, no flag day), so any fleet row answers "what is that device running?" without a bridge session — the hole that burned a week in Europe and an hour of "did the deploy ship?" (ticket 2026-08-28).
pub fn about_string() -> String {
    let commit = env!("PHOTON_GIT_COMMIT");
    format!(
        "v{}.{}.{} · {} · {} {}",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("PHOTON_VERSION_PATCH"),
        &commit[..commit.len().min(12)],
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// format!-shaped structured log at Info: `logf!("RX {} bytes from {}", n, addr)` — the template stores as pure text, `n`/`addr` as typed fields.
#[macro_export]
macro_rules! logf {
    ($fmt:expr $(, $arg:expr)* $(,)?) => {{
        #[allow(unused_imports)]
        use $crate::CapDisplay as _;
        $crate::log_structured($crate::LogLevel::Info, $fmt, vec![$($crate::Cap(&$arg).cap()),*]);
    }};
}

/// [`logf!`] with an explicit level.
#[macro_export]
macro_rules! logf_at {
    ($level:expr, $fmt:expr $(, $arg:expr)* $(,)?) => {{
        #[allow(unused_imports)]
        use $crate::CapDisplay as _;
        $crate::log_structured($level, $fmt, vec![$($crate::Cap(&$arg).cap()),*]);
    }};
}

/// THE QUIET FAILURES, SAID (Nick 2026-11-01: "if we can log it thoughtfully or it does need to error out, lets"): a `Result` this code cannot act on is still logged, never dropped with `let _ =`.
/// `log_err!(tx.send(row), "row to the UI thread")` logs `<what> failed: <error> (<file>:<line>, ×n)` at Warn on the 1st, 2nd, 4th, 8th… failure at that site — a failure that repeats every tick says so on a power-of-two cadence instead of flooding the log, and the count says how often.
/// Evaluates to `true` when the result was `Ok`, so a caller that must react can still branch on it.
#[macro_export]
macro_rules! log_err {
    ($result:expr, $($what:tt)+) => {{
        match $result {
            Ok(_) => true,
            Err(e) => {
                $crate::log_err_at(file!(), line!(), || format!($($what)+), &e);
                false
            }
        }
    }};
}

/// Failures seen per call site (file, line, count) — a linear table, one row per site that has ever failed this run.
static LOG_ERR_SITES: std::sync::Mutex<Vec<(&'static str, u32, u64)>> = std::sync::Mutex::new(Vec::new());

/// [`log_err!`]'s body: count this site's failure and log it when the count is a power of two.
pub fn log_err_at(file: &'static str, line: u32, what: impl FnOnce() -> String, e: &dyn std::fmt::Display) {
    let n = {
        let mut sites = LOG_ERR_SITES.lock().unwrap();
        match sites.iter_mut().find(|s| s.0 == file && s.1 == line) {
            Some(s) => {
                s.2 += 1;
                s.2
            }
            None => {
                sites.push((file, line, 1));
                1
            }
        }
    };
    if n.is_power_of_two() {
        logf_at!(LogLevel::Warn, "{} failed: {} ({}:{}, ×{})", what(), e.to_string(), file, line, n);
    }
}

// Bridge the `log` crate into the VSF sink, so records from every dependency that uses log macros (fluor, tohu, the JNI platform layer, reqwest, ...) land in photon.log.vsf alongside `crate::log` lines — ONE durable, pullable, user-submittable log, no logcat/stdout fork.
// Mirrors the retired android_logger/env_logger setup: Debug and up globally, the known-noisy crates only at Warn+.
#[cfg(feature = "logging")]
struct VsfLogBridge;
#[cfg(feature = "logging")]
impl log::Log for VsfLogBridge {
    fn enabled(&self, meta: &log::Metadata) -> bool {
        // Known-chatty dependencies held to Warn+ so their DEBUG streams don't drown the log: naga/wgpu flood per-shader-variable on every pipeline build; rustls/tungstenite/hyper/h2 flood per-connection handshake detail (observed burying the JOIN ceremony trace within a session).
        const NOISY: &[&str] = &[
            "cosmic_text",
            "reqwest",
            "naga",
            "wgpu",
            "rustls",
            "tungstenite",
            "tokio_tungstenite",
            "hyper",
            "h2",
            // jni logs an attach/detach DEBUG pair on every status-thread hop — ~16,000 lines per Android session, the single largest consumer of the 16 MiB log window (it shortens how much real history a submission carries).
            "jni",
        ];
        let t = meta.target();
        let noisy = NOISY.iter().any(|p| t.starts_with(p));
        !noisy || meta.level() <= log::Level::Warn
    }
    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let lvl = match record.level() {
            log::Level::Error => LogLevel::Error,
            log::Level::Warn => LogLevel::Warn,
            log::Level::Info => LogLevel::Info,
            log::Level::Debug => LogLevel::Debug,
            log::Level::Trace => LogLevel::Trace,
        };
        append_log_record(lvl, &format!("{}: {}", record.target(), record.args()), &[]);
    }
    fn flush(&self) {}
}

/// Route the `log` crate into the VSF sink. Call once at startup (desktop `main`, Android `JNI_OnLoad`); a repeat call is a harmless no-op (`set_logger` fails closed).
#[cfg(feature = "logging")]
pub fn install_log_bridge() {
    if log::set_logger(&VsfLogBridge).is_ok() {
        log::set_max_level(log::LevelFilter::Debug);
    }
}

/// A silent (`--no-default-features`) build installs no logger at all: `log` crate records are dropped, exactly like `crate::log` lines.
#[cfg(not(feature = "logging"))]
pub fn install_log_bridge() {}

pub mod wave;
pub mod crypto;
pub mod linear_map;
/// The command line, as the app's own binary answers it (docs/headless-cli.md).
#[cfg(not(any(target_os = "android", target_os = "ferros")))]
pub mod cli;
pub mod network;
pub mod platform;
pub mod storage;
pub mod types;
pub mod ui;

// Re-export commonly used items from submodules
pub use ui::avatar;
pub use ui::display_profile;

pub use types::*;

// Android JNI initialization
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn JNI_OnLoad(vm: jni::JavaVM, _: *mut std::os::raw::c_void) -> jni::sys::jint {
    // Route the `log` crate into the VSF sink — logcat is retired; photon.log.vsf (external files dir, adb-pullable) is the ONE log.
    install_log_bridge();

    // Set panic hook for better crash diagnostics
    std::panic::set_hook(Box::new(|panic_info| {
        // SIDECAR FIRST, always: a panic inside the log sink deadlocks the two lines below (same-thread re-lock), and the evidence dies with the process. See write_crash_sidecar.
        write_crash_sidecar(&format!("PHOTON PANIC: {}", panic_info));
        log::error!("PHOTON PANIC: {}", panic_info);
        if let Some(location) = panic_info.location() {
            log::error!("PANIC location: {}:{}", location.file(), location.line());
        }
        // A panic is THE flush edge: in-process RAM (the soft-mode batch) dies with the process.
        flush_log_buffer();
    }));

    // Last run's crash + the native-fault handler: a no-op until the log directory is known (see arm_crash_reporting) — re-armed from NetworkContext::new.
    arm_crash_reporting();

    // Hand tohu the JavaVM so its device oracle can read Settings.Secure.ANDROID_ID itself (via ActivityThread.currentApplication()). Done here because JNI_OnLoad is where the vm is handed to us; the actual fetch happens later, once the Application exists.
    tohu::device::android_init(vm);

    log::info!("Photon JNI loaded (PID: {})", std::process::id());
    jni::sys::JNI_VERSION_1_6
}

#[cfg(test)]
mod log_err_tests {
    /// The macro answers whether the result was Ok, and a failing site counts every failure while logging only the powers of two.
    #[test]
    fn a_failure_is_counted_and_the_result_still_answers() {
        let ok: Result<u8, String> = Ok(1);
        assert!(crate::log_err!(ok, "ok case"));
        for _ in 0..(1 << 3) {
            let bad: Result<u8, String> = Err("nope".into());
            assert!(!crate::log_err!(bad, "failing case {}", 7));
        }
        let sites = super::LOG_ERR_SITES.lock().unwrap();
        assert!(sites.iter().any(|s| s.2 == 1 << 3), "eight failures at one site, counted as one row");
    }
}
