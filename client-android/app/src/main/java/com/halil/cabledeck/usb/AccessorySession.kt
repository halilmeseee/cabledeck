package com.halil.cabledeck.usb

import android.hardware.usb.UsbAccessory
import android.hardware.usb.UsbManager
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
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.util.Locale
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

/**
 * One connection to a host, over USB in accessory mode (AOA2: [UsbManager.openAccessory]) or through
 * adb ([AdbListener]); the protocol is the same on both ([SessionPipe]).
 *
 * Writes binary `0x03` CONTROL and `0x04` INPUT packets straight to the pipe and feeds pooled
 * zero-copy [java.nio.ByteBuffer]s to the hardware HEVC / H.264 and low-latency Opus decoders.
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
    @Volatile private var activePipe: SessionPipe? = null
    /** The handshake with the host is done. Guarded by [sessionLock]. */
    private var established = false
    /** When the last packet of the running session arrived. */
    private val lastRxElapsedMs = AtomicLong(0L)

    /** INPUT kinds the host takes beyond pen and touch (`config.input`). */
    @Volatile private var hostInput: Set<String> = emptySet()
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
        get() = sessionAlive.get() && activePipe != null

    val acceptsMouse: Boolean get() = isConnected && "mouse" in hostInput
    val acceptsKeyboard: Boolean get() = isConnected && "keyboard" in hostInput

    fun isSameActiveAccessory(accessory: UsbAccessory): Boolean =
        sessionAlive.get() && isSameAccessory(activeAccessory, accessory)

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
            startLocked(AccessoryPipe(pfd))
            Log.i(TAG, "Opened AOA2 accessory: ${accessory.manufacturer}/${accessory.model} v${accessory.version}")
            return true
        }
    }

    /**
     * Runs a session on a stream a host opened through adb. It replaces an earlier adb session (that
     * host is gone), but never a running one over the accessory.
     */
    fun open(pipe: SocketPipe): Boolean {
        synchronized(sessionLock) {
            // A tablet left in accessory mode keeps that pipe although no host is behind it (any more).
            if (sessionAlive.get() && activeAccessory != null && established && silenceMs() < HOST_ALIVE_MS) {
                pipe.close()
                return false
            }
            closeLocked(notifyWaiting = false)
            startLocked(pipe)
            Log.i(TAG, "Host connected through adb")
            return true
        }
    }

    private fun startLocked(pipe: SessionPipe) {
        activePipe = pipe
        sessionAlive.set(true)
        rxThread = Thread({ runSession(pipe) }, "CableDeck-UsbRx").apply { start() }
    }

    fun close() {
        synchronized(sessionLock) {
            closeLocked(notifyWaiting = true)
        }
    }

    private fun closeLocked(notifyWaiting: Boolean) {
        sessionAlive.set(false)
        established = false
        activeOutput = null
        activeAccessory = null
        activePipe?.close()
        activePipe = null
        hostInput = emptySet()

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
     * Writes an `INPUT` (`0x04`) S-Pen or Multi-Touch payload directly onto the pipe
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
                Log.w(TAG, "INPUT write failed: ${e.message}")
            }
        }
    }

    private fun runSession(pipe: SessionPipe) {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY)
        val localAlive = AtomicBoolean(true)
        var pingThread: Thread? = null
        var watchdog: Thread? = null
        val handshakeCompleted = AtomicBoolean(false)
        lastRxElapsedMs.set(SystemClock.elapsedRealtime())
        avSyncClock.reset()

        val input = pipe.input
        val rawOutput = pipe.output

        try {
            activeOutput = rawOutput
            listener.onStateChanged(State.Handshaking)

            // A thread that never writes: when the host is gone but the cable is not, a write to the
            // accessory blocks for good, and only closing the pipe ends it.
            watchdog = Thread({ watch(pipe, localAlive, handshakeCompleted) }, "CableDeck-Watchdog").apply {
                isDaemon = true
                start()
            }

            // Step 1: Send CONTROL hello immediately.
            val hello = helloProvider()
            sendControlLocked(rawOutput, hello)
            Log.i(
                TAG,
                "${pipe.name} HELLO sent: ${hello.device?.manufacturer} ${hello.device?.model} " +
                    "${hello.display.width}x${hello.display.height} rates=${hello.display.refreshRates}"
            )

            // Step 2: Wait for CONTROL config from PC host.
            val initialConfig = waitForInitialConfig(input, localAlive) ?: return
            lastRxElapsedMs.set(SystemClock.elapsedRealtime())
            handshakeCompleted.set(true)
            synchronized(sessionLock) { if (activePipe === pipe) established = true }

            if (!validateAndApplyConfig(rawOutput, initialConfig, pipe)) return

            // Step 3: Start 1 Hz ping/pong keepalive & A/V clock sync loop.
            pingThread = Thread({
                runPingLoop(pipe, rawOutput, localAlive)
            }, "CableDeck-UsbPing").apply {
                isDaemon = true
                start()
            }

            // Step 4: Main zero-copy packet receive loop.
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
                        if (!handleControlMessage(rawOutput, payload, pipe)) break
                    }

                    else -> {
                        if (header.payloadLen > 0) {
                            PacketIo.skipExact(input, header.payloadLen, skipScratch)
                        }
                    }
                }
            }
        } catch (e: ProtocolException) {
            Log.e(TAG, "${pipe.name} protocol violation: ${e.message}")
            listener.onStateChanged(State.Error(e.message ?: "Protocol error"))
        } catch (_: EOFException) {
            Log.i(TAG, "${pipe.name} stream ended (EOF)")
        } catch (e: IOException) {
            if (sessionAlive.get() && localAlive.get()) {
                Log.w(TAG, "${pipe.name} stream closed: ${e.message}", e)
            }
        } finally {
            localAlive.set(false)
            watchdog?.interrupt()
            pingThread?.interrupt()
            pipe.close()

            var shouldNotifyWaiting = false
            synchronized(sessionLock) {
                if (activePipe === pipe) {
                    sessionAlive.set(false)
                    established = false
                    activeOutput = null
                    activeAccessory = null
                    activePipe = null
                    hostInput = emptySet()
                    rxThread = null
                    releaseDecoders()
                    shouldNotifyWaiting = true
                }
            }
            try { pingThread?.join(400) } catch (_: InterruptedException) {}
            if (shouldNotifyWaiting) {
                listener.onStateChanged(State.WaitingForUsb)
            }
            Log.i(TAG, "${pipe.name} session cleaned up")
        }
    }

    private fun waitForInitialConfig(
        input: InputStream,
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
        sessionPipe: SessionPipe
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

        hostInput = config.input
        listener.onVideoConfigured(config.video)
        listener.onStateChanged(State.WaitingForKeyframe(config.video))

        synchronized(decoderLock) {
            videoDecoder?.release()
            videoDecoder = null
            activeVideoConfig = config.video
            missedKeyframeWithoutSurface = false

            val surface = currentSurface
            if (surface != null && surface.isValid) {
                startVideoDecoderLocked(config.video, surface, sessionPipe)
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
        sessionPipe: SessionPipe? = activePipe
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
                    if (sessionPipe != null && activePipe === sessionPipe) {
                        sessionPipe.close()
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
        sessionPipe: SessionPipe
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
            is ControlMessage.Config -> validateAndApplyConfig(output, msg, sessionPipe)
            is ControlMessage.Error -> {
                listener.onStateChanged(State.Error("${msg.code}: ${msg.message}"))
                false
            }
            // The host opened an accessory this session already used (it was not re-enumerated):
            // end this session; the activity reopens the accessory, which sends a new HELLO.
            is ControlMessage.HelloRequest -> {
                Log.i(TAG, "Host requested a new HELLO; restarting the session")
                false
            }
            else -> true
        }
    }

    /** Ends a session whose host does not answer: no `config`, or later no packet at all (pongs come at 1 Hz). */
    private fun watch(pipe: SessionPipe, localAlive: AtomicBoolean, handshakeCompleted: AtomicBoolean) {
        while (localAlive.get()) {
            val limitMs = if (handshakeCompleted.get()) PEER_SILENCE_TIMEOUT_MS else HANDSHAKE_TIMEOUT_MS
            val silenceMs = silenceMs()
            if (silenceMs > limitMs) {
                Log.w(TAG, "${pipe.name} peer silent for ${silenceMs}ms; closing session")
                pipe.close()
                return
            }
            try {
                Thread.sleep(WATCH_INTERVAL_MS)
            } catch (_: InterruptedException) {
                return
            }
        }
    }

    private fun silenceMs() = SystemClock.elapsedRealtime() - lastRxElapsedMs.get()

    private fun runPingLoop(
        pipe: SessionPipe,
        output: OutputStream,
        localAlive: AtomicBoolean
    ) {
        var seq = 0L
        var latencyUs: Long? = null
        while (sessionAlive.get() && localAlive.get()) {
            try {
                sendControlLocked(output, ControlMessage.Ping(++seq, nowMonotonicUs(), latencyUs))
            } catch (_: IOException) {
                if (localAlive.get()) pipe.close()
                break
            }

            try {
                Thread.sleep(PING_INTERVAL_MS)
            } catch (_: InterruptedException) {
                break
            }

            if (seq % STATS_PINGS == 0L) latencyUs = logStats()
        }
    }

    /** Latency from capture on the host to the decoded image here, without the display's own delay;
     *  null when nothing was decoded. */
    private fun logStats(): Long? {
        val w = avSyncClock.takeVideoWindow()
        if (w.frames == 0) return null
        Log.i(
            TAG,
            String.format(
                Locale.US,
                "Stats: %.1f fps, capture to decoded %.1f ms avg / %.1f ms max, RTT %.1f ms, A/V %+.1f ms",
                w.frames * 1_000.0 / (STATS_PINGS * PING_INTERVAL_MS),
                w.averageUs / 1_000.0,
                w.maxUs / 1_000.0,
                avSyncClock.rttUs / 1_000.0,
                avSyncClock.lastSkewUs / 1_000.0
            )
        )
        return w.averageUs.toLong()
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

    private fun readPayload(input: InputStream, length: Int): ByteArray {
        if (length == 0) return ByteArray(0)
        val buf = ByteArray(length)
        PacketIo.readExact(input, buf, 0, length)
        return buf
    }

    private fun nowMonotonicUs(): Long = SystemClock.elapsedRealtimeNanos() / 1_000L

    companion object {
        private const val TAG = "CableDeckAoa2"
        const val ACCESSORY_MANUFACTURER = "CableDeck"
        const val ACCESSORY_MODEL = "CableDeck"
        const val ACCESSORY_VERSION = "1.1.0"

        private const val HANDSHAKE_TIMEOUT_MS = 10_000L
        private const val PING_INTERVAL_MS = 1_000L
        private const val STATS_PINGS = 5L
        private const val PEER_SILENCE_TIMEOUT_MS = 6_000L
        private const val HOST_ALIVE_MS = 2_500L
        private const val WATCH_INTERVAL_MS = 500L
        private const val KEYFRAME_REQUEST_MIN_INTERVAL_MS = 200L

        /**
         * [UsbAccessory.equals] also compares the serial number, and reading that throws a
         * SecurityException until the user has allowed the accessory.
         */
        fun isSameAccessory(a: UsbAccessory?, b: UsbAccessory?): Boolean =
            a === b || (a != null && b != null && a.manufacturer == b.manufacturer && a.model == b.model &&
                a.description == b.description && a.version == b.version && a.uri == b.uri)

        fun isCableDeckAccessory(accessory: UsbAccessory?): Boolean {
            if (accessory == null) return false
            return accessory.manufacturer.equals(ACCESSORY_MANUFACTURER, ignoreCase = true) &&
                accessory.model.equals(ACCESSORY_MODEL, ignoreCase = true)
        }
    }
}
