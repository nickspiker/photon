//! JNI bindings for Android.
//!
//! Two consumer surfaces hit these symbols:
//! - `PhotonActivity` (the foreground UI) → `Java_com_photon_messenger_PhotonActivity_native*`.
//!   These are thin shims into `fluor::host::android::AndroidShell<PhotonApp>` — the shell owns the surface + render pipeline + event translation, photon owns only the FluorApp impl and the app-specific bits (avatar picker, FCM peer-update flag).
//! - `PhotonConnectionService` (the background network stack) → `Java_com_photon_messenger_PhotonConnectionService_nativeNetwork*` + FCM peer-update notification. These survive the UI Activity's lifecycle so the persistent peer store + device keypair don't churn on each rotation / background trip.

use crate::network::fgtw::PeerStore;
use std::sync::{Arc, Mutex};

#[cfg(target_os = "android")]
use jni::{
    objects::{JByteArray, JClass, JString},
    sys::{jboolean, jfloat, jint, jlong, JNI_FALSE, JNI_TRUE},
    JNIEnv,
};

#[cfg(target_os = "android")]
use log::*;

#[cfg(target_os = "android")]
use ndk::native_window::NativeWindow;

#[cfg(target_os = "android")]
use jni::objects::JObject;

#[cfg(target_os = "android")]
use crate::network::fgtw::Keypair;

#[cfg(target_os = "android")]
use crate::ui::PhotonApp;

#[cfg(target_os = "android")]
use fluor::host::android::AndroidShell;

// ============================================================================

/// The message-notification sink: the JavaVM + a global ref of the PhotonConnectionService, registered at `nativeNetworkInit`. Lets any Rust thread (the status RX worker, chiefly) call up into Kotlin's `postMessageNotification()` — the service outlives the Activity, so this works while the app is backgrounded.
#[cfg(target_os = "android")]
static MESSAGE_NOTIFIER: std::sync::OnceLock<(jni::JavaVM, jni::objects::GlobalRef)> =
    std::sync::OnceLock::new();

/// The identity of the last message we fired a notification for, so a retransmit of the SAME logical message doesn't re-ding. A dozing/off-LAN peer retransmits the same frame many times (observed: one message → 5+ retransmits, and its ACK echoed 10× in a single millisecond), and `notify()` re-alerts the sound on every call even under a fixed notification id — so without this gate one message becomes a burst of dings. Keyed on the message's `prev_msg_hp` (unique per position in the chain).
#[cfg(target_os = "android")]
static LAST_NOTIFIED_MSG: std::sync::Mutex<Option<[u8; 32]>> = std::sync::Mutex::new(None);

/// Fire the Android "new message" notification for the decrypted message identified by `msg_hp` (its chain-derived hash pointer), sounding + buzzing the SENDER's per-contact chirp. Deduplicated: a repeat of the same `msg_hp` (a retransmit) is a no-op, so one logical message dings once.
///
/// Called POST-DECRYPT from the UI receive path (which still runs while backgrounded via the service tick), so `sender` (display name) and `text` (the message) cross to Kotlin as the notification title/content BY DESIGN — hiding content on the lock screen is the OS's job now. The pre-decrypt RX worker carries nothing because it no longer notifies (it couldn't tell a probe or sibling frame from a real message, and over-dinged on both).
///
/// The sound/haptic are the sender's deterministic chirp (`chirp::Chirp::from_hash(blake3(sender_pubkey))`) rendered here to a WAV + the matching amplitude-envelope haptic, and handed to Kotlin, which plays them itself (silent channel + AudioTrack + VibrationEffect) — the "app plays it after wake" path, so the OS default tone never fires and the sound is per-contact even from deep Doze. The pubkey itself never crosses: only the rendered audio/haptic do.
///
/// Kotlin decides visibility/foreground suppression. No-op if the service never registered. Callable from any thread — attaches to the JVM as needed.
#[cfg(target_os = "android")]
/// `conversation`: the conversation a tap on this notification opens (`None` = the app opens where it was).
pub fn notify_new_message(msg_hp: &[u8; 32], chirp_seed: &[u8; 32], sender: &str, text: &str, conversation: Option<[u8; 32]>) {
    // The chirp seed IS the relationship digest, passed in verbatim — identical to the desktop in-app chirp's seed, so one sender = one song across every device and platform (seeding from the per-device pinned pubkey made one sender sound different everywhere).
    notify_with_chirp(msg_hp, chirp::Chirp::from_hash(*chirp_seed), sender, text, conversation)
}

/// The wave flavor of [`notify_new_message`]: same relationship digest, but rendered as the RING — the identity instrument held in the wave cadence (`chirp::Chirp::ring_from_hash`) instead of the one-shot ding.
/// Kotlin LOOPS this one until a ring-stop edge (a phone rings until answered); we hand over one cadence plus the repeat gap in ms, and it appends the silence itself rather than marshalling 2 s of zeros per ring.
#[cfg(target_os = "android")]
pub fn notify_incoming_wave(ring_hp: &[u8; 32], chirp_seed: &[u8; 32], sender: &str, text: &str, audible: bool, beam: bool) {
    notify_with_chirp_via(
        ring_hp,
        crate::wave::ring_chirp(*chirp_seed, beam),
        sender,
        text,
        // WAVE-CLASS notification (CATEGORY_CALL + fullScreenIntent + Answer/Decline actions) — the OS's blessed incoming-wave surface (CATEGORY_CALL is the API name, nothing more) for a backgrounded/locked app.
        "postWaveNotification",
        // Muted (notify.ring_wave off) still posts the notification; gap None tells Kotlin to skip the ring loop entirely.
        if audible { Some(ring_gap_ms()) } else { None },
        None,
    )
}

/// The caller-owned silence between ring cadences, in ms — chirp publishes the cadence, Kotlin renders the gap.
#[cfg(target_os = "android")]
fn ring_gap_ms() -> i32 {
    (chirp::RING_REPEAT_GAP_SECS * 1000.0) as i32
}

/// Foreground ring: the full-screen panel is on screen, so play the relationship ring chirp + haptic WITHOUT posting any notification (the heads-up banner used to cover the answer button).
#[cfg(target_os = "android")]
pub fn play_ring_chirp(chirp_seed: &[u8; 32], beam: bool) {
    let Some((vm, svc)) = MESSAGE_NOTIFIER.get() else {
        return;
    };
    let chirp = crate::wave::ring_chirp(*chirp_seed, beam);
    let wav = chirp.to_wav();
    let (timings, amplitudes) = chirp.haptic_waveform(60);
    if let Ok(mut env) = vm.attach_current_thread() {
        let (Ok(wav_arr), Ok(t_arr), Ok(a_arr)) = (
            env.byte_array_from_slice(&wav),
            env.new_long_array(timings.len() as i32),
            env.new_int_array(amplitudes.len() as i32),
        ) else {
            return;
        };
        let t_i64: Vec<i64> = timings.iter().map(|&t| t as i64).collect();
        let a_i32: Vec<i32> = amplitudes.iter().map(|&a| a as i32).collect();
        crate::log_err!(env.set_long_array_region(&t_arr, 0, &t_i64), "JNI: ring haptic timings copy");
        crate::log_err!(env.set_int_array_region(&a_arr, 0, &a_i32), "JNI: ring haptic amplitudes copy");
        if !crate::log_err!(
            env.call_method(svc.as_obj(), "playRingAlert", "([B[J[II)V", &[(&wav_arr).into(), (&t_arr).into(), (&a_arr).into(), ring_gap_ms().into()]),
            "JNI: playRingAlert"
        ) {
            crate::log_err!(env.exception_clear(), "JNI: exception clear after playRingAlert");
        }
    }
}

/// Tear the wave notification down on any ring-stop edge (answered here, answered/declined by a sibling, origin hangup) — an ongoing CATEGORY_CALL notification never auto-cancels.
#[cfg(target_os = "android")]
pub fn cancel_wave_notification() {
    // wave_service_void logs its own failure.
    wave_service_void("cancelWaveNotification");
}

/// Answer/Decline pressed ON the notification (backgrounded ring): Kotlin's action intents land here; the app's tick drains it into answer_wave/decline_wave on the UI thread.
#[cfg(target_os = "android")]
static PENDING_WAVE_ACTION: std::sync::Mutex<Option<bool>> = std::sync::Mutex::new(None);

