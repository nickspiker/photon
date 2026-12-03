package com.photon.messenger

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Resources
import android.database.ContentObserver
import android.graphics.PixelFormat
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.provider.Settings
import android.view.Choreographer
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.ScaleGestureDetector
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.WindowManager
import android.view.inputmethod.InputMethodManager
import android.widget.FrameLayout
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import com.google.firebase.messaging.FirebaseMessaging

class PhotonActivity : AppCompatActivity(), SurfaceHolder.Callback, Choreographer.FrameCallback {

    companion object {
        init {
            System.loadLibrary("photon_messenger")
        }
        // _v2: the channel went SILENT (no channel sound/vibration — the app plays the per-contact
        // chirp + haptic itself). A channel's sound/vibration are immutable after first creation, so a
        // new id is the only way the silence takes effect on devices that already had the old channel.
        const val CHANNEL_ID = "photon_messages_v2"
        const val CHANNEL_NAME = "Messages"
        private const val TAG = "PhotonActivity"

        /** True while the Activity is between onResume and onPause — the service's message notification suppresses itself when the user is already looking at the app. @Volatile: read from the Rust RX thread's upcall. */
        @Volatile
        var inForeground = false

        /** The live Activity, for the Service to reach back into UI-only work (the wave-start mic prompt). Set in onCreate, cleared in onDestroy. Single-Activity app, so this is the one instance. @Volatile: the Service reads it from the JNI wave-start upcall thread. */
        @Volatile
        var live: PhotonActivity? = null
        /** The device's rotation, degrees CLOCKWISE from its natural orientation (0/90/180/270), from photon's OWN gravity snap — never Android's display rotation — and kept current even when the user locks screen rotation, because a beam's picture follows the world, not the UI (Nick 2026-10-13). Read by PhotonBeam per frame. */
        @Volatile
        var deviceRotationCw: Int = 0
    }

    // Native UI context pointer (rendering, touch, etc.)
    private var nativePtr: Long = 0

    // Service binding for network stack
    private var connectionService: PhotonConnectionService? = null
    private var serviceBound = false
    // An Answer tapped on the notification before the Service binding exists — applied the moment it does.
    private var pendingWaveAnswer = false

    // Surface for rendering (custom class with InputConnection)
    private lateinit var surfaceView: PhotonSurfaceView
    private var surfaceReady = false

    // Device fingerprint result
    private var fingerprintResult: DeviceFingerprint.FingerprintResult? = null

    // Track full screen height (before keyboard)
    // Last IME bottom inset reported to Rust — dedupes the insets listener's redundant dispatches.
    private var lastImeInset = -1
    // Last glass corner radius reported to Rust — dedupes the insets listener.
    private var lastGlassRadius = -1
    private var lastTopInset = -1
    private var lastBottomInset = -1
    private var lastLeftInset = -1
    private var lastRightInset = -1

    // Scale gesture detector for pinch-to-zoom
    private lateinit var scaleGestureDetector: ScaleGestureDetector

    // Gravity sensor → setRequestedOrientation. We let the OS own the rotation (so the IME and any system overlays render in the correct orientation), but drive it ourselves from the gravity vector with a 7.0 m/s² deadband — same instant feel as lumis without the OrientationEventListener debounce (~500ms). Paired with ROTATION_ANIMATION_JUMPCUT, the orientation change shows as a hard cut with no rotation animation. Tracking `requestedOrientation` ourselves so we only call `setRequestedOrientation` on actual change (the setter triggers a config delivery either way).
    private lateinit var sensorManager: SensorManager
    private var gravitySensor: Sensor? = null
    private var gravityX: Float = 0f
    private var gravityY: Float = 9.8f
    private var gravityZ: Float = 0f
    private var currentOrientation: Int = ActivityInfo.SCREEN_ORIENTATION_PORTRAIT

    // HONOR THE USER'S ROTATION SETTINGS while keeping OUR rotation FEEL (instant, 7 m/s² deadband, jumpcut — never the OS listener's ~500ms lag or its flat-table jitter). We drive WHEN to rotate from gravity; the OS decides only WHICH angles are allowed:
    //  • autoRotateEnabled — Settings.System.ACCELEROMETER_ROTATION (live via a ContentObserver). Off = user locked rotation → we stop sensor-driving and hand the LOCKED angle to SCREEN_ORIENTATION_USER (Android holds their chosen orientation; we don't compute it).
    //  • allowReversePortrait — the framework's config_allowAllRotations bool, read once by resource-identifier (NOT hidden-API reflection; resource lookups aren't blocklisted). Most phones disallow 180°; when they do, our gravity snap skips the reverse-portrait branch instead of forcing it.
    private var autoRotateEnabled: Boolean = true
    private val allowReversePortrait: Boolean by lazy {
        val id = Resources.getSystem().getIdentifier("config_allowAllRotations", "bool", "android")
        id != 0 && Resources.getSystem().getBoolean(id)
    }
    private val rotationSettingObserver = object : ContentObserver(Handler(Looper.getMainLooper())) {
        override fun onChange(selfChange: Boolean) {
            autoRotateEnabled = readAutoRotate()
            updateOrientationFromGravity() // apply the toggle immediately, don't wait for the next sensor tick
        }
    }
    private fun readAutoRotate(): Boolean =
        Settings.System.getInt(contentResolver, Settings.System.ACCELEROMETER_ROTATION, 1) == 1

    private val gravityListener = object : SensorEventListener {
        override fun onSensorChanged(event: SensorEvent) {
            if (event.sensor.type == Sensor.TYPE_GRAVITY) {
                gravityX = event.values[0]
                gravityY = event.values[1]
                gravityZ = event.values[2]
                // The beam's rotation, same 7 m/s² deadband, held when near-flat: top up 0°, turned clockwise (top to the right) 90°, upside down 180°, counter-clockwise (top to the left) 270°.
                deviceRotationCw = when {
                    gravityY > 7.0f -> 0
                    gravityX < -7.0f -> 90
                    gravityY < -7.0f -> 180
                    gravityX > 7.0f -> 270
                    else -> deviceRotationCw
                }
                updateOrientationFromGravity()
            }
        }
        override fun onAccuracyChanged(sensor: Sensor?, accuracy: Int) {}
    }

    /// Snap raw gravity to one of the four screen orientations with a 7.0 m/s² deadband (≈71% of g, well past the 45° diagonal). Below threshold on both horizontal axes (phone near-flat) the previous orientation is retained — this is what keeps a phone flat on a table from flapping (the OS listener has no such deadband, which is exactly why it jitters). Gated + filtered by the user's rotation settings: their lock and their allowed angles, our timing.
    private fun updateOrientationFromGravity() {
        if (!autoRotateEnabled) {
            // User locked rotation — honor it. SCREEN_ORIENTATION_USER holds their chosen angle; we don't sensor-drive and we don't compute the angle (Android maps USER_ROTATION for us).
            if (currentOrientation != ActivityInfo.SCREEN_ORIENTATION_USER) {
                currentOrientation = ActivityInfo.SCREEN_ORIENTATION_USER
                requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_USER
            }
            return
        }
        val target = when {
            gravityY > 7.0f -> ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
            gravityX < -7.0f -> ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE
            // Reverse-portrait only if the device permits it (config_allowAllRotations); otherwise hold — don't force an angle the user's rules disallow.
            gravityY < -7.0f -> if (allowReversePortrait) ActivityInfo.SCREEN_ORIENTATION_REVERSE_PORTRAIT else currentOrientation
            gravityX > 7.0f -> ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE
            else -> currentOrientation
        }
        if (target != currentOrientation) {
            currentOrientation = target
            requestedOrientation = target
        }
    }

