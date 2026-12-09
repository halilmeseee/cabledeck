package com.halil.cabledeck.usb

import android.hardware.usb.UsbAccessory
import android.hardware.usb.UsbManager
import android.os.ParcelFileDescriptor
import android.os.Process
import android.os.SystemClock
import android.util.Log
import android.view.Surface
import com.halil.cabledeck.media.AudioDecoder
import com.halil.cabledeck.media.AvSyncClock
import com.halil.cabledeck.media.VideoDecoder
import com.halil.cabledeck.protocol.AudioConfig
import com.halil.cabledeck.protocol.ByteBufferPool
import com.halil.cabledeck.protocol.ControlErrorCode
import com.halil.cabledeck.protocol.ControlMessage
import com.halil.cabledeck.protocol.PacketIo
import com.halil.cabledeck.protocol.Protocol
import com.halil.cabledeck.protocol.ProtocolException
import com.halil.cabledeck.protocol.VideoConfig
import org.json.JSONException
import java.io.EOFException
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException
import java.io.OutputStream
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

/**
 * Direct AOA2 (Android Open Accessory v2) USB Bulk transport.
 *
 * Opens a [UsbAccessory] via [UsbManager.openAccessory], reads through a 64 KiB [AccessoryInputStream]
 * (whole-buffer kernel reads, no FIONREAD: f_accessory-safe), writes
 * binary `0x03` CONTROL and `0x04` INPUT packets directly to [FileOutputStream], and feeds
 * pooled zero-copy [java.nio.ByteBuffer]s to hardware HEVC + low-latency Opus decoders.
 */