#[cfg(target_os = "android")]
pub fn take_wave_action() -> Option<bool> {
    PENDING_WAVE_ACTION.lock().unwrap().take()
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeWaveAction(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    answer: jni::sys::jboolean,
) {
    *PENDING_WAVE_ACTION.lock().unwrap() = Some(answer != 0);
    info!("wave action from notification: {}", if answer != 0 { "answer" } else { "decline" });
}

/// Shared body: dedup on the hash pointer, render the given chirp to WAV + haptic, post to Kotlin.
#[cfg(target_os = "android")]
fn notify_with_chirp(msg_hp: &[u8; 32], chirp: chirp::Chirp, sender: &str, text: &str, conversation: Option<[u8; 32]>) {
    notify_with_chirp_via(msg_hp, chirp, sender, text, "postMessageNotification", None, conversation)
}

/// Shared marshal for both notification flavors — `method` names the Kotlin post entry point (message vs wave class).
#[cfg(target_os = "android")]
fn notify_with_chirp_via(msg_hp: &[u8; 32], chirp: chirp::Chirp, sender: &str, text: &str, method: &str, ring_gap_ms: Option<i32>, conversation: Option<[u8; 32]>) {
    // Dedup: skip if this is the same message we most recently notified for (a retransmit).
    {
        let mut last = LAST_NOTIFIED_MSG.lock().unwrap();
        if last.as_ref() == Some(msg_hp) {
            return;
        }
        *last = Some(*msg_hp);
    }
    let Some((vm, svc)) = MESSAGE_NOTIFIER.get() else {
        return;
    };

    // 60 Hz bins the haptic envelope into ~16.7ms steps.
    // The person's preferences (Settings → Notifications, the Wave page): an empty sound or pattern is skipped by Kotlin, the notification itself still posts. A wave's sound is ring_wave's (gated upstream); its buzz is vibrate_wave's.
    let is_wave = ring_gap_ms.is_some() || method == "postWaveNotification";
    let wav = if is_wave || crate::platform::notify_prefs::chime() { chirp.to_wav() } else { Vec::new() };
    let buzz = if is_wave { crate::platform::notify_prefs::vibrate_wave() } else { crate::platform::notify_prefs::vibrate_msg() };
    let (timings, amplitudes) = if buzz { chirp.haptic_waveform(60) } else { (Vec::new(), Vec::new()) };

    match vm.attach_current_thread() {
        Ok(mut env) => {
            // Marshal WAV (byte[]), timings (long[] — createWaveform wants long[]), amplitudes (int[] — createWaveform wants int[]).
            let wav_arr = match env.byte_array_from_slice(&wav) {
                Ok(a) => a,
                Err(e) => {
                    error!("notify_new_message: wav array alloc failed: {:?}", e);
                    return;
                }
            };
            let timings_i64: Vec<i64> = timings.iter().map(|&t| t as i64).collect();
            let timings_arr = match env.new_long_array(timings_i64.len() as i32) {
                Ok(a) => {
                    crate::log_err!(env.set_long_array_region(&a, 0, &timings_i64), "JNI: message haptic timings copy");
                    a
                }
                Err(e) => {
                    error!("notify_new_message: timings array alloc failed: {:?}", e);
                    return;
                }
            };
            let amps_i32: Vec<i32> = amplitudes.iter().map(|&a| a as i32).collect();
            let amps_arr = match env.new_int_array(amps_i32.len() as i32) {
                Ok(a) => {
                    crate::log_err!(env.set_int_array_region(&a, 0, &amps_i32), "JNI: message haptic amplitudes copy");
                    a
                }
                Err(e) => {
                    error!("notify_new_message: amplitudes array alloc failed: {:?}", e);
                    return;
                }
            };
            // Sender name + message text as jstrings — Kotlin puts them straight into the notification title/content (post-decrypt by design; see the fn doc).
            let sender_js = match env.new_string(sender) {
                Ok(s) => s,
                Err(e) => {
                    error!("notify_new_message: sender string alloc failed: {:?}", e);
                    return;
                }
            };
            let text_js = match env.new_string(text) {
                Ok(s) => s,
                Err(e) => {
                    error!("notify_new_message: text string alloc failed: {:?}", e);
                    return;
                }
            };

            let conv_js = match env.new_string(conversation.map(hex::encode).unwrap_or_default()) {
                Ok(s) => s,
                Err(e) => {
                    error!("notify_new_message: conversation string alloc failed: {:?}", e);
                    return;
                }
            };
            // The wave flavor takes a trailing gap-ms int (Kotlin loops the ring and renders the silence); the message flavor doesn't.
            let (sig, args): (&str, Vec<jni::objects::JValue>) = match ring_gap_ms {
                Some(gap) => (
                    "([B[J[ILjava/lang/String;Ljava/lang/String;I)V",
                    vec![
                        (&wav_arr).into(),
                        (&timings_arr).into(),
                        (&amps_arr).into(),
                        (&sender_js).into(),
                        (&text_js).into(),
                        gap.into(),
                    ],
                ),
                None => (
                    // The message flavor's trailing string is the conversation a tap opens (hex; empty = none).
                    "([B[J[ILjava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
                    vec![
                        (&wav_arr).into(),
                        (&timings_arr).into(),
                        (&amps_arr).into(),
                        (&sender_js).into(),
                        (&text_js).into(),
                        (&conv_js).into(),
                    ],
                ),
            };
            if env.call_method(svc.as_obj(), method, sig, &args).is_err() {
                crate::log_err!(env.exception_clear(), "JNI: pending exception clear");
                error!("notify_new_message: postMessageNotification call failed");
            }
        }
        Err(e) => error!("notify_new_message: JVM attach failed: {:?}", e),
    }
}

/// Call a zero-arg void method on the foreground service (the MESSAGE_NOTIFIER global ref) — the generic form of the notification-post pattern, used by wave audio start/stop. Returns false when the service ref isn't registered or the call throws. Callable from any thread.
#[cfg(target_os = "android")]
/// As [`wave_service_void`], with one String argument.
pub fn wave_service_str(method: &str, arg: &str) -> bool {
    let Some((vm, svc)) = MESSAGE_NOTIFIER.get() else { return false };
    let Ok(mut env) = vm.attach_current_thread() else { return false };
    let Ok(js) = env.new_string(arg) else { return false };
    if env.call_method(svc.as_obj(), method, "(Ljava/lang/String;)V", &[(&js).into()]).is_err() {
        crate::log_err!(env.exception_clear(), "JNI: pending exception clear");
        error!("wave_service_str: {} failed", method);
        return false;
    }
    true
}

/// As [`wave_service_void`], with one int argument.
pub fn wave_service_int(method: &str, arg: i32) -> bool {
    let Some((vm, svc)) = MESSAGE_NOTIFIER.get() else { return false };
    let Ok(mut env) = vm.attach_current_thread() else { return false };
    if env.call_method(svc.as_obj(), method, "(I)V", &[arg.into()]).is_err() {
        crate::log_err!(env.exception_clear(), "JNI: pending exception clear");
        error!("wave_service_int: {} failed", method);
        return false;
    }
    true
}

/// JNI ingress: the user picked this output on the route pill.
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeRoutePicked(mut env: JNIEnv<'_>, _class: JClass<'_>, id: JString<'_>) {
    let Ok(id) = env.get_string(&id).map(String::from) else { return };
    crate::logf!("AUDIO: the user picked \"{}\" — remembered for this device", id);
    crate::platform::audio::note_route_pick(id);
    crate::platform::audio_aaudio::rebuild();
}

/// BEAMS (docs/beams.md): one encoded H.264 access unit from MediaCodec, with the ISP's gains (Q12) — straight into the beam track if a sender is armed.
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeBeamFrame(env: JNIEnv<'_>, _class: JClass<'_>, au: JByteArray<'_>, g0: jint, g1: jint, g2: jint, g3: jint) {
    let Ok(bytes) = env.convert_byte_array(&au) else { return };
    // WHY/PROOF: the gains are the HAL's floats × 4096 (Kotlin) going into the wire's Q12 u16 — a gain past 16 rides at the field's ceiling instead of wrapping to a tiny one, and 0 (no reciprocal) is floored here as the receiver floors it.
    let g = crate::wave::beam::Gains([g0.clamp(1, 65535) as u16, g1.clamp(1, 65535) as u16, g2.clamp(1, 65535) as u16, g3.clamp(1, 65535) as u16]);
    crate::wave::beam_session::push_encoded(g, &bytes);
}

/// BEAMS: one downscaled camera frame for the self-view inset (I420 planes packed y‖u‖v).
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeBeamSelf(env: JNIEnv<'_>, _class: JClass<'_>, planes: JByteArray<'_>, w: jint, h: jint) {
    let Ok(bytes) = env.convert_byte_array(&planes) else { return };
    // A negative size is no frame: try_from refuses it where an `as` would wrap it huge (and its w × h back to small).
    let (Ok(w), Ok(h)) = (usize::try_from(w), usize::try_from(h)) else { return };
    crate::wave::beam_session::android_self_frame(w, h, &bytes);
}

/// BEAMS: the picture's rotation changed (quarter turns clockwise; a front camera mirrors its self-view).
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeBeamOrient(_env: JNIEnv<'_>, _class: JClass<'_>, quarter_turns: jint, front: jni::sys::jboolean) {
    // Quarter turns are mod 4: the u8 truncation keeps the residue (256 is a multiple of 4, so −1 lands on 3), and android_orient keeps the low two bits.
    crate::wave::beam_session::android_orient(quarter_turns as u8, front != 0);
}

/// BEAMS: the ladder's plan for one camera frame (see beam_session::android_plan).
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonBeam_nativeBeamPlan(_env: JNIEnv<'_>, _this: JObject<'_>, t_ns: jlong) -> jlong {
    crate::wave::beam_session::android_plan(t_ns)
}

/// BEAMS: resample one camera frame (three planes, each with its row and pixel stride) straight into the encoder's input Image planes at the coded size and the ladder's softness — the coded size changes only at a band crossing (beam_scale.rs).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn Java_com_photon_messenger_PhotonBeam_nativeBeamFill(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    sy: jni::objects::JByteBuffer<'_>,
    su: jni::objects::JByteBuffer<'_>,
    sv: jni::objects::JByteBuffer<'_>,
    s_yrow: jint,
    s_ypx: jint,
    s_uvrow: jint,
    s_uvpx: jint,
    sw: jint,
    sh: jint,
    dy: jni::objects::JByteBuffer<'_>,
    du: jni::objects::JByteBuffer<'_>,
    dv: jni::objects::JByteBuffer<'_>,
    d_yrow: jint,
    d_ypx: jint,
    d_uvrow: jint,
    d_uvpx: jint,
    dw: jint,
    dh: jint,
    soft: jint,
) -> jni::sys::jboolean {
    use crate::wave::beam_scale::Plane;
    let plane = |b: &jni::objects::JByteBuffer<'_>, row: jint, px: jint, w: jint, h: jint| -> Option<Plane> {
        let ptr = env.get_direct_buffer_address(b).ok()?;
        let len = env.get_direct_buffer_capacity(b).ok()?;
        let p = Plane { ptr, len, row: row.max(0) as usize, px: px.max(1) as usize, w: w.max(0) as usize, h: h.max(0) as usize };
        p.fits().then_some(p)
    };
    let (sw, sh, dw, dh) = (sw & !1, sh & !1, dw & !1, dh & !1);
    let src = [plane(&sy, s_yrow, s_ypx, sw, sh), plane(&su, s_uvrow, s_uvpx, sw / 2, sh / 2), plane(&sv, s_uvrow, s_uvpx, sw / 2, sh / 2)];
    let dst = [plane(&dy, d_yrow, d_ypx, dw, dh), plane(&du, d_uvrow, d_uvpx, dw / 2, dh / 2), plane(&dv, d_uvrow, d_uvpx, dw / 2, dh / 2)];
    let (Some(s0), Some(s1), Some(s2), Some(d0), Some(d1), Some(d2)) = (src[0], src[1], src[2], dst[0], dst[1], dst[2]) else {
        return 0;
    };
    // A Calibrate tap takes this frame, full size, before the ladder shrinks it (beam_calibrate.rs).
    crate::wave::beam_calibrate::offer_planes([s0, s1, s2]);
    // The softness is our own ladder's, round-tripped thru pack_plan's 3 bits; any u8 resamples safely (the scale 2^(−soft/2) never passes 1 and a plane floors at one pixel).
    crate::wave::beam_scale::resample_frame([s0, s1, s2], [d0, d1, d2], soft as u8);
    1
}

/// BEAMS, HDR (beam_hdr.rs): a P010 HLG camera frame → 8-bit g2t codes at the coded size, straight into the encoder's planes. P010 samples are two bytes (chroma planes interleaved, four bytes a step).
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonBeam_nativeBeamFillHdr(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    sy: jni::objects::JByteBuffer<'_>,
    su: jni::objects::JByteBuffer<'_>,
    sv: jni::objects::JByteBuffer<'_>,
    s_yrow: jint,
    s_ypx: jint,
    s_uvrow: jint,
    s_uvpx: jint,
    sw: jint,
    sh: jint,
    full_range: jni::sys::jboolean,
    dy: jni::objects::JByteBuffer<'_>,
    du: jni::objects::JByteBuffer<'_>,
    dv: jni::objects::JByteBuffer<'_>,
    d_yrow: jint,
    d_ypx: jint,
    d_uvrow: jint,
    d_uvpx: jint,
    dw: jint,
    dh: jint,
    soft: jint,
    frame: jint,
) -> jni::sys::jboolean {
    use crate::wave::beam_scale::Plane;
    let plane = |b: &jni::objects::JByteBuffer<'_>, row: jint, px: jint, w: jint, h: jint| -> Option<Plane> {
        let ptr = env.get_direct_buffer_address(b).ok()?;
        let len = env.get_direct_buffer_capacity(b).ok()?;
        Some(Plane { ptr, len, row: row.max(0) as usize, px: px.max(1) as usize, w: w.max(0) as usize, h: h.max(0) as usize })
    };
    let (sw, sh, dw, dh) = (sw & !1, sh & !1, dw & !1, dh & !1);
    let src = [plane(&sy, s_yrow, s_ypx, sw, sh), plane(&su, s_uvrow, s_uvpx, sw / 2, sh / 2), plane(&sv, s_uvrow, s_uvpx, sw / 2, sh / 2)];
    let dst = [plane(&dy, d_yrow, d_ypx, dw, dh), plane(&du, d_uvrow, d_uvpx, dw / 2, dh / 2), plane(&dv, d_uvrow, d_uvpx, dw / 2, dh / 2)];
    let (Some(s0), Some(s1), Some(s2), Some(d0), Some(d1), Some(d2)) = (src[0], src[1], src[2], dst[0], dst[1], dst[2]) else {
        return 0;
    };
    // fill_hlg_p010 checks every plane covers its geometry before it reads or writes a byte.
    crate::wave::beam_hdr::fill_hlg_p010([s0, s1, s2], full_range != 0, [d0, d1, d2], soft as u8, frame as u32) as jni::sys::jboolean
}

/// BEAMS: does Settings → Beams ask for HDR (and can this phone)? Read by Kotlin at each camera start.
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonBeam_nativeBeamWantHdr(_env: JNIEnv<'_>, _this: JObject<'_>) -> jni::sys::jboolean {
    crate::wave::beam_settings::hdr_wanted() as jni::sys::jboolean
}

/// BEAMS: whether any camera on this phone offers 10-bit HLG (PhotonBeam.anyHlgCamera, once at startup).
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeSetBeamHdrCapable(_env: JNIEnv<'_>, _this: JObject<'_>, capable: jni::sys::jboolean) {
    crate::wave::beam_settings::set_hdr_capable(capable != 0);
    info!("BEAM: HDR cameras on this phone: {}", capable != 0);
}

/// BEAMS: the phone's pipeline is up — geometry, fps, the maker's XYZ→camera matrix (9 floats row-major, or null) and whether the straight-thru request took in full. Starts the encoded sender armed by the Beam button.
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeBeamStarted(mut env: JNIEnv<'_>, _class: JClass<'_>, w: jint, h: jint, fps: jint, matrix: jni::objects::JFloatArray<'_>, straight: jni::sys::jboolean, curve: jni::sys::jboolean, camera: JString<'_>, name: JString<'_>, hdr: jni::sys::jboolean) {
    let camera: String = env.get_string(&camera).map(String::from).unwrap_or_default();
    let name: String = env.get_string(&name).map(String::from).unwrap_or_default();
    let maker = if matrix.is_null() {
        None
    } else {
        let mut m = [0f32; 9];
        env.get_float_array_region(&matrix, 0, &mut m).ok().map(|_| m)
    };
    // A negative geometry or rate is no pipeline; any positive one is fine downstream (bands_for holds the size to what H.264 codes, the wire's fps is a u8 at its ceiling, and the ladder floors its own rate).
    let (Ok(cw), Ok(ch), Ok(cfps)) = (usize::try_from(w), usize::try_from(h), u32::try_from(fps)) else {
        error!("BEAM: camera reported {}x{} @ {} fps", w, h, fps);
        return;
    };
    match crate::wave::beam_session::android_started(cw, ch, cfps, maker, straight != 0, curve != 0, hdr != 0, &camera, &name) {
        Ok(()) => info!("BEAM: phone sender up — camera {} ({}) {}x{} @ {} fps (maker matrix {}, straight {}, γ2 curve {}, HDR {})", camera, name, w, h, fps, maker.is_some(), straight != 0, curve != 0, hdr != 0),
        Err(e) => error!("BEAM: {}", e),
    }
}

/// JNI ingress: the wave's volume changed on this route + usage.
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeWaveVolume(mut env: JNIEnv<'_>, _class: JClass<'_>, route: JString<'_>, voice: jni::sys::jboolean, index: jint) {
    let Ok(route) = env.get_string(&route).map(String::from) else { return };
    crate::platform::audio::note_route_volume(&route, voice != 0, index);
}

