package com.halil.cabledeck

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.usb.UsbAccessory
import android.hardware.usb.UsbManager
import android.media.MediaCodecList
import android.media.MediaFormat
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import android.view.KeyEvent
import android.view.Surface
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import com.halil.cabledeck.data.SettingsStore
import com.halil.cabledeck.input.InputManager
import com.halil.cabledeck.input.MotionInputManager
import com.halil.cabledeck.protocol.AudioCaps
import com.halil.cabledeck.protocol.ControlMessage
import com.halil.cabledeck.protocol.DeviceInfo
import com.halil.cabledeck.protocol.DisplayInfo
import com.halil.cabledeck.protocol.Protocol
import com.halil.cabledeck.protocol.VideoCaps
import com.halil.cabledeck.protocol.VideoConfig
import com.halil.cabledeck.ui.CableDeckRoot
import com.halil.cabledeck.ui.CableDeckTheme
import com.halil.cabledeck.usb.AccessorySession
import com.halil.cabledeck.usb.AdbListener
import java.util.Locale
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.abs
import kotlin.math.roundToInt

class MainActivity : ComponentActivity(), AccessorySession.Listener {

    private lateinit var usbManager: UsbManager
    private lateinit var settingsStore: SettingsStore
    private lateinit var accessorySession: AccessorySession
    private lateinit var inputManager: InputManager
    private lateinit var adbListener: AdbListener

    /** The user ended sharing: a host that keeps trying must not start it again. */
    private var stoppedByUser = false

    private var sessionState by mutableStateOf<AccessorySession.State>(AccessorySession.State.WaitingForUsb)
    private var isSharing by mutableStateOf(false)
    private var activeVideoConfig by mutableStateOf<VideoConfig?>(null)
    private var linkStatsText by mutableStateOf<String?>(null)

    private val lastStatsUiUpdateMs = AtomicLong(0L)
    private val mainHandler = Handler(Looper.getMainLooper())

    /**
     * A session that ended while the accessory stays attached (host restarted, host asked for a new
     * HELLO) gets no new USB_ACCESSORY_ATTACHED: reopen the accessory while sharing.
     */
    private val reopenAttachedAccessory = Runnable {
        if (isSharing && !accessorySession.isConnected) probeAttachedAccessory()
    }
    private var permissionRequestedForAccessory: UsbAccessory? = null