    // Service connection callbacks
    private val serviceConnection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName?, binder: IBinder?) {
            val localBinder = binder as PhotonConnectionService.LocalBinder
            connectionService = localBinder.getService()
            serviceBound = true
            PhotonLog.d(TAG, "Bound to PhotonConnectionService")
            if (pendingWaveAnswer) {
                pendingWaveAnswer = false
                connectionService?.waveAction(true)
                PhotonLog.i(TAG, "wave: deferred notification Answer delivered on bind")
            }
            // Try to initialize UI now that service is ready
            initializeNativeIfReady()
        }

        override fun onServiceDisconnected(name: ComponentName?) {
            connectionService = null
            serviceBound = false
            PhotonLog.d(TAG, "Disconnected from PhotonConnectionService")
        }
    }

    // Native methods for UI (network is in service)
    private external fun nativeInitWithNetwork(width: Int, height: Int, networkPtr: Long, isSamsung: Boolean): Long
    private external fun nativeDraw(contextPtr: Long, surface: android.view.Surface): Boolean  // true = pixels changed this frame
    // IDLE CADENCE (2026-09-10): after three frames that changed nothing and with no finger down, the next frame is asked for 24 ms later instead of at the next vsync — an idle screen ticked the whole protocol 119 times a second. Any touch or key posts a frame at once, so the first frame after idle is never later than one vsync.
    private var idleFrames = 0
    private var touchDown = false
    /// A second finger has touched during this gesture: nothing forwards to Rust until every finger lifts (see the touch listener).
    private var multiTouch = false
    private val frameHandler = Handler(Looper.getMainLooper())
    private val idleFrameRunnable = Runnable { Choreographer.getInstance().postFrameCallback(this) }
    /// The display's HDR/SDR ratio listener (API 34+), unregistered in onDestroy.
    private var hdrRatioListener: java.util.function.Consumer<android.view.Display>? = null
    private fun scheduleNextFrame() {
        frameHandler.removeCallbacks(idleFrameRunnable)
        Choreographer.getInstance().removeFrameCallback(this)
        frameHandler.removeCallbacks(idleFrameRunnable)
        if (idleFrames >= 3 && !touchDown) frameHandler.postDelayed(idleFrameRunnable, 24) else Choreographer.getInstance().postFrameCallback(this)
    }
    private fun wakeFrames() {
        idleFrames = 0
        frameHandler.removeCallbacks(idleFrameRunnable)
        Choreographer.getInstance().removeFrameCallback(this)
        frameHandler.removeCallbacks(idleFrameRunnable)
        if (nativePtr != 0L && surfaceReady) Choreographer.getInstance().postFrameCallback(this)
    }
    private external fun nativeResize(contextPtr: Long, width: Int, height: Int)
    private external fun nativeOnTouch(contextPtr: Long, action: Int, x: Float, y: Float): Int  // Returns: 1=show keyboard, -1=hide keyboard, 2=open image picker, 0=no change
    private external fun nativeOnTextInput(contextPtr: Long, text: String)  // Text from soft keyboard
    // THE GRANTS GATE (platform/grants.rs): the microphone and camera grants, each 1 granted, 2 not granted (a prompt can ask), 3 refused at a prompt this run — Rust holds a wave on a prompt and places it on this report's edge.
    private external fun nativeGrants(mic: Int, camera: Int)
    @Volatile private var micRefused = false
    @Volatile private var cameraRefused = false

    private fun reportGrants() {
        fun state(perm: String, refused: Boolean): Int = when {
            ContextCompat.checkSelfPermission(this, perm) == PackageManager.PERMISSION_GRANTED -> 1
            refused -> 3
            else -> 2
        }
        try { nativeGrants(state(Manifest.permission.RECORD_AUDIO, micRefused), state(Manifest.permission.CAMERA, cameraRefused)) } catch (_: Throwable) {}
    }
    private external fun nativeOnKeyEvent(contextPtr: Long, keyCode: Int): Boolean  // Special keys (backspace, enter)
    private external fun nativeOnBackPressed(contextPtr: Long): Boolean  // Back button - returns true if handled
    private external fun nativeOnScale(contextPtr: Long, scaleFactor: Float)  // Pinch-to-zoom scale factor
    private external fun nativeOnScaleEnd(contextPtr: Long)  // Pinch released — the zoom-persist edge
    private external fun nativePollKeyboard(contextPtr: Long): Int  // Per-frame poll for show/hide soft IME — 1=show, -1=hide, 0=no change
    private external fun nativePollInputReset(contextPtr: Long): Int  // Per-frame poll: 1=restartInput (clear the IME's stale composing buffer after a send), 0=no change
    private external fun nativeSetDisplayOn(on: Boolean)  // the default display's ON/OFF → Rust, so the wave field freezes under the proximity blank (the Activity stays resumed while the display is off)
    private val displayListener = object : android.hardware.display.DisplayManager.DisplayListener {
        override fun onDisplayAdded(displayId: Int) {}
        override fun onDisplayRemoved(displayId: Int) {}
        override fun onDisplayChanged(displayId: Int) {
            if (displayId == android.view.Display.DEFAULT_DISPLAY) pushDisplayState()
        }
    }
    private fun pushDisplayState() {
        try {
            val d = (getSystemService(DISPLAY_SERVICE) as android.hardware.display.DisplayManager).getDisplay(android.view.Display.DEFAULT_DISPLAY)
            displayOn = d == null || d.state == android.view.Display.STATE_ON
            nativeSetDisplayOn(displayOn)
        } catch (e: Throwable) { PhotonLog.w("Display", "display state mirror failed: ${e.message}") }
        pushFocus()
    }

    // APP FOCUS, the same on every platform (Nick 2026-10-15: "should be the same on all platforms. screen off should be treated as defocus"): the app is focused only while the Activity is resumed, its window has focus, and the display is on. Screen off, the proximity blank, the shade, a dialog, home and the app switcher all read as a desktop window losing focus — the shell delivers each edge as the desktop host does (the draft is saved, the caret sleeps, the other devices hear this one stopped looking).
    private external fun nativeOnFocus(contextPtr: Long, focused: Boolean)
    private var displayOn = true
    private var windowFocused = true
    private var reportedFocus: Boolean? = null
    private fun pushFocus() {
        val focused = inForeground && windowFocused && displayOn
        if (nativePtr == 0L || reportedFocus == focused) return
        reportedFocus = focused
        try { nativeOnFocus(nativePtr, focused) } catch (e: Throwable) { PhotonLog.w("Focus", "focus edge failed: ${e.message}") }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        windowFocused = hasFocus
        pushFocus()
    }
    private external fun nativeOpenConversation(conversation: String)  // a notification tap's conversation (hex) → Rust's latch, drained in tick
    private external fun nativeOpenFleet()  // a departure-request notification's tap: Rust's latch, drained in tick, opens the Fleet page
    private external fun nativeSetForeground(foreground: Boolean)  // onResume/onPause → Rust's foreground mirror (ptr-less: writes a process global; Rust gates unread + notify-suppression on it)
    private external fun nativeImeInset(px: Int)
    private external fun nativeSystemInsets(top: Int, bottom: Int, left: Int, right: Int)  // Status bar / gesture-nav / side cutout extents under an edge-to-edge surface
    private external fun nativeGlassRadius(px: Int)  // The display's rounded-corner radius (WindowInsets.getRoundedCorner, API 31+); the chrome corners follow it
    private external fun nativeImeEditorText(contextPtr: Long): String  // honest-IME mirror: focused textbox's full text
    private external fun nativeImeEditorCursor(contextPtr: Long): Int   // honest-IME mirror: cursor in CHARS (code points)
    private external fun nativeImeReplace(contextPtr: Long, start: Int, end: Int, text: String)  // honest-IME write: TRUE range replace (char offsets)  // insets listener → Rust's IME-height mirror (ptr-less); the surface never resizes for the keyboard, Rust lifts its bottom strips instead
    private external fun nativePollAvatarPicker(contextPtr: Long): Int  // Per-frame poll for the avatar image-picker request — 1=launch ACTION_GET_CONTENT, 0=no change
    private external fun nativePollAttachPicker(contextPtr: Long): Int  // Per-frame poll for the paperclip any-file picker — 1=launch, 0=no change
    private external fun nativeSendAttachment(contextPtr: Long, name: String, data: ByteArray)  // Picked file → the active conversation (name + raw bytes; Rust caps size + forks images to the resample overlay)
    private external fun nativePollSessionBroadcast(contextPtr: Long): Int  // 1=send sticky broadcast, -1=clear, 0=no change
    private external fun nativeNetworkChanged()  // the default network moved (wifi off, cellular on, another wifi): Rust forgets its addresses and relearns
    // NETWORK EDGE (2026-09-11, a wave dropped when wifi went off mid-wave): the phone knows the instant its network changes; Rust learned it only from a receive drought. The first callback after registration reports the current network and is not a change.
    private var lastNetwork: android.net.Network? = null
    private var networkCallbackRegistered = false
    private val networkCallback = object : android.net.ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: android.net.Network) {
            val prev = lastNetwork
            lastNetwork = network
            if (prev != null && prev != network) nativeNetworkChanged()
        }
        override fun onLost(network: android.net.Network) {
            if (lastNetwork == network) { lastNetwork = null; nativeNetworkChanged() }
        }
    }
    private external fun nativePollKeepHold(contextPtr: Long): Int  // 1=a wave's keep started (hold a wake lock), -1=finished (release), 0=no change
    // KEEP HOLD (2026-09-11): a wave's keep transcode runs in this process after hangup; without a wake lock the phone dozes and a 13-minute wave took 53 minutes to keep. Timed as a safety net only — Rust releases it at the keep's end.
    private val keepWakeLock: android.os.PowerManager.WakeLock by lazy {
        (getSystemService(POWER_SERVICE) as android.os.PowerManager).newWakeLock(android.os.PowerManager.PARTIAL_WAKE_LOCK, "photon:keep")
    }
    private external fun nativePollApkInstall(contextPtr: Long): String?  // Per-frame poll: staged self-update APK path (one-shot) — fire the system installer with it
    private external fun nativePollClipboardCopy(contextPtr: Long): String?  // Per-frame poll: text to place on the OS clipboard (one-shot) — copy-words / copy-name affordances
    private external fun nativeSetDisplayColorSpace(rgbToXyz: FloatArray, primaries: FloatArray)  // Display panel's RGB→XYZ_D50 (9 floats) + chromaticity primaries [Rx,Ry,Gx,Gy,Bx,By] (6 floats)
    private external fun nativeSetHdrHeadroom(ratio: Float)  // the display's granted HDR/SDR ratio (Display.getHdrSdrRatio + its listener) → fluor::host::android::hdr_surface
    private external fun nativeSetBeamHdrCapable(capable: Boolean)  // does any camera here offer 10-bit HLG? → wave::beam_settings (the Beams page greys HDR out when none does)
    private external fun nativeSetAvatarFromFile(contextPtr: Long, fileBytes: ByteArray)  // Raw image file bytes (preserves ICC profile)
    private external fun nativeRestoreSessionFromVsf(vsfBytes: ByteArray): Int  // Restore session from sticky broadcast VSF capsule — call before nativeInitWithNetwork; returns 1 on success
    private external fun nativeDestroy(contextPtr: Long)

    // Notification permission request (Android 13+)
    private val notificationPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { isGranted ->
        PhotonLog.i(TAG, "permissions: notification prompt answered ${if (isGranted) "GRANTED" else "DENIED"}")
        if (isGranted) {
            createNotificationChannel()
        }
    }

    // RECORD_AUDIO for waves (docs/waves.md). The manifest DECLARES it, and startWaveAudio
    // checks it — but nothing ever REQUESTED it, so checkSelfPermission was always denied and every
    // an Android wave ran "listen-only" (the far side heard silence; field 2026-08-19 Emma↔Nick). A
    // dangerous permission must be requested at runtime, and CONTEXTUALLY — at the first wave, NOT at
    // launch (a messenger asking for the mic on startup reads as spyware). The trigger is the wave
    // going active (startWaveAudio, for BOTH an outgoing wave's answer and an incoming answer); when
    // the mic is missing the Service calls requestMicPermission here, and on grant we re-run capture
    // so the very wave that prompted goes hot rather than staying mute till the next one.
    private val micPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { isGranted ->
        if (isGranted) {
            // Grant landed mid-wave — start the capture leg the missing permission skipped.
            connectionService?.startCapture()
        } else {
            PhotonLog.w(TAG, "RECORD_AUDIO denied — this wave stays listen-only")
        }
        micRefused = !isGranted
        reportGrants()
    }

    // Called from the Service (off the main thread, via the JNI wave-start upcall) when a going-active
    // wave finds the mic ungranted. The launcher must fire on the main thread.
    fun requestMicPermission() {
        runOnUiThread {
            if (ContextCompat.checkSelfPermission(
                    this,
                    Manifest.permission.RECORD_AUDIO
                ) != PackageManager.PERMISSION_GRANTED
            ) {
                micPermissionLauncher.launch(Manifest.permission.RECORD_AUDIO)
            }
        }
    }

    // BEAMS: the camera, asked for at the Beam button like the mic at the wave; on grant the capture the missing permission skipped starts.
    private val cameraPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { isGranted ->
        if (isGranted) {
            // Only a beam that was waiting on the grant starts; an early ask's grant just leaves the camera ready.
            connectionService?.onCameraGranted()
        } else {
            PhotonLog.w(TAG, "CAMERA denied — no beam from this device")
        }
        cameraRefused = !isGranted
        reportGrants()
    }

    fun requestCameraPermission() {
        runOnUiThread {
            if (ContextCompat.checkSelfPermission(this, Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
                cameraPermissionLauncher.launch(Manifest.permission.CAMERA)
            }
        }
    }

    // BLE beacon permissions (Android 12+): requested lazily by PhotonBeacon when a start request
    // finds them missing; on grant the pending advertise/scan re-runs so the pairing screen
    // doesn't need re-entering.
    private val blePermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) { grants ->
        if (grants.values.all { it }) {
            PhotonBeacon.onPermissionsGranted()
        } else {
            PhotonLog.w("Beacon", "BLE permissions denied")
        }
    }

    fun requestBlePermissions() {
        if (Build.VERSION.SDK_INT >= 31) {
            blePermissionLauncher.launch(arrayOf(
                Manifest.permission.BLUETOOTH_SCAN,
                Manifest.permission.BLUETOOTH_ADVERTISE
            ))
        }
    }

    // Wi-Fi Direct permissions (docs/offgrid.md): NEARBY_WIFI_DEVICES on 33+, fine location before. Requested lazily by PhotonWifiDirect when a start request finds them missing; on grant the pending advertise/discovery re-runs.
    private val wfdPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) { grants ->
        if (grants.values.all { it }) {
            PhotonWifiDirect.onPermissionsGranted()
        } else {
            PhotonLog.w("WFD", "Wi-Fi Direct permissions denied")
        }
    }

    fun requestWfdPermissions() {
        val p = if (Build.VERSION.SDK_INT >= 33) Manifest.permission.NEARBY_WIFI_DEVICES
                else Manifest.permission.ACCESS_FINE_LOCATION
        wfdPermissionLauncher.launch(arrayOf(p))
    }

    // Image picker for avatar selection — passes RAW FILE BYTES to Rust. We do NOT decode in Android because BitmapFactory destroys ICC profiles and mangles colors; Rust handles proper color management via XYZ.
    private val imagePickerLauncher = registerForActivityResult(
        ActivityResultContracts.GetContent()
    ) { uri ->
        uri?.let {
            try {
                contentResolver.openInputStream(it)?.use { stream ->
                    val fileBytes = readBounded(it, stream) ?: return@use
                    if (nativePtr != 0L && fileBytes.isNotEmpty()) {
                        nativeSetAvatarFromFile(nativePtr, fileBytes)
                    }
                }
            } catch (e: Exception) {
                // Silently fail - Rust will log if needed
            }
        }
    }

    /** The most a picked file may be, in bytes: the 256 MiB attachment limit Rust enforces (storage::MAX_ATTACH). */
    private val maxPickBytes = 1L shl 28

    /** Read a picked stream, sized FIRST (security audit UPW-015): the provider is asked for the length and the read itself stops one byte past the limit, so a huge pick never fills the JVM heap before Rust can refuse it. Null = past the limit, logged. */
    private fun readBounded(uri: android.net.Uri, stream: java.io.InputStream): ByteArray? {
        val declared = try { contentResolver.openAssetFileDescriptor(uri, "r")?.use { it.length } ?: -1L } catch (e: Exception) { -1L }
        if (declared > maxPickBytes) {
            PhotonLog.w(TAG, "pick refused before the read: $declared bytes is past the limit")
            return null
        }
        val out = java.io.ByteArrayOutputStream()
        val buf = ByteArray(1 shl 16)
        var total = 0L
        while (true) {
            val n = stream.read(buf)
            if (n < 0) break
            total += n
            if (total > maxPickBytes) {
                PhotonLog.w(TAG, "pick refused mid-read: past the limit")
                return null
            }
            out.write(buf, 0, n)
        }
        return out.toByteArray()
    }

    private fun openImagePicker() {
        imagePickerLauncher.launch("image/*")
    }

    // Any-file picker for attachments — same raw-bytes doctrine as the avatar path (no Android-side decoding), plus the display name via OpenableColumns so the receiver sees a real filename.
    private val attachPickerLauncher = registerForActivityResult(
        ActivityResultContracts.GetContent()
    ) { uri ->
        uri?.let {
            try {
                var name = "file"
                contentResolver.query(it, null, null, null, null)?.use { cursor ->
                    val idx = cursor.getColumnIndex(android.provider.OpenableColumns.DISPLAY_NAME)
                    if (idx >= 0 && cursor.moveToFirst()) {
                        cursor.getString(idx)?.let { n -> if (n.isNotEmpty()) name = n }
                    }
                }
                contentResolver.openInputStream(it)?.use { stream ->
                    val fileBytes = readBounded(it, stream) ?: return@use
                    if (nativePtr != 0L && fileBytes.isNotEmpty()) {
                        nativeSendAttachment(nativePtr, name, fileBytes)
                    }
                }
            } catch (e: Exception) {
                // Silently fail - Rust logs the absence
            }
        }
    }

    private fun openAttachPicker() {
        attachPickerLauncher.launch("*/*")
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        PhotonLog.installCrashLogger()
        live = this // the Service reaches here for the wave-start mic prompt
        applyWaveIntent(intent)

        // Pairing v2 beacon bridge: cache contexts + register the JNI upcall path before any
        // screen can ask the radio for anything (docs/pairing-v2.md).
        PhotonBeacon.init(this)
        PhotonNfc.init(this)
        // Wi-Fi Direct bearer bridge (docs/offgrid.md): same lifecycle as the beacon — register before any screen can ask for the radio.
        PhotonWifiDirect.init(this)

        // Create custom SurfaceView with InputConnection for IME text input
        val container = FrameLayout(this)
        surfaceView = PhotonSurfaceView(
            this,
            onTextInput = { text ->
                // Legacy commit path (hardware keys etc.)
                if (nativePtr != 0L) {
                    if (text == "\b") {
                        wakeFrames(); nativeOnKeyEvent(nativePtr, KeyEvent.KEYCODE_DEL)
                    } else {
                        wakeFrames(); nativeOnTextInput(nativePtr, text)
                    }
                }
            },
            onImeReplace = { start, end, text ->
                // Honest-IME path: TRUE range replacement on the focused Rust textbox (char offsets).
                if (nativePtr != 0L) {
                    nativeImeReplace(nativePtr, start, end, text)
                }
            }
        )
        container.addView(surfaceView, FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.MATCH_PARENT,
            FrameLayout.LayoutParams.MATCH_PARENT
        ))
        // EDGE TO EDGE (Nick 2026-09-16, "the top and bottom grey bars are still there"): the surface spans the whole display, under the status bar and the gesture pill, so the window's corners ARE the glass corners and the chrome's rounded corners can line up against them. The bars go transparent (Android 15 forces this at target 35 anyway); their extents reach Rust thru nativeSystemInsets so the layouts can keep content out from under them.
        WindowCompat.setDecorFitsSystemWindows(window, false)
        // THE CUTOUT IN EVERY ORIENTATION (Nick 2026-09-28, "landscape draws a full black rectangle where the camera is"): the default mode lets a window into the cutout only inside the status bar — portrait's top edge — and letterboxes a side cutout in landscape. ALWAYS (API 30+; SHORT_EDGES before, which covers a phone's side cutout too) draws everywhere; the side insets below keep content out from under it.
        if (Build.VERSION.SDK_INT >= 30) {
            window.attributes = window.attributes.apply { layoutInDisplayCutoutMode = android.view.WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS }
        } else if (Build.VERSION.SDK_INT >= 28) {
            window.attributes = window.attributes.apply { layoutInDisplayCutoutMode = android.view.WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES }
        }
        @Suppress("DEPRECATION")
        run {
            window.statusBarColor = android.graphics.Color.TRANSPARENT
            window.navigationBarColor = android.graphics.Color.TRANSPARENT
        }
        if (Build.VERSION.SDK_INT >= 29) {
            window.isNavigationBarContrastEnforced = false
            window.isStatusBarContrastEnforced = false
        }
        setContentView(container)

        // Use RGBA_8888 for efficient u32 pixel copies from Rust
        surfaceView.holder.setFormat(PixelFormat.RGBA_8888)
        surfaceView.holder.addCallback(this)

        // ROTATION_ANIMATION_JUMPCUT: when setRequestedOrientation flips the screen, do a hard cut with no rotation animation. This is the entire point of driving rotation ourselves — without it, every orientation change pays for the OS's default rotate animation (~300-500ms).
        //
        // colorMode = WIDE_COLOR_GAMUT: opt the Surface into the device's wide gamut (Display P3 on the Pixel 8 Pro) instead of the sRGB default. preferMinimalPostProcessing (API 30+) asks the compositor to skip vendor colour adjustments (saturation boost, "Vivid" mode, etc.). Together with `ANativeWindow_setBuffersDataSpace(ADATASPACE_DISPLAY_P3)` on the Rust side, this gives us a display-native pipeline: bytes we write land on the panel without an sRGB-clamp. Photon does its own colour management later in the paint pipeline (theme constants + chromatic wave get transformed before they're written to the framebuffer), so the OS-side clamp would only fight that work.
        window.attributes = window.attributes.also {
            it.rotationAnimation = WindowManager.LayoutParams.ROTATION_ANIMATION_JUMPCUT
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                it.preferMinimalPostProcessing = true
            }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            window.colorMode = ActivityInfo.COLOR_MODE_WIDE_COLOR_GAMUT
            // HDR (2026-10-20): an HDR window is what lets the display raise its headroom for the extended-range surface (fluor::host::android::hdr_surface). No window-level headroom: each frame asks for its own brightest light, so a frame that never passes white asks for nothing.
            window.colorMode = ActivityInfo.COLOR_MODE_HDR
            // HDR BEAMS (Settings → Beams): whether this phone's cameras can send one, asked once.
            try { nativeSetBeamHdrCapable(PhotonBeam.anyHlgCamera(this)) } catch (e: Throwable) { PhotonLog.w(TAG, "beam HDR probe", e) }
            if (Build.VERSION.SDK_INT >= 34) {
                display?.let { d ->
                    if (d.isHdrSdrRatioAvailable) {
                        nativeSetHdrHeadroom(d.hdrSdrRatio)
                        hdrRatioListener = java.util.function.Consumer<android.view.Display> { changed ->
                            nativeSetHdrHeadroom(changed.hdrSdrRatio)
                            wakeFrames()
                        }.also { d.registerHdrSdrRatioChangedListener(mainExecutor, it) }
                    }
                }
            }
            // Push the device's actual display primaries down to Rust. `preferredWideGamutColorSpace` returns the ColorSpace.Rgb the panel claims (Display P3 on the Pixel 8 Pro). Its `transform` is the 9-float RGB→XYZ_D50 matrix in row-major order; `primaries` is `[Rx Ry Gx Gy Bx By]` in CIE 1931 xy chromaticity. Photon composes these with its own LMS→XYZ to drive the chromatic wave with native panel coordinates instead of a hardcoded REC2020 approximation that's outside the display's gamut anyway.
            val cs = display?.preferredWideGamutColorSpace
            if (cs is android.graphics.ColorSpace.Rgb) {
                nativeSetDisplayColorSpace(cs.transform, cs.primaries)
            } else {
                PhotonLog.w(TAG, "ColorPipeline: display.preferredWideGamutColorSpace is not Rgb (${cs?.javaClass?.simpleName}) — falling back to hardcoded matrices")
            }
        }
        // Initialize gravity sensor — listener fills gravityX/Y/Z and calls updateOrientationFromGravity at ~60Hz (SENSOR_DELAY_UI). gravitySensor may be null on very old devices (TYPE_GRAVITY is a virtual sensor composited from accelerometer + gyro); when null the listener never registers and orientation stays at whatever the OS picks.
        sensorManager = getSystemService(Context.SENSOR_SERVICE) as SensorManager
        gravitySensor = sensorManager.getDefaultSensor(Sensor.TYPE_GRAVITY)

        // Initialize scale gesture detector for pinch-to-zoom
        scaleGestureDetector = ScaleGestureDetector(this, object : ScaleGestureDetector.OnScaleGestureListener {
            override fun onScale(detector: ScaleGestureDetector): Boolean {
                if (nativePtr != 0L) {
                    nativeOnScale(nativePtr, detector.scaleFactor)
                }
                return true
            }

            override fun onScaleBegin(detector: ScaleGestureDetector): Boolean {
                return true  // Accept gesture
            }

            override fun onScaleEnd(detector: ScaleGestureDetector) {
                // The release edge: Rust persists the settled zoom here (desktop's analog is Ctrl/Cmd key-up).
                if (nativePtr != 0L) {
                    nativeOnScaleEnd(nativePtr)
                }
            }
        })

        // Handle touch events with action types
        surfaceView.setOnTouchListener { _, event ->
            // Pass to scale detector first
            scaleGestureDetector.onTouchEvent(event)

            if (nativePtr != 0L) {
                val masked = event.action and MotionEvent.ACTION_MASK
                // A SECOND FINGER ends the one-finger gesture for good (Nick 2026-09-16, "zoom snaps to the wrong finger upon release, jerking the display"): event.x/y is pointer index 0, so when the first finger lifted mid-pinch the next MOVE reported the OTHER finger's position and Rust saw one giant drag. From the second finger's touch until EVERY finger is up, Rust gets one CANCEL (the tap arbiter and the drag-scroll disarm) and then nothing — the pinch is the scale detector's alone.
                if (masked == MotionEvent.ACTION_POINTER_DOWN && !multiTouch) {
                    multiTouch = true
                    touchDown = false
                    wakeFrames()
                    nativeOnTouch(nativePtr, 3, event.x, event.y)
                }
                if (multiTouch) {
                    if (masked == MotionEvent.ACTION_UP || masked == MotionEvent.ACTION_CANCEL) {
                        multiTouch = false
                    }
                    return@setOnTouchListener true
                }
                val action = when (masked) {
                    MotionEvent.ACTION_DOWN -> 0
                    MotionEvent.ACTION_UP -> 1
                    MotionEvent.ACTION_MOVE -> 2
                    MotionEvent.ACTION_CANCEL -> 3
                    else -> -1
                }
                if (action >= 0) {
                    touchDown = action == 0 || action == 2
                    wakeFrames()
                    val keyboardAction = nativeOnTouch(nativePtr, action, event.x, event.y)
                    when (keyboardAction) {
                        1 -> showKeyboard()
                        -1 -> hideKeyboard()
                    }
                }
            }
            true
        }

        // IME insets: the surface NEVER resizes for the keyboard (adjustNothing in the manifest, and
        // no layoutParams surgery here — the old manual SurfaceView shrink is gone). The keyboard
        // just composites over the bottom of the always-full-screen surface; we report its height to
        // Rust, which lifts the compose bar + message list above it. This is what keeps the app's
        // scale (the full-screen harmonic mean) rock-steady across keyboard open/close.
        // Listen on the DECOR view, not the SurfaceView: Samsung's One UI consumes the IME inset
        // before it reaches child views under adjustNothing, so a child listener reported 0 there —
        // keyboard up, compose box buried (Samsung-only report 2026-07-25). The decor gets the raw
        // insets on every ROM; we only read, never consume, so nothing else changes.
        ViewCompat.setOnApplyWindowInsetsListener(window.decorView) { _, insets ->
            // The decor-measured IME inset includes the region the keyboard shares with the nav bar,
            // but our surface already sits ABOVE the nav bar (the window fits system bars) — passing
            // the raw value overshot the lift by the nav-bar height, leaving a dead gap between the
            // compose box and the keyboard. Subtract the overlap; clamp at zero for gesture nav.
            // Edge to edge now (2026-09-16): the surface runs under the nav bar, so the keyboard's raw inset is the lift (it includes the bar the keyboard sits on) — the old "minus the nav bar" correction described a surface that stopped above it.
            val rawIme = insets.getInsets(WindowInsetsCompat.Type.ime()).bottom
            val navBar = insets.getInsets(WindowInsetsCompat.Type.navigationBars()).bottom
            val statusBar = insets.getInsets(WindowInsetsCompat.Type.statusBars()).top
            val cutoutTop = insets.getInsets(WindowInsetsCompat.Type.displayCutout()).top
            val imeHeight = if (rawIme > 0) rawIme else 0
            if (imeHeight != lastImeInset) {
                lastImeInset = imeHeight
                nativeImeInset(imeHeight)
            }
            val top = maxOf(statusBar, cutoutTop)
            // The SIDES: a landscape cutout, or a 3-button nav bar that moves to the side in landscape.
            val cutout = insets.getInsets(WindowInsetsCompat.Type.displayCutout())
            val sideNav = insets.getInsets(WindowInsetsCompat.Type.navigationBars())
            val left = maxOf(cutout.left, sideNav.left)
            val right = maxOf(cutout.right, sideNav.right)
            if (top != lastTopInset || navBar != lastBottomInset || left != lastLeftInset || right != lastRightInset) {
                lastTopInset = top
                lastBottomInset = navBar
                lastLeftInset = left
                lastRightInset = right
                nativeSystemInsets(top, navBar, left, right)
            }
            // THE GLASS RADIUS (Nick 2026-09-16): the physical corner radius the OS reports for each corner (API 31+) — the largest of the four is the chrome's small-corner radius, twice it the big one. Reported once per change; -1 = never reported.
            if (Build.VERSION.SDK_INT >= 31) {
                val wi = insets.toWindowInsets()
                if (wi != null) {
                    var r = 0
                    for (pos in intArrayOf(android.view.RoundedCorner.POSITION_TOP_LEFT, android.view.RoundedCorner.POSITION_TOP_RIGHT, android.view.RoundedCorner.POSITION_BOTTOM_LEFT, android.view.RoundedCorner.POSITION_BOTTOM_RIGHT)) {
                        r = maxOf(r, wi.getRoundedCorner(pos)?.radius ?: 0)
                    }
                    if (r != lastGlassRadius) {
                        lastGlassRadius = r
                        nativeGlassRadius(r)
                    }
                }
            }
            insets
        }

        // Gather device fingerprint (no permissions needed)
        fingerprintResult = DeviceFingerprint.gather(this)
        initializeNativeIfReady()

        // Subscribe to FCM topic for peer update notifications
        // When any peer's IP changes, FGTW broadcasts to this topic
        FirebaseMessaging.getInstance().subscribeToTopic("peer_updates")

        // Request notification permission (Android 13+) and create channel. The MICROPHONE is NOT
        // requested here — it's prompted contextually at the first wave (see micPermissionLauncher).
        requestNotificationPermission()
    }

    private fun requestNotificationPermission() {
        // The alert path's standing state, once per start (Emma's phone 2026-10-21: "permissions issues" and the log could not say which).
        try {
            val notifs = androidx.core.app.NotificationManagerCompat.from(this).areNotificationsEnabled()
            val pm = getSystemService(Context.POWER_SERVICE) as android.os.PowerManager
            val unrestricted = pm.isIgnoringBatteryOptimizations(packageName)
            PhotonLog.i(TAG, "permissions: notifications ${if (notifs) "on" else "OFF"}, battery ${if (unrestricted) "unrestricted" else "optimised (Doze may hold alerts)"}")
        } catch (e: Throwable) {
            PhotonLog.w(TAG, "permissions: state unreadable: $e")
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            when {
                ContextCompat.checkSelfPermission(
                    this,
                    Manifest.permission.POST_NOTIFICATIONS
                ) == PackageManager.PERMISSION_GRANTED -> {
                    // Already have permission
                    createNotificationChannel()
                }
                else -> {
                    // Request permission
                    notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
                }
            }
        } else {
            // Android 12 and below don't need runtime permission
            createNotificationChannel()
        }
    }

    private fun createNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val importance = NotificationManager.IMPORTANCE_HIGH
            val channel = NotificationChannel(CHANNEL_ID, CHANNEL_NAME, importance).apply {
                description = "Photon message notifications"
                // Silent channel: the app plays the sender's chirp (AudioTrack) + haptic (VibrationEffect)
                // itself, so the OS default tone never fires and the sound is per-contact. See
                // PhotonConnectionService.postMessageNotification.
                setSound(null, null)
                enableVibration(false)
            }
            val manager = getSystemService(NotificationManager::class.java)
            manager.createNotificationChannel(channel)
        }

        // Start foreground service for persistent connection
        startConnectionService()
    }

    private fun startConnectionService() {
        fingerprintResult?.let { fp ->
            // Start service with fingerprint and data dir
            val serviceIntent = Intent(this, PhotonConnectionService::class.java).apply {
                putExtra("fingerprint", fp.fingerprint)
                putExtra("dataDir", filesDir.absolutePath)
                // Shadow ring for the dual-ring vault — different mount than filesDir, so a single-volume torn write or partition flake doesn't take both rings down in the same session. getExternalFilesDir(null) is app-scoped (no permission needed, dies with uninstall just like filesDir) and on a real device is effectively always present; the Rust side falls back to filesDir-with-shadow-suffix if it ever comes back null.
                putExtra("shadowDir", getExternalFilesDir(null)?.absolutePath ?: "")
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                startForegroundService(serviceIntent)
            } else {
                startService(serviceIntent)
            }

            // Bind to service to get network pointer
            bindService(serviceIntent, serviceConnection, Context.BIND_AUTO_CREATE)
            PhotonLog.d(TAG, "Started and binding to PhotonConnectionService")
        }
    }

    private fun stopConnectionService() {
        if (serviceBound) {
            unbindService(serviceConnection)
            serviceBound = false
        }
        val serviceIntent = Intent(this, PhotonConnectionService::class.java)
        stopService(serviceIntent)
    }

    private fun initializeNativeIfReady() {
        // Need: surface ready, service bound with network initialized, not already initialized
        if (!surfaceReady || !serviceBound || nativePtr != 0L) return

        val service = connectionService ?: return
        if (!service.isNetworkReady()) {
            PhotonLog.d(TAG, "Service not ready yet, waiting...")
            return
        }

        val networkPtr = service.getNetworkPtr()
        if (networkPtr == 0L) {
            PhotonLog.e(TAG, "Network pointer is null")
            return
        }

        // On first launch after reinstall the tohu session file is gone but the sticky broadcast
        // may still hold the capsule. Restore before initializing the native UI so query_resume
        // can skip re-attest on the first frame.
        val broadcastVsf = service.readSessionBroadcast()
        if (broadcastVsf != null && broadcastVsf.isNotEmpty()) {
            val restored = nativeRestoreSessionFromVsf(broadcastVsf)
            PhotonLog.d(TAG, "Session restore from sticky broadcast: $restored")
        }

        val holder = surfaceView.holder
        // Samsung needs workarounds for Choreographer throttling
        val isSamsung = android.os.Build.MANUFACTURER.equals("samsung", ignoreCase = true)

        // ADOPT the app the service is already running headless (2026-10-13): the same Rust app carries on — attested, mid-ceremony, whatever it was doing — and only learns the screen's size. Build fresh only when none exists.
        val running = PhotonConnectionService.sharedContext
        if (running != 0L) {
            nativePtr = running
            nativeResize(nativePtr, holder.surfaceFrame.width(), holder.surfaceFrame.height())
            PhotonLog.i(TAG, "screen adopted the running app at 0x${running.toString(16)}")
        } else {
            PhotonLog.d(TAG, "Initializing native UI with network ptr 0x${networkPtr.toString(16)}")
            nativePtr = nativeInitWithNetwork(
                holder.surfaceFrame.width(),
                holder.surfaceFrame.height(),
                networkPtr,
                isSamsung
            )
        }
        PhotonConnectionService.activityAttached = nativePtr != 0L

        if (nativePtr != 0L) {
            PhotonLog.d(TAG, "Native UI initialized at 0x${nativePtr.toString(16)}")
            // Hand the Activity-context ptr to the service so its RX worker can drive a headless
            // protocol tick (nativeServiceTick) while we're backgrounded — the Choreographer stops
            // calling doFrame then, but CLUTCH/chat still needs to advance. The ptr stays valid until
            // onDestroy, which clears it back to 0 so the service never ticks a freed context.
            service.setActivityContextPtr(nativePtr)
            // Start render loop
            Choreographer.getInstance().postFrameCallback(this)
        } else {
            PhotonLog.e(TAG, "Failed to initialize native UI")
        }
    }

    // SurfaceHolder.Callback
    override fun surfaceCreated(holder: SurfaceHolder) {
        surfaceReady = true
        initializeNativeIfReady()

        // Resume render loop if we already have a context (app resume case)
        if (nativePtr != 0L) {
            Choreographer.getInstance().postFrameCallback(this)
        }
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        // With adjustNothing + no manual layoutParams surgery, the surface only changes on creation,
        // rotation, and real window resizes (split-screen) — the IME never touches it. Forward as-is.
        if (nativePtr != 0L) {
            nativeResize(nativePtr, width, height)
        }
    }

    private fun showKeyboard() {
        val imm = getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager
        surfaceView.requestFocus()
        imm.showSoftInput(surfaceView, InputMethodManager.SHOW_IMPLICIT)
    }

    private fun hideKeyboard() {
        val imm = getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager
        imm.hideSoftInputFromWindow(surfaceView.windowToken, 0)
    }

    // Reset the IME's input state on the surface — recreates the InputConnection (composingText = ""), so a predictive keyboard forgets the text we just sent and cleared.
    private fun restartImeInput() {
        val imm = getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager
        imm.restartInput(surfaceView)
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        surfaceReady = false
        Choreographer.getInstance().removeFrameCallback(this)
        frameHandler.removeCallbacks(idleFrameRunnable)
    }

    // Choreographer.FrameCallback - render loop
    override fun doFrame(frameTimeNanos: Long) {
        if (nativePtr != 0L && surfaceReady) {
            val surface = surfaceView.holder.surface
            if (surface.isValid) {
                val wrote = nativeDraw(nativePtr, surface)
                if (wrote || touchDown) idleFrames = 0 else idleFrames++
                // Poll the soft-keyboard signal each frame so app-driven focus changes (e.g. dropping focus from the textbox when attestation starts) propagate to the IME without waiting for the next user touch. `wants_keyboard` is a take-on-change one-shot — almost every frame returns 0 (no change), so this is cheap.
                when (nativePollKeyboard(nativePtr)) {
                    1 -> showKeyboard()
                    -1 -> hideKeyboard()
                }
                // After a send the app cleared its compose box; restart IME input so a predictive keyboard's stale composing buffer doesn't re-materialise the just-sent text on the next keystroke.
                if (nativePollInputReset(nativePtr) == 1) {
                    restartImeInput()
                }
                // Honest-IME mirror: feed the focused textbox's REAL text + cursor to the InputConnection each frame (refreshEditorMirror no-ops when unchanged and fires updateSelection when not) — voice typing reads the field back continuously and aborts against an editor that lies.
                run {
                    val t = nativeImeEditorText(nativePtr)
                    val cChars = nativeImeEditorCursor(nativePtr)
                    val c16 = try { t.offsetByCodePoints(0, cChars.coerceIn(0, t.codePointCount(0, t.length))) } catch (_: Exception) { t.length }
                    surfaceView.refreshEditorMirror(t, c16)
                }
                // Avatar tap (Ready screen) → launch the system image picker. App-driven, not touch-driven, so it polls alongside the keyboard signal instead of riding the nativeOnTouch return like the legacy 2-code path did.
                if (nativePollAvatarPicker(nativePtr) == 1) {
                    openImagePicker()
                }
                // Paperclip (conversation) → any-file picker.
                if (nativePollAttachPicker(nativePtr) == 1) {
                    openAttachPicker()
                }
                when (nativePollKeepHold(nativePtr)) {
                    1 -> try { if (!keepWakeLock.isHeld) keepWakeLock.acquire(30 * 60 * 1000L) } catch (e: Exception) { PhotonLog.w("Keep", "wake lock acquire failed", e) }
                    -1 -> try { if (keepWakeLock.isHeld) keepWakeLock.release() } catch (e: Exception) { PhotonLog.w("Keep", "wake lock release failed", e) }
                }
                when (nativePollSessionBroadcast(nativePtr)) {
                    1 -> connectionService?.sendSessionBroadcast()
                    -1 -> connectionService?.clearSessionBroadcast()
                    2 -> connectionService?.ensureSessionBroadcast()  // periodic freshness: re-post only if evicted
                    // KILL (Security page, 2026-09-10): the sticky capsule must go BEFORE the process, or the next launch re-attests from it; then the service stops (no START_STICKY resurrection) and the process dies.
                    -2 -> {
                        connectionService?.clearSessionBroadcast()
                        try { stopService(Intent(this@PhotonActivity, PhotonConnectionService::class.java)) } catch (_: Exception) {}
                        finishAndRemoveTask()
                        android.os.Process.killProcess(android.os.Process.myPid())
                    }
                    // WIPED (owner 2026-11-22, "Just close Photon"): a wipe or a release is done and its contacts backup sweep has finished. The capsule goes first, then the service, then the process; nothing starts it again, and the next launch is a blank slate.
                    -3 -> {
                        connectionService?.clearSessionBroadcast()
                        try { stopService(Intent(this@PhotonActivity, PhotonConnectionService::class.java)) } catch (_: Exception) {}
                        finishAndRemoveTask()
                        android.os.Process.killProcess(android.os.Process.myPid())
                    }
                }
                // Self-update: a hash-verified APK is staged — hand it to the system installer (the OS owns package installs; its prompt is the second click).
                nativePollApkInstall(nativePtr)?.let { apkPath ->
                    installApk(apkPath)
                }
                // Clipboard hand-off (copy-words / copy-name): Android 13+ shows its own "copied" overlay.
                nativePollClipboardCopy(nativePtr)?.let { text ->
                    val cm = getSystemService(android.content.ClipboardManager::class.java)
                    cm.setPrimaryClip(android.content.ClipData.newPlainText("photon", text))
                }
            }
            // Schedule next frame — at vsync while anything moves, on the idle cadence otherwise.
            scheduleNextFrame()
        }
    }

    /** Install a staged self-update APK (docs/updates.md, Android path). PackageInstaller SESSION first: on Android 12+ with photon as its own installer-of-record the install is UNATTENDED (USER_ACTION_NOT_REQUIRED) — no dialog, the OS swaps the package and restarts us. The first session install (or an OEM that refuses unattended) surfaces the one system confirm via STATUS_PENDING_USER_ACTION, which is also the bootstrap that TRANSFERS installer-of-record to photon — silent from then on. The classic ACTION_VIEW intent stays as the last-ditch fallback. */
    private fun installApk(path: String) {
        // OFF the main thread (2026-09-10): the session write copies and fsyncs the whole APK (~50 MB) — seconds on flash, and the main thread owed the system a focus event meanwhile (ANR "Input dispatching timed out" right after an update prompt). The installer's own UI and result broadcast need nothing from this thread.
        Thread({
            try {
                PhotonSelfUpdate.installSession(this, path)
            } catch (e: Exception) {
                PhotonLog.e("Update", "session install failed (${e.message}) — falling back to system installer intent")
                runOnUiThread { installApkIntent(path) }
            }
        }, "photon-install").start()
    }

    private fun installApkIntent(path: String) {
        try {
            val file = java.io.File(path)
            val uri = androidx.core.content.FileProvider.getUriForFile(this, "$packageName.fileprovider", file)
            val intent = android.content.Intent(android.content.Intent.ACTION_VIEW).apply {
                setDataAndType(uri, "application/vnd.android.package-archive")
                addFlags(android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION)
                addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            startActivity(intent)
        } catch (e: Exception) {
            PhotonLog.e("Update", "installer launch failed: ${e.message}")
        }
    }

    override fun onDestroy() {
        super.onDestroy()
        if (Build.VERSION.SDK_INT >= 34) hdrRatioListener?.let { display?.unregisterHdrSdrRatioChangedListener(it) }
        hdrRatioListener = null
        if (live === this) live = null // drop the Service's back-reference to this (possibly recreated) Activity
        Choreographer.getInstance().removeFrameCallback(this)
        frameHandler.removeCallbacks(idleFrameRunnable)
        PhotonConnectionService.activityAttached = false
        if (nativePtr != 0L) {
            // THE SCREEN LETS GO, THE APP STAYS (field 2026-10-13, Brittany): while the service lives it keeps this same app running headless — freeing it here is what left a phone dark for days. Only with no service to carry it does the screen free it, as before.
            if (PhotonConnectionService.live == null) {
                PhotonConnectionService.sharedContext = 0L
                nativeDestroy(nativePtr)
            } else {
                PhotonLog.i(TAG, "screen destroyed — the service keeps the app running headless")
            }
            nativePtr = 0
        }
    }

    /** singleTask: a notification tap while we're alive arrives here, not in onCreate. */
    override fun onNewIntent(intent: Intent?) {
        super.onNewIntent(intent)
        setIntent(intent)
        applyWaveIntent(intent)
    }

    /** The wave surface's two intent extras (see PhotonConnectionService.postWaveNotification): INCOMING_WAVE = show over the keyguard + light the screen; WAVE_ACTION=answer = the notification's Answer, forwarded to the Service (or parked until it binds). */
    private fun applyWaveIntent(intent: Intent?) {
        if (intent == null) return
        // Only this process's own PendingIntents carry the run nonce (security audit UPW-009): this Activity is exported, so a launch intent from any other app is a plain launch and its extras are ignored — else a co-installed app could auto-answer a ringing wave, force the screen on over the lock, or steer the UI to a conversation.
        if (intent.getStringExtra(PhotonConnectionService.EXTRA_RUN_NONCE) != PhotonConnectionService.RUN_NONCE) {
            if (intent.hasExtra(PhotonConnectionService.EXTRA_OPEN_CONVERSATION) || intent.hasExtra(PhotonConnectionService.EXTRA_OPEN_FLEET) || intent.hasExtra(PhotonConnectionService.EXTRA_INCOMING_WAVE) || intent.hasExtra(PhotonConnectionService.EXTRA_WAVE_ACTION)) {
                PhotonLog.w(TAG, "intent extras without this run's nonce ignored")
            }
            return
        }
        // A message notification's tap: hand its conversation to Rust once (the tick opens it, even on a cold launch where the app is not up yet).
        intent.getStringExtra(PhotonConnectionService.EXTRA_OPEN_CONVERSATION)?.let { conv ->
            intent.removeExtra(PhotonConnectionService.EXTRA_OPEN_CONVERSATION)
            nativeOpenConversation(conv)
        }
        // A departure request's tap: the Fleet page, once.
        if (intent.getBooleanExtra(PhotonConnectionService.EXTRA_OPEN_FLEET, false)) {
            intent.removeExtra(PhotonConnectionService.EXTRA_OPEN_FLEET)
            nativeOpenFleet()
        }
        if (intent.getBooleanExtra(PhotonConnectionService.EXTRA_INCOMING_WAVE, false)) {
            setWaveLockScreenFlags(true)
        }
        if (intent.getStringExtra(PhotonConnectionService.EXTRA_WAVE_ACTION) == "answer") {
            intent.removeExtra(PhotonConnectionService.EXTRA_WAVE_ACTION) // once — a re-delivered intent must not re-answer
            val svc = connectionService
            if (svc != null) {
                svc.waveAction(true)
                PhotonLog.i(TAG, "wave: notification Answer forwarded to the Service")
            } else {
                pendingWaveAnswer = true
                PhotonLog.i(TAG, "wave: notification Answer parked until the Service binds")
            }
        }
    }

    /** Once per run, after a ring that Android 14+ kept off the lock screen (the Service's fullScreenDenied): the system page with the one switch, "Allow full-screen notifications", for this app. Nothing stored: a run that never rings never asks, and a switch already on is never asked for. */
    private var askedFullScreenRing = false
    private fun askFullScreenRingOnce() {
        if (Build.VERSION.SDK_INT < 34 || askedFullScreenRing) return
        val svc = PhotonConnectionService.live ?: return
        if (!svc.fullScreenDenied) return
        val nm = getSystemService(NotificationManager::class.java)
        if (nm.canUseFullScreenIntent()) {
            svc.fullScreenDenied = false
            return
        }
        askedFullScreenRing = true
        try {
            startActivity(Intent(android.provider.Settings.ACTION_MANAGE_APP_USE_FULL_SCREEN_INTENT).setData(android.net.Uri.parse("package:$packageName")))
            PhotonLog.i(TAG, "wave: full-screen notifications are off for Photon — opened the system switch (a ring cannot reach the lock screen until it is on)")
        } catch (e: Exception) { PhotonLog.w(TAG, "wave: could not open the full-screen notification switch", e) }
    }

    /** Show over the lock screen and turn the screen on while a wave rings or runs; back to normal when it ends (the Service clears it from stopWaveAudio). API 27+; older devices keep the window-flag path unset and simply ring behind the lock. */
    fun setWaveLockScreenFlags(on: Boolean) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1) {
            setShowWhenLocked(on)
            setTurnScreenOn(on)
            if (on) {
                (getSystemService(KEYGUARD_SERVICE) as? android.app.KeyguardManager)?.requestDismissKeyguard(this, null)
            }
        }
    }

    /** The screen stays on for the whole wave (Nick 2026-11-01: "screen turns off in a beam"): the screen timeout was the only thing deciding, so a beam blanked mid-sentence. At the ear the proximity lock still blanks it — a proximity wake lock overrides this flag — so only the timeout is held off. Cleared at hangup; re-applied in onResume for an Activity recreated mid-wave. */
    fun setWaveKeepScreenOn(on: Boolean) {
        if (on) window.addFlags(android.view.WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        else window.clearFlags(android.view.WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
    }

    override fun onPause() {
        super.onPause()
        inForeground = false
        nativeSetForeground(false)
        // The defocus edge FIRST, while this thread still owns the app: the draft is written before Android can freeze or kill the process.
        pushFocus()
        try { (getSystemService(DISPLAY_SERVICE) as android.hardware.display.DisplayManager).unregisterDisplayListener(displayListener) } catch (_: Throwable) {}
        Choreographer.getInstance().removeFrameCallback(this)
        frameHandler.removeCallbacks(idleFrameRunnable)
        sensorManager.unregisterListener(gravityListener)
        contentResolver.unregisterContentObserver(rotationSettingObserver)
    }

    override fun onResume() {
        super.onResume()
        // A grant flipped in the system settings while we were away is seen here, and clears a refusal.
        if (ContextCompat.checkSelfPermission(this, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) micRefused = false
        if (ContextCompat.checkSelfPermission(this, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) cameraRefused = false
        reportGrants()
        askFullScreenRingOnce()
        setWaveKeepScreenOn(PhotonConnectionService.live?.waveAudioRunning == true)
        if (!networkCallbackRegistered) {
            try {
                (getSystemService(CONNECTIVITY_SERVICE) as android.net.ConnectivityManager).registerDefaultNetworkCallback(networkCallback)
                networkCallbackRegistered = true
            } catch (e: Exception) { PhotonLog.w("Net", "default network callback not registered", e) }
        }
        inForeground = true
        nativeSetForeground(true)
        pushFocus()
        try { (getSystemService(DISPLAY_SERVICE) as android.hardware.display.DisplayManager).registerDisplayListener(displayListener, null) } catch (_: Throwable) {}
        pushDisplayState()
        // WFD work parked on the permission gate gets its retry now that a foreground exists to prompt from (a background stranded-arm cannot show the dialog).
        PhotonWifiDirect.retryPending()
        // Entering the app clears any pending "new message" notification — the user is now looking at the message list.
        getSystemService(NotificationManager::class.java)
            ?.cancel(PhotonConnectionService.MESSAGE_NOTIFICATION_ID)
        gravitySensor?.let {
            sensorManager.registerListener(gravityListener, it, SensorManager.SENSOR_DELAY_UI)
        }
        // Re-read the auto-rotate lock (the user may have toggled it while we were backgrounded) and watch it live.
        autoRotateEnabled = readAutoRotate()
        updateOrientationFromGravity()
        contentResolver.registerContentObserver(
            Settings.System.getUriFor(Settings.System.ACCELEROMETER_ROTATION),
            false,
            rotationSettingObserver,
        )
        if (nativePtr != 0L && surfaceReady) {
            Choreographer.getInstance().postFrameCallback(this)
        }
    }

    // Handle key events from soft keyboard
    override fun onKeyDown(keyCode: Int, event: KeyEvent?): Boolean {
        if (nativePtr == 0L) return super.onKeyDown(keyCode, event)

        // Handle special keys
        when (keyCode) {
            KeyEvent.KEYCODE_DEL,      // Backspace
            KeyEvent.KEYCODE_ENTER,    // Enter/Done
            KeyEvent.KEYCODE_DPAD_LEFT,
            KeyEvent.KEYCODE_DPAD_RIGHT -> {
                wakeFrames()
                if (nativeOnKeyEvent(nativePtr, keyCode)) {
                    return true
                }
            }
        }

        // 3-button-nav back key: claim it so we can distinguish a LONG press (the real close — Shift+Escape's desktop twin) from a tap (one back level / hide). Gesture navigation never delivers this key — it arrives via onBackPressed with no long-press concept, so gesture users only get tap semantics.
        if (keyCode == KeyEvent.KEYCODE_BACK) {
            event?.startTracking()
            return true
        }

        // Handle text input
        event?.let {
            val unicodeChar = it.unicodeChar
            if (unicodeChar != 0) {
                val text = unicodeChar.toChar().toString()
                wakeFrames(); nativeOnTextInput(nativePtr, text)
                return true
            }
        }

        return super.onKeyDown(keyCode, event)
    }

    override fun onKeyLongPress(keyCode: Int, event: KeyEvent?): Boolean {
        if (keyCode == KeyEvent.KEYCODE_BACK) {
            // Long-press back = the deliberate quit (desktop's Shift+Escape): remove the task, but the foreground service stays — the network + doorbell survive; only the UI is gone.
            PhotonLog.d(TAG, "Back long-press — real close (task removed, service stays)")
            finishAndRemoveTask()
            return true
        }
        return super.onKeyLongPress(keyCode, event)
    }

    override fun onKeyUp(keyCode: Int, event: KeyEvent?): Boolean {
        if (keyCode == KeyEvent.KEYCODE_BACK) {
            // A completed TAP (not canceled by the long-press firing): normal back semantics.
            if (event != null && !event.isCanceled) {
                backOneLevel()
            }
            return true
        }
        return super.onKeyUp(keyCode, event)
    }

    // One back step: Rust pops a level (friend panel → chat → contacts, settings → contacts, …); at the top of the stack it declines and we HIDE, never exit — the app is resident (foreground service keeps the network alive; desktop parity is close-to-tray). The Activity stays warm for an instant resume.
    private fun backOneLevel() {
        if (nativePtr != 0L && nativeOnBackPressed(nativePtr)) {
            return
        }
        moveTaskToBack(true)
    }

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {
        // Gesture-nav back (no key events) lands here.
        backOneLevel()
    }
}