pub fn wave_service_void(method: &str) -> bool {
    let Some((vm, svc)) = MESSAGE_NOTIFIER.get() else {
        return false;
    };
    match vm.attach_current_thread() {
        Ok(mut env) => {
            if env.call_method(svc.as_obj(), method, "()V", &[]).is_err() {
                crate::log_err!(env.exception_clear(), "JNI: pending exception clear");
                error!("wave_service_void: {} failed", method);
                false
            } else {
                true
            }
        }
        Err(e) => {
            error!("wave_service_void: JVM attach failed: {:?}", e);
            false
        }
    }
}

/// Copy a staged file into the PUBLIC Downloads folder (Downloads/Photon/<name>) via Kotlin's MediaStore bridge — where the user and every other app can find it. Returns the user-facing location, or None when the service ref isn't up or the save failed.
pub fn save_to_downloads(src: &std::path::Path, name: &str) -> Option<String> {
    let (vm, svc) = MESSAGE_NOTIFIER.get()?;
    let mut env = vm.attach_current_thread().map_err(|e| error!("save_to_downloads: JVM attach failed: {:?}", e)).ok()?;
    let js = env.new_string(src.to_string_lossy()).ok()?;
    let jn = env.new_string(name).ok()?;
    let out = match env.call_method(svc.as_obj(), "saveToDownloads", "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;", &[(&js).into(), (&jn).into()]) {
        Ok(v) => v.l().ok()?,
        Err(_) => {
            crate::log_err!(env.exception_clear(), "JNI: pending exception clear");
            error!("save_to_downloads: call failed");
            return None;
        }
    };
    let s: String = env.get_string(&out.into()).ok()?.into();
    (!s.is_empty()).then_some(s)
}

/// Open a URL in the system browser via Kotlin's ACTION_VIEW Intent bridge. Called ONLY downstream of the link consent dialog (or the About weblink) — the human already saw the full destination and said Open. Returns false when the service ref isn't up or the call throws.
pub fn open_url(url: &str) -> bool {
    let Some((vm, svc)) = MESSAGE_NOTIFIER.get() else {
        return false;
    };
    match vm.attach_current_thread() {
        Ok(mut env) => {
            let Ok(js) = env.new_string(url) else {
                error!("open_url: string alloc failed");
                return false;
            };
            if env
                .call_method(svc.as_obj(), "openUrl", "(Ljava/lang/String;)V", &[(&js).into()])
                .is_err()
            {
                crate::log_err!(env.exception_clear(), "JNI: pending exception clear");
                error!("open_url: openUrl call failed");
                false
            } else {
                true
            }
        }
        Err(e) => {
            error!("open_url: JVM attach failed: {:?}", e);
            false
        }
    }
}

/// The RECORD_AUDIO grant landed mid-wave (PhotonActivity's permission launcher → Service.startCapture): open the AAudio input leg the missing permission skipped.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeMicGranted(_env: JNIEnv<'_>, _class: JClass<'_>) {
    crate::platform::audio::on_mic_granted();
}

/// Poke the foreground service to run a headless protocol tick. Called from the status RX worker (`send_status_update`) whenever ANY inbound `StatusUpdate` lands, so a CLUTCH offer/KEM/complete or a chat/ACK advances the ceremony + chain even while the Activity is backgrounded and its Choreographer (and thus `tick`) has stopped. Reuses the `MESSAGE_NOTIFIER` service global-ref: calls Kotlin `requestServiceTick()`, which grabs a brief wakelock and calls `nativeServiceTick(activityPtr)`. The wakelock lives on the Kotlin side because it needs the service `Context`/`PowerManager`. No-op if the service never registered or the Activity context ptr isn't set (Kotlin guards that). Callable from any thread — attaches to the JVM as needed. See docs/background-tick.md.
#[cfg(target_os = "android")]
pub fn request_service_tick() {
    let Some((vm, svc)) = MESSAGE_NOTIFIER.get() else {
        return;
    };
    match vm.attach_current_thread() {
        Ok(mut env) => {
            if env
                .call_method(svc.as_obj(), "requestServiceTick", "()V", &[])
                .is_err()
            {
                crate::log_err!(env.exception_clear(), "JNI: pending exception clear");
                error!("request_service_tick: requestServiceTick call failed");
            }
        }
        Err(e) => error!("request_service_tick: JVM attach failed: {:?}", e),
    }
}

// PhotonActivity context — wraps fluor::AndroidShell<PhotonApp> ============================================================================
/// Activity-side context. Holds the fluor shell that owns the FluorApp + surface + pipeline. Lifetime: created on Activity surface-creation (`nativeInitWithNetwork`), destroyed on Activity teardown (`nativeDestroy`).
#[cfg(target_os = "android")]
pub struct PhotonContext {
    pub shell: AndroidShell<PhotonApp, crate::ui::Px>,
    /// Re-entry guard between the Activity draw thread (`nativeDraw` → `tick`) and the foreground-service thread (`nativeServiceTick` → `advance_protocol`). Both mutate the one `PhotonApp` thru the `&'static mut` handed out by `get_context`, so they must never run concurrently. They normally can't — the frame callback is removed on `onPause`, exactly when the service tick takes over — but the `onResume` re-arm can momentarily overlap. This flag serialises them: whoever holds it runs, the other skips (a skipped background tick is harmless — the next foreground `tick` drains the same channels anyway). See docs/background-tick.md.
    pub ticking: std::sync::atomic::AtomicBool,
}

#[cfg(target_os = "android")]
impl PhotonContext {
    pub fn new(width: u32, height: u32, network: &NetworkContext) -> Self {
        // Inject the NetworkContext-derived device keypair BEFORE AndroidShell::new calls app.init — PhotonApp::init takes the keypair via `device_keypair.take()` and would panic on Android if it found `None`. The cryptographic identity for every contact / message / chain advance flows from this keypair, so the safety check is load-bearing.
        // The vault's walk waits for this launch's reads (main.rs says the same on the desktop).
        crate::storage::hold_vault_walk();
        let mut app = PhotonApp::new();
        app.set_device_keypair(network.keypair.clone());
        app.set_signing_bundle(network.signing_bundle.clone());
        info!(
            "PhotonContext: wired device keypair pubkey {}",
            hex::encode(network.keypair.public.as_bytes())
        );
        Self {
            shell: AndroidShell::new(app, width, height),
            ticking: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

/// THE PROTOCOL HEARTBEAT (the Android watchdog, 2026-10-13): bumped by every protocol pass — the service's headless tick and the screen's draw. The service's poll loop reads it; a beat that stops moving while backgrounded means nothing is driving the protocol (cf. lumis's UI heartbeat in shared memory, inverted: here the watcher revives rather than kills).
#[cfg(target_os = "android")]
static PROTOCOL_BEAT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(target_os = "android")]
fn beat() {
    PROTOCOL_BEAT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Build the one app context — the screen's, or the service's headless one. The context never owns a surface (the window arrives with each draw), so it lives on with no screen at all.
#[cfg(target_os = "android")]
fn create_context(env: &mut JNIEnv<'_>, width: jint, height: jint, network_ptr: jlong, is_samsung: jboolean) -> jlong {
    if network_ptr == 0 {
        error!("Null NetworkContext pointer");
        return 0;
    }
    // Feed Android's user-facing double-tap timing to fluor so the multi-tap gestures (double = word, triple = paragraph) honour the SYSTEM setting instead of the 400 ms default.
    match env.call_static_method("android/view/ViewConfiguration", "getDoubleTapTimeout", "()I", &[]) {
        Ok(v) => {
            if let Ok(ms) = v.i() {
                if ms > 0 {
                    fluor::host::os_input::set_double_click_interval(ms as u32);
                }
            }
        }
        Err(e) => {
            crate::log_err!(env.exception_clear(), "JNI: exception clear after getDoubleTapTimeout");
            warn!("getDoubleTapTimeout failed ({e}) — multi-tap keeps the default interval");
        }
    }
    fluor::host::android::surface::set_samsung_mode(is_samsung != JNI_FALSE);
    // HDR (2026-10-20): frames go to fluor's extended-range F16 surface where this Android supports it, the 8-bit window where it does not (fluor::host::android::hdr_surface).
    fluor::host::android::hdr_surface::enable();
    let network = unsafe { &*(network_ptr as *const NetworkContext) };
    let context = Box::new(PhotonContext::new(width.max(1) as u32, height.max(1) as u32, network));
    Box::into_raw(context) as jlong
}

/// The SERVICE builds the app with no screen (no Activity alive, or none ever was since the process started): the service's own start, an FCM doorbell wake, or the watchdog finding no app. The screen adopts this same context when it appears.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeCreateHeadless(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    network_ptr: jlong,
    width: jint,
    height: jint,
    is_samsung: jboolean,
) -> jlong {
    info!("PhotonService: building the app HEADLESS {}x{} (network @ 0x{:x}) — no screen, the protocol runs anyway", width, height, network_ptr as u64);
    create_context(&mut env, width, height, network_ptr, is_samsung)
}

/// The service frees the app only when no screen holds it (its own onDestroy with no Activity attached).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeDestroyContext(_env: JNIEnv<'_>, _class: JClass<'_>, context_ptr: jlong) {
    if context_ptr != 0 {
        info!("PhotonService: destroying the app context (service going away, no screen holds it)");
        unsafe {
            // Reclaim the context the pointer owned and drop it here.
            drop(Box::from_raw(context_ptr as *mut PhotonContext));
        }
    }
}

/// The watchdog's read of the protocol heartbeat.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeProtocolBeat(_env: JNIEnv<'_>, _class: JClass<'_>) -> jlong {
    PROTOCOL_BEAT.load(std::sync::atomic::Ordering::Relaxed) as jlong
}

#[cfg(target_os = "android")]
fn get_context(ptr: jlong) -> Option<&'static mut PhotonContext> {
    if ptr == 0 {
        error!("Null PhotonContext pointer received");
        return None;
    }
    unsafe { Some(&mut *(ptr as *mut PhotonContext)) }
}

/// Initialize the activity-side context. `network_ptr` is the service-owned `NetworkContext` pointer; `is_samsung` selects the surface's magic-pixel-cache fallback.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeInitWithNetwork(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    width: jint,
    height: jint,
    network_ptr: jlong,
    is_samsung: jboolean,
) -> jlong {
    info!(
        "PhotonActivity: nativeInitWithNetwork {}x{} (network @ 0x{:x}, samsung={})",
        width,
        height,
        network_ptr as u64,
        is_samsung != JNI_FALSE
    );
    create_context(&mut env, width, height, network_ptr, is_samsung)
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeDraw(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
    surface: JObject<'_>,
) -> jni::sys::jboolean {
    let Some(ctx) = get_context(context_ptr) else {
        return 0;
    };
    let Some(window) = (unsafe { NativeWindow::from_surface(env.get_raw(), surface.as_raw()) })
    else {
        error!("Failed to convert Surface to NativeWindow");
        return 0;
    };
    // Hold the tick guard across the whole draw (which runs `tick` → `advance_protocol` internally): a background `nativeServiceTick` racing us on `onResume` will see it busy and skip. The draw is the foreground owner and always wins; the deferred background tick is a harmless no-op because this very draw drains the same channels. `Acquire`/`Release` order the flag against the mutations.
    use std::sync::atomic::Ordering;
    ctx.ticking.store(true, Ordering::Relaxed);
    // Returns whether pixels changed this frame — Kotlin's frame callback drops to an idle cadence after a run of unchanged frames (an idle screen ticked at every vsync, 2026-09-10).
    let wrote = ctx.shell.draw(&window);
    ctx.ticking.store(false, Ordering::Release);
    beat();
    wrote as jni::sys::jboolean
}

/// Headless protocol advance, called from the foreground **service** thread (`PhotonConnectionService`) when inbound traffic arrives while the Activity is backgrounded — the Choreographer has stopped calling `nativeDraw`, so `tick` isn't running and CLUTCH/chat would otherwise stall until the screen comes on. Runs the surface-free `PhotonApp::advance_protocol` (drain channels, advance the ceremony + chain, retransmit) with NO drawing. Skips if a draw is concurrently in progress (the `onResume` overlap) — that draw covers the same work. Reuses the Activity `PhotonContext` ptr, which stays valid while the app is merely paused (destroyed only at `onDestroy`; a 0/stale ptr here is a no-op).
/// See docs/background-tick.md.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeServiceTick(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
    context_ptr: jlong,
) {
    use std::sync::atomic::Ordering;
    let Some(ctx) = get_context(context_ptr) else {
        return;
    };
    // CAS false→true: acquire the guard only if no draw (or another service tick) holds it. On failure we skip — the concurrent draw advances the same state, so a dropped background tick loses nothing.
    // The CAS only stops two service ticks overlapping; it cannot make this safe from another thread, since the UI thread may be inside render or input rather than a tick. Kotlin therefore posts this to the main looper (field 2026-09-12: a network-thread call thru here double-freed under the UI thread's feet).
    if ctx
        .ticking
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    let now = std::time::Instant::now();
    ctx.shell.app().headless_tick(now);
    ctx.ticking.store(false, Ordering::Release);
    beat();
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeResize(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
    width: jint,
    height: jint,
) {
    let Some(ctx) = get_context(context_ptr) else {
        return;
    };
    info!("nativeResize {}x{}", width, height);
    ctx.shell.resize(width as u32, height as u32);
}

/// Returns: 1=show keyboard, -1=hide keyboard, 0=no change. AndroidShell::on_touch reads PhotonApp::wants_keyboard after dispatching the touch thru the widget tree; the JNI shim just forwards the int.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeOnTouch(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
    action: jint,
    x: jfloat,
    y: jfloat,
) -> jint {
    let Some(ctx) = get_context(context_ptr) else {
        return 0;
    };
    ctx.shell.on_touch(action, x, y) as jint
}

