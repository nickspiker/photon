package com.photon.messenger

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioTrack
import android.os.Binder
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.IBinder
import android.os.PowerManager
import android.os.VibrationAttributes
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import androidx.core.app.NotificationCompat

/**
 * Foreground service that owns Photon's network stack.
 *
 * The network context (HandleQuery, FgtwTransport) lives here and persists
 * across Activity lifecycle changes. The Activity binds to this service
 * to get the network context pointer for rendering.
 *
 * Architecture:
 * - Service: Owns network stack, runs background polling thread
 * - Activity: Owns UI renderer, binds to service for network access
 */
class PhotonConnectionService : Service() {

    companion object {
        init {
            System.loadLibrary("photon_messenger")
        }
        // "_quiet" suffix (2026-07-19): channel importance is IMMUTABLE once created on a device, so demoting the old IMPORTANCE_LOW "photon_connection" channel to MIN required a fresh id. The old channel lingers orphaned on upgraded installs (harmless; Android hides channels with no notifications).
        const val CHANNEL_ID = "photon_connection_quiet"
        const val NOTIFICATION_ID = 1001
        const val MESSAGE_NOTIFICATION_ID = 1002
        const val WAVE_NOTIFICATION_ID = 1003
        /** The departure-request notification (owner, 2026-11-10): a fleet device asks to leave; the tap opens the Fleet page. */
        const val FLEET_NOTIFICATION_ID = 1004
        /// Dedicated wave channel — see postWaveNotification for why waves never share the message channel's (user-degradable) importance.
        const val WAVE_CHANNEL_ID = "photon.waves"
        const val ACTION_ANSWER_WAVE = "com.photon.ANSWER_WAVE"
        /** Activity intent extras for the wave surface: the full-screen intent carries INCOMING_WAVE so the Activity shows over the keyguard and lights the screen; the notification's Answer carries WAVE_ACTION=answer so the Activity (which notifications MAY start — a Service on Android 10+ may not) hands the verdict to Rust and is in hand with the wave screen. */
        const val EXTRA_INCOMING_WAVE = "com.photon.INCOMING_WAVE"
        const val EXTRA_WAVE_ACTION = "com.photon.WAVE_ACTION"
        /** The conversation (64 hex chars) a message notification's tap opens. */
        const val EXTRA_OPEN_CONVERSATION = "com.photon.OPEN_CONVERSATION"
        /** A departure-request notification's tap: open the Fleet page, where the request's Approve and Deny are. */
        const val EXTRA_OPEN_FLEET = "com.photon.OPEN_FLEET"
        /** The extra every PendingIntent this app builds for its own Activity carries, and the value it must hold (security audit UPW-009). */
        const val EXTRA_RUN_NONCE = "com.photon.RUN_NONCE"
        /** Minted once per process (UUID v4 from SecureRandom): PhotonActivity is exported (it is the launcher), so any installed app can start it with the extras above, and only an intent minted by THIS process knows the nonce. It dies with the process, so a notification posted by an earlier run opens the app and nothing more. */
        val RUN_NONCE: String = java.util.UUID.randomUUID().toString()
        const val ACTION_DECLINE_WAVE = "com.photon.DECLINE_WAVE"
        private const val TAG = "PhotonService"
        private const val POLL_INTERVAL_MS = 1000L // 1 second network polling
        const val SESSION_ACTION = "com.photon.SESSION"
        const val SESSION_PERMISSION = "com.photon.SESSION_READ"
        const val SESSION_EXTRA_VSF = "vsf"

        // THE ONE APP CONTEXT for the process (field 2026-10-13, Brittany: offline for days with Photon "never closed"). The service OWNS it: the screen adopts it on create and lets go on destroy, and the app keeps running headless in between — a screen teardown used to free the whole Rust app, after which every service tick was a silent no-op. 0 = not built yet. @Volatile: written on the main thread, read by the poll thread.
        @Volatile var sharedContext: Long = 0L
        // True while a screen (PhotonActivity) holds the context; the last holder out frees it.
        @Volatile var activityAttached: Boolean = false
        // Watchdog thresholds, in POLLS of the existing 1 s network poll (counted on a loop that already runs — no new timer): a protocol heartbeat that stops moving while backgrounded is logged, then (as lumis's camera process does when its UI heartbeat stops) the process exits and START_STICKY brings it back headless.
        private const val WATCHDOG_WARN_POLLS = 15
        private const val WATCHDOG_EXIT_POLLS = 300

        // The live service instance, for the FCM doorbell path (PhotonMessagingService needs to poke
        // a protocol tick on wake, and Android gives it no binding to an already-running service).
        // Set in onCreate, cleared in onDestroy; @Volatile because FCM delivers on a binder thread.
        @Volatile var live: PhotonConnectionService? = null
    }

    // Native network context pointer (HandleQuery + FgtwTransport)
    private var networkPtr: Long = 0

    // The Activity-side native context ptr (fluor shell + PhotonApp), handed to us by the Activity in
    // initializeNativeIfReady and retracted (0) in onDestroy. Lets the RX worker drive a headless
    // protocol tick while the Activity is backgrounded. @Volatile: written on the main thread, read on
    // the RX worker thread. 0 = no live Activity context → skip the tick. See docs/background-tick.md.