    private val usbPermissionReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            if (intent.action != ACTION_USB_PERMISSION) return
            permissionRequestedForAccessory = null
            val accessory = extractAccessoryExtra(intent)
            val granted = intent.getBooleanExtra(UsbManager.EXTRA_PERMISSION_GRANTED, false)
            if (granted && accessory != null) {
                Log.i(TAG, "USB accessory permission granted")
                openAccessoryAndStream(accessory)
            } else {
                Log.w(TAG, "USB accessory permission denied")
                sessionState = AccessorySession.State.WaitingForUsb
            }
        }
    }

    private val usbDetachReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            if (intent.action != UsbManager.ACTION_USB_ACCESSORY_DETACHED) return
            Log.i(TAG, "USB accessory detached; stopping AOA2 session")
            permissionRequestedForAccessory = null
            accessorySession.close()
            stopSharing()
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        window.attributes = window.attributes.apply {
            layoutInDisplayCutoutMode =
                WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
        }

        usbManager = getSystemService(Context.USB_SERVICE) as UsbManager
        settingsStore = SettingsStore(applicationContext)

        accessorySession = AccessorySession(
            helloProvider = { buildHelloMessage() },
            isAudioEnabledProvider = { settingsStore.current.audioEnabled },
            listener = this
        )

        inputManager = MotionInputManager(
            isPenEnabled = { settingsStore.current.sPenEnabled },
            isTouchEnabled = { settingsStore.current.touchEnabled },
            isMouseAccepted = { accessorySession.acceptsMouse },
            isKeyboardAccepted = { accessorySession.acceptsKeyboard }
        ) { payload, timestampUs ->
            accessorySession.sendInputPacket(payload, timestampUs)
        }

        adbListener = AdbListener { pipe -> accessorySession.open(pipe) }

        ContextCompat.registerReceiver(
            this,
            usbPermissionReceiver,
            IntentFilter(ACTION_USB_PERMISSION),
            ContextCompat.RECEIVER_NOT_EXPORTED
        )
        ContextCompat.registerReceiver(
            this,
            usbDetachReceiver,
            IntentFilter(UsbManager.ACTION_USB_ACCESSORY_DETACHED),
            ContextCompat.RECEIVER_EXPORTED
        )

        setContent {
            val settings by settingsStore.state.collectAsState()

            LaunchedEffect(isSharing) {
                applyDisplayMode(fullscreen = isSharing)
            }

            CableDeckTheme {
                CableDeckRoot(
                    settings = settings,
                    deviceRefreshHz = readDeviceRefreshRates().firstOrNull() ?: 60,
                    sessionState = sessionState,
                    isSharing = isSharing,
                    activeVideoConfig = activeVideoConfig,
                    linkStats = linkStatsText,
                    inputManager = inputManager,
                    onSurfaceAttached = { surface ->
                        lockSurfaceFrameRate(surface, targetRefreshRateHz())
                        accessorySession.attachSurface(surface)
                    },
                    onSurfaceDetached = {
                        accessorySession.detachSurface()
                    },
                    onToggleSharing = {
                        if (isSharing) stopByUser() else startSharing()
                    },
                    onStopSharing = { stopByUser() },
                    onSelectResolution = { settingsStore.setResolution(it) },
                    onToggleAudio = { enabled ->
                        settingsStore.setAudioEnabled(enabled)
                        accessorySession.setAudioEnabled(enabled)
                    },
                    onToggleSPen = { settingsStore.setSPenEnabled(it) },
                    onToggleTouch = { settingsStore.setTouchEnabled(it) },
                    onSelectLanguage = { settingsStore.setLanguage(it) },
                    onOpenUrl = { openBrowserUrl(it) }
                )
            }
        }

        handleUsbIntent(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleUsbIntent(intent)
    }

    override fun onStart() {
        super.onStart()
        if (!stoppedByUser) adbListener.start()
    }

    /** Hosts coming in through adb are only served while the app is on screen. */
    override fun onStop() {
        super.onStop()
        adbListener.stop()
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean =
        (isSharing && inputManager.onKeyEvent(event)) || super.dispatchKeyEvent(event)

    override fun onResume() {
        super.onResume()
        applyDisplayMode(fullscreen = isSharing)
        lockDisplayRefreshRate(targetRefreshRateHz())
        probeAttachedAccessory()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) {
            applyDisplayMode(fullscreen = isSharing)
            lockDisplayRefreshRate(targetRefreshRateHz())
        } else {
            inputManager.releaseKeys()
        }
    }

    override fun onDestroy() {
        super.onDestroy()
        try { unregisterReceiver(usbPermissionReceiver) } catch (_: Exception) {}
        try { unregisterReceiver(usbDetachReceiver) } catch (_: Exception) {}
        accessorySession.close()
        mainHandler.removeCallbacksAndMessages(null)
    }

    // -------------------------------------------------------------------------
    // AOA2 USB Accessory Auto-Attach & Permission Flow
    // -------------------------------------------------------------------------

    private fun handleUsbIntent(intent: Intent?) {
        if (intent?.action == UsbManager.ACTION_USB_ACCESSORY_ATTACHED) {
            val accessory = extractAccessoryExtra(intent)
            if (accessory != null) {
                Log.i(TAG, "Launched/woken by USB_ACCESSORY_ATTACHED")
                ensurePermissionAndOpen(accessory)
                return
            }
        }
        probeAttachedAccessory()
    }

    private fun probeAttachedAccessory() {
        if (accessorySession.isConnected) return
        val accessories = try {
            usbManager.accessoryList
        } catch (e: Exception) {
            Log.w(TAG, "Failed to query UsbManager.accessoryList: ${e.message}")
            null
        } ?: return

        val matched = accessories.firstOrNull { AccessorySession.isCableDeckAccessory(it) }
            ?: accessories.firstOrNull()
            ?: return

        ensurePermissionAndOpen(matched)
    }

    private fun ensurePermissionAndOpen(accessory: UsbAccessory) {
        if (accessorySession.isSameActiveAccessory(accessory)) {
            if (!isSharing) startFullscreenCanvas()
            return
        }
        if (usbManager.hasPermission(accessory)) {
            openAccessoryAndStream(accessory)
        } else if (!AccessorySession.isSameAccessory(permissionRequestedForAccessory, accessory)) {
            permissionRequestedForAccessory = accessory
            sessionState = AccessorySession.State.AwaitingPermission
            val permIntent = Intent(ACTION_USB_PERMISSION).setPackage(packageName)
            val flags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE
            val pending = PendingIntent.getBroadcast(this, 0, permIntent, flags)
            Log.i(TAG, "Requesting runtime USB permission for ${accessory.manufacturer}/${accessory.model}")
            usbManager.requestPermission(accessory, pending)
        }
    }

    private fun openAccessoryAndStream(accessory: UsbAccessory) {
        if (accessorySession.open(usbManager, accessory)) {
            startFullscreenCanvas()
        }
    }

    private fun startSharing() {
        stoppedByUser = false
        adbListener.start()
        probeAttachedAccessory()
        startFullscreenCanvas()
    }

    private fun startFullscreenCanvas() {
        isSharing = true
        applyDisplayMode(fullscreen = true)
        lockDisplayRefreshRate(targetRefreshRateHz())
    }

    private fun stopByUser() {
        stoppedByUser = true
        adbListener.stop()
        stopSharing()
    }

    private fun stopSharing() {
        isSharing = false
        mainHandler.removeCallbacks(reopenAttachedAccessory)
        accessorySession.detachSurface()
        accessorySession.close()
        applyDisplayMode(fullscreen = false)
    }

    private fun extractAccessoryExtra(intent: Intent): UsbAccessory? {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent.getParcelableExtra(UsbManager.EXTRA_ACCESSORY, UsbAccessory::class.java)
        } else {
            @Suppress("DEPRECATION")
            intent.getParcelableExtra(UsbManager.EXTRA_ACCESSORY)
        }
    }

    @Suppress("DEPRECATION")
    private fun applyDisplayMode(fullscreen: Boolean) {
        if (fullscreen) {
            window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            window.setDecorFitsSystemWindows(false)
            window.insetsController?.let { controller ->
                controller.hide(WindowInsets.Type.statusBars() or WindowInsets.Type.navigationBars())
                controller.systemBarsBehavior =
                    WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            }
        } else {
            window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            window.setDecorFitsSystemWindows(false)
            window.insetsController?.let { controller ->
                controller.show(WindowInsets.Type.statusBars() or WindowInsets.Type.navigationBars())
                controller.setSystemBarsAppearance(
                    0,
                    WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS or
                        WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS
                )
            }
        }
    }

    private fun openBrowserUrl(url: String) {
        try {
            startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)))
        } catch (e: Exception) {
            Log.w(TAG, "Unable to open URL $url: ${e.message}")
        }
    }

    // -------------------------------------------------------------------------
    // AccessorySession.Listener
    // -------------------------------------------------------------------------

    override fun onStateChanged(state: AccessorySession.State) {
        runOnUiThread {
            sessionState = state
            if (state is AccessorySession.State.WaitingForUsb && isSharing) {
                mainHandler.removeCallbacks(reopenAttachedAccessory)
                mainHandler.postDelayed(reopenAttachedAccessory, REOPEN_DELAY_MS)
            }
            when (state) {
                is AccessorySession.State.WaitingForUsb,
                is AccessorySession.State.AwaitingPermission,
                is AccessorySession.State.Error -> {
                    activeVideoConfig = null
                    linkStatsText = null
                    lastStatsUiUpdateMs.set(0L)
                }
                is AccessorySession.State.Handshaking,
                is AccessorySession.State.WaitingForKeyframe,
                is AccessorySession.State.Streaming -> {
                    if (!isSharing) {
                        startFullscreenCanvas()
                    }
                }
            }
        }
    }

    override fun onVideoConfigured(config: VideoConfig) {
        runOnUiThread {
            activeVideoConfig = config
            lockDisplayRefreshRate(targetRefreshRateHz())
        }
    }

    override fun onLinkStats(rttUs: Long, clockOffsetUs: Long) {
        val nowMs = SystemClock.elapsedRealtime()
        val prevMs = lastStatsUiUpdateMs.get()
        if (prevMs != 0L && nowMs - prevMs < LINK_STATS_INTERVAL_MS) return
        if (!lastStatsUiUpdateMs.compareAndSet(prevMs, nowMs)) return

        val skewUs = accessorySession.avSyncClock.lastSkewUs
        val stats = String.format(
            Locale.US,
            "RTT %.1f ms | A/V %+.1f ms",
            rttUs / 1_000.0,
            skewUs / 1_000.0
        )
        runOnUiThread {
            linkStatsText = stats
        }
    }

    // -------------------------------------------------------------------------
    // Dynamic Device Capabilities & Refresh Rate Lock
    // -------------------------------------------------------------------------

    private fun buildHelloMessage(): ControlMessage.Hello {
        val currentSettings = settingsStore.current
        val res = currentSettings.resolution
        val supportedRates = readDeviceRefreshRates()
        return ControlMessage.Hello(
            version = Protocol.VERSION,
            device = DeviceInfo(
                manufacturer = Build.MANUFACTURER ?: "unknown",
                model = Build.MODEL ?: "unknown",
                androidSdk = Build.VERSION.SDK_INT
            ),
            display = DisplayInfo(
                width = res.width,
                height = res.height,
                refreshRates = supportedRates,
                densityDpi = resources.displayMetrics.densityDpi
            ),
            video = VideoCaps(
                codecs = supportedVideoCodecs(),
                maxBitrateKbps = 80_000
            ),
            audio = AudioCaps(
                codecs = if (currentSettings.audioEnabled) listOf("opus") else emptyList()
            )
        )
    }

    private fun readDeviceRefreshRates(): List<Int> {
        val currentDisplay = display
        val supportedModes = currentDisplay?.supportedModes
            ?.filter { it.physicalWidth > 0 && it.physicalHeight > 0 }
            .orEmpty()
        val maxArea = supportedModes.maxOfOrNull {
            it.physicalWidth.toLong() * it.physicalHeight.toLong()
        }
        val nativeModes = if (maxArea != null) {
            supportedModes.filter {
                it.physicalWidth.toLong() * it.physicalHeight.toLong() == maxArea
            }
        } else {
            emptyList()
        }
        return nativeModes
            .map { it.refreshRate.roundToInt() }
            .filter { it in 24..240 }
            .distinct()
            .sortedDescending()
            .ifEmpty {
                listOf(currentDisplay?.mode?.refreshRate?.roundToInt()?.takeIf { it in 24..240 } ?: 60)
            }
    }

    private fun targetRefreshRateHz(): Float = (readDeviceRefreshRates().firstOrNull() ?: 60).toFloat()

    private fun supportedVideoCodecs(): List<String> {
        val codecs = mutableListOf<String>()
        if (hasDecoderForMime(MediaFormat.MIMETYPE_VIDEO_HEVC)) codecs.add("hevc")
        if (hasDecoderForMime(MediaFormat.MIMETYPE_VIDEO_AVC)) codecs.add("h264")
        return codecs.ifEmpty { listOf("hevc") }
    }

    private fun hasDecoderForMime(mimeType: String): Boolean {
        return try {
            MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.any { info ->
                !info.isEncoder && info.supportedTypes.any { it.equals(mimeType, ignoreCase = true) }
            }
        } catch (_: Exception) {
            false
        }
    }

    private fun lockDisplayRefreshRate(targetHz: Float) {
        val currentDisplay = display ?: return
        val supportedModes = currentDisplay.supportedModes
        if (supportedModes.isNullOrEmpty()) return

        val maxArea = supportedModes.maxOf { it.physicalWidth.toLong() * it.physicalHeight.toLong() }
        val nativeModes = supportedModes.filter {
            it.physicalWidth.toLong() * it.physicalHeight.toLong() == maxArea
        }
        val bestMode = nativeModes.minByOrNull { abs(it.refreshRate - targetHz) } ?: return

        val attrs = window.attributes
        if (attrs.preferredDisplayModeId != bestMode.modeId) {
            attrs.preferredDisplayModeId = bestMode.modeId
            attrs.preferredRefreshRate = bestMode.refreshRate
            window.attributes = attrs
        }
    }

    private fun lockSurfaceFrameRate(surface: Surface, fps: Float) {
        if (!surface.isValid) return
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                surface.setFrameRate(
                    fps,
                    Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE,
                    Surface.CHANGE_FRAME_RATE_ALWAYS
                )
            } else {
                surface.setFrameRate(
                    fps,
                    Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE
                )
            }
        } catch (e: Exception) {
            Log.w(TAG, "Surface.setFrameRate failed: ${e.message}")
        }
    }

    companion object {
        private const val TAG = "CableDeckMain"
        private const val ACTION_USB_PERMISSION = "com.halil.cabledeck.USB_PERMISSION"
        private const val LINK_STATS_INTERVAL_MS = 1_000L
        private const val REOPEN_DELAY_MS = 1_000L
    }
}