/// Push the device's display colour-space data from Kotlin into fluor's `theme` globals. `rgb_to_xyz` is a 9-float row-major 3x3 matrix mapping the display's RGB into CIE XYZ D50 (queried Kotlin-side from `display.preferredWideGamutColorSpace.transform`). `primaries` is 6 floats `[Rx, Ry, Gx, Gy, Bx, By]` from the same ColorSpace. Stored once at Activity init; consumers (chromatic_wave, future colour-managed painters) read via `fluor::theme::display_rgb_to_xyz()` and `display_primaries()`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeSetDisplayColorSpace(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
    rgb_to_xyz: jni::objects::JFloatArray<'_>,
    primaries: jni::objects::JFloatArray<'_>,
) {
    let mut m = [0f32; 9];
    let mut p = [0f32; 6];
    if let Err(e) = env.get_float_array_region(&rgb_to_xyz, 0, &mut m) {
        error!(
            "nativeSetDisplayColorSpace: rgb_to_xyz read failed: {:?}",
            e
        );
        return;
    }
    if let Err(e) = env.get_float_array_region(&primaries, 0, &mut p) {
        error!("nativeSetDisplayColorSpace: primaries read failed: {:?}", e);
        return;
    }
    info!(
        "Display ColourSpace: rgb→XYZ = [{:.4} {:.4} {:.4} / {:.4} {:.4} {:.4} / {:.4} {:.4} {:.4}]  primaries Rxy=({:.4},{:.4}) Gxy=({:.4},{:.4}) Bxy=({:.4},{:.4})",
        m[0], m[1], m[2], m[3], m[4], m[5], m[6], m[7], m[8],
        p[0], p[1], p[2], p[3], p[4], p[5]
    );
    fluor::theme::set_display_color_space(m, p);
}

/// Per-frame poll for the soft-keyboard show/hide signal. Returns `1` / `-1` / `0` like `nativeOnTouch`. Called from `PhotonActivity.doFrame` so app-driven focus changes (e.g. `change_focus(None)` from `submit_handle` while attesting) reach the Activity without waiting for the next user touch. Cheap — boils down to `app.wants_keyboard()` which is a take-on-change one-shot.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativePollKeyboard(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
) -> jint {
    let Some(ctx) = get_context(context_ptr) else {
        return 0;
    };
    ctx.shell.poll_keyboard() as jint
}

/// Activity foreground truth, mirrored from Kotlin's onResume/onPause so the RUST side can gate attention-dependent logic (the unread counter, the notify-suppress decision) — Kotlin no longer makes suppression calls of its own. `false` at boot: before the first onResume nothing is watched.
#[cfg(target_os = "android")]
static APP_FOREGROUND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Read the mirrored Activity foreground state ("is the app the thing on screen right now").
#[cfg(target_os = "android")]
pub fn app_in_foreground() -> bool {
    APP_FOREGROUND.load(std::sync::atomic::Ordering::Relaxed)
}

/// The default display is ON (Kotlin's DisplayListener mirror). The proximity blank at the ear turns the display off with the Activity still resumed, so foreground alone cannot tell the wave field nobody is looking. `true` until the first report: an unreported display is treated as seen, never as a frozen screen.
#[cfg(target_os = "android")]
static DISPLAY_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

#[cfg(target_os = "android")]
pub fn display_on() -> bool {
    DISPLAY_ON.load(std::sync::atomic::Ordering::Relaxed)
}

/// JNI ingress: the default display's state changed (DisplayManager.DisplayListener) — ON or anything else.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeSetDisplayOn(_env: JNIEnv<'_>, _class: JClass<'_>, on: jni::sys::jboolean) {
    DISPLAY_ON.store(on != 0, std::sync::atomic::Ordering::Relaxed);
}

/// Foreground TRANSITION edges, latched for the app's tick thread (2026-08-18): nativeSetForeground runs on the Android main thread with no route to &mut PhotonApp, but the fleet-notification claim must retract on pause (or siblings stay suppressed while only the pocket phone dings) and re-take attention on resume. The tick drains these; laziness is safe because the wrongly-suppressed friend message is itself the inbound traffic that wakes the service tick, and the retraction-receipt drop-sweep at siblings chirps what crossed in flight.
#[cfg(target_os = "android")]
static FOREGROUND_EDGE_LOST: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
#[cfg(target_os = "android")]
static FOREGROUND_EDGE_GAINED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// One-shot read of the latched (lost, gained) foreground edges since the last drain.
#[cfg(target_os = "android")]
pub fn take_foreground_edges() -> (bool, bool) {
    (
        FOREGROUND_EDGE_LOST.swap(false, std::sync::atomic::Ordering::Relaxed),
        FOREGROUND_EDGE_GAINED.swap(false, std::sync::atomic::Ordering::Relaxed),
    )
}

/// Kotlin onResume/onPause → the foreground mirror. Ptr-less: it writes a process-global, valid before/after the native context exists.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeSetForeground(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    foreground: jni::sys::jboolean,
) {
    let fg = foreground != 0;
    let prev = APP_FOREGROUND.swap(fg, std::sync::atomic::Ordering::Relaxed);
    if prev != fg {
        if fg {
            FOREGROUND_EDGE_GAINED.store(true, std::sync::atomic::Ordering::Relaxed);
        } else {
            FOREGROUND_EDGE_LOST.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
    // Backgrounding is a flush edge: Android usually pauses an app before killing it, so draining the soft-mode log batch here is what keeps a later OOM/Doze kill from eating the tail.
    if !fg {
        crate::flush_log_buffer();
    }
}

/// Soft-keyboard bottom inset in surface pixels, mirrored from Kotlin's WindowInsets listener. The surface itself NEVER resizes for the IME (adjustNothing — the full-screen harmonic mean is the scale by construction); the app reads this to lift its bottom-anchored strips (compose bar + message list) above the keyboard. 0 = closed.
#[cfg(target_os = "android")]
static IME_INSET: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
/// The device glass corner radius in pixels (WindowInsets.getRoundedCorner, API 31+), 0 = unknown/unreported. Mirrored once from the Activity's insets listener; the chrome draws its corners from it (fluor glass_radius_px).
static GLASS_RADIUS: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// System-bar extents under the edge-to-edge surface: the status bar (or cutout) at the top, the gesture-nav bar at the bottom, in pixels. Mirrored from the Activity's insets listener.
static TOP_INSET: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static BOTTOM_INSET: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
/// The side extents: a landscape camera cutout, or a 3-button nav bar on the side.
static LEFT_INSET: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static RIGHT_INSET: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

pub fn top_inset_px() -> i32 {
    TOP_INSET.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn bottom_inset_px() -> i32 {
    BOTTOM_INSET.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn left_inset_px() -> i32 {
    LEFT_INSET.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn right_inset_px() -> i32 {
    RIGHT_INSET.load(std::sync::atomic::Ordering::Relaxed)
}

#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeSystemInsets(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    top: jint,
    bottom: jint,
    left: jint,
    right: jint,
) {
    TOP_INSET.store(top.max(0), std::sync::atomic::Ordering::Relaxed); // WHY/PROOF: insets arrive from Kotlin as jint — negative on some OEM builds mid-rotation; the layout reads them as usize
    BOTTOM_INSET.store(bottom.max(0), std::sync::atomic::Ordering::Relaxed); // (Kotlin inset — see above)
    LEFT_INSET.store(left.max(0), std::sync::atomic::Ordering::Relaxed); // (Kotlin inset — see above)
    RIGHT_INSET.store(right.max(0), std::sync::atomic::Ordering::Relaxed); // (Kotlin inset — see above)
    crate::logf!("DISPLAY: system insets — top {} px (status bar / cutout), bottom {} px (gesture nav), left {} px, right {} px (side cutout / nav); the surface is edge to edge", top, bottom, left, right);
}

pub fn glass_radius_px() -> Option<f32> {
    let r = GLASS_RADIUS.load(std::sync::atomic::Ordering::Relaxed);
    (r > 0).then_some(r as f32)
}

/// Current soft-keyboard bottom inset in pixels (0 when closed).
#[cfg(target_os = "android")]
pub fn ime_inset_px() -> i32 {
    IME_INSET.load(std::sync::atomic::Ordering::Relaxed)
}

/// Honest-IME read, text half: the focused textbox's full contents as a jstring ("" when nothing editable is focused). Polled per frame by the Activity, which mirrors it into the InputConnection so surrounding-text queries answer truthfully (Google voice typing reads the field back continuously and aborts against an editor that claims to be empty).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeImeEditorText<'a>(
    env: JNIEnv<'a>,
    _class: JClass<'a>,
    context_ptr: jlong,
) -> jni::sys::jstring {
    let text = get_context(context_ptr)
        .map(|ctx| ctx.shell.ime_editor_state().0)
        .unwrap_or_default();
    env.new_string(text)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// Honest-IME read, cursor half: the focused textbox's cursor position in CHARS (code points — Kotlin converts to UTF-16 with offsetByCodePoints).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeImeEditorCursor(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
) -> jint {
    get_context(context_ptr)
        .map(|ctx| ctx.shell.ime_editor_state().1 as jint)
        .unwrap_or(0)
}

/// Honest-IME write: replace the focused textbox's char range [start, end) with `text` — the TRUE range edit commitText/setComposingText/setComposingRegion/deleteSurroundingText compile down to. Offsets arrive in CHARS (Kotlin converts from UTF-16 before calling).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeImeReplace(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
    start: jint,
    end: jint,
    text: JString<'_>,
) {
    let Some(ctx) = get_context(context_ptr) else {
        return;
    };
    let s: String = env.get_string(&text).map(|j| j.into()).unwrap_or_default();
    ctx.shell
        .ime_replace_chars(start.max(0) as usize, end.max(0) as usize, &s); // WHY/PROOF: IME replacement indices arrive as jint from the platform, and the usize casts would wrap a negative
}

/// Kotlin's inset listener → the IME-inset mirror. Ptr-less like the foreground mirror; the app's per-frame tick diffs the value and relayouts on change.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeOnScaleEnd(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
) {
    // The pinch-release edge goes to the shell, which tells the app once (FluorApp::on_zoom_end), the same edge ferros's host gives: the zoom is kept there.
    let Some(ctx) = get_context(context_ptr) else {
        return;
    };
    ctx.shell.on_scale_end();
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeImeInset(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    px: jint,
) {
    IME_INSET.store(px.max(0), std::sync::atomic::Ordering::Relaxed); // (Kotlin inset — see above)
}

/// JNI ingress: the display's rounded-corner radius in pixels (the largest of the four the OS reports).
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeGlassRadius(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    px: jint,
) {
    GLASS_RADIUS.store(px.max(0), std::sync::atomic::Ordering::Relaxed); // (Kotlin inset — see above)
    crate::logf!("DISPLAY: glass corner radius {} px (chrome corners: {} px TR/BL, {} px TL/BR)", px, px, px * 2);
}

/// Route mirror (calibration substrate): Kotlin's AudioDeviceCallback reports the routed OUTPUT device — coarse kind (0 speaker / 1 earpiece / 2 headset / 3 bluetooth / -1 unknown) + the calibration-profile identity string (device type + BT name when present).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeAudioRoute(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    kind: jint,
    id: JString<'_>,
) {
    let id: String = env
        .get_string(&id)
        .map(|s| s.into())
        .unwrap_or_else(|_| "unknown".to_string());
    crate::platform::audio::on_route_mirror(kind, id);
}

/// Mic mirror (voice-profile key): the routed INPUT device identity, from the same AudioDeviceCallback edges as the output route.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeAudioMic(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    id: JString<'_>,
) {
    let id: String = env
        .get_string(&id)
        .map(|s| s.into())
        .unwrap_or_else(|_| "builtin-mic".to_string());
    crate::platform::audio::on_mic_mirror(id);
}

/// The phone's microphones for the in-wave mic picker: "id<TAB>name" lines, pushed back synchronously from `pushMicList`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeMicList(mut env: JNIEnv<'_>, _class: JClass<'_>, list: JString<'_>) {
    let list: String = env.get_string(&list).map(|s| s.into()).unwrap_or_default();
    let mics = list
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .filter_map(|(id, name)| id.parse::<i32>().ok().map(|id| (id, name.to_string())))
        .collect();
    crate::platform::audio::set_mic_list(mics);
}

/// Volume mirror (calibration substrate): the STREAM_VOICE_CALL volume in dB, at service start + on every VOLUME_CHANGED broadcast.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeVolumeDb(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    db: jni::sys::jfloat,
) {
    crate::platform::audio::on_volume_mirror(db);
}