class AccessorySession(
    private val helloProvider: () -> ControlMessage.Hello,
    private val isAudioEnabledProvider: () -> Boolean,
    private val listener: Listener
) {
    sealed class State {
        data object WaitingForUsb : State()
        data object AwaitingPermission : State()
        data object Handshaking : State()
        data class WaitingForKeyframe(val config: VideoConfig) : State()
        data class Streaming(val config: VideoConfig) : State()
        data class Error(val message: String) : State()
    }

    interface Listener {
        fun onStateChanged(state: State)
        fun onVideoConfigured(config: VideoConfig)
        fun onLinkStats(rttUs: Long, clockOffsetUs: Long) {}
    }

    val avSyncClock: AvSyncClock = AvSyncClock()

    private val bufferPool = ByteBufferPool()
    private val sessionLock = Any()
    private val writeLock = Any()
    private val decoderLock = Any()
    private val txScratchFrame = ByteArray(1024)

    private val txExecutor = Executors.newSingleThreadExecutor { r ->
        Thread(r, "CableDeck-UsbTx").apply { isDaemon = true }
    }

    @Volatile private var activeAccessory: UsbAccessory? = null
    @Volatile private var activePfd: ParcelFileDescriptor? = null
    @Volatile private var activeOutput: OutputStream? = null
    @Volatile private var rxThread: Thread? = null
    private val sessionAlive = AtomicBoolean(false)

    private var currentSurface: Surface? = null
    private var activeVideoConfig: VideoConfig? = null
    private var activeAudioConfig: AudioConfig? = null
    private var videoDecoder: VideoDecoder? = null
    private var audioDecoder: AudioDecoder? = null
    private var missedKeyframeWithoutSurface: Boolean = false
    private val lastKeyframeRequestMs = AtomicLong(0L)

    val isConnected: Boolean
        get() = sessionAlive.get() && activePfd != null

    fun isSameActiveAccessory(accessory: UsbAccessory): Boolean =
        sessionAlive.get() && activeAccessory == accessory

    /**
     * Opens [accessory] and starts the background AOA2 bulk I/O session.
     * Returns `true` if opened cleanly (or already open for this accessory).
     */
    fun open(usbManager: UsbManager, accessory: UsbAccessory): Boolean {
        synchronized(sessionLock) {
            if (isSameActiveAccessory(accessory)) return true
            closeLocked(notifyWaiting = false)

            val pfd = try {
                usbManager.openAccessory(accessory)
            } catch (e: Exception) {
                Log.e(TAG, "openAccessory threw: ${e.message}", e)
                listener.onStateChanged(State.Error(e.message ?: "USB open failed"))
                return false
            }

            if (pfd == null) {
                Log.w(TAG, "UsbManager.openAccessory returned null")
                listener.onStateChanged(State.WaitingForUsb)
                return false
            }

            activeAccessory = accessory
            activePfd = pfd
            sessionAlive.set(true)

            val thread = Thread({ runUsbSession(pfd) }, "CableDeck-UsbRx").apply {
                start()
            }
            rxThread = thread
            Log.i(TAG, "Opened AOA2 accessory: ${accessory.manufacturer}/${accessory.model} v${accessory.version}")
            return true
        }
    }

    fun close() {
        synchronized(sessionLock) {
            closeLocked(notifyWaiting = true)
        }
    }

    private fun closeLocked(notifyWaiting: Boolean) {
        sessionAlive.set(false)
        activeOutput = null
        activeAccessory = null
        val pfd = activePfd
        activePfd = null
        closeQuietly(pfd)

        val t = rxThread
        rxThread = null
        t?.interrupt()

        releaseDecoders()
        if (notifyWaiting) {
            listener.onStateChanged(State.WaitingForUsb)
        }
    }

    fun setAudioEnabled(enabled: Boolean) {
        synchronized(decoderLock) {
            if (!enabled) {
                audioDecoder?.release()
                audioDecoder = null
            } else {
                val cfg = activeAudioConfig
                if (cfg != null && audioDecoder == null && cfg.codec.equals("opus", ignoreCase = true)) {
                    try {
                        audioDecoder = AudioDecoder(cfg, bufferPool, avSyncClock).apply { start() }
                    } catch (e: Exception) {
                        Log.e(TAG, "Failed to start Opus AudioDecoder on toggle", e)
                    }
                }
            }
        }
    }

    fun attachSurface(surface: Surface) {
        var shouldRequestKeyframe = false
        synchronized(decoderLock) {
            currentSurface = surface
            val vCfg = activeVideoConfig
            if (vCfg != null && videoDecoder == null && surface.isValid) {
                startVideoDecoderLocked(vCfg, surface)
                if (missedKeyframeWithoutSurface) {
                    missedKeyframeWithoutSurface = false
                    shouldRequestKeyframe = true
                }
            }
        }
        if (shouldRequestKeyframe) {
            requestKeyframeAsync()
        }
    }

    fun detachSurface() {
        synchronized(decoderLock) {
            currentSurface = null
            videoDecoder?.release()
            videoDecoder = null
            if (activeVideoConfig != null) {
                missedKeyframeWithoutSurface = true
            }
        }
    }

    /**
     * Writes an `INPUT` (`0x04`) S-Pen or Multi-Touch payload directly onto the AOA2 [FileOutputStream]
     * on the dedicated single-threaded TX worker so ordering is preserved and UI never blocks.
     */
    fun sendInputPacket(payload: ByteArray, timestampUs: Long) {
        if (!sessionAlive.get() || activeOutput == null) return
        txExecutor.execute {
            val out = activeOutput ?: return@execute
            if (!sessionAlive.get()) return@execute
            try {
                synchronized(writeLock) {
                    PacketIo.writePacket(
                        output = out,
                        packetType = Protocol.PacketType.INPUT,
                        flags = Protocol.Flags.NONE,
                        timestampUs = timestampUs,
                        payload = payload,
                        scratchFrame = txScratchFrame
                    )
                }
            } catch (e: IOException) {
                Log.w(TAG, "AOA2 INPUT write failed: ${e.message}")
            }
        }
    }

    private fun runUsbSession(pfd: ParcelFileDescriptor) {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY)
        val localAlive = AtomicBoolean(true)
        var pingThread: Thread? = null
        var handshakeWatchdog: Thread? = null
        val handshakeCompleted = AtomicBoolean(false)
        avSyncClock.reset()

        val rawInput = FileInputStream(pfd.fileDescriptor)
        val rawOutput = FileOutputStream(pfd.fileDescriptor)
        // Every kernel read asks for the whole 64 KiB buffer and available() (FIONREAD, EINVAL on
        // f_accessory) is never called: see AccessoryInputStream.
        val input = AccessoryInputStream(rawInput, USB_RX_BUFFER_BYTES)

        try {
            activeOutput = rawOutput
            listener.onStateChanged(State.Handshaking)

            // Guard initial handshake so a stalled host never hangs indefinitely.
            handshakeWatchdog = Thread({
                try {
                    Thread.sleep(HANDSHAKE_TIMEOUT_MS)
                    if (!handshakeCompleted.get() && localAlive.get() && sessionAlive.get()) {
                        Log.w(TAG, "AOA2 handshake timed out after ${HANDSHAKE_TIMEOUT_MS}ms")
                        closeQuietly(pfd)
                    }
                } catch (_: InterruptedException) {
                }
            }, "CableDeck-HandshakeWatchdog").apply {
                isDaemon = true
                start()
            }

            // Step 1: Send CONTROL hello over AOA2 bulk OUT immediately.
            val hello = helloProvider()
            sendControlLocked(rawOutput, hello)
            Log.i(
                TAG,
                "AOA2 HELLO sent: ${hello.device?.manufacturer} ${hello.device?.model} " +
                    "${hello.display.width}x${hello.display.height} rates=${hello.display.refreshRates}"
            )

            // Step 2: Wait for CONTROL config from PC host.
            val initialConfig = waitForInitialConfig(input, localAlive) ?: return
            handshakeCompleted.set(true)
            handshakeWatchdog.interrupt()

            if (!validateAndApplyConfig(rawOutput, initialConfig, pfd)) return

            val lastRxElapsedMs = AtomicLong(SystemClock.elapsedRealtime())

            // Step 3: Start 1 Hz ping/pong keepalive & A/V clock sync loop.
            pingThread = Thread({
                runPingLoop(pfd, rawOutput, localAlive, lastRxElapsedMs)
            }, "CableDeck-UsbPing").apply {
                isDaemon = true
                start()
            }

            // Step 4: Main zero-copy USB bulk packet receive loop.
            val headerBuf = ByteArray(Protocol.HEADER_LEN)
            val skipScratch = ByteArray(8192)

            while (sessionAlive.get() && localAlive.get()) {
                val header = PacketIo.readHeader(input, headerBuf)
                lastRxElapsedMs.set(SystemClock.elapsedRealtime())

                when (header.packetType) {
                    Protocol.PacketType.VIDEO -> {
                        val len = header.payloadLen
                        val pooled = bufferPool.acquire(len)
                        try {
                            PacketIo.readExactIntoBuffer(input, pooled, len)
                        } catch (e: IOException) {
                            bufferPool.release(pooled)
                            throw e
                        }
                        val decoder = synchronized(decoderLock) {
                            if (videoDecoder == null && header.isKeyframe) {
                                missedKeyframeWithoutSurface = true
                            }
                            videoDecoder
                        }
                        if (decoder != null) {
                            decoder.submitPacket(pooled, len, header.timestampUs, header.isKeyframe)
                        } else {
                            bufferPool.release(pooled)
                        }
                    }

                    Protocol.PacketType.AUDIO -> {
                        val len = header.payloadLen
                        val decoder = synchronized(decoderLock) { audioDecoder }
                        if (decoder != null && isAudioEnabledProvider() && len > 0) {
                            val pooled = bufferPool.acquire(len)
                            try {
                                PacketIo.readExactIntoBuffer(input, pooled, len)
                            } catch (e: IOException) {
                                bufferPool.release(pooled)
                                throw e
                            }
                            decoder.submitPacket(pooled, len, header.timestampUs)
                        } else if (len > 0) {
                            PacketIo.skipExact(input, len, skipScratch)
                        }
                    }

                    Protocol.PacketType.CONTROL -> {
                        val payload = readPayload(input, header.payloadLen)
                        if (!handleControlMessage(rawOutput, payload, pfd)) break
                    }

                    else -> {
                        if (header.payloadLen > 0) {
                            PacketIo.skipExact(input, header.payloadLen, skipScratch)
                        }
                    }
                }
            }
        } catch (e: ProtocolException) {
            Log.e(TAG, "AOA2 protocol violation: ${e.message}")
            listener.onStateChanged(State.Error(e.message ?: "Protocol error"))
        } catch (_: EOFException) {
            Log.i(TAG, "AOA2 USB stream ended (EOF)")
        } catch (e: IOException) {
            if (sessionAlive.get() && localAlive.get()) {
                Log.w(TAG, "AOA2 USB stream closed: ${e.message}", e)
            }
        } finally {
            localAlive.set(false)
            handshakeWatchdog?.interrupt()
            pingThread?.interrupt()
            try { rawInput.close() } catch (_: IOException) {}
            try { rawOutput.close() } catch (_: IOException) {}
            closeQuietly(pfd)

            var shouldNotifyWaiting = false
            synchronized(sessionLock) {
                if (activePfd === pfd) {
                    sessionAlive.set(false)
                    activeOutput = null
                    activeAccessory = null
                    activePfd = null
                    rxThread = null
                    releaseDecoders()
                    shouldNotifyWaiting = true
                }
            }
            try { pingThread?.join(400) } catch (_: InterruptedException) {}
            if (shouldNotifyWaiting) {
                listener.onStateChanged(State.WaitingForUsb)
            }
            Log.i(TAG, "AOA2 session cleaned up")
        }
    }

    private fun waitForInitialConfig(
        input: AccessoryInputStream,
        localAlive: AtomicBoolean
    ): ControlMessage.Config? {
        val headerBuf = ByteArray(Protocol.HEADER_LEN)
        val skipScratch = ByteArray(8192)

        while (sessionAlive.get() && localAlive.get()) {
            val header = PacketIo.readHeader(input, headerBuf)
            if (header.packetType != Protocol.PacketType.CONTROL) {
                if (header.payloadLen > 0) PacketIo.skipExact(input, header.payloadLen, skipScratch)
                continue
            }
            val payload = readPayload(input, header.payloadLen)
            val msg = try {
                ControlMessage.fromUtf8Bytes(payload)
            } catch (_: JSONException) {
                continue
            }
            when (msg) {
                is ControlMessage.Config -> return msg
                is ControlMessage.Error -> {
                    listener.onStateChanged(State.Error("${msg.code}: ${msg.message}"))
                    return null
                }
                else -> Unit
            }
        }
        return null
    }

    private fun validateAndApplyConfig(
        output: OutputStream,
        config: ControlMessage.Config,
        sessionPfd: ParcelFileDescriptor
    ): Boolean {
        if (config.version != Protocol.VERSION) {
            sendErrorBestEffort(output, ControlErrorCode.UNSUPPORTED_VERSION, "v${Protocol.VERSION} only")
            return false
        }
        if (!config.video.codec.equals("hevc", ignoreCase = true) &&
            !config.video.codec.equals("h264", ignoreCase = true)
        ) {
            sendErrorBestEffort(output, ControlErrorCode.UNSUPPORTED_CODEC, "hevc/h264 only")
            return false
        }

        listener.onVideoConfigured(config.video)
        listener.onStateChanged(State.WaitingForKeyframe(config.video))

        synchronized(decoderLock) {
            videoDecoder?.release()
            videoDecoder = null
            activeVideoConfig = config.video
            missedKeyframeWithoutSurface = false

            val surface = currentSurface
            if (surface != null && surface.isValid) {
                startVideoDecoderLocked(config.video, surface, sessionPfd)
            }

            val newAudio = config.audio
            if (newAudio != activeAudioConfig) {
                audioDecoder?.release()
                audioDecoder = null
                activeAudioConfig = newAudio
                if (newAudio != null && isAudioEnabledProvider() &&
                    newAudio.codec.equals("opus", ignoreCase = true)
                ) {
                    try {
                        audioDecoder = AudioDecoder(newAudio, bufferPool, avSyncClock).apply { start() }
                    } catch (e: Exception) {
                        Log.e(TAG, "Failed to start Opus AudioDecoder", e)
                    }
                }
            }
        }
        return true
    }

    private fun startVideoDecoderLocked(
        config: VideoConfig,
        surface: Surface,
        sessionPfd: ParcelFileDescriptor? = activePfd
    ) {
        try {
            videoDecoder = VideoDecoder(
                config = config,
                surface = surface,
                bufferPool = bufferPool,
                avSyncClock = avSyncClock,
                onFirstFrameRendered = { listener.onStateChanged(State.Streaming(config)) },
                onRequestKeyframe = { requestKeyframeAsync() },
                onFatalError = {
                    if (sessionPfd != null && activePfd === sessionPfd) {
                        closeQuietly(sessionPfd)
                    }
                }
            ).apply { start() }
        } catch (e: Exception) {
            listener.onStateChanged(State.Error(e.message ?: "Decoder init failed"))
        }
    }

    private fun handleControlMessage(
        output: OutputStream,
        payload: ByteArray,
        sessionPfd: ParcelFileDescriptor
    ): Boolean {
        val msg = try {
            ControlMessage.fromUtf8Bytes(payload)
        } catch (_: JSONException) {
            return true
        }

        return when (msg) {
            is ControlMessage.Pong -> {
                val nowUs = nowMonotonicUs()
                val rttUs = (nowUs - msg.clientTimeUs).coerceAtLeast(0L)
                val offsetUs = msg.hostTimeUs - (msg.clientTimeUs + rttUs / 2L)
                avSyncClock.updateLinkStats(rttUs, offsetUs)
                listener.onLinkStats(rttUs, offsetUs)
                true
            }
            is ControlMessage.Config -> validateAndApplyConfig(output, msg, sessionPfd)
            is ControlMessage.Error -> {
                listener.onStateChanged(State.Error("${msg.code}: ${msg.message}"))
                false
            }
            // The host opened an accessory this session already used (it was not re-enumerated):
            // end this session; the activity reopens the accessory, which sends a new HELLO.
            is ControlMessage.HelloRequest -> {
                Log.i(TAG, "Host requested a new HELLO; restarting the AOA2 session")
                false
            }
            else -> true
        }
    }

    private fun runPingLoop(
        pfd: ParcelFileDescriptor,
        output: OutputStream,
        localAlive: AtomicBoolean,
        lastRxElapsedMs: AtomicLong
    ) {
        var seq = 0L
        while (sessionAlive.get() && localAlive.get()) {
            try {
                sendControlLocked(output, ControlMessage.Ping(seq = ++seq, clientTimeUs = nowMonotonicUs()))
            } catch (_: IOException) {
                if (localAlive.get()) closeQuietly(pfd)
                break
            }

            try {
                Thread.sleep(PING_INTERVAL_MS)
            } catch (_: InterruptedException) {
                break
            }

            val silenceMs = SystemClock.elapsedRealtime() - lastRxElapsedMs.get()
            if (silenceMs > PEER_SILENCE_TIMEOUT_MS) {
                Log.w(TAG, "AOA2 peer silent for ${silenceMs}ms; closing session")
                closeQuietly(pfd)
                break
            }
        }
    }

    private fun requestKeyframeAsync() {
        val nowMs = SystemClock.elapsedRealtime()
        val prev = lastKeyframeRequestMs.get()
        if (nowMs - prev < KEYFRAME_REQUEST_MIN_INTERVAL_MS) return
        if (!lastKeyframeRequestMs.compareAndSet(prev, nowMs)) return

        txExecutor.execute {
            val out = activeOutput ?: return@execute
            if (!sessionAlive.get()) return@execute
            try {
                sendControlLocked(out, ControlMessage.RequestKeyframe)
            } catch (_: IOException) {
            }
        }
    }

    private fun sendControlLocked(output: OutputStream, msg: ControlMessage) {
        val payload = msg.toUtf8Bytes()
        synchronized(writeLock) {
            PacketIo.writePacket(
                output = output,
                packetType = Protocol.PacketType.CONTROL,
                flags = Protocol.Flags.NONE,
                timestampUs = nowMonotonicUs(),
                payload = payload,
                scratchFrame = txScratchFrame
            )
        }
    }

    private fun sendErrorBestEffort(output: OutputStream, code: String, message: String) {
        try {
            sendControlLocked(output, ControlMessage.Error(code, message))
        } catch (_: IOException) {
        }
    }

    private fun releaseDecoders() {
        synchronized(decoderLock) {
            videoDecoder?.release()
            videoDecoder = null
            audioDecoder?.release()
            audioDecoder = null
            activeVideoConfig = null
            activeAudioConfig = null
            missedKeyframeWithoutSurface = false
        }
    }

    private fun readPayload(input: AccessoryInputStream, length: Int): ByteArray {
        if (length == 0) return ByteArray(0)
        val buf = ByteArray(length)
        PacketIo.readExact(input, buf, 0, length)
        return buf
    }

    private fun nowMonotonicUs(): Long = SystemClock.elapsedRealtimeNanos() / 1_000L

    private fun closeQuietly(pfd: ParcelFileDescriptor?) {
        try { pfd?.close() } catch (_: IOException) {}
    }

    companion object {
        private const val TAG = "CableDeckAoa2"
        const val ACCESSORY_MANUFACTURER = "CableDeck"
        const val ACCESSORY_MODEL = "CableDeck"
        const val ACCESSORY_VERSION = "1.1.0"

        private const val USB_RX_BUFFER_BYTES = 64 * 1024
        private const val HANDSHAKE_TIMEOUT_MS = 10_000L
        private const val PING_INTERVAL_MS = 1_000L
        private const val PEER_SILENCE_TIMEOUT_MS = 12_000L
        private const val KEYFRAME_REQUEST_MIN_INTERVAL_MS = 200L

        fun isCableDeckAccessory(accessory: UsbAccessory?): Boolean {
            if (accessory == null) return false
            return accessory.manufacturer.equals(ACCESSORY_MANUFACTURER, ignoreCase = true) &&
                accessory.model.equals(ACCESSORY_MODEL, ignoreCase = true)
        }
    }
}