    // Brief wakelock held only across a headless tick, so the CPU is scheduled to run advance_protocol
    // when a packet arrives while the screen is off. Acquired with a short timeout as a safety net.
    private val wakeLock: PowerManager.WakeLock by lazy {
        (getSystemService(POWER_SERVICE) as PowerManager)
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "photon:serviceTick")
            .apply { setReferenceCounted(false) }
    }

    // Device keypair info for display
    private var devicePubkeyHex: String = ""

    // Background thread for network polling
    private var networkThread: HandlerThread? = null
    private var networkHandler: Handler? = null
    private var isPolling = false

    // Binder for Activity to get network pointer
    private val binder = LocalBinder()

    inner class LocalBinder : Binder() {
        fun getService(): PhotonConnectionService = this@PhotonConnectionService
    }

    // Native methods for network operations
    private external fun nativeNetworkInit(fingerprint: ByteArray, dataDir: String, shadowDir: String, bootSecret: ByteArray, legacyBootSecret: ByteArray): Long
    private external fun nativeSetFcmToken(token: String, projectId: String)
    private external fun nativeNetworkDestroy(networkPtr: Long)
    private external fun nativeNetworkPoll(networkPtr: Long)  // Check for incoming messages, refresh peers
    private external fun nativeGetDevicePubkey(networkPtr: Long): String
    private external fun nativeCreateHeadless(networkPtr: Long, width: Int, height: Int, isSamsung: Boolean): Long  // the app with no screen (see sharedContext)
    private external fun nativeDestroyContext(contextPtr: Long)
    private external fun nativeProtocolBeat(): Long  // the watchdog's heartbeat read
    private external fun nativeServiceTick(contextPtr: Long)  // Headless advance_protocol on the Activity ctx (background delivery)
    private external fun nativeServicePollApkInstall(contextPtr: Long): String?  // The staged automatic update, while no screen shows and no wave is live (null otherwise)
    private external fun nativeServicePollWiped(contextPtr: Long): Boolean  // A wipe or release is done and its sweep finished, while no screen shows: end the process
    private external fun nativeInCallMode(): Boolean  // the Wave page's "Treat waves as phone calls" (waves.in_call, default on)

    // Session broadcast — VSF capsule carrying identity_seed + vault_seed + handle_proof.
    // Sticky broadcast survives uninstall/reinstall (OS holds it); dies on reboot (desired).
    // Seeds never leave Rust — nativeSendSessionBroadcast reads tohu::session() internally.
    private external fun nativeSendSessionBroadcast(context: android.content.Context)
    private external fun nativeClearSessionBroadcast(context: android.content.Context)
    private external fun nativeWaveAction(answer: Boolean)  // Answer/Decline from the wave notification → Rust's pending-action latch (the app tick drains it)
    private external fun nativeRoutePicked(id: String)  // The user picked this output on the route pill (Rust persists it per device and re-decides the usage)
    private external fun nativeWaveVolume(routeId: String, voice: Boolean, index: Int)  // The wave's volume changed on this route + usage (Rust keeps it per route)
    private external fun nativeAudioRoute(kind: Int, id: String)  // Route mirror: routed output device kind + calibration-profile identity (AudioDeviceCallback)
    private external fun nativeVolumeDb(db: Float)
    private external fun nativeMicInfo(unprocessedDeclared: Boolean, sensitivityDbfs: Float, desc: String)  // Volume mirror: STREAM_VOICE_CALL dB, at start + on VOLUME_CHANGED
    private external fun nativeAudioMic(id: String)  // Mic mirror: routed input identity (the voice-profile key)


    // Held for the service's whole life: Android DROPS WiFi multicast in the radio firmware unless
    // some app holds a MulticastLock — without it the LAN discovery beacons never reach Rust, so a
    // phone sitting NEXT TO its sibling on the same network fell back to the relay ("one device on
    // my network is going thru a relay", 2026-07-26). Battery cost is the multicast filter staying
    // open — the price of same-room discovery actually working.
    private var multicastLock: android.net.wifi.WifiManager.MulticastLock? = null
    // Held for the DURATION OF A WAVE only (field 2026-09-09, Emma+Nick LAN wave): without it the phone's WiFi power-save bunched the sender's datagrams and dropped them in consecutive PAIRS — 65 lost FEC windows on one side of a 53s wave on a 5ms LAN, the ladder flapping 16↔64 kbps, the jitter buffer peaking past a second and trimming hundreds of frames. LOW_LATENCY (API 29+) asks the driver to leave power-save; HIGH_PERF is the older equivalent.
    private var waveWifiLock: android.net.wifi.WifiManager.WifiLock? = null
    // The LOW_LATENCY mode is honoured only while the app is foreground AND THE SCREEN IS ON — and the proximity sensor turns the screen off at the ear (2026-09-09, Brittany/Nick: both phones held the low-latency lock, one side still lost 121 windows in pairs). HIGH_PERF has no screen condition; both are held for the wave.
    private var waveWifiPerfLock: android.net.wifi.WifiManager.WifiLock? = null

    private fun acquireWaveWifiLock() {
        try {
            val wifi = applicationContext.getSystemService(WIFI_SERVICE) as android.net.wifi.WifiManager
            val mode = if (android.os.Build.VERSION.SDK_INT >= 29) android.net.wifi.WifiManager.WIFI_MODE_FULL_LOW_LATENCY else android.net.wifi.WifiManager.WIFI_MODE_FULL_HIGH_PERF
            val lock = waveWifiLock ?: wifi.createWifiLock(mode, "photon-wave").also { it.setReferenceCounted(false); waveWifiLock = it }
            if (!lock.isHeld) lock.acquire()
            val perf = waveWifiPerfLock ?: wifi.createWifiLock(android.net.wifi.WifiManager.WIFI_MODE_FULL_HIGH_PERF, "photon-wave-perf").also { it.setReferenceCounted(false); waveWifiPerfLock = it }
            if (!perf.isHeld) perf.acquire()
            PhotonLog.i(TAG, "wave wifi locks held (" + (if (mode == android.net.wifi.WifiManager.WIFI_MODE_FULL_HIGH_PERF) "high-perf" else "low-latency") + " + high-perf)")
        } catch (e: Exception) { PhotonLog.w(TAG, "wave wifi lock acquire failed", e) }
    }

    private fun releaseWaveWifiLock() {
        try { waveWifiLock?.let { if (it.isHeld) it.release() } } catch (e: Exception) { PhotonLog.w(TAG, "wave wifi lock release failed", e) }
        try { waveWifiPerfLock?.let { if (it.isHeld) it.release() } } catch (e: Exception) { PhotonLog.w(TAG, "wave wifi perf lock release failed", e) }
    }

    override fun onCreate() {
        super.onCreate()
        PhotonLog.installCrashLogger()
        live = this
        createNotificationChannel()
        val wifi = applicationContext.getSystemService(WIFI_SERVICE) as android.net.wifi.WifiManager
        multicastLock = wifi.createMulticastLock("photon-lan").apply {
            setReferenceCounted(false)
            acquire()
        }
        PhotonLog.d(TAG, "Service created (multicast lock held)")
        registerAudioMirrors()
        reportPriorExits()
    }

    /** Calibration substrate (docs plan 2026-09-02): mirror the routed OUTPUT device + the `STREAM_VOICE_CALL` volume down to Rust, edge-driven — an AudioDeviceCallback for route changes and the system VOLUME_CHANGED broadcast for the knob. Rust keys calibration profiles on the route identity and scales the echo prediction by the dB delta from calibration time. */
    private fun registerAudioMirrors() {
        val am = getSystemService(AUDIO_SERVICE) as android.media.AudioManager
        am.registerAudioDeviceCallback(object : android.media.AudioDeviceCallback() {
            override fun onAudioDevicesAdded(added: Array<out android.media.AudioDeviceInfo>?) { pushRouteMirror() }
            override fun onAudioDevicesRemoved(removed: Array<out android.media.AudioDeviceInfo>?) { pushRouteMirror() }
        }, null)
        registerReceiver(object : android.content.BroadcastReceiver() {
            override fun onReceive(c: android.content.Context?, i: Intent?) {
                pushVolumeMirror()
                // THE ROUTE KEEPS ITS VOLUME (Nick 2026-09-29, "keeps the user chosen device, same with gain"): while a wave plays, the level the user sets is remembered for this route + usage.
                if (waveAudioRunning) {
                    try {
                        val am = getSystemService(AUDIO_SERVICE) as android.media.AudioManager
                        val stream = if (renderVoiceUsage) android.media.AudioManager.STREAM_VOICE_CALL else android.media.AudioManager.STREAM_MUSIC
                        nativeWaveVolume(lastRouteId, renderVoiceUsage, am.getStreamVolume(stream))
                    } catch (e: Throwable) { PhotonLog.w(TAG, "wave volume report failed: ${e.message}") }
                }
            }
        }, android.content.IntentFilter("android.media.VOLUME_CHANGED_ACTION"))
        pushRouteMirror()
        pushVolumeMirror()
    }

    /** The routed OUTPUT + INPUT identities, mirrored to Rust (calibration-profile key + the wave-screen route pill). While a wave holds a communication device, THAT device is the truth (2026-09-14: the old static ranking said "bt:X15" while the forced earpiece was actually playing); otherwise the static ranking mirrors Android's own media routing priority. */
    fun pushRouteMirror() {
        val am = getSystemService(AUDIO_SERVICE) as android.media.AudioManager
        val outs = am.getDevices(android.media.AudioManager.GET_DEVICES_OUTPUTS)
        var kind = -1
        var id = "unknown"
        // A media-usage render never reaches the earpiece: while a wave plays on media, the earpiece is not a candidate.
        val mediaWave = waveAudioRunning && !renderVoiceUsage
        fun rank(t: Int): Int = when (t) {
            android.media.AudioDeviceInfo.TYPE_BLUETOOTH_SCO, android.media.AudioDeviceInfo.TYPE_BLUETOOTH_A2DP, android.media.AudioDeviceInfo.TYPE_BLE_HEADSET, android.media.AudioDeviceInfo.TYPE_HEARING_AID -> 4
            android.media.AudioDeviceInfo.TYPE_WIRED_HEADSET, android.media.AudioDeviceInfo.TYPE_WIRED_HEADPHONES, android.media.AudioDeviceInfo.TYPE_USB_HEADSET -> 3
            android.media.AudioDeviceInfo.TYPE_BUILTIN_EARPIECE -> if (mediaWave) 0 else 2
            android.media.AudioDeviceInfo.TYPE_BUILTIN_SPEAKER -> 1
            else -> 0
        }
        // The communication device is the truth only for a voice-usage render; a media render follows Android's media routing.
        val comm = if (waveAudioRunning && renderVoiceUsage && Build.VERSION.SDK_INT >= 31) am.communicationDevice else null
        val dev = comm ?: outs.maxByOrNull { rank(it.type) }
        if (dev != null) {
            when (rank(dev.type)) {
                4 -> { kind = 3; id = "bt:${dev.productName}" }
                3 -> { kind = 2; id = "headset:${dev.productName}" }
                2 -> { kind = 1; id = "earpiece" }
                1 -> { kind = 0; id = "speaker" }
                else -> { kind = -1; id = "unknown:${dev.productName}" }
            }
        }
        lastRouteId = id
        try { nativeAudioRoute(kind, id) } catch (e: Throwable) { PhotonLog.w(TAG, "route mirror failed: ${e.message}") }
        // INPUT side (the voice-profile key): BT mic > wired mic > builtin.
        val ins = am.getDevices(android.media.AudioManager.GET_DEVICES_INPUTS)
        fun rankIn(t: Int): Int = when (t) {
            android.media.AudioDeviceInfo.TYPE_BLUETOOTH_SCO, android.media.AudioDeviceInfo.TYPE_BLE_HEADSET -> 3
            android.media.AudioDeviceInfo.TYPE_WIRED_HEADSET, android.media.AudioDeviceInfo.TYPE_USB_HEADSET -> 2
            android.media.AudioDeviceInfo.TYPE_BUILTIN_MIC -> 1
            else -> 0
        }
        val mic = ins.maxByOrNull { rankIn(it.type) }
        val micId = when (mic?.let { rankIn(it.type) } ?: 0) {
            3 -> "bt:${mic?.productName}"
            2 -> "headset:${mic?.productName}"
            1 -> "builtin-mic"
            else -> "builtin-mic"
        }
        try { nativeAudioMic(micId) } catch (e: Throwable) { PhotonLog.w(TAG, "mic mirror failed: ${e.message}") }
    }

    /** Which USAGE the Rust render stream actually opened with — reported by native code after every output open (wave_service_void renderUsageVoice/renderUsageMedia), so the volume mirror reads the stream that truly governs the wave instead of guessing from the route (field 2026-09-15: Nick's mirror said −32 dB while he heard the far side fine). */
    @Volatile var renderVoiceUsage = false
    // THE ROCKER FOLLOWS THE RENDER (field 2026-09-26, Emma's SM-N976V): a device whose vendor voice pipeline steals the fast path reopens the render on MEDIA usage, which plays from the loudspeaker under STREAM_MUSIC. The route side effects keyed on the requested earpiece alone left the rocker on STREAM_VOICE_CALL (maxed, governing nothing) and the proximity blank armed, while the wave played at a 7% media volume — silent with the rocker at the top. Every usage report re-runs the side effects so the rocker, the blank and the route pill follow the stream actually playing.
    fun renderUsageVoice() { renderVoiceUsage = true; applyRouteSideEffects() }
    fun renderUsageMedia() { renderVoiceUsage = false; applyRouteSideEffects() }
    /** The wave is truly at the ear: the earpiece is the routed communication device AND the render rides voice usage (the only usage that device carries). A media-usage render plays from the loudspeaker whatever the communication device says. */
    private fun atEar(): Boolean = earpieceRouted && renderVoiceUsage

    /** The routed volume in dB, mirrored to Rust: the stream that governs the RENDER TRACK'S ACTUAL USAGE (voice-communication on the earpiece fast path, media otherwise — native reports it, see renderVoiceUsage). The dB is the plain index ratio (20·log10(idx/max), floor −60): monotone, vendor-curve-free — getStreamVolumeDb's per-device curves returned −32 dB at audible settings on Nick's phone (2026-09-15), which poisoned the echo normalization and every level diagnosis. A member so the route change can call it (2026-09-12). */
    fun pushVolumeMirror() {
        val am = getSystemService(AUDIO_SERVICE) as android.media.AudioManager
        try {
            // Voice-communication usage is governed by the voice-call volume on EVERY route — earpiece and loudspeaker alike (no media fallback since 2026-09-29).
            val stream = if (renderVoiceUsage) android.media.AudioManager.STREAM_VOICE_CALL else android.media.AudioManager.STREAM_MUSIC
            val v = am.getStreamVolume(stream).toFloat()
            val max = am.getStreamMaxVolume(stream).toFloat().coerceAtLeast(1f)
            val db = if (v <= 0f) -60f else (20.0 * Math.log10((v / max).toDouble())).toFloat()
            nativeVolumeDb(db)
        } catch (e: Throwable) { PhotonLog.w(TAG, "volume mirror failed: ${e.message}") }
    }

    /** The system's account of every death the process could not witness itself — ANR, low-memory kill, native crash, explicit stop — logged at the NEXT start so it rides the next submission. The in-process panic hook + crash sidecar cover Rust panics with file and line; this covers everything that bypasses a hook entirely (SIGKILL has no hook), and for ANRs/native crashes attaches the system's own trace. Watermarked in prefs so each exit reports exactly once. API 30+; older devices keep sidecar-only coverage. */
    private fun reportPriorExits() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return
        try {
            val am = getSystemService(android.app.ActivityManager::class.java) ?: return
            val prefs = getSharedPreferences("photon_exit_watermark", MODE_PRIVATE)
            val watermark = prefs.getLong("last_reported", 0L)
            var newest = watermark
            for (exit in am.getHistoricalProcessExitReasons(packageName, 0, 8)) {
                if (exit.timestamp <= watermark) continue
                if (exit.timestamp > newest) newest = exit.timestamp
                val reason = when (exit.reason) {
                    android.app.ApplicationExitInfo.REASON_ANR -> "ANR"
                    android.app.ApplicationExitInfo.REASON_CRASH -> "CRASH"
                    android.app.ApplicationExitInfo.REASON_CRASH_NATIVE -> "CRASH_NATIVE"
                    android.app.ApplicationExitInfo.REASON_LOW_MEMORY -> "LOW_MEMORY"
                    android.app.ApplicationExitInfo.REASON_SIGNALED -> "SIGNALED(${exit.status})"
                    android.app.ApplicationExitInfo.REASON_EXIT_SELF -> "EXIT_SELF"
                    android.app.ApplicationExitInfo.REASON_USER_REQUESTED -> "USER_REQUESTED"
                    android.app.ApplicationExitInfo.REASON_USER_STOPPED -> "USER_STOPPED"
                    android.app.ApplicationExitInfo.REASON_PACKAGE_UPDATED -> "PACKAGE_UPDATED"
                    android.app.ApplicationExitInfo.REASON_PERMISSION_CHANGE -> "PERMISSION_CHANGE"
                    else -> "OTHER(${exit.reason})"
                }
                PhotonLog.i("ExitInfo", "PRIOR RUN DIED (system): reason=$reason importance=${exit.importance} pss=${exit.pss}KB rss=${exit.rss}KB at=${exit.timestamp} desc=${exit.description ?: ""}")
                // ANR / native-crash traces are the payload that names the stall or the frame — first 4KB is plenty for the log.
                if (exit.reason == android.app.ApplicationExitInfo.REASON_ANR) {
                    try {
                        exit.traceInputStream?.use { ts ->
                            val head = String(ts.readBytes().take(4096).toByteArray())
                            for (line in head.lineSequence().take(60)) PhotonLog.i("ExitInfo", "trace: $line")
                        }
                    } catch (_: Exception) {}
                }
                // A native crash's trace is debuggerd's binary tombstone: decode it (Tombstone.kt) into the signal, the abort message and the crashing thread's frames — logged as text those bytes were unreadable.
                if (exit.reason == android.app.ApplicationExitInfo.REASON_CRASH_NATIVE) {
                    try {
                        exit.traceInputStream?.use { ts ->
                            val bytes = ts.readBytes()
                            val lines = Tombstone.summarize(bytes)
                            if (lines.isEmpty()) PhotonLog.i("ExitInfo", "tombstone: ${bytes.size} bytes, not decodable")
                            for (line in lines) PhotonLog.i("ExitInfo", line)
                        }
                    } catch (e: Exception) { PhotonLog.w("ExitInfo", "tombstone read failed", e) }
                }
            }
            if (newest != watermark) prefs.edit().putLong("last_reported", newest).apply()
        } catch (e: Exception) {
            PhotonLog.w("ExitInfo", "exit-reason read failed", e)
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // Answer/Decline pressed ON the wave notification (docs/waves.md redesign 2026-08-30): hand the verdict to Rust (the app tick drains it into answer/decline on the UI thread), drop the notification, and — on answer — bring the Activity forward so the wave screen is in hand.
        when (intent?.action) {
            ACTION_ANSWER_WAVE, ACTION_DECLINE_WAVE -> {
                // Decline still arrives here (no UI needed). Answer now rides an ACTIVITY intent (see postWaveNotification) — this arm keeps handling it for any stale PendingIntent, but never tries to startActivity from a Service: Android 10+ silently drops that unless the app is already in the foreground, which is exactly "the notification went away and nothing came up" (field 2026-09-08).
                waveAction(intent.action == ACTION_ANSWER_WAVE)
                return START_STICKY
            }
        }
        // Extract fingerprint and data dirs from intent. shadowDir is "" if getExternalFilesDir returned null on the Activity side — Rust treats empty as "fall back to dataDir with shadow-suffix filename".
        // A START_STICKY restart (Android killed the process and brought the service back) or an FCM-woken start delivers NO extras — the network used to stay down forever then (field 2026-10-13). Everything the extras carry is recomputable here: the fingerprint is ANDROID_ID + user (DeviceFingerprint), the dirs are this app's own.
        val fingerprint = intent?.getByteArrayExtra("fingerprint")
            ?: try { DeviceFingerprint.gather(this).fingerprint } catch (e: Throwable) { PhotonLog.w(TAG, "fingerprint recompute failed", e); null }
        val dataDir = intent?.getStringExtra("dataDir") ?: filesDir.absolutePath
        val shadowDir = intent?.getStringExtra("shadowDir") ?: (getExternalFilesDir(null)?.absolutePath ?: "")
        val headlessStart = intent?.getByteArrayExtra("fingerprint") == null

        if (fingerprint != null && dataDir != null && networkPtr == 0L) {
            // Per-boot secret for the session capsule's boot-lock (wairua): the app-private session file is FBE-sandbox-protected, so this value only needs to be per-boot-STABLE, not secret. Settings.Global.BOOT_COUNT is readable with no permission on every ROM, unlike /proc/sys/kernel/random/boot_id which locked-down Samsung SELinux blocks from untrusted_app (which silently broke session persistence there: re-attest on every app restart) — but the count also moves on a userspace restart, so it is the fallback, not the first choice. Prefix-tagged so it can never collide with a raw boot_id string.
            // PREFER the kernel boot_id where SELinux lets us read it: it changes only when the kernel boots (a power cycle), while BOOT_COUNT is also bumped by a userspace restart (the framework restarting without a reboot) — Jeff's phone, 14 days up, lost its session to one and had to re-attest (2026-10-21). These are the same bytes tohu reads itself.
            val bootCount: ByteArray? = try {
                "bootcount:${android.provider.Settings.Global.getInt(contentResolver, "boot_count", 0)}".toByteArray()
            } catch (e: Exception) { null }
            val bootId: ByteArray? = try {
                java.io.File("/proc/sys/kernel/random/boot_id").readText().trim().takeIf { it.isNotEmpty() }?.toByteArray()
            } catch (e: Throwable) { null }
            val bootSecret = bootId ?: bootCount ?: run {
                // No boot_id and no BOOT_COUNT (pre-API-24 or a stripped ROM): fall back to a per-install random persisted in prefs. Stable across restarts AND reboots (so a reboot won't force re-attest), which is a weaker forward-secrecy posture than the boot-lock but strictly better than being logged out constantly.
                val prefs = getSharedPreferences("photon_boot", MODE_PRIVATE)
                var s = prefs.getString("secret", null)
                if (s == null) { s = java.util.UUID.randomUUID().toString(); prefs.edit().putString("secret", s).apply() }
                "installsecret:$s".toByteArray()
            }
            // The count an earlier build sealed the session under: tohu opens that capsule with it once and re-seals it under boot_id, so this update costs nobody a re-attest. A real reboot changes the count too.
            val legacyBootSecret = if (bootId != null && bootCount != null) bootCount else ByteArray(0)
            // Initialize network stack
            networkPtr = nativeNetworkInit(fingerprint, dataDir, shadowDir, bootSecret, legacyBootSecret)
            if (networkPtr != 0L) {
                devicePubkeyHex = nativeGetDevicePubkey(networkPtr)
                PhotonLog.d(TAG, "Network initialized, device: ${devicePubkeyHex.take(16)}...")
                startNetworkPolling()
                if (headlessStart) PhotonLog.i(TAG, "service started with no screen (restart or wake) — network up from recomputed material")
                // Hand the FCM bell material to Rust: the ping cycle publishes `fcm:<project>:<token>`
                // to the worker's bell registry so a sender can wake this phone from deep Doze
                // (docs/reachability-doorbell.md). Project id comes off the baked google-services.json
                // — a fork's tenant flows thru without code changes. Rotation lands via onNewToken.
                try {
                    val projectId = com.google.firebase.FirebaseApp.getInstance().options.projectId ?: ""
                    if (projectId.isNotEmpty()) {
                        com.google.firebase.messaging.FirebaseMessaging.getInstance().token
                            .addOnSuccessListener { token ->
                                if (!token.isNullOrEmpty()) nativeSetFcmToken(token, projectId)
                            }
                        // Release-notice fan-out: one topic send from the worker reaches every subscriber (docs/reachability-doorbell.md + updates.md). Subscription is idempotent.
                        com.google.firebase.messaging.FirebaseMessaging.getInstance().subscribeToTopic("updates")
                    }
                } catch (e: Exception) {
                    PhotonLog.w(TAG, "FCM token fetch failed (no Play services?)", e)
                }
            } else {
                // The native side refused to mint an identity (the device root was unreadable, see select_android_root); networkPtr stays 0 and the next service start tries again.
                PhotonLog.e(TAG, "Failed to initialize network — the device root was not readable; retrying at the next start")
            }
        }

        // EXPLICIT dataSync-only foreground type at launch. The two-arg startForeground inherits the manifest's FULL type set (dataSync|microphone), and Android 14 (targetSDK 34) hard-rejects a microphone-type FGS start without RECORD_AUDIO granted + the app in an eligible state — which is every fresh launch now that the mic prompt is deferred to the first wave (launch crash on Android 14 Samsungs, field 2026-08-19; pre-14 devices don't enforce and were fine). The mic type is ADDED at wave time by promoteForeground(true) in startCapture and dropped again at stopWaveAudio.
        promoteForeground(false)
        // No screen alive: build the app headless now, so the protocol runs from this moment rather than waiting for the user to open Photon.
        if (PhotonActivity.live == null) ensureHeadless("service start with no screen")
        return START_STICKY
    }

    /** Build the app with no screen, if nothing holds one and the network is up. Main thread (the app's single-threaded contract). A screen that is merely starting (live set, native not yet built) builds its own instead. */
    fun ensureHeadless(reason: String) {
        mainHandler.post {
            if (sharedContext != 0L || networkPtr == 0L || PhotonActivity.live != null) return@post
            val dm = resources.displayMetrics
            val samsung = Build.MANUFACTURER.equals("samsung", ignoreCase = true)
            val ptr = try { nativeCreateHeadless(networkPtr, dm.widthPixels, dm.heightPixels, samsung) } catch (e: Throwable) { PhotonLog.w(TAG, "headless build failed", e); 0L }
            if (ptr != 0L) {
                sharedContext = ptr
                PhotonLog.i(TAG, "headless: app context up ($reason)")
                requestServiceTick()
            }
        }
    }

    /** The FCM doorbell: make sure there is an app and a network, then tick. */
    fun wakeFromDoorbell() {
        ensureHeadless("doorbell wake")
        requestServiceTick()
    }

    /** (Re)assert the foreground notification with explicit FGS types: dataSync always, microphone only when a wave is actively capturing (withMic). API 29- has no typed startForeground; the MICROPHONE constant is API 30+. SecurityException is caught, not fatal: an ineligible mic promotion (e.g., backgrounded edge) degrades to listen-only instead of crashing the whole app. */
    private fun promoteForeground(withMic: Boolean) {
        val notification = buildNotification()
        try {
            if (Build.VERSION.SDK_INT >= 29) {
                // REMOTE MESSAGING on Android 14+ (2026-11-01, Brittany's phone: ForegroundServiceDidNotStopInTimeException — Android 15 allows a dataSync service six hours a day and then kills the app). remoteMessaging is the type for carrying messages between devices and has no daily limit; older releases keep dataSync, which had none either.
                var types = if (Build.VERSION.SDK_INT >= 34) ServiceInfo.FOREGROUND_SERVICE_TYPE_REMOTE_MESSAGING else ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
                if (withMic && Build.VERSION.SDK_INT >= 30) {
                    types = types or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
                }
                // A beam adds the camera type for exactly as long as the camera is open (docs/beams.md).
                if (beamRunning && Build.VERSION.SDK_INT >= 30) {
                    types = types or ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA
                }
                startForeground(NOTIFICATION_ID, notification, types)
            } else {
                startForeground(NOTIFICATION_ID, notification)
            }
        } catch (e: Exception) {
            PhotonLog.w(TAG, "startForeground(withMic=$withMic) rejected — continuing degraded", e)
        }
    }

    /** Android 15's time limit on a foreground type (dataSync, which only a pre-14 start uses now): the system asks the service to stop and kills the app if it has not within seconds. Stop cleanly instead of crashing; the next screen or doorbell starts it again. */
    override fun onTimeout(startId: Int, fgsType: Int) {
        PhotonLog.w(TAG, "foreground time limit reached (type $fgsType) — stopping the service rather than being killed")
        stopSelf()
    }

    override fun onBind(intent: Intent?): IBinder = binder

    override fun onDestroy() {
        live = null
        PhotonLog.d(TAG, "Service destroying")
        stopBeamCapture()
        // The last holder out frees the app: a screen still attached keeps it (and frees it on its own destroy).
        if (!activityAttached && sharedContext != 0L) {
            val p = sharedContext
            sharedContext = 0L
            try { nativeDestroyContext(p) } catch (_: Throwable) {}
        }
        multicastLock?.release()
        multicastLock = null
        stopNetworkPolling()
        if (networkPtr != 0L) {
            nativeNetworkDestroy(networkPtr)
            networkPtr = 0
        }
        super.onDestroy()
    }

    /**
     * Broadcast the session capsule as a sticky broadcast so it survives reinstall.
     * Called after successful attestation. Rust reads the seeds from tohu::session() — they
     * never surface in Kotlin.
     */
    fun sendSessionBroadcast() {
        nativeSendSessionBroadcast(this)
    }

    /**
     * Re-post the sticky session broadcast ONLY if the OS has evicted it (Samsung drops stickies
     * aggressively). Reads it first and skips the re-post when it's still present, so the periodic
     * freshness check never churns a broadcast that's already there. Safe when signed out: the
     * native send no-ops when tohu::session() is None.
     */
    fun ensureSessionBroadcast() {
        if (readSessionBroadcast() == null) {
            PhotonLog.d(TAG, "session sticky missing — re-posting")
            sendSessionBroadcast()
        }
    }

    /**
     * Remove the sticky session broadcast. Called on logout / vault nuke.
     */
    fun clearSessionBroadcast() {
        nativeClearSessionBroadcast(this)
        PhotonLog.d(TAG, "Session broadcast cleared")
    }

    /**
     * Read the sticky session broadcast from the OS (query without registering a receiver).
     * Returns the raw VSF bytes, or null if no broadcast is present.
     */
    fun readSessionBroadcast(): ByteArray? {
        val filter = android.content.IntentFilter(SESSION_ACTION)
        @Suppress("UnspecifiedRegisterReceiverFlag")
        val intent = registerReceiver(null, filter) ?: return null
        return intent.getByteArrayExtra(SESSION_EXTRA_VSF)
    }

    /**
     * Get the native network context pointer for the Activity to use.
     * Returns 0 if not initialized yet.
     */
    fun getNetworkPtr(): Long = networkPtr

    /**
     * Check if network is initialized and ready.
     */
    fun isNetworkReady(): Boolean = networkPtr != 0L

    /**
     * The Activity hands us its native context ptr once the fluor shell + PhotonApp exist, and retracts
     * it (0) in onDestroy before freeing. We only ever tick a ptr the Activity currently vouches is live.
     */
    /** Kept for the screen's existing call sites: the shared context IS the screen's context now. 0 = the screen let go (the app stays, headless). */
    fun setActivityContextPtr(ptr: Long) {
        if (ptr != 0L) sharedContext = ptr
    }

    /**
     * Called FROM RUST (the status RX worker, via the service global-ref) whenever an inbound StatusUpdate
     * lands, so the protocol advances (CLUTCH ceremony, chain, ACKs) even while the Activity is
     * backgrounded and its Choreographer has stopped calling tick. Grabs a brief PARTIAL_WAKE_LOCK so the
     * CPU is scheduled to run the tick, drives the headless advance_protocol via nativeServiceTick, then
     * releases. No-op if the Activity context isn't set (destroyed / not yet created) — that native side
     * also skips if a foreground draw is concurrently in progress (the onResume overlap). Any thread.
     * See docs/background-tick.md.
     */
    // ONE THREAD OWNS THE APP (field 2026-09-12 00:25, SIGABRT "invalid chunk state when deallocating" on Thread-275): this used to run nativeServiceTick on whatever thread asked — a status update on the NETWORK thread called straight thru JNI into advance_protocol while the UI thread was mid-tick, two threads mutating the same app state, and the allocator caught the double free. The tick now posts to the main looper, the same thread the Activity's frame tick runs on, so the two are serialized by construction; a pending post coalesces.
    private val mainHandler = Handler(Looper.getMainLooper())
    @Volatile private var servicePending = false
    fun requestServiceTick() {
        if (sharedContext == 0L) {
            // No app at all: build one (no screen) rather than ticking nothing — the silent no-op that left a phone dark for days.
            if (PhotonActivity.live == null) ensureHeadless("tick asked with no app")
            return
        }
        if (servicePending) return
        servicePending = true
        mainHandler.post {
            servicePending = false
            val ptr = sharedContext
            if (ptr == 0L) return@post
            try {
                wakeLock.acquire(2_000L)  // safety-net timeout; the tick is milliseconds
                nativeServiceTick(ptr)
                // A wipe or release that finished while no screen shows ends Photon from here, as the screen's -3 would: the capsule, the task, the service, the process.
                if (!PhotonActivity.inForeground && nativeServicePollWiped(ptr)) {
                    PhotonLog.d(TAG, "Wiped while backgrounded; closing Photon")
                    clearSessionBroadcast()
                    PhotonActivity.live?.finishAndRemoveTask()
                    stopSelf()
                    android.os.Process.killProcess(android.os.Process.myPid())
                }
                // THE SWAP IN A POCKET (Nick 2026-11-04): a staged automatic update installs from here, the moment it is staged, while no screen shows and no wave is live; the native side refuses during a wave (take_apk_install). On the app's own thread, like the tick.
                if (!PhotonActivity.inForeground) {
                    nativeServicePollApkInstall(ptr)?.let { apk ->
                        Thread({
                            try {
                                PhotonSelfUpdate.installSession(this, apk)
                            } catch (e: Exception) {
                                // No dialog from the background: an install that needs the human waits for their own Update press on the screen.
                                PhotonLog.e("Update", "background install session failed (${e.message}) — the next Update press on the screen installs it")
                            }
                        }, "photon-install").start()
                    }
                }
            } catch (e: Exception) {
                PhotonLog.w(TAG, "requestServiceTick failed", e)
            } finally {
                if (wakeLock.isHeld) wakeLock.release()
            }
        }
    }

    private fun startNetworkPolling() {
        if (isPolling) return
        isPolling = true

        networkThread = HandlerThread("PhotonNetwork").apply { start() }
        networkHandler = Handler(networkThread!!.looper)

        val pollRunnable = object : Runnable {
            override fun run() {
                if (networkPtr != 0L && isPolling) {
                    nativeNetworkPoll(networkPtr)
                    // While backgrounded, the Activity's Choreographer has stopped calling tick, so the
                    // protocol (presence pings, CLUTCH ceremony, chain/ACK) would stall. Drive a headless
                    // advance_protocol from this self-scheduled poll instead — it keeps pinging (so pongs
                    // keep arriving) and drains inbound traffic without the screen on. Foregrounded, the
                    // live draw already does this, so we skip (the native guard would make us skip anyway).
                    // The RX-triggered requestServiceTick still fires on inbound packets for lower latency;
                    // this periodic drive is what keeps the send side alive so there's traffic to react to.
                    // See docs/background-tick.md.
                    if (!PhotonActivity.inForeground) {
                        requestServiceTick()
                        watchdog()
                    }
                    networkHandler?.postDelayed(this, POLL_INTERVAL_MS)
                }
            }
        }
        networkHandler?.post(pollRunnable)
        PhotonLog.d(TAG, "Network polling started")
    }

    private var lastBeat = -1L
    private var stalePolls = 0

    /** THE WATCHDOG (Nick 2026-10-13: "a watchdog on Android similar to how Lumis handles a similar problem"). Runs on the existing background poll, counted in polls: no app → build it headless; a protocol heartbeat that stops moving → log, and past WATCHDOG_EXIT_POLLS (the main thread wedged for minutes) exit the process so START_STICKY restarts the service, which now comes back headless with the network up. */
    private fun watchdog() {
        if (sharedContext == 0L) {
            if (PhotonActivity.live == null) ensureHeadless("watchdog: no app context")
            return
        }
        val beat = try { nativeProtocolBeat() } catch (_: Throwable) { return }
        if (beat != lastBeat) {
            if (stalePolls >= WATCHDOG_WARN_POLLS) PhotonLog.i(TAG, "watchdog: protocol heartbeat moving again after $stalePolls polls")
            lastBeat = beat
            stalePolls = 0
            return
        }
        stalePolls++
        if (stalePolls == WATCHDOG_WARN_POLLS) PhotonLog.w(TAG, "watchdog: no protocol pass for $stalePolls polls while backgrounded — ticks are being asked for but not running")
        if (stalePolls >= WATCHDOG_EXIT_POLLS) {
            PhotonLog.e(TAG, "watchdog: protocol stalled $stalePolls polls — exiting so the service restarts headless")
            android.os.Process.killProcess(android.os.Process.myPid())
        }
    }

    private fun stopNetworkPolling() {
        isPolling = false
        networkHandler?.removeCallbacksAndMessages(null)
        networkThread?.quitSafely()
        networkThread = null
        networkHandler = null
        PhotonLog.d(TAG, "Network polling stopped")
    }

    private fun createNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            // IMPORTANCE_MIN = the legal minimum for a foreground service: NO status-bar icon, silent, collapsed under the shade's quiet section. The OS mandates the notification EXIST (it's the contract that keeps the service scheduled); this is as invisible as it gets. On Android 13+ the user can additionally swipe it away and the service keeps running.
            val channel = NotificationChannel(
                CHANNEL_ID,
                "Connection Status",
                NotificationManager.IMPORTANCE_MIN
            ).apply {
                description = "Quiet indicator that Photon is maintaining a secure connection"
                setShowBadge(false)
                // Off the lock screen entirely — a background-connection indicator has no business there.
                lockscreenVisibility = Notification.VISIBILITY_SECRET
            }
            val manager = getSystemService(NotificationManager::class.java)
            manager.createNotificationChannel(channel)
        }
    }

    private fun buildNotification(): Notification {
        val pendingIntent = PendingIntent.getActivity(
            this,
            0,
            Intent(this, PhotonActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE
        )

        val statusText = if (networkPtr != 0L) {
            "Secure connection active"
        } else {
            "Connecting..."
        }

        // As invisible as the FGS contract allows (Nick 2026-09-08, researched): MIN channel (no status-bar icon, collapsed quiet section), ongoing=FALSE so Android 13/14+ users can swipe it away for good — the service keeps running; pre-13 pins FGS notifications regardless of this flag. VISIBILITY_SECRET keeps it off the lock screen; DEFERRED keeps it from flashing at every boot (the system shows it lazily, if at all). The notification must EXIST (API 26+ FGS contract — the alternative is doorbell-first delivery thru Google, rejected: the socket stays sovereign); everything else is minimized.
        val builder = NotificationCompat.Builder(this, CHANNEL_ID)
            .setContentTitle("Photon")
            .setContentText(statusText)
            .setSmallIcon(android.R.drawable.ic_dialog_info)
            .setContentIntent(pendingIntent)
            .setOngoing(false)
            .setPriority(NotificationCompat.PRIORITY_MIN)
            .setSilent(true)
            .setShowWhen(false)
            .setVisibility(NotificationCompat.VISIBILITY_SECRET)
        if (Build.VERSION.SDK_INT >= 31) {
            builder.foregroundServiceBehavior = NotificationCompat.FOREGROUND_SERVICE_DEFERRED
        }
        return builder.build()
    }

    /**
     * Post the "new message" notification, sounding + buzzing the SENDER's per-contact chirp. Called
     * FROM RUST (the status RX worker, via the global-ref registered in nativeNetworkInit) on any
     * thread. Suppressed while the Activity is visible (the user is already looking at the app; in-app
     * presentation owns that case).
     *
     * The channel is SILENT (no channel sound/vibration) — this method plays the sound and haptic
     * ITSELF: [wav] (mono 16-bit PCM the Rust chirp crate rendered) via AudioTrack, and [timings] /
     * [amplitudes] (the matching amplitude envelope) via VibrationEffect.createWaveform. That's the
     * "app plays it after wake" path: the tone is per-contact, the OS default never fires, and it works
     * even from deep Doze once the process is scheduled. A fixed notification id collapses a burst into
     * one entry. [sender] / [text] are the real display name and decrypted message BY DESIGN: Rust now
     * fires this post-decrypt (the pre-decrypt worker no longer notifies at all), and hiding content on
     * the lock screen is the OS's job via its per-app sensitive-content setting. The sender key still
     * never crosses — only its rendered audio/haptic and the display name do.
     */
    fun postMessageNotification(wav: ByteArray, timings: LongArray, amplitudes: IntArray, sender: String, text: String, conversation: String) {
        // No foreground bail here: RUST owns the suppression decision (it calls this only when the
        // user is NOT looking at the sender's conversation — see photon_app's `looking` gate). The
        // old blanket inForeground return silenced messages from everyone else while the app was
        // open on any other screen.

        // The Activity normally creates the silent channel first, but be self-sufficient: creation is
        // idempotent, and it MUST match the Activity's silent definition (setSound(null)/no vibration)
        // — whichever creates it first wins, and its sound/vibration are then immutable.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channel = NotificationChannel(
                PhotonActivity.CHANNEL_ID,
                PhotonActivity.CHANNEL_NAME,
                NotificationManager.IMPORTANCE_HIGH
            ).apply {
                description = "Photon message notifications"
                setSound(null, null)
                enableVibration(false)
            }
            getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
        }

        // The tap opens THIS notification's conversation: the id rides the intent, and FLAG_UPDATE_CURRENT keeps the one banner pointing at its newest sender (a cached intent with stale extras opened the wrong one, or none).
        val tapIntent = Intent(this, PhotonActivity::class.java).putExtra(EXTRA_RUN_NONCE, RUN_NONCE)
        if (conversation.isNotEmpty()) {
            tapIntent.putExtra(EXTRA_OPEN_CONVERSATION, conversation)
        }
        val pendingIntent = PendingIntent.getActivity(
            this,
            0,
            tapIntent,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )
        val notification = NotificationCompat.Builder(this, PhotonActivity.CHANNEL_ID)
            .setContentTitle(sender)
            .setContentText(text)
            .setSmallIcon(android.R.drawable.ic_dialog_email)
            .setContentIntent(pendingIntent)
            .setAutoCancel(true)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .build()
        getSystemService(NotificationManager::class.java).notify(MESSAGE_NOTIFICATION_ID, notification)

        playChirp(wav)
        vibrateChirp(timings, amplitudes)
    }

    /**
     * Post the departure-request notification (owner, 2026-11-10): a device of the person's fleet asks
     * to leave, and every fleet device asks the person. Called FROM RUST once per request. The tap opens
     * the Fleet page with the request's Approve and Deny ready (EXTRA_OPEN_FLEET, behind this run's
     * nonce like every PendingIntent this app builds). Its own id, so it never replaces a message's
     * banner; the message channel, so the person's notification settings for Photon apply.
     */
    fun postFleetNotification(title: String, text: String) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channel = NotificationChannel(
                PhotonActivity.CHANNEL_ID,
                PhotonActivity.CHANNEL_NAME,
                NotificationManager.IMPORTANCE_HIGH
            ).apply {
                description = "Photon message notifications"
                setSound(null, null)
                enableVibration(false)
            }
            getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
        }
        val tapIntent = Intent(this, PhotonActivity::class.java)
            .putExtra(EXTRA_RUN_NONCE, RUN_NONCE)
            .putExtra(EXTRA_OPEN_FLEET, true)
        // Request code 1: its own PendingIntent, so FLAG_UPDATE_CURRENT here never rewrites the message banner's extras (request code 0).
        val pendingIntent = PendingIntent.getActivity(
            this,
            1,
            tapIntent,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )
        val notification = NotificationCompat.Builder(this, PhotonActivity.CHANNEL_ID)
            .setContentTitle(title)
            .setContentText(text)
            .setStyle(NotificationCompat.BigTextStyle().bigText(text))
            .setSmallIcon(android.R.drawable.ic_dialog_info)
            .setContentIntent(pendingIntent)
            .setAutoCancel(true)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .build()
        getSystemService(NotificationManager::class.java).notify(FLEET_NOTIFICATION_ID, notification)
    }

    /** Play the chirp WAV (mono 16-bit PCM) on the NOTIFICATION audio stream via AudioTrack. Fire-and-
     *  forget on the service's own thread; any failure (no output route, malformed clip) is logged, never
     *  fatal — a missing sound must not take the service down. The 44-byte WAV header is skipped; the rest
     *  is streamed as PCM16. Sample rate is read from the header so it tracks the chirp crate's rate. */
    /** Foreground ring (called from Rust): the full-screen in-app ring panel is on screen, so ONLY the relationship ring chirp + haptic play — no notification (a heads-up banner used to cover the old top-bar Answer button). */
    fun playRingAlert(wav: ByteArray, timings: LongArray, amplitudes: IntArray, gapMs: Int) {
        startRingLoop(wav, gapMs)
        vibrateChirp(timings, amplitudes, repeat = true)
    }

    /** Answer/Decline verdict from either the notification action or the Activity that the Answer action launched: latch it for Rust (the app tick drains it into answer/decline on the UI thread), drop the notification, and kick a tick so a backgrounded process acts NOW. */
    fun waveAction(answer: Boolean) {
        nativeWaveAction(answer)
        cancelWaveNotification()
        requestServiceTick()
    }

    // Proximity wake lock for an in-hand wave: screen off against the ear, back on when the phone comes away — the OS handles the sensor, we only hold the lock for the wave's duration. Not every device supports the level; then it stays null and the screen simply stays lit.
    private val proximityLock: PowerManager.WakeLock? by lazy {
        val pm = getSystemService(POWER_SERVICE) as PowerManager
        if (pm.isWakeLockLevelSupported(PowerManager.PROXIMITY_SCREEN_OFF_WAKE_LOCK)) {
            pm.newWakeLock(PowerManager.PROXIMITY_SCREEN_OFF_WAKE_LOCK, "photon:waveProximity").apply { setReferenceCounted(false) }
        } else {
            PhotonLog.i(TAG, "waveAudio: no proximity wake lock on this device — screen stays on during waves")
            null
        }
    }

    /** Backgrounded/locked ring (called from Rust): the OS's blessed incoming-wave surface — CATEGORY_CALL, fullScreenIntent (locked phone launches straight into the in-app ring panel), Answer/Decline actions ON the notification so nothing can cover them, ongoing (only a stop edge cancels it — see cancelWaveNotification). */
    fun postWaveNotification(wav: ByteArray, timings: LongArray, amplitudes: IntArray, sender: String, text: String, gapMs: Int) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            // Waves get their OWN channel (field 2026-09-08: Brittany's ring posted silently with no heads-up and no full-screen). Reusing the message channel meant inheriting whatever importance the user (or Android's notification cooldown) had degraded it to — channel importance is CACHED from first creation and an app can never raise it back, so re-declaring IMPORTANCE_HIGH on the shared id was a no-op. A fresh wave-only channel starts at HIGH, and a user silencing messages no longer silences waves.
            val channel = NotificationChannel(
                WAVE_CHANNEL_ID,
                "Photon waves",
                NotificationManager.IMPORTANCE_HIGH
            ).apply {
                description = "Incoming waves"
                setSound(null, null) // the per-contact ring rides our own looping track, not the channel sound
                enableVibration(false)
            }
            getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
        }
        // The full-screen surface: flagged so PhotonActivity shows over the keyguard and turns the screen on (without those the FSI launched BEHIND the lock — vibration and ring with a dark screen, field 2026-09-08).
        // FLAG_UPDATE_CURRENT on both Activity intents: the system keeps a PendingIntent by its request code and base intent, extras aside, so without it a ring after a process restart would carry the previous run's nonce and the Activity would ignore it.
        val fullScreen = PendingIntent.getActivity(
            this,
            1,
            Intent(this, PhotonActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
                .putExtra(EXTRA_RUN_NONCE, RUN_NONCE)
                .putExtra(EXTRA_INCOMING_WAVE, true),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )
        // Answer is an ACTIVITY intent: a notification action may start an Activity where a Service may not, so the tap both answers (the Activity forwards the verdict here) and lands on the wave screen.
        val answer = PendingIntent.getActivity(
            this,
            2,
            Intent(this, PhotonActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
                .putExtra(EXTRA_RUN_NONCE, RUN_NONCE)
                .putExtra(EXTRA_INCOMING_WAVE, true)
                .putExtra(EXTRA_WAVE_ACTION, "answer"),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )
        val decline = PendingIntent.getService(
            this,
            3,
            Intent(this, PhotonConnectionService::class.java).setAction(ACTION_DECLINE_WAVE),
            PendingIntent.FLAG_IMMUTABLE
        )
        val notification = NotificationCompat.Builder(this, WAVE_CHANNEL_ID)
            .setContentTitle(sender)
            .setContentText(text)
            .setSmallIcon(android.R.drawable.sym_action_call)
            .setCategory(NotificationCompat.CATEGORY_CALL)
            .setPriority(NotificationCompat.PRIORITY_MAX)
            .setOngoing(true)
            .setAutoCancel(false)
            .setContentIntent(fullScreen)
            .setFullScreenIntent(fullScreen, true)
            .addAction(0, "Decline", decline)
            .addAction(0, "Answer", answer)
            .build()
        val nm = getSystemService(NotificationManager::class.java)
        nm.notify(WAVE_NOTIFICATION_ID, notification)
        // Android 14+ gates full-screen intents behind a user-grantable special access; when it's denied the FSI is silently stripped and the wave is just a shade entry. Log the truth so a field pull names it (the fix is Settings → Apps → Photon → "full-screen notifications").
        val fsi = if (Build.VERSION.SDK_INT >= 34) nm.canUseFullScreenIntent() else true
        // Remembered for the screen: the next time the person is in the app it opens the one switch that lets a ring reach the lock screen (Jeff's S25 Ultra, 2026-12-03: every ring was a shade entry and the lock screen stayed black).
        fullScreenDenied = !fsi
        PhotonLog.i(TAG, "wave notification posted (channel=$WAVE_CHANNEL_ID fullScreenIntent=${if (fsi) "granted" else "DENIED - shade only"})")
        startRingLoop(wav, gapMs)
        vibrateChirp(timings, amplitudes, repeat = true)
    }

    /** Open a URL in the user's browser — the Intent bridge the consent dialog and the About weblink ride (Rust gates on user consent BEFORE calling; this fires only after the human said Open). FLAG_ACTIVITY_NEW_TASK because a Service context has no task of its own. Logged-not-fatal: no browser / bad URI must never take the service down. */
    fun openUrl(url: String) {
        try {
            val intent = Intent(Intent.ACTION_VIEW, android.net.Uri.parse(url))
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            startActivity(intent)
            PhotonLog.i(TAG, "openUrl: fired (${url.length} chars)")
        } catch (e: Exception) {
            PhotonLog.w(TAG, "openUrl failed", e)
        }
    }

    /** Save a file the user asked for (an attachment, a wave recording) where they can FIND it and every other app can open it (Nick 2026-09-28: "somewhere sane and shared"): the public Downloads folder, under Photon/. API 29+ goes thru MediaStore (no permission needed); older releases write the public directory directly (needs the legacy storage permission, maxSdk 28). Copies `src` (a staging file Rust landed); returns the user-facing location, or "" on failure. */
    fun saveToDownloads(src: String, name: String): String {
        return try {
            val ext = name.substringAfterLast('.', "").lowercase()
            val mime = android.webkit.MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "application/octet-stream"
            val sub = android.os.Environment.DIRECTORY_DOWNLOADS + "/Photon"
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                val values = android.content.ContentValues().apply {
                    put(android.provider.MediaStore.MediaColumns.DISPLAY_NAME, name)
                    put(android.provider.MediaStore.MediaColumns.MIME_TYPE, mime)
                    put(android.provider.MediaStore.MediaColumns.RELATIVE_PATH, sub)
                    put(android.provider.MediaStore.MediaColumns.IS_PENDING, 1)
                }
                val uri = contentResolver.insert(android.provider.MediaStore.Downloads.EXTERNAL_CONTENT_URI, values) ?: return ""
                contentResolver.openOutputStream(uri)?.use { out -> java.io.File(src).inputStream().use { it.copyTo(out) } } ?: run {
                    contentResolver.delete(uri, null, null)
                    return ""
                }
                values.clear()
                values.put(android.provider.MediaStore.MediaColumns.IS_PENDING, 0)
                contentResolver.update(uri, values, null, null)
            } else {
                @Suppress("DEPRECATION")
                val dir = java.io.File(android.os.Environment.getExternalStoragePublicDirectory(android.os.Environment.DIRECTORY_DOWNLOADS), "Photon")
                dir.mkdirs()
                java.io.File(src).copyTo(java.io.File(dir, name), overwrite = true)
            }
            PhotonLog.i(TAG, "saveToDownloads: $sub/$name ($mime)")
            "$sub/$name"
        } catch (e: Exception) {
            PhotonLog.w(TAG, "saveToDownloads failed", e)
            ""
        }
    }

    /** Ring-stop edge (answered anywhere, declined, origin hangup): tear the ongoing wave notification down. */
    fun cancelWaveNotification() {
        getSystemService(NotificationManager::class.java).cancel(WAVE_NOTIFICATION_ID)
        stopRingLoop()
    }

    /** The looping ring track: a phone rings until answered, so unlike the one-shot message ding this
     *  track repeats. The clip Rust hands over is ONE cadence (chirp's doublet) with no trailing
     *  silence — `gapMs` of zeros is appended HERE so the repeat gap costs a local memset instead of
     *  2 s of zeros marshalled across JNI on every ring. MODE_STATIC + setLoopPoints(-1) loops it in
     *  the audio HAL: no timer, no wakeup, seamless. Stopped only by a ring-stop edge
     *  (cancelWaveNotification — answered here, answered/declined by a sibling, origin hangup). */
    private var ringTrack: AudioTrack? = null

    private fun startRingLoop(wav: ByteArray, gapMs: Int) {
        stopRingLoop() // a re-posted offer replaces the loop rather than stacking a second one
        if (wav.size <= 44) return
        // ALREADY IN A WAVE: a second ring is a call-waiting tick, not a ringtone over the voice in your ear — one soft cadence on the wave's own stream (playChirp's in-wave path), never a loop.
        if (waveAudioRunning) { playChirp(wav); return }
        try {
            val sampleRate = (wav[24].toInt() and 0xFF) or
                ((wav[25].toInt() and 0xFF) shl 8) or
                ((wav[26].toInt() and 0xFF) shl 16) or
                ((wav[27].toInt() and 0xFF) shl 24)
            val pcm = wav.copyOfRange(44, wav.size)
            // 2 bytes/frame (mono 16-bit); the gap is silence, so a zero-filled tail is the whole of it.
            val gapBytes = (gapMs.toLong() * sampleRate / 1000L).toInt() * 2
            val buf = ByteArray(pcm.size + gapBytes)
            pcm.copyInto(buf)
            val attrs = AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_NOTIFICATION_RINGTONE)
                .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                .build()
            val format = AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(sampleRate)
                .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                .build()
            val track = AudioTrack(
                attrs, format, buf.size,
                AudioTrack.MODE_STATIC, AudioManager.AUDIO_SESSION_ID_GENERATE
            )
            track.write(buf, 0, buf.size)
            track.setLoopPoints(0, buf.size / 2, -1) // -1 = loop forever, until the stop edge
            track.play()
            ringTrack = track
            PhotonLog.i(TAG, "ring loop started: ${pcm.size / 2} frames + ${gapBytes / 2} gap frames")
        } catch (e: Exception) {
            PhotonLog.w(TAG, "startRingLoop failed", e)
        }
    }

    private fun stopRingLoop() {
        ringTrack?.let {
            try { it.stop(); it.release() } catch (e: Exception) { PhotonLog.w(TAG, "stopRingLoop failed", e) }
        }
        ringTrack = null
        // The ring haptic repeats too, so it needs the same explicit stop.
        try {
            val vibrator = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                (getSystemService(VibratorManager::class.java)).defaultVibrator
            } else {
                @Suppress("DEPRECATION")
                getSystemService(Vibrator::class.java)
            }
            vibrator?.cancel()
        } catch (e: Exception) {
            PhotonLog.w(TAG, "ring haptic cancel failed", e)
        }
    }

    /** How much quieter a chirp plays inside a wave, in stops (1 stop = half the amplitude). */
    private val IN_WAVE_STOPS = 2

    /** Scale 16-bit little-endian mono PCM down by IN_WAVE_STOPS, in place: an arithmetic shift per sample, so the sign is kept and nothing can overflow. */
    private fun quieter(pcm: ByteArray) {
        var i = 0
        while (i + 1 < pcm.size) {
            val s = ((pcm[i].toInt() and 0xFF) or (pcm[i + 1].toInt() shl 8)) shr IN_WAVE_STOPS
            pcm[i] = s.toByte()
            pcm[i + 1] = (s shr 8).toByte()
            i += 2
        }
    }

    private fun playChirp(wav: ByteArray) {
        if (wav.size <= 44) return
        try {
            // Little-endian sample rate lives at header offset 24..27.
            val sampleRate = (wav[24].toInt() and 0xFF) or
                ((wav[25].toInt() and 0xFF) shl 8) or
                ((wav[26].toInt() and 0xFF) shl 16) or
                ((wav[27].toInt() and 0xFF) shl 24)
            val inWave = waveAudioRunning
            val pcm = wav.copyOfRange(44, wav.size).also { if (inWave) quieter(it) }

            // IN A WAVE (Nick 2026-11-01: "lets things ring me obnoxiously loud"): the chirp rides the wave's voice stream, so it plays where the wave plays (earpiece, headset) at the wave's rocker volume, IN_WAVE_STOPS quieter — not at notification volume from the loudspeaker.
            val attrs = AudioAttributes.Builder()
                .setUsage(if (inWave) AudioAttributes.USAGE_VOICE_COMMUNICATION else AudioAttributes.USAGE_NOTIFICATION)
                .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                .build()
            val format = AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(sampleRate)
                .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                .build()
            val track = AudioTrack(
                attrs, format, pcm.size,
                AudioTrack.MODE_STATIC, AudioManager.AUDIO_SESSION_ID_GENERATE
            )
            track.write(pcm, 0, pcm.size)
            track.setNotificationMarkerPosition(pcm.size / 2) // 2 bytes/frame (mono 16-bit)
            track.setPlaybackPositionUpdateListener(object : AudioTrack.OnPlaybackPositionUpdateListener {
                override fun onMarkerReached(t: AudioTrack) { t.release() }
                override fun onPeriodicNotification(t: AudioTrack) {}
            })
            track.play()
        } catch (e: Exception) {
            PhotonLog.w(TAG, "playChirp failed", e)
        }
    }

    /** Fire the chirp's amplitude-envelope haptic via VibrationEffect.createWaveform (API 26+). timings
     *  are per-step durations (ms), amplitudes are 0..255 motor levels — the pair the chirp crate's
     *  haptic_waveform produced. -1 = no repeat. Logged-not-fatal on any failure.
     *
     *  Usage attributes are load-bearing: a bare effect is usage=UNKNOWN and the OS drops it. Picking the
     *  usage is fiddly because each is gated by a DIFFERENT device setting: USAGE_NOTIFICATION is gated by
     *  our (deliberately silent) notification channel, and USAGE_TOUCH is gated by the touch-feedback
     *  setting (off by default on Pixel → ignored_for_settings). USAGE_COMMUNICATION_REQUEST is gated by
     *  none of those — it played on-device (dumpsys: finished, not ignored) when the others didn't — so the
     *  app-driven chirp haptic fires regardless of the silent channel and touch-feedback off.
     *
     *  The amplitude curve itself is shaped upstream in the chirp crate (mean-square power per bin,
     *  peak-normalized to 0..255); we hand it to the motor as-is, no remap. */
    private fun vibrateChirp(timings: LongArray, amplitudes: IntArray, repeat: Boolean = false) {
        if (timings.isEmpty() || timings.size != amplitudes.size) {
            PhotonLog.w(TAG, "vibrateChirp: bad arrays t=${timings.size} a=${amplitudes.size}")
            return
        }
        try {
            val vibrator = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                (getSystemService(VibratorManager::class.java)).defaultVibrator
            } else {
                @Suppress("DEPRECATION")
                getSystemService(Vibrator::class.java)
            }
            if (vibrator == null || !vibrator.hasVibrator()) {
                PhotonLog.w(TAG, "vibrateChirp: no vibrator")
                return
            }

            // The chirp crate already shapes the envelope (mean-square power per bin, peak-normalized to
            // 0..255) — feed it straight to the motor.
            // repeat index 0 = restart the waveform from the top forever (the ring); -1 = one shot (a message ding).
            val effect = VibrationEffect.createWaveform(timings, amplitudes, if (repeat) 0 else -1)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                // USAGE_COMMUNICATION_REQUEST: ungated by the silent notification channel AND by the
                // touch-feedback setting — the one usage that actually played on-device (see doc above).
                val attrs = VibrationAttributes.Builder()
                    .setUsage(VibrationAttributes.USAGE_COMMUNICATION_REQUEST)
                    .build()
                vibrator.vibrate(effect, attrs)
            } else {
                @Suppress("DEPRECATION")
                vibrator.vibrate(effect)
            }
            PhotonLog.i(TAG, "vibrateChirp: fired ${amplitudes.size} steps, peak=${amplitudes.max()}")
        } catch (e: Exception) {
            PhotonLog.w(TAG, "vibrateChirp failed", e)
        }
    }

    // ------------------------------------------------------------------
    // Wave audio (docs/waves.md): Kotlin owns the device loops, Rust owns the queues.
    // AudioRecord uses VOICE_COMMUNICATION — that source selection is what engages the vendor
    // The device loops moved to Rust on 2026-09-09 (platform/audio_aaudio.rs: AAudio exclusive low-latency, HAL-stamped frames) — Kotlin keeps the permission, the FGS type and the proximity lock.
    // ------------------------------------------------------------------

    private external fun nativeMicGranted()  // RECORD_AUDIO landed mid-wave: Rust opens the AAudio input leg it could not open at start.
    // BEAMS (docs/beams.md): one encoded H.264 access unit + the ISP's gains (Q12), and the pipeline-up edge with the camera's geometry, the maker's XYZ→camera matrix (or null) and whether the straight-thru request took.
    private external fun nativeBeamFrame(au: ByteArray, g0: Int, g1: Int, g2: Int, g3: Int)
    private external fun nativeBeamStarted(w: Int, h: Int, fps: Int, matrix: FloatArray?, straight: Boolean, curve: Boolean, camera: String, label: String, hdr: Boolean)
    private external fun nativeBeamSelf(planes: ByteArray, w: Int, h: Int)
    private external fun nativeBeamOrient(quarterTurns: Int, front: Boolean)

    @Volatile private var beamRunning = false
    // A beam asked for while the CAMERA grant was missing: the grant's edge starts it. An early ask (askCameraEarly) leaves it false, so a grant given before the wave connects starts nothing.
    @Volatile private var beamWanted = false
    private var beam: PhotonBeam? = null

    /** Called from Rust when the Beam button is pressed on an active wave: the camera + encoder pipeline, if CAMERA is granted — else the prompt, and Rust tries again on the grant edge. */
    fun startBeamCapture() {
        if (beamRunning) return
        val granted = checkSelfPermission(android.Manifest.permission.CAMERA) == android.content.pm.PackageManager.PERMISSION_GRANTED
        if (!granted) {
            PhotonLog.w(TAG, "beam: CAMERA not granted — prompting")
            beamWanted = true
            PhotonActivity.live?.requestCameraPermission()
            return
        }
        beamWanted = false
        beamRunning = true
        promoteForeground(waveAudioRunning)
        val b = PhotonBeam(this,
            onFrame = { au, g -> try { nativeBeamFrame(au, g[0], g[1], g[2], g[3]) } catch (e: Throwable) { PhotonLog.w(TAG, "beam: nativeBeamFrame", e) } },
            onStarted = { w, h, fps, m, straight, curve, camera, label, hdr -> try { nativeBeamStarted(w, h, fps, m, straight, curve, camera, label, hdr) } catch (e: Throwable) { PhotonLog.w(TAG, "beam: nativeBeamStarted", e) } },
            onSelf = { planes, w, h -> try { nativeBeamSelf(planes, w, h) } catch (_: Throwable) {} },
            onOrient = { q, front -> try { nativeBeamOrient(q, front) } catch (_: Throwable) {} })
        beam = b
        b.start()
        PhotonLog.i(TAG, "beam: capture started")
    }

    /** THE GRANTS GATE (platform/grants.rs): Rust asks for the microphone before a wave is placed or answered; the Activity's prompt reports back thru nativeGrants. */
    fun askMic() {
        PhotonActivity.live?.requestMicPermission()
    }

    /** A grant refused for good: Android will not prompt again, so open Photon's own page in the system settings, where the switch is. */
    fun openAppSettings() {
        try {
            startActivity(android.content.Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS, android.net.Uri.fromParts("package", packageName, null)).addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK))
        } catch (e: Throwable) {
            PhotonLog.w(TAG, "grants: app settings did not open", e)
        }
    }

    /** Called from Rust at the first beam intent (the Beam slat, Beam back, the in-wave Beam button): the CAMERA prompt goes up while the wave connects instead of after it (field 2026-10-21, Nick's MacBook asked 0.7 s into the live wave). Starts nothing. */
    fun askCameraEarly() {
        if (checkSelfPermission(android.Manifest.permission.CAMERA) != android.content.pm.PackageManager.PERMISSION_GRANTED) {
            PhotonLog.i(TAG, "beam: asking for the camera at the first beam intent")
            PhotonActivity.live?.requestCameraPermission()
        }
    }

    /** The CAMERA grant's edge, from the Activity's prompt: a beam that was waiting on it starts now. */
    fun onCameraGranted() {
        if (beamWanted) startBeamCapture()
    }

    /** Called from Rust when the beam's self-view is tapped: the next camera, in flight (PhotonBeam.switchCamera). */
    fun cycleBeamCamera() {
        beam?.switchCamera()
    }

    fun stopBeamCapture() {
        beamWanted = false
        if (!beamRunning) return
        beamRunning = false
        beam?.stop()
        beam = null
        promoteForeground(waveAudioRunning)
        PhotonLog.i(TAG, "beam: capture stopped")
    }

    @Volatile var waveAudioRunning = false
        private set

    /** The capture leg's Android half (2026-09-09, AAudio move): the device loop lives in Rust now (platform/audio_aaudio.rs, exclusive low-latency streams with HAL timestamps). Kotlin's part is the permission and the foreground-service microphone type: missing permission → prompt at THIS wave (PhotonActivity.requestMicPermission), whose grant callback re-enters here so the prompting call goes hot. Public for that callback. */
    fun startCapture() {
        if (!waveAudioRunning) return
        val hasMic = checkSelfPermission(android.Manifest.permission.RECORD_AUDIO) ==
            android.content.pm.PackageManager.PERMISSION_GRANTED
        if (!hasMic) {
            PhotonLog.w(TAG, "waveAudio: RECORD_AUDIO not granted — prompting at the wave; listen-only until granted")
            PhotonActivity.live?.requestMicPermission()
            return
        }
        // Android 14 FGS discipline: the microphone type is added to the foreground service ONLY now — at an actual wave, with the permission granted and the app foreground.
        promoteForeground(true)
        try { nativeMicGranted() } catch (e: Throwable) { PhotonLog.w(TAG, "waveAudio: nativeMicGranted failed", e) }
    }

    /** Called from Rust as the wave goes ACTIVE: the ring's keyguard flags (showWhenLocked + turnScreenOn) have done their job, and a STICKY turnScreenOn fights the proximity blank for the rest of the wave (2026-09-14, "screen doesn't blank at the ear" — the OS keeps re-lighting a turnScreenOn activity). Clearing them re-arms the blank; the proximity lock is already held. */
    fun waveWentActive() {
        PhotonActivity.live?.let { a -> a.runOnUiThread { a.setWaveLockScreenFlags(false) } }
        // Re-assert the lock on the active edge too: an answer that raced the route change can have skipped the acquire.
        if (waveAudioRunning && atEar()) {
            try { proximityLock?.acquire() } catch (e: Exception) { PhotonLog.w(TAG, "proximity lock acquire failed", e) }
        }
        PhotonLog.i(TAG, "waveAudio: active — keyguard flags cleared, proximity blank armed (earpiece=" + earpieceRouted + ", voice usage=" + renderVoiceUsage + ", held=" + (proximityLock?.isHeld ?: false) + ")")
    }

    /** Called from Rust (wave_service_void) as a wave goes active, BEFORE Rust opens its AAudio streams: the Android-only chores — proximity lock, foreground microphone type (or the permission prompt). No audio threads live here any more. */
    // THE EARPIECE, WITHOUT THE VOICE PIPELINE (Nick 2026-09-12): setCommunicationDevice (API 31) routes this app's voice-usage streams to the device named, with no audio-mode change — the streams stay on the fast path. Cleared at hangup so media plays from the loudspeaker again.
    // WAVE-START POLICY (field 2026-09-14, Nick: "took me a minute to figure out it wasn't using the bluetooth headset at all"): the old arm forced the BUILT-IN earpiece over a connected headset — its keep-the-current-device guard never fired because no communication device is set at wave start. The start route now prefers wired > bluetooth > earpiece from availableCommunicationDevices, and cycleWaveRoute() (the in-wave route pill) walks the full list mid-wave.
    @Volatile var earpieceRouted = false
    /** The last route id mirrored to Rust — the key the wave's volume is remembered under. */
    @Volatile var lastRouteId = "unknown"
    /** The route the user last picked on this device (Rust hands it over before every start; "" = none): the wave starts there when it is available. */
    @Volatile private var preferredRoute = ""
    fun setPreferredRoute(id: String) { preferredRoute = id }
    /** A ring was posted while Android 14+ withheld full-screen notifications from Photon: the screen asks for the switch once per run (PhotonActivity.askFullScreenRingOnce). */
    @Volatile var fullScreenDenied = false

    /** The screen's edges while a wave runs: on → the loudspeaker, off → the earpiece, wired and Bluetooth untouched (routeWaveAudio runs the whole rule again). Registered for the wave only. */
    private val screenReceiver = object : android.content.BroadcastReceiver() {
        override fun onReceive(c: android.content.Context?, i: Intent?) {
            if (!waveAudioRunning) return
            PhotonLog.i(TAG, "waveAudio: screen ${if (i?.action == Intent.ACTION_SCREEN_ON) "on" else "off"} — the route follows")
            routeWaveAudio(true)
        }
    }
    private var screenReceiverOn = false

    /** A communication device's route id — the same names the route mirror uses. */
    private fun routeIdOf(d: android.media.AudioDeviceInfo): String = when (d.type) {
        android.media.AudioDeviceInfo.TYPE_BLUETOOTH_SCO, android.media.AudioDeviceInfo.TYPE_BLUETOOTH_A2DP, android.media.AudioDeviceInfo.TYPE_BLE_HEADSET, android.media.AudioDeviceInfo.TYPE_HEARING_AID -> "bt:${d.productName}"
        android.media.AudioDeviceInfo.TYPE_WIRED_HEADSET, android.media.AudioDeviceInfo.TYPE_WIRED_HEADPHONES, android.media.AudioDeviceInfo.TYPE_USB_HEADSET -> "headset:${d.productName}"
        android.media.AudioDeviceInfo.TYPE_BUILTIN_EARPIECE -> "earpiece"
        android.media.AudioDeviceInfo.TYPE_BUILTIN_SPEAKER -> "speaker"
        else -> "unknown:${d.productName}"
    }

    /** Rust, after an output open: put back the volume the user last set on this route + usage. */
    fun setWaveVolume(index: Int) {
        try {
            val am = getSystemService(AUDIO_SERVICE) as android.media.AudioManager
            val stream = if (renderVoiceUsage) android.media.AudioManager.STREAM_VOICE_CALL else android.media.AudioManager.STREAM_MUSIC
            am.setStreamVolume(stream, index.coerceIn(0, am.getStreamMaxVolume(stream)), 0)
        } catch (e: Exception) { PhotonLog.w(TAG, "waveAudio: volume restore failed", e) }
    }

    private fun routeWaveAudio(on: Boolean) {
        if (Build.VERSION.SDK_INT < 31) return
        val am = getSystemService(AUDIO_SERVICE) as android.media.AudioManager
        try {
            if (on) {
                // THE SCREEN DECIDES (Nick 2026-12-03: "screen on, loudspeaker; screen off, headset; unless of course wired or BT"): wired first, Bluetooth next, and then the one fact the phone knows about where it is — a screen you can see is a phone you are looking at, not one at your ear. The screen never times out in a wave, so it goes dark only by the power button or the proximity sensor at the ear, both of which mean private. The same rule at every start and again at every screen edge (screenReceiver), so a beam, which has the screen on, takes the loudspeaker without a rule of its own; a pick made with the route pill holds until the next edge.
                val avail = am.availableCommunicationDevices
                val screenOn = (getSystemService(POWER_SERVICE) as PowerManager).isInteractive
                val rank = { d: android.media.AudioDeviceInfo ->
                    when (d.type) {
                        android.media.AudioDeviceInfo.TYPE_WIRED_HEADSET, android.media.AudioDeviceInfo.TYPE_WIRED_HEADPHONES, android.media.AudioDeviceInfo.TYPE_USB_HEADSET, android.media.AudioDeviceInfo.TYPE_USB_DEVICE -> 0
                        android.media.AudioDeviceInfo.TYPE_BLUETOOTH_SCO, android.media.AudioDeviceInfo.TYPE_BLE_HEADSET, android.media.AudioDeviceInfo.TYPE_BLE_SPEAKER -> 1
                        android.media.AudioDeviceInfo.TYPE_BUILTIN_EARPIECE -> if (screenOn) 3 else 2
                        android.media.AudioDeviceInfo.TYPE_BUILTIN_SPEAKER -> if (screenOn) 2 else 3
                        else -> 4
                    }
                }
                var routed = false
                for (d in avail.sortedBy(rank)) {
                    if (rank(d) == 4) break
                    val ok = am.setCommunicationDevice(d)
                    PhotonLog.i(TAG, "waveAudio: route ${d.productName} (type ${d.type}, screen ${if (screenOn) "on" else "off"}) ${if (ok) "set" else "REFUSED, next"}")
                    if (ok) {
                        earpieceRouted = d.type == android.media.AudioDeviceInfo.TYPE_BUILTIN_EARPIECE
                        routed = true
                        break
                    }
                }
                if (!routed) {
                    am.clearCommunicationDevice()
                    earpieceRouted = false
                    PhotonLog.i(TAG, "waveAudio: no route on the ladder could be set — the system's default")
                }
            } else {
                am.clearCommunicationDevice()
                earpieceRouted = false
            }
        } catch (e: Exception) { PhotonLog.w(TAG, "waveAudio: route change failed", e) }
        applyRouteSideEffects()
    }

    private external fun nativeMicList(list: String)

    /** The phone's microphones for the in-wave mic picker (Rust: wave_service_void "pushMicList", Nick 2026-10-17): one "id<TAB>name" line per input, handed back synchronously. Named by product name plus the mic's position where Android gives one ("bottom", "back"). */
    fun pushMicList() {
        val am = getSystemService(AUDIO_SERVICE) as android.media.AudioManager
        val sb = StringBuilder()
        for (d in am.getDevices(android.media.AudioManager.GET_DEVICES_INPUTS)) {
            val kind = when (d.type) {
                android.media.AudioDeviceInfo.TYPE_BUILTIN_MIC -> "mic"
                android.media.AudioDeviceInfo.TYPE_WIRED_HEADSET -> "headset"
                android.media.AudioDeviceInfo.TYPE_USB_DEVICE, android.media.AudioDeviceInfo.TYPE_USB_HEADSET -> "usb"
                android.media.AudioDeviceInfo.TYPE_BLUETOOTH_SCO, android.media.AudioDeviceInfo.TYPE_BLE_HEADSET -> "bt"
                else -> continue
            }
            val product = d.productName?.toString()?.takeIf { it.isNotBlank() }
            val where = d.address?.takeIf { it.isNotBlank() && !it.contains(':') }
            val name = listOfNotNull(product, where).joinToString(" · ").ifBlank { kind }
            sb.append(d.id).append('\t').append(name.replace('\t', ' ').replace('\n', ' ')).append('\n')
        }
        try { nativeMicList(sb.toString()) } catch (e: Throwable) { PhotonLog.w(TAG, "mic list: ${e.message}") }
    }

    /** The in-wave route pill (Rust: wave_service_void "cycleWaveRoute"): advance the wave's output to the next available communication device — earpiece → speaker → headset → bluetooth, whatever the list holds this moment. */
    fun cycleWaveRoute() {
        if (Build.VERSION.SDK_INT < 31) return
        val am = getSystemService(AUDIO_SERVICE) as android.media.AudioManager
        try {
            val avail = am.availableCommunicationDevices
            if (avail.isEmpty()) return
            val cur = am.communicationDevice
            val idx = avail.indexOfFirst { cur != null && it.id == cur.id }
            val next = avail[(idx + 1) % avail.size]
            val ok = am.setCommunicationDevice(next)
            earpieceRouted = ok && next.type == android.media.AudioDeviceInfo.TYPE_BUILTIN_EARPIECE
            PhotonLog.i(TAG, "waveAudio: route cycled to ${next.productName} (type ${next.type})${if (ok) "" else " — REFUSED"}")
            applyRouteSideEffects()
            // The user's pick: Rust remembers it for this device and re-decides the render's usage (fast media, or voice for the earpiece / Bluetooth).
            if (ok) nativeRoutePicked(routeIdOf(next))
            return
        } catch (e: Exception) { PhotonLog.w(TAG, "waveAudio: route cycle failed", e) }
        applyRouteSideEffects()
    }

    /** Everything that follows a communication-device change, start / cycle / clear alike. THE ROCKER GOVERNS THE WAVE (field 2026-09-13, Brittany: "the volume adjust on the phone didn't seem to actually adjust the volume of my voice"): our render track carries USAGE_VOICE_COMMUNICATION on the earpiece, which STREAM_VOICE_CALL governs, but without an in-communication mode the rocker keeps adjusting the media stream — binding the Activity's volume control stream to the voice stream while the wave rides the earpiece points the rocker at the stream the wave plays on; cleared back to the default otherwise. The proximity lock follows the route (mid-wave swaps included): earpiece holds it — at the ear, blanking is right — anything else releases it, waiting for the sensor to clear so the screen never flashes at the ear. The mirrors re-push so Rust's calibration identity and the route pill's label track the device actually playing. */
    private fun applyRouteSideEffects() {
        if (waveAudioRunning) {
            try {
                if (atEar()) proximityLock?.acquire()
                else proximityLock?.let { if (it.isHeld) it.release(PowerManager.RELEASE_FLAG_WAIT_FOR_NO_PROXIMITY) }
            } catch (e: Exception) { PhotonLog.w(TAG, "proximity follow-route failed", e) }
        }
        // The rocker governs the stream the wave actually plays on: the voice-call volume on every route while a wave's audio runs (the render is always voice-communication usage), the default otherwise.
        val stream = when {
            atEar() -> android.media.AudioManager.STREAM_VOICE_CALL
            waveAudioRunning && renderVoiceUsage -> android.media.AudioManager.STREAM_VOICE_CALL
            waveAudioRunning && !renderVoiceUsage -> android.media.AudioManager.STREAM_MUSIC
            else -> android.media.AudioManager.USE_DEFAULT_STREAM_TYPE
        }
        PhotonActivity.live?.let { a ->
            a.runOnUiThread { a.volumeControlStream = stream }
        }
        pushVolumeMirror()
        pushRouteMirror()
    }

    fun startWaveAudio() {
        if (waveAudioRunning) return
        waveAudioRunning = true
        PhotonActivity.live?.let { a -> a.runOnUiThread { a.setWaveKeepScreenOn(true) } }
        // Mic introspection for the level plan (Nick 2026-09-13: "how are we getting absolute levels on the mic in question?"): does this vendor DECLARE the CDD Unprocessed calibration, and what sensitivity does each input report. Mirrored to Rust, logged there, and the makeup's second-priority source after the stored per-input voiced profile.
        try {
            val am = getSystemService(AUDIO_SERVICE) as android.media.AudioManager
            val declared = am.getProperty(android.media.AudioManager.PROPERTY_SUPPORT_AUDIO_SOURCE_UNPROCESSED) == "true"
            val mics = am.microphones
            val desc = mics.joinToString(", ") { m ->
                val s = if (m.sensitivity == android.media.MicrophoneInfo.SENSITIVITY_UNKNOWN) "?" else "%.1f".format(m.sensitivity)
                "${m.type}:${m.address}:loc${m.location}:${s}dBFS"
            }
            // The bottom main-body mic is the voice input on a phone held to the ear; fall back to any mic reporting a sensitivity.
            val chosen = mics.filter { it.sensitivity != android.media.MicrophoneInfo.SENSITIVITY_UNKNOWN }
                .minByOrNull { if (it.location == android.media.MicrophoneInfo.LOCATION_MAINBODY) 0 else 1 }
            nativeMicInfo(declared, chosen?.sensitivity ?: Float.NaN, desc)
        } catch (e: Throwable) { PhotonLog.w(TAG, "mic introspection failed: ${e.message}") }
        enterCallAudio()
        routeWaveAudio(true)
        if (!screenReceiverOn) {
            try {
                registerReceiver(screenReceiver, android.content.IntentFilter().apply { addAction(Intent.ACTION_SCREEN_ON); addAction(Intent.ACTION_SCREEN_OFF) })
                screenReceiverOn = true
            } catch (e: Exception) { PhotonLog.w(TAG, "waveAudio: screen receiver not registered", e) }
        }
        acquireWaveWifiLock()
        // Proximity blanks the screen ONLY on the earpiece route (2026-09-14, "still being a bugger"): on speaker/headset a hand or pocket over the sensor was turning the screen off mid-wave. Earpiece = at the ear = blanking is right.
        if (atEar()) {
            try { proximityLock?.acquire() } catch (e: Exception) { PhotonLog.w(TAG, "proximity lock acquire failed", e) }
        }
        val hasMic = checkSelfPermission(android.Manifest.permission.RECORD_AUDIO) ==
            android.content.pm.PackageManager.PERMISSION_GRANTED
        if (hasMic) {
            promoteForeground(true)
        } else {
            PhotonLog.w(TAG, "waveAudio: RECORD_AUDIO not granted — prompting at the wave; listen-only until granted")
            PhotonActivity.live?.requestMicPermission()
        }
        PhotonLog.i(TAG, "waveAudio: chores up (proximity lock, FGS mic type=$hasMic) — streams are Rust's")
    }

    /** Voice-communication focus held for the wave, and whether this wave entered the in-call mode — so the hangup undoes exactly what the start did, whatever the setting says by then. */
    private var callFocus: android.media.AudioFocusRequest? = null
    private var inCallAudio = false

    /** A WAVE IS A CALL TO ANDROID (Nick 2026-11-01: "lets things ring me obnoxiously loud … we default to Android call audio"): the in-communication mode plus voice-communication audio focus is the only "I'm in a call" Android has — with it, other apps' notifications and rings play as the soft in-call tone and their music pauses (Lumis does the same during a shot). Entered before Rust opens its streams, so they open in the mode they run in. The cost is the vendor voice pipeline's latency (docs/waves.md), which is why it is the Wave page's "Treat waves as phone calls", default on. */
    private fun enterCallAudio() {
        if (!nativeInCallMode()) {
            PhotonLog.i(TAG, "waveAudio: call audio off (Wave page) — normal mode, other apps' sounds play as usual")
            return
        }
        val am = getSystemService(AUDIO_SERVICE) as AudioManager
        try {
            val attrs = AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
                .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                .build()
            val req = android.media.AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(attrs)
                .setOnAudioFocusChangeListener { change -> PhotonLog.i(TAG, "waveAudio: audio focus change $change") }
                .build()
            val granted = am.requestAudioFocus(req)
            callFocus = req
            am.mode = AudioManager.MODE_IN_COMMUNICATION
            inCallAudio = true
            PhotonLog.i(TAG, "waveAudio: call audio on — in-communication mode, voice focus " + (if (granted == AudioManager.AUDIOFOCUS_REQUEST_GRANTED) "granted" else "refused ($granted)"))
        } catch (e: Exception) {
            PhotonLog.w(TAG, "waveAudio: entering call audio failed", e)
        }
    }

    private fun leaveCallAudio() {
        val am = getSystemService(AUDIO_SERVICE) as AudioManager
        if (inCallAudio) {
            try { am.mode = AudioManager.MODE_NORMAL } catch (e: Exception) { PhotonLog.w(TAG, "waveAudio: leaving call audio failed", e) }
            inCallAudio = false
        }
        callFocus?.let { try { am.abandonAudioFocusRequest(it) } catch (e: Exception) { PhotonLog.w(TAG, "waveAudio: abandoning voice focus failed", e) } }
        callFocus = null
    }

    /** Called from Rust at hangup, after its streams are closed. */
    fun stopWaveAudio() {
        waveAudioRunning = false
        // The route pill's pick was for this wave alone: the next wave starts on the rule.
        preferredRoute = ""
        if (screenReceiverOn) {
            try { unregisterReceiver(screenReceiver) } catch (e: Exception) { PhotonLog.w(TAG, "waveAudio: screen receiver not unregistered", e) }
            screenReceiverOn = false
        }
        routeWaveAudio(false)
        leaveCallAudio()
        releaseWaveWifiLock()
        // RELEASE_FLAG_WAIT_FOR_NO_PROXIMITY: the screen comes back only once the sensor clears — a bare release() mid-cover flashed the screen on against the ear at hangup.
        try { proximityLock?.let { if (it.isHeld) it.release(PowerManager.RELEASE_FLAG_WAIT_FOR_NO_PROXIMITY) } } catch (e: Exception) { PhotonLog.w(TAG, "proximity lock release failed", e) }
        // The wave surface no longer needs to sit over the keyguard.
        PhotonActivity.live?.let { a -> a.runOnUiThread { a.setWaveKeepScreenOn(false) } }
        PhotonActivity.live?.let { a -> a.runOnUiThread { a.setWaveLockScreenFlags(false) } }
        // Drop the microphone FGS type the moment the wave ends — back to dataSync-only (privacy indicator off, Android 14 mic-FGS accounting closed).
        promoteForeground(false)
        PhotonLog.i(TAG, "waveAudio: stopped")
    }
}