/// Kotlin's mic introspection at wave-audio start: the CDD Unprocessed declaration, the chosen input's 94 dB SPL sensitivity (NaN = unknown), and the input inventory (type:address:location:sensitivity per mic).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeMicInfo(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    unprocessed_declared: jni::sys::jboolean,
    sensitivity_dbfs: jni::sys::jfloat,
    desc: JString<'_>,
) {
    let d: String = env.get_string(&desc).map(|s| s.into()).unwrap_or_default();
    crate::platform::audio::set_mic_info(unprocessed_declared != 0, sensitivity_dbfs, d);
}

/// Per-frame poll: the staged self-update APK path, or null. Non-null exactly once per staged update — Kotlin fires the system installer intent with it (the update flow's second click). Mirrors take_picker_request's one-shot pattern.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativePollApkInstall<'a>(
    env: JNIEnv<'a>,
    _class: JClass<'a>,
    context_ptr: jlong,
) -> jni::sys::jstring {
    let Some(ctx) = get_context(context_ptr) else {
        return std::ptr::null_mut();
    };
    // The screen hands over only an update the human pressed for, and never during a wave (PhotonApp::take_apk_install).
    match ctx.shell.app().take_apk_install(true) {
        Some(path) => match env.new_string(&path) {
            Ok(s) => s.into_raw(),
            Err(_) => std::ptr::null_mut(),
        },
        None => std::ptr::null_mut(),
    }
}

/// The background service's poll (once a second, only while no screen is in the foreground): the staged automatic update, or null — the swap that happens in a pocket rather than under a hand (Nick 2026-11-04).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeServicePollApkInstall<'a>(
    env: JNIEnv<'a>,
    _class: JClass<'a>,
    context_ptr: jlong,
) -> jni::sys::jstring {
    let Some(ctx) = get_context(context_ptr) else {
        return std::ptr::null_mut();
    };
    match ctx.shell.app().take_apk_install(false) {
        Some(path) => match env.new_string(&path) {
            Ok(s) => s.into_raw(),
            Err(_) => std::ptr::null_mut(),
        },
        None => std::ptr::null_mut(),
    }
}

/// The background service's poll after each tick while no screen shows: true once a wipe or release is done and the process should end (signal -3; the screen's own poll takes it when the Activity is in front).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeServicePollWiped(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
) -> jni::sys::jboolean {
    let Some(ctx) = get_context(context_ptr) else {
        return 0;
    };
    ctx.shell.app().take_wiped_exit() as jni::sys::jboolean
}

/// Per-frame poll: text the app wants on the OS clipboard, or null. One-shot (same pattern as the APK-install poll); Kotlin hands it to ClipboardManager.setPrimaryClip — Android 13+ shows the system "copied" overlay itself.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativePollClipboardCopy<'a>(
    env: JNIEnv<'a>,
    _class: JClass<'a>,
    context_ptr: jlong,
) -> jni::sys::jstring {
    let Some(ctx) = get_context(context_ptr) else {
        return std::ptr::null_mut();
    };
    match ctx.shell.app().pending_clipboard_copy.take() {
        Some(text) => match env.new_string(&text) {
            Ok(s) => s.into_raw(),
            Err(_) => std::ptr::null_mut(),
        },
        None => std::ptr::null_mut(),
    }
}

/// Per-frame poll: `1` when the app just cleared its compose box (a message was sent) and the Activity should `InputMethodManager.restartInput` to drop the IME's stale composing buffer, else `0`. One-shot.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativePollInputReset(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
) -> jint {
    let Some(ctx) = get_context(context_ptr) else {
        return 0;
    };
    ctx.shell.poll_input_reset() as jint
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeOnTextInput(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
    text: JString<'_>,
) {
    let Some(ctx) = get_context(context_ptr) else {
        return;
    };
    let text_str: String = match env.get_string(&text) {
        Ok(s) => s.into(),
        Err(e) => {
            error!("Failed to read text input: {:?}", e);
            return;
        }
    };
    ctx.shell.on_text_input(text_str);
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeOnKeyEvent(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
    key_code: jint,
) -> jboolean {
    let Some(ctx) = get_context(context_ptr) else {
        return JNI_FALSE;
    };
    if ctx.shell.on_key_event(key_code) {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

#[cfg(target_os = "android")]
/// The app's folded focus (Nick 2026-10-15: "should be the same on all platforms. screen off should be treated as defocus"): the Activity reports resumed ∧ window-focused ∧ display-on on every change, and the shell delivers it as the desktop host delivers a window's focus — the compose draft is saved, the caret sleeps, the other devices hear this one stopped looking.
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeOnFocus(_env: JNIEnv<'_>, _class: JClass<'_>, context_ptr: jlong, focused: jboolean) {
    let Some(ctx) = get_context(context_ptr) else {
        return;
    };
    ctx.shell.on_focus(focused != 0);
}

#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeOnBackPressed(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
) -> jboolean {
    let Some(ctx) = get_context(context_ptr) else {
        return JNI_FALSE;
    };
    if ctx.shell.on_back_pressed() {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeOnScale(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
    scale_factor: jfloat,
) {
    let Some(ctx) = get_context(context_ptr) else {
        return;
    };
    ctx.shell.on_scale(scale_factor);
}

/// Avatar from image picker. NOT in AndroidShell — photon-specific (decodes via the existing avatar pipeline). Funnels raw file bytes (JPEG/PNG/WebP — Android side intentionally does NOT decode thru `BitmapFactory` because that destroys ICC profile data) thru `PhotonApp::set_avatar_from_file`, which encodes to VSF, saves to the encrypted handle-keyed store, reloads, colour-converts to BT.2020 γ=2.0 for the surface buffer, and (when a handle_proof is available) uploads to FGTW.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeSetAvatarFromFile(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
    file_bytes: JByteArray<'_>,
) {
    let Some(ctx) = get_context(context_ptr) else {
        return;
    };
    let bytes = match env.convert_byte_array(&file_bytes) {
        Ok(b) => b,
        Err(e) => {
            error!("Failed to read avatar bytes: {:?}", e);
            return;
        }
    };
    ctx.shell.app().set_avatar_from_file(bytes);
}

/// Per-frame poll for the sticky session broadcast signal. Returns `1` after a successful attest (Kotlin: `service.sendSessionBroadcast()` — force post), `2` on the periodic freshness tick (Kotlin: `service.ensureSessionBroadcast()` — read the sticky, re-post ONLY if the OS evicted it), `-1` after a vault nuke (Kotlin: `service.clearSessionBroadcast()`), `0` otherwise. One-shot.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativePollSessionBroadcast(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
) -> jint {
    let Some(ctx) = get_context(context_ptr) else {
        return 0;
    };
    ctx.shell.app().take_broadcast_signal() as jint
}

/// Raised by Kotlin's default-network callback when the phone's network changes (wifi off, cellular on, a new wifi); taken once per tick by the UI (wave_drought_tick → on_network_changed).
static NETWORK_CHANGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeNetworkChanged(_env: JNIEnv<'_>, _class: JClass<'_>) {
    NETWORK_CHANGED.store(true, std::sync::atomic::Ordering::Release);
    crate::network::wfd::wake_connectivity_check();
}

pub fn take_network_changed() -> bool {
    NETWORK_CHANGED.swap(false, std::sync::atomic::Ordering::AcqRel)
}

/// Per-frame poll for the keep hold: `1` = a wave's keep transcode started (hold a partial wake lock), `-1` = it finished (release), `0` = no change.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativePollKeepHold(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
) -> jint {
    let Some(ctx) = get_context(context_ptr) else {
        return 0;
    };
    ctx.shell.app().take_keep_hold() as jint
}

/// Per-frame poll for the avatar image-picker request. Returns `1` when the user has tapped the avatar circle since the last poll, `0` otherwise. Kotlin's `doFrame` hook calls this alongside `nativePollKeyboard` and launches `ACTION_GET_CONTENT` on `1`. One-shot semantics: `PhotonApp::take_picker_request` clears the flag so consecutive polls without further taps yield `0`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativePollAttachPicker(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
) -> jint {
    let Some(ctx) = get_context(context_ptr) else {
        return 0;
    };
    if ctx.shell.app().take_attach_picker_request() {
        1
    } else {
        0
    }
}

/// A picked file (any type) for the active conversation: display name + raw bytes.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeSendAttachment(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
    name: JString<'_>,
    data: JByteArray<'_>,
) {
    let Some(ctx) = get_context(context_ptr) else {
        return;
    };
    let name: String = env
        .get_string(&name)
        .map(|s| s.into())
        .unwrap_or_else(|_| "file".to_string());
    let Ok(bytes) = env.convert_byte_array(&data) else {
        return;
    };
    ctx.shell.app().attach_picked(name, bytes);
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativePollAvatarPicker(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
) -> jint {
    let Some(ctx) = get_context(context_ptr) else {
        return 0;
    };
    if ctx.shell.app().take_picker_request() {
        1
    } else {
        0
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeDestroy(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    context_ptr: jlong,
) {
    if context_ptr != 0 {
        info!("Destroying PhotonContext");
        unsafe {
            // Reclaim the context the pointer owned and drop it here.
            drop(Box::from_raw(context_ptr as *mut PhotonContext));
        }
    }
}

// ============================================================================ Pairing v2 beacon bridge — the PhotonBeacon Kotlin object (BLE advertise + scan).
// Registered at PhotonBeacon.init (Activity onCreate); Rust threads call up thru the global ref, Kotlin's scan callback calls down via nativeOnBeaconHeard. Shadow mode: heard frames only log + store (docs/pairing-v2.md milestone A).
// ============================================================================

/// The PhotonBeacon Kotlin object: JavaVM + global ref, registered once at `nativeInit`.
#[cfg(target_os = "android")]
static BEACON_BRIDGE: std::sync::OnceLock<(jni::JavaVM, jni::objects::GlobalRef)> =
    std::sync::OnceLock::new();

/// Kotlin PhotonBeacon.init(activity) → here: cache the (vm, object) pair for Rust-side upcalls. Idempotent — a second Activity onCreate keeps the first ref (the Kotlin object is a process singleton, so it's the same object anyway).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonBeacon_nativeInit(
    env: JNIEnv<'_>,
    this: JObject<'_>,
) {
    match (env.get_java_vm(), env.new_global_ref(&this)) {
        (Ok(vm), Ok(obj)) => {
            // A second Activity onCreate finds the bridge already set and keeps the first ref (the same process-singleton object), as documented above.
            if BEACON_BRIDGE.set((vm, obj)).is_ok() {
                info!("PhotonBeacon: bridge registered");
            }
        }
        (vm, obj) => error!(
            "PhotonBeacon nativeInit failed (vm ok: {}, ref ok: {})",
            vm.is_ok(),
            obj.is_ok()
        ),
    }
}

/// Kotlin scan callback → Rust ingest: the 16-byte beacon service UUID a scanned device advertised. Non-16-byte payloads are dropped (not a photon beacon).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonBeacon_nativeOnBeaconHeard(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    frame: JByteArray<'_>,
) {
    let Ok(bytes) = env.convert_byte_array(&frame) else {
        return;
    };
    let Ok(uuid) = <[u8; fgtw::pair::BEACON_UUID_LEN]>::try_from(bytes.as_slice()) else {
        return;
    };
    crate::network::pairing_beacon::on_uuid_heard(uuid);
}

/// Call a no-arg PhotonBeacon method ("stopAdvertise" / "startScan" / "stopScan") from any Rust thread. No-op with a log if the bridge never registered (Activity not up yet).
#[cfg(target_os = "android")]
// ── PhotonNfc bridge (NFC instant device add): the Kotlin object registers at nativeInit; Rust drives serve/reader thru the global ref; the reader's tap comes down via nativeOnNfcSecret. Same lifecycle pattern as PhotonBeacon. ──
static PHOTON_NFC: std::sync::OnceLock<(jni::JavaVM, jni::objects::GlobalRef)> =
    std::sync::OnceLock::new();

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonNfc_nativeInit(
    env: JNIEnv<'_>,
    obj: jni::objects::JObject<'_>,
) {
    let vm = env.get_java_vm();
    let gref = env.new_global_ref(&obj);
    if let (Ok(vm), Ok(gref)) = (vm, gref) {
        // A second nativeInit keeps the first ref, as PhotonBeacon does.
        if PHOTON_NFC.set((vm, gref)).is_ok() {
            info!("PhotonNfc: bridge registered");
        }
    }
}

/// Kotlin reader-mode tap → the 32-byte pairing secret S.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonNfc_nativeOnNfcSecret(
    env: JNIEnv<'_>,
    _obj: jni::objects::JObject<'_>,
    bytes: jni::objects::JByteArray<'_>,
) {
    if let Ok(v) = env.convert_byte_array(&bytes) {
        if v.len() == 32 {
            let mut s = [0u8; 32];
            s.copy_from_slice(&v);
            crate::network::pairing_nfc::on_secret_read(s);
            info!("PhotonNfc: secret read from tap");
        }
    }
}

pub fn nfc_call(method: &str) {
    let Some((vm, obj)) = PHOTON_NFC.get() else {
        return;
    };
    match vm.attach_current_thread() {
        Ok(mut env) => {
            if !crate::log_err!(env.call_method(obj.as_obj(), method, "()V", &[]), "JNI: nfc_call({method})") {
                crate::log_err!(env.exception_clear(), "JNI: exception clear after nfc_call({method})");
            }
        }
        Err(_) => {}
    }
}

pub fn nfc_call_bytes(method: &str, a: &[u8]) {
    let Some((vm, obj)) = PHOTON_NFC.get() else {
        return;
    };
    match vm.attach_current_thread() {
        Ok(mut env) => {
            let Ok(arr) = env.byte_array_from_slice(a) else {
                return;
            };
            if !crate::log_err!(env.call_method(obj.as_obj(), method, "([B)V", &[(&arr).into()]), "JNI: nfc_call_bytes({method})") {
                crate::log_err!(env.exception_clear(), "JNI: exception clear after nfc_call_bytes({method})");
            }
        }
        Err(_) => {}
    }
}

pub fn beacon_call(method: &str) {
    let Some((vm, obj)) = BEACON_BRIDGE.get() else {
        error!("beacon_call({method}): bridge not registered");
        return;
    };
    match vm.attach_current_thread() {
        Ok(mut env) => {
            if env.call_method(obj.as_obj(), method, "()V", &[]).is_err() {
                crate::log_err!(env.exception_clear(), "JNI: pending exception clear");
                error!("beacon_call({method}) failed");
            }
        }
        Err(e) => error!("beacon_call({method}): JVM attach failed: {e:?}"),
    }
}

/// Call a single-byte-array PhotonBeacon method ("startAdvertise") from any Rust thread — the 16-byte beacon service UUID.
#[cfg(target_os = "android")]
pub fn beacon_call_bytes(method: &str, a: &[u8]) {
    let Some((vm, obj)) = BEACON_BRIDGE.get() else {
        error!("beacon_call_bytes({method}): bridge not registered");
        return;
    };
    match vm.attach_current_thread() {
        Ok(mut env) => {
            let Ok(arr) = env.byte_array_from_slice(a) else {
                error!("beacon_call_bytes({method}): array alloc failed");
                return;
            };
            if env
                .call_method(obj.as_obj(), method, "([B)V", &[(&arr).into()])
                .is_err()
            {
                crate::log_err!(env.exception_clear(), "JNI: pending exception clear");
                error!("beacon_call_bytes({method}) failed");
            }
        }
        Err(e) => error!("beacon_call_bytes({method}): JVM attach failed: {e:?}"),
    }
}

// ============================================================================

// FCM Push Notification Support ============================================================================
use std::sync::atomic::{AtomicBool, Ordering};

/// Flag set by FCM service when peer update received - triggers FGTW refresh
static FCM_PEER_UPDATE_PENDING: AtomicBool = AtomicBool::new(false);

/// Check and clear the FCM peer update flag
#[cfg(target_os = "android")]
pub fn check_fcm_peer_update() -> bool {
    FCM_PEER_UPDATE_PENDING.swap(false, Ordering::SeqCst)
}

/// One-shot set by the FCM `updates`-topic release notice; `drive_auto_update` drains it and makes the signed-manifest poll due immediately.
static FCM_UPDATE_NOTICE_PENDING: AtomicBool = AtomicBool::new(false);

/// Check and clear the FCM release-notice flag.
#[cfg(target_os = "android")]
pub fn check_fcm_update_notice() -> bool {
    FCM_UPDATE_NOTICE_PENDING.swap(false, Ordering::SeqCst)
}

/// Called from FirebaseMessagingService on a `type=update` topic message — a release shipped; flag the manifest poll due.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonMessagingService_nativeUpdateNoticeReceived(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    info!("FCM release notice — flagging update check");
    FCM_UPDATE_NOTICE_PENDING.store(true, Ordering::SeqCst);
}

/// Called from FirebaseMessagingService when peer_update FCM message received This is called from a background thread, so we just set a flag
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonMessagingService_nativePeerUpdateReceived(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    info!("FCM peer update received - flagging for refresh");
    FCM_PEER_UPDATE_PENDING.store(true, Ordering::SeqCst);
}

/// This device's FCM bell material as Kotlin last reported it: `(project_id, token)`. The ping cycle reads it and publishes `fcm:<project>:<token>` to the worker's bell registry (docs/reachability-doorbell.md); a rotation lands here via `onNewToken` and re-publishes on the next cycle.
static FCM_BELL: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);

#[cfg(target_os = "android")]
pub fn fcm_bell() -> Option<(String, String)> {
    FCM_BELL.lock().unwrap().clone()
}

/// Shared body for the two Kotlin entry points (the connection service's startup fetch + the messaging service's rotation callback — JNI names are class-scoped, hence two thin exports).
#[cfg(target_os = "android")]
fn set_fcm_bell(
    env: &mut JNIEnv<'_>,
    token: jni::objects::JString<'_>,
    project_id: jni::objects::JString<'_>,
) {
    let (Ok(token), Ok(project)) = (env.get_string(&token), env.get_string(&project_id)) else {
        error!("set_fcm_bell: bad JNI strings");
        return;
    };
    let token: String = token.into();
    let project: String = project.into();
    if token.is_empty() || project.is_empty() {
        return;
    }
    info!(
        "FCM bell material set (project {}, token {} chars)",
        project,
        token.len()
    );
    *FCM_BELL.lock().unwrap() = Some((project, token));
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeSetFcmToken<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    token: jni::objects::JString<'l>,
    project_id: jni::objects::JString<'l>,
) {
    set_fcm_bell(&mut env, token, project_id);
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonMessagingService_nativeSetFcmToken<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    token: jni::objects::JString<'l>,
    project_id: jni::objects::JString<'l>,
) {
    set_fcm_bell(&mut env, token, project_id);
}

// ============================================================================

/// `PhotonLog.flush()` — the buffered records to disk now; the Kotlin crash logger calls it between logging the stack and letting the process die.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonLog_nativeFlush(_env: JNIEnv<'_>, _this: JObject<'_>) {
    crate::flush_log_buffer();
}

/// Kotlin's `PhotonLog` object routes every line the Java layer used to send to logcat into the same structured VSF log as the Rust side (photon.log.vsf) — logcat is retired across the board, ONE durable pullable log. `level` carries photon's `LogLevel` discriminant (1=Debug, 2=Info, 3=Warn, 4=Error); lines logged before the JNI data dir lands buffer in the sink's pending queue and flush when it opens.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonLog_nativeLog(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    level: jint,
    msg: JString<'_>,
) {
    let Ok(m) = env.get_string(&msg) else {
        return;
    };
    let m: String = m.into();
    let lvl = match level {
        0 => crate::LogLevel::Trace,
        1 => crate::LogLevel::Debug,
        2 => crate::LogLevel::Info,
        3 => crate::LogLevel::Warn,
        _ => crate::LogLevel::Error,
    };
    crate::log_at(lvl, &m);
}

// ============================================================================

// PhotonConnectionService - Background Network Stack ============================================================================
/// Derive device keypair from fingerprint bytes using BLAKE3
#[cfg(target_os = "android")]
fn derive_device_keypair(fingerprint: &[u8]) -> Keypair {
    use ed25519_dalek::SigningKey;
    let hash = blake3::hash(fingerprint);
    let seed: [u8; 32] = *hash.as_bytes();
    let secret = SigningKey::from_bytes(&seed);
    let public = secret.verifying_key();
    Keypair { secret, public }
}

/// Pick the Android device root once per process and return its oracle bytes.
/// Widevine ‖ signing certificate is the root. ANDROID ROOT CONVERSION PIN, MIGRATION-EXPIRES: 2027-02-01 (Nick 2026-11-02: thirty versions after v138): a vault founded under the ANDROID_ID root keeps that root until the conversion moves it, so an existing phone never wakes up as a new device.
/// The choice is by which device vault is on disk: new root's vault present, or no vault at all, selects Widevine; only the old root's vault present selects the legacy root and logs that a conversion is owed.
/// Logs carry BLAKE3 prefixes only, never a root: the raw values are hardware identifiers and the log leaves the phone.
#[cfg(target_os = "android")]
/// `None` when no root can be read that this phone has founded a vault under: a fresh install whose Widevine read failed mints NO identity, since the only root left would be the legacy ANDROID_ID, which every converted fleet has already departed (Jeff's reinstall, 2026-11-04: the phone came up as its departed key and read as a new device). The service retries the init at its next start.
fn select_android_root(_java_fingerprint: &[u8]) -> Option<Vec<u8>> {
    use tohu::device::AndroidRoot;
    let prefix = |bytes: &[u8]| hex::encode(&blake3::hash(bytes).as_bytes()[..4]);
    let secret_of = |root: &[u8]| *derive_device_keypair(root).secret.as_bytes();
    // The plate (Widevine ID ‖ certificate, no ANDROID_ID) is logged beside the key root: it is what stays the same thru a wipe while the key rotates.
    let read_widevine = || tohu::device::widevine_root_parts().map(|(id, cert, android_id)| (prefix(&[id.as_slice(), cert.as_slice()].concat()), [id, cert, android_id].concat()));
    let mut widevine = read_widevine();
    // A fresh MediaDrm can refuse its first construction after an install while the CDM settles; a few immediate re-reads cost microseconds and are not a timer.
    let mut tries = 0u32;
    while widevine.is_err() && tries < (1 << 2) {
        tries += 1;
        widevine = read_widevine();
    }
    let legacy = tohu::device::android_id();
    let chosen = match (&widevine, &legacy) {
        (Ok((id_prefix, w)), Ok(l)) => {
            let new_present = crate::storage::device_vault_present(crate::storage::APP, &secret_of(w));
            let old_present = crate::storage::device_vault_present(crate::storage::APP, &secret_of(l));
            use crate::ui::photon_app::root_conversion::{note_owed, Owed};
            if !new_present && old_present {
                warn!("device root: vault founded under ANDROID_ID {} and none under Widevine {} (plate {id_prefix}); keeping the legacy root, conversion owed", prefix(l), prefix(w));
                note_owed(Owed::Convert { legacy: l.clone(), new: w.clone() });
                AndroidRoot::LegacyAndroidId
            } else {
                info!("device root: Widevine {} (plate {id_prefix}; vault present: {new_present}; legacy {} vault present: {old_present})", prefix(w), prefix(l));
                if old_present {
                    note_owed(Owed::Cleanup { legacy: l.clone(), new: w.clone() });
                }
                AndroidRoot::Widevine
            }
        }
        (Err(e), Ok(l)) => {
            // The legacy root is only ever a vault's root, never a fresh identity's: with a vault under it the conversion pin applies and the phone runs on it until Widevine reads; without one, nothing is minted.
            let old_present = crate::storage::device_vault_present(crate::storage::APP, &secret_of(l));
            if old_present {
                error!("device root: Widevine unreadable ({e}); the vault founded under ANDROID_ID {} keeps the legacy root until the next start reads Widevine", prefix(l));
                AndroidRoot::LegacyAndroidId
            } else {
                error!("device root: Widevine unreadable ({e}) and no vault under ANDROID_ID {}; no identity is minted under a root this phone would abandon — the service retries at its next start", prefix(l));
                return None;
            }
        }
        (Ok((id_prefix, w)), Err(e)) => {
            warn!("device root: ANDROID_ID unreadable ({e}); Widevine {} (plate {id_prefix})", prefix(w));
            AndroidRoot::Widevine
        }
        (Err(we), Err(le)) => {
            error!("device root: both unreadable (Widevine: {we}; ANDROID_ID: {le}); no identity is minted — the service retries at its next start");
            return None;
        }
    };
    tohu::device::android_select_root(chosen);
    Some(match chosen {
        AndroidRoot::Widevine => widevine.expect("checked Ok above").1,
        AndroidRoot::LegacyAndroidId => legacy.expect("checked Ok above"),
    })
}

/// Network context owned by the foreground service. Persists across Activity lifecycle changes; holds the device keypair and peer store. The Activity creates its own HandleQuery on demand via the shared transport.
#[cfg(target_os = "android")]
pub struct NetworkContext {
    pub keypair: Keypair,
    /// Every scheme this device signs with, derived from the SAME oracle as `keypair` (whose Ed25519 half it contains byte-for-byte), so "same hardware, same keys" holds on Android exactly as on desktop. Until this existed the phone signed single-egg and could never declare, which pinned every fleet it was in at the Ed25519 floor (2026-09-20).
    pub signing_bundle: crate::network::fgtw::fleet::SigningBundle,
    pub peer_store: Arc<Mutex<PeerStore>>,
    /// Primary ring directory — Activity passes `context.filesDir.absolutePath` (app-private internal storage, `/data/user/0/<pkg>/files`).
    pub data_dir: String,
    /// Shadow ring directory — Activity passes `context.getExternalFilesDir(null)?.absolutePath` (app-private external, `/storage/emulated/0/Android/data/<pkg>/files`). Empty string if external storage wasn't available; storage layer falls back to a shadow-suffix file inside `data_dir` in that case.
    pub shadow_dir: String,
}

#[cfg(target_os = "android")]
impl NetworkContext {
    /// `None` when the phone's device root cannot be read (see `select_android_root`): no keypair, no network, and the service tries again at its next start.
    pub fn new(fingerprint: &[u8], data_dir: &str, shadow_dir: &str) -> Option<Self> {
        // Set global Android data directory for avatar storage
        crate::avatar::set_android_data_dir(data_dir.to_string());
        // Hand the storage layer both ring dirs so the dual-ring vault can place primary on internal and shadow on external — see [storage::flat::set_android_vault_dirs].
        crate::storage::set_android_vault_dirs(data_dir.to_string(), shadow_dir.to_string());
        // Route the structured VSF log to the EXTERNAL files dir (shadow): a release dev APK isn't `run-as`-able, so an internal-storage log can't be pulled — but the external dir IS adb-readable.
        // Empty shadow_dir (no external storage) falls back to internal in the sink.
        #[cfg(feature = "logging")]
        crate::set_android_log_dir(shadow_dir.to_string());
        // The log directory is known now: fold in last run's crash sidecar and arm the native-fault handler (JNI_OnLoad ran too early for either).
        crate::arm_crash_reporting();

        // Wire tohu's boot-locked session capsule to the app dirs — WITHOUT this, session_capsule_paths() is None, set_session falls thru to the desktop XDG tmpfs path (absent on Android) and FAILS, so the session never persists: attest succeeds but self.session stays None (avatar picker "not attested", broadcast "no session stored") and every restart lands back on the attest screen.
        let primary = std::path::Path::new(data_dir).join("session");
        let shadow = if shadow_dir.is_empty() {
            None
        } else {
            Some(std::path::Path::new(shadow_dir).join("session"))
        };
        tohu::set_session_dir(&primary, shadow.as_deref());

        // The device root is the Widevine device ID ‖ our signing certificate, read locally from the TEE: it survives a factory reset, which ANDROID_ID did not (verified on the Pixel 8 Pro 2026-11-02, tohu/docs/oracle-hardening.md).
        // tohu reads both candidates itself via the JavaVM handed to it in JNI_OnLoad. Fall back to the Java-pushed `fingerprint` only if every read errors, so a wrong JNI path logs loudly instead of bricking the app.
        let oracle = select_android_root(fingerprint)?;
        let keypair = derive_device_keypair(&oracle);
        let signing_bundle = crate::network::fgtw::fleet::SigningBundle::derive(&oracle);
        debug_assert_eq!(
            fgtw::pq::FleetSigner::keypair(&signing_bundle).public.to_bytes(),
            keypair.public.to_bytes(),
            "the bundle's Ed25519 half must be the device key"
        );

        info!(
            "NetworkContext: Device pubkey: {}",
            hex::encode(keypair.public.as_bytes())
        );

        let peer_store = Arc::new(Mutex::new(PeerStore::new()));

        Some(Self {
            keypair,
            signing_bundle,
            peer_store,
            data_dir: data_dir.to_string(),
            shadow_dir: shadow_dir.to_string(),
        })
    }

    /// Poll for network events (called periodically from service background thread)
    pub fn poll(&self) {
        // Transport handles incoming UDP internally This hook is for any periodic maintenance
    }
}

#[cfg(target_os = "android")]
fn get_network_context(ptr: jlong) -> Option<&'static mut NetworkContext> {
    if ptr == 0 {
        error!("Null NetworkContext pointer received");
        return None;
    }
    unsafe { Some(&mut *(ptr as *mut NetworkContext)) }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeNetworkInit(
    mut env: JNIEnv<'_>,
    service: JObject<'_>,
    fingerprint: JByteArray<'_>,
    data_dir: JString<'_>,
    shadow_dir: JString<'_>,
    boot_secret: JByteArray<'_>,
    legacy_boot_secret: JByteArray<'_>,
) -> jlong {
    // FIRST log line on Android: which build is this? Ends the "is this phone even on the new APK?" guesswork.
    crate::log_version();
    info!("PhotonConnectionService: Initializing network stack");

    // Set the session-capsule boot secret BEFORE anything reads or writes the session (NetworkContext::new wires the session dir, and query_resume reads it). Kotlin hands the kernel boot_id where SELinux allows (it changes only on a power cycle), else Settings.Global.BOOT_COUNT (readable on every ROM, so a Samsung whose SELinux blocks /proc/sys/kernel/random/boot_id still keeps its session across app restarts — but the count also moves on a userspace restart). Without an override tohu falls back to the /proc read, which on a blocked ROM returns None: the wairua can't derive and the session never persists.
    let legacy = env.convert_byte_array(&legacy_boot_secret).ok().filter(|b| !b.is_empty());
    match env.convert_byte_array(&boot_secret) {
        Ok(bytes) if !bytes.is_empty() => {
            tohu::set_boot_secret_override(&bytes);
            // The boot COUNT is no secret (a small per-boot integer, the capsule's protection is the app sandbox) and is exactly what says whether the phone restarted between two logs; the boot_id is named, not printed, and an install-secret fallback is never printed.
            let source = match std::str::from_utf8(&bytes).ok() {
                Some(t) if t.starts_with("bootcount:") => t.to_string(),
                Some(t) if t.len() == 36 && t.matches('-').count() == 4 => "kernel boot_id".to_string(),
                _ => format!("an install secret ({} bytes)", bytes.len()),
            };
            info!("session boot secret = {} (device up {})", source, crate::platform::uptime_text());
        }
        _ => error!(
            "nativeNetworkInit: empty/unreadable boot secret — session may not persist on this ROM"
        ),
    }
    // The secret an earlier build sealed the session under (the boot count, before boot_id): tohu opens that capsule with it once and re-seals it under the current secret, so the move costs nobody a re-attest.
    if let Some(l) = legacy {
        tohu::set_boot_secret_legacy(&l);
        info!("session legacy boot secret = {}", std::str::from_utf8(&l).ok().filter(|t| t.starts_with("bootcount:")).unwrap_or("(set)"));
    }

    // Register the service as the message-notification sink. nativeNetworkInit is an INSTANCE method on the Kotlin side, so the second JNI parameter is the service `this` — a global ref of it (+ the JavaVM) lets the RX thread post "new message" notifications up thru Kotlin regardless of Activity lifecycle (the Choreographer poll bridge stops when the app backgrounds, which is exactly when notifications matter).
    match (env.get_java_vm(), env.new_global_ref(&service)) {
        (Ok(vm), Ok(svc)) => {
            if MESSAGE_NOTIFIER.set((vm, svc)).is_err() {
                warn!("nativeNetworkInit: the notifier was already registered — upcalls keep the first service ref");
            }
        }
        (vm, svc) => error!(
            "nativeNetworkInit: notifier registration failed (vm ok: {}, ref ok: {})",
            vm.is_ok(),
            svc.is_ok()
        ),
    }

    let fingerprint_bytes = match env.convert_byte_array(&fingerprint) {
        Ok(bytes) => bytes,
        Err(e) => {
            error!("Failed to read fingerprint bytes: {:?}", e);
            return 0;
        }
    };

    let data_dir_str: String = match env.get_string(&data_dir) {
        Ok(s) => s.into(),
        Err(e) => {
            error!("Failed to read data_dir: {:?}", e);
            return 0;
        }
    };

    let shadow_dir_str: String = match env.get_string(&shadow_dir) {
        Ok(s) => s.into(),
        Err(e) => {
            error!("Failed to read shadow_dir: {:?}", e);
            return 0;
        }
    };

    info!(
        "NetworkContext: fingerprint {} bytes, data_dir: {}, shadow_dir: {}",
        fingerprint_bytes.len(),
        data_dir_str,
        if shadow_dir_str.is_empty() {
            "<none>"
        } else {
            &shadow_dir_str
        },
    );

    match NetworkContext::new(&fingerprint_bytes, &data_dir_str, &shadow_dir_str) {
        Some(context) => Box::into_raw(Box::new(context)) as jlong,
        // No device root could be read: the service keeps networkPtr at 0 and initialises again at its next start.
        None => 0,
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeNetworkDestroy(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    network_ptr: jlong,
) {
    if network_ptr != 0 {
        info!("Destroying NetworkContext");
        unsafe {
            // Reclaim the network context the pointer owned and drop it here.
            drop(Box::from_raw(network_ptr as *mut NetworkContext));
        }
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeNetworkPoll(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    network_ptr: jlong,
) {
    let Some(context) = get_network_context(network_ptr) else {
        return;
    };
    context.poll();
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeGetDevicePubkey<
    'local,
>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    network_ptr: jlong,
) -> JString<'local> {
    let empty = || env.new_string("").unwrap();
    let Some(context) = get_network_context(network_ptr) else {
        return empty();
    };
    let hex = hex::encode(context.keypair.public.as_bytes());
    env.new_string(&hex).unwrap_or_else(|_| empty())
}

/// Restore a session from a VSF capsule read from the sticky broadcast. Called on first launch after reinstall, before the app UI initialises, so `query_resume` can skip re-attest.
/// Returns `1` if the session was restored, `0` if the capsule was invalid or empty.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeRestoreSessionFromVsf(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
    vsf_bytes: JByteArray<'_>,
) -> jint {
    let bytes = match env.convert_byte_array(&vsf_bytes) {
        Ok(b) => b,
        Err(e) => {
            error!("nativeRestoreSessionFromVsf: read bytes failed: {:?}", e);
            return 0;
        }
    };
    if bytes.is_empty() {
        return 0;
    }
    match unpack_session_vsf(&bytes) {
        Some(session) => match tohu::set_session(&session) {
            Ok(()) => {
                info!("Session restored from sticky broadcast");
                1
            }
            Err(e) => {
                error!("nativeRestoreSessionFromVsf: set_session failed: {:?}", e);
                0
            }
        },
        None => {
            error!("nativeRestoreSessionFromVsf: unpack failed");
            0
        }
    }
}

// ============================================================================ Session broadcast — sticky broadcast carrying the VSF-sealed session capsule.
// Survives app uninstall (OS holds the sticky); cleared on logout.
// Permission: com.photon.SESSION_READ (signature-level, declared in manifest).
// ============================================================================

/// Seal a SessionIdentity for the sticky broadcast: the boot-locked `Shared` capsule — spaghettify(boot_id ‖ device_secret) AEAD + device_secret MAC (docs/android-session-persistence.md).
/// The OLD packing here was a PLAINTEXT VSF (raw hI/hV/hP, hb integrity only) — a stale sticky from a previous boot would have restored raw roots straight across a reboot, violating the power-rail boundary the wairua exists to enforce. The sealed capsule fails AEAD on any other boot, so the "None → attest" path fires exactly as designed.
#[cfg(target_os = "android")]
fn pack_session_vsf(s: &tohu::SessionIdentity) -> Option<Vec<u8>> {
    tohu::seal_session(s, tohu::SealMode::Shared)
}

/// Open a broadcast capsule produced by `pack_session_vsf`. `None` on MAC mismatch, AEAD failure (wrong boot = reboot), tamper, or truncation.
#[cfg(target_os = "android")]
pub fn unpack_session_vsf(bytes: &[u8]) -> Option<tohu::SessionIdentity> {
    tohu::open_session(bytes, tohu::SealMode::Shared)
}

/// Send (or replace) the sticky session broadcast. Reads the current session from `tohu::session()` — seeds never leave Rust. Called from Kotlin after attest succeeds.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeSendSessionBroadcast(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    context: JObject<'_>,
) {
    let session = match tohu::session() {
        Some(s) => s,
        None => {
            error!("nativeSendSessionBroadcast: no session stored");
            return;
        }
    };
    let bytes = match pack_session_vsf(&session) {
        Some(b) => b,
        None => {
            error!("nativeSendSessionBroadcast: seal failed (no boot secret or device_secret)");
            return;
        }
    };
    let result = (|| -> Result<(), jni::errors::Error> {
        let intent_class = env.find_class("android/content/Intent")?;
        let action = env.new_string("com.photon.SESSION")?;
        let intent = env.new_object(&intent_class, "(Ljava/lang/String;)V", &[(&action).into()])?;
        let extra_key = env.new_string("vsf")?;
        let arr = env.byte_array_from_slice(&bytes)?;
        env.call_method(
            &intent,
            "putExtra",
            "(Ljava/lang/String;[B)Landroid/content/Intent;",
            &[(&extra_key).into(), (&arr).into()],
        )?;
        env.call_method(
            &context,
            "sendStickyBroadcast",
            "(Landroid/content/Intent;)V",
            &[(&intent).into()],
        )?;
        Ok(())
    })();
    if let Err(e) = result {
        error!("nativeSendSessionBroadcast failed: {:?}", e);
    } else {
        info!("Session broadcast sent ({} bytes)", bytes.len());
    }
}

/// Clear the sticky session broadcast. Called from Kotlin on logout.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeClearSessionBroadcast(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    context: JObject<'_>,
) {
    let result = (|| -> Result<(), jni::errors::Error> {
        let intent_class = env.find_class("android/content/Intent")?;
        let action = env.new_string("com.photon.SESSION")?;
        let intent = env.new_object(&intent_class, "(Ljava/lang/String;)V", &[(&action).into()])?;
        env.call_method(
            &context,
            "removeStickyBroadcast",
            "(Landroid/content/Intent;)V",
            &[(&intent).into()],
        )?;
        Ok(())
    })();
    if let Err(e) = result {
        error!("nativeClearSessionBroadcast failed: {:?}", e);
    } else {
        info!("Session broadcast cleared");
    }
}

// ============================================================================ Wi-Fi Direct bridge — the PhotonWifiDirect Kotlin object (WifiP2pManager DNS-SD + group formation), docs/offgrid.md.
// Same lifecycle pattern as PhotonBeacon: Kotlin registers at nativeInit, Rust drives the radio thru the global ref, Kotlin's callbacks come down via nativeOnServiceFound / nativeOnGroupChanged and queue as wfd::WfdEvent for the UI drain.
// ============================================================================

#[cfg(target_os = "android")]
static WFD_BRIDGE: std::sync::OnceLock<(jni::JavaVM, jni::objects::GlobalRef)> =
    std::sync::OnceLock::new();

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonWifiDirect_nativeInit(
    env: JNIEnv<'_>,
    this: JObject<'_>,
) {
    match (env.get_java_vm(), env.new_global_ref(&this)) {
        (Ok(vm), Ok(obj)) => {
            // A second nativeInit keeps the first ref, as PhotonBeacon does.
            if WFD_BRIDGE.set((vm, obj)).is_ok() {
                info!("PhotonWifiDirect: bridge registered");
            }
        }
        (vm, obj) => error!(
            "PhotonWifiDirect nativeInit failed (vm ok: {}, ref ok: {})",
            vm.is_ok(),
            obj.is_ok()
        ),
    }
}

/// Kotlin DNS-SD response → Rust: the raw TXT token blob a nearby device advertised. Matching against provisioned friends happens on the UI thread (it holds the contacts).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonWifiDirect_nativeOnServiceFound(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    txt: JByteArray<'_>,
) {
    if let Ok(bytes) = env.convert_byte_array(&txt) {
        crate::network::wfd::push_event(crate::network::wfd::WfdEvent::ServiceFound(bytes));
    }
}

/// Kotlin connection-changed → Rust: group formation state with the interface addresses (dotted-quad strings; unparsable = 0.0.0.0, which the drain treats as absent).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonWifiDirect_nativeOnGroupChanged(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    formed: jni::sys::jboolean,
    is_go: jni::sys::jboolean,
    our_ip: jni::objects::JString<'_>,
    go_ip: jni::objects::JString<'_>,
) {
    let parse = |env: &mut JNIEnv, s: &jni::objects::JString| -> std::net::Ipv4Addr {
        env.get_string(s)
            .ok()
            .and_then(|j| j.to_str().ok().map(str::to_owned))
            .and_then(|s| s.parse().ok())
            .unwrap_or(std::net::Ipv4Addr::UNSPECIFIED)
    };
    let our = parse(&mut env, &our_ip);
    let go = parse(&mut env, &go_ip);
    crate::network::wfd::push_event(crate::network::wfd::WfdEvent::GroupChanged {
        formed: formed != 0,
        is_go: is_go != 0,
        our_ip: our,
        go_ip: go,
    });
}

/// Kotlin DNS-SD TXT with cleartext group creds → Rust: a nearby OPEN HOUSE (add-a-friend mode).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonWifiDirect_nativeOnOpenHouseFound(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    ssid: jni::objects::JString<'_>,
    psk: jni::objects::JString<'_>,
) {
    let get = |env: &mut JNIEnv, s: &jni::objects::JString| -> Option<String> {
        env.get_string(s)
            .ok()
            .and_then(|j| j.to_str().ok().map(str::to_owned))
    };
    if let (Some(ssid), Some(psk)) = (get(&mut env, &ssid), get(&mut env, &psk)) {
        crate::network::wfd::push_event(crate::network::wfd::WfdEvent::OpenHouseHeard {
            ssid,
            psk,
        });
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonWifiDirect_nativeOnMetered(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    metered: jni::sys::jboolean,
) {
    crate::network::wfd::set_net_metered(metered != 0);
}

#[cfg(target_os = "android")]
fn wfd_call(method: &str) {
    let Some((vm, obj)) = WFD_BRIDGE.get() else {
        error!("wfd_call({method}): bridge not registered");
        return;
    };
    match vm.attach_current_thread() {
        Ok(mut env) => {
            if env.call_method(obj.as_obj(), method, "()V", &[]).is_err() {
                crate::log_err!(env.exception_clear(), "JNI: pending exception clear");
                error!("wfd_call({method}) failed");
            }
        }
        Err(e) => error!("wfd_call({method}): JVM attach failed: {e:?}"),
    }
}

#[cfg(target_os = "android")]
fn wfd_call_bytes(method: &str, a: &[u8]) {
    let Some((vm, obj)) = WFD_BRIDGE.get() else {
        error!("wfd_call_bytes({method}): bridge not registered");
        return;
    };
    match vm.attach_current_thread() {
        Ok(mut env) => {
            let Ok(arr) = env.byte_array_from_slice(a) else {
                return;
            };
            if env
                .call_method(obj.as_obj(), method, "([B)V", &[(&arr).into()])
                .is_err()
            {
                crate::log_err!(env.exception_clear(), "JNI: pending exception clear");
                error!("wfd_call_bytes({method}) failed");
            }
        }
        Err(e) => error!("wfd_call_bytes({method}): JVM attach failed: {e:?}"),
    }
}

#[cfg(target_os = "android")]
fn wfd_call_strings(method: &str, a: &str, b: &str) {
    let Some((vm, obj)) = WFD_BRIDGE.get() else {
        error!("wfd_call_strings({method}): bridge not registered");
        return;
    };
    match vm.attach_current_thread() {
        Ok(mut env) => {
            let (Ok(ja), Ok(jb)) = (env.new_string(a), env.new_string(b)) else {
                return;
            };
            if env
                .call_method(
                    obj.as_obj(),
                    method,
                    "(Ljava/lang/String;Ljava/lang/String;)V",
                    &[(&ja).into(), (&jb).into()],
                )
                .is_err()
            {
                crate::log_err!(env.exception_clear(), "JNI: pending exception clear");
                error!("wfd_call_strings({method}) failed");
            }
        }
        Err(e) => error!("wfd_call_strings({method}): JVM attach failed: {e:?}"),
    }
}

/// The Android WfdPlatform: every method is a Kotlin down-call thru the bridge.
#[cfg(target_os = "android")]
struct AndroidWfd;

#[cfg(target_os = "android")]
impl crate::network::wfd::WfdPlatform for AndroidWfd {
    fn start(&mut self, txt_tokens: &[u8]) {
        wfd_call_bytes("startAdvertise", txt_tokens);
        wfd_call("startDiscovery");
    }
    fn stop(&mut self) {
        wfd_call("stopAll");
    }
    fn create_group(&mut self, ssid: &str, psk: &str) {
        wfd_call_strings("createGroup", ssid, psk);
    }
    fn connect_group(&mut self, ssid: &str, psk: &str) {
        wfd_call_strings("connectGroup", ssid, psk);
    }
    fn remove_group(&mut self) {
        wfd_call("removeGroup");
    }
    fn open_house(&mut self, ssid: &str, psk: &str) {
        wfd_call_strings("startOpenHouse", ssid, psk);
    }
}

#[cfg(target_os = "android")]
pub fn android_wfd_platform() -> Box<dyn crate::network::wfd::WfdPlatform> {
    Box::new(AndroidWfd)
}

/// The display's granted HDR/SDR ratio (Kotlin: `Display.getHdrSdrRatio` at start and from its change listener) → fluor's extended-range surface, which rebuilds its table and repaints on the next frame.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeSetHdrHeadroom(_env: JNIEnv<'_>, _class: JClass<'_>, ratio: jni::sys::jfloat) {
    fluor::host::android::hdr_surface::set_display_headroom(ratio);
}

/// A NOTIFICATION TAP's conversation (Nick 2026-10-01: "clicking the notification does not bring up that conversation"): the Activity reads the id its tap intent carried and hands it here from the main thread; the app's tick takes it and opens that conversation.
#[cfg(target_os = "android")]
static PENDING_OPEN_CONVERSATION: std::sync::Mutex<Option<[u8; 32]>> = std::sync::Mutex::new(None);

/// One-shot take of the conversation a notification tap asked to open.
#[cfg(target_os = "android")]
pub fn take_open_conversation() -> Option<[u8; 32]> {
    PENDING_OPEN_CONVERSATION.lock().ok().and_then(|mut g| g.take())
}

/// Kotlin → the conversation id (64 hex chars) a tapped notification carried. Ptr-less: valid before the native context exists, so a cold launch from a tap still opens it once the app is up.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeOpenConversation(mut env: JNIEnv<'_>, _class: JClass<'_>, id: JString<'_>) {
    let Ok(id) = env.get_string(&id).map(String::from) else { return };
    let Some(bytes) = hex::decode(id.trim()).ok().and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok()) else {
        crate::log("NOTIFY: a tap carried no readable conversation id — the app opens where it was");
        return;
    };
    if let Ok(mut g) = PENDING_OPEN_CONVERSATION.lock() {
        *g = Some(bytes);
    }
    crate::logf!("NOTIFY: tap asked to open conversation {}", hex::encode(&bytes[..4]));
}

/// A departure-request notification's TAP (owner, 2026-11-10): the Activity saw EXTRA_OPEN_FLEET on its tap intent; the app's tick takes it and opens the Fleet page, where the request's Approve and Deny are.
#[cfg(target_os = "android")]
static PENDING_OPEN_FLEET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// One-shot take of a departure-request notification's tap: true = open the Fleet page.
#[cfg(target_os = "android")]
pub fn take_open_fleet() -> bool {
    PENDING_OPEN_FLEET.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// Kotlin: a departure-request notification was tapped. Ptr-less like nativeOpenConversation, so a cold launch from the tap still opens the page once the app is up.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeOpenFleet(_env: JNIEnv<'_>, _class: JClass<'_>) {
    PENDING_OPEN_FLEET.store(true, std::sync::atomic::Ordering::Relaxed);
    crate::log("NOTIFY: tap asked to open the Fleet page");
}

/// A fleet device asks to leave the fleet (owner, 2026-11-10): post the departure-request notification (Kotlin `postFleetNotification`); a tap opens the Fleet page with the request's Approve and Deny ready. Always posted: the request is the person's to answer on every fleet device, and the app calls this once per request (`salt`, for the log). No chirp: it is not a person's message. Callable from any thread.
#[cfg(target_os = "android")]
pub fn notify_fleet_request(salt: &[u8; 32], title: &str, body: &str) {
    let Some((vm, svc)) = MESSAGE_NOTIFIER.get() else {
        crate::log("NOTIFY: departure request not posted: the service has not registered");
        return;
    };
    let mut env = match vm.attach_current_thread() {
        Ok(env) => env,
        Err(e) => {
            crate::logf!("NOTIFY: departure request not posted: JVM attach failed ({:?})", e);
            return;
        }
    };
    let (Ok(title_js), Ok(body_js)) = (env.new_string(title), env.new_string(body)) else {
        crate::log("NOTIFY: departure request not posted: string alloc failed");
        return;
    };
    if crate::log_err!(
        env.call_method(svc.as_obj(), "postFleetNotification", "(Ljava/lang/String;Ljava/lang/String;)V", &[(&title_js).into(), (&body_js).into()]),
        "JNI: postFleetNotification"
    ) {
        crate::logf!("NOTIFY: departure request {} alert posted", hex::encode(&salt[..4]));
    } else {
        crate::log_err!(env.exception_clear(), "JNI: exception clear after postFleetNotification");
    }
}

/// THE GRANTS GATE (platform/grants.rs): the Activity's report of the microphone and camera grants — at every resume and after every prompt — and the edge a held wave goes out on.
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonActivity_nativeGrants(_env: JNIEnv<'_>, _this: JObject<'_>, mic: jint, camera: jint) {
    crate::platform::grants::android_report(mic as u8, camera as u8);
}

/// BEAMS: the encoder's capability report at pipeline-up — the widest band of this capture it supports at the capture's rate (beam_session::android_encoder_cap).
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonBeam_nativeBeamEncoderCap(_env: JNIEnv<'_>, _this: JObject<'_>, width: jint) {
    crate::wave::beam_session::android_encoder_cap(width as u32);
}

/// BEAMS: the encoder stopped taking frames — true when the ladder moved down (the next plan restarts the encoder smaller), false when Kotlin should restart it where it is.
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonBeam_nativeBeamEncoderStalled(_env: JNIEnv<'_>, _this: JObject<'_>) -> jni::sys::jboolean {
    crate::wave::beam_session::android_encoder_stalled() as jni::sys::jboolean
}

/// Should the wave about to start put the phone in its in-call audio mode (the Wave page's "Treat waves as phone calls", `waves.in_call`, default on)? Kotlin's startWaveAudio asks this before Rust opens the streams, so the streams open in the mode they will run in.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_com_photon_messenger_PhotonConnectionService_nativeInCallMode(_env: JNIEnv<'_>, _class: JClass<'_>) -> jni::sys::jboolean {
    crate::platform::audio::IN_CALL_MODE.load(std::sync::atomic::Ordering::Relaxed) as jni::sys::jboolean
}
