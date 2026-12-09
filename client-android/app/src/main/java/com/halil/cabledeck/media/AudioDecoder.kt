package com.halil.cabledeck.media

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Process
import android.util.Log
import com.halil.cabledeck.protocol.AudioConfig
import com.halil.cabledeck.protocol.ByteBufferPool
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.nio.charset.StandardCharsets
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Low-latency raw Opus decoder (`audio/opus`) + [AudioTrack] (`PERFORMANCE_MODE_LOW_LATENCY`)
 * backed by [ByteBufferPool] to avoid per-packet allocations at 100 Hz.
 */
class AudioDecoder(
    config: AudioConfig,
    private val bufferPool: ByteBufferPool,
    private val avSyncClock: AvSyncClock? = null
) {
    private data class AudioPacket(
        val buffer: ByteBuffer,
        val length: Int,
        val timestampUs: Long
    )

    private val sampleRate: Int = config.sampleRate.takeIf { it > 0 } ?: 48_000
    private val channels: Int = config.channels.takeIf { it in 1..2 } ?: 2
    private val frameMs: Int = config.frameMs.takeIf { it > 0 } ?: 10
    private val bytesPerFrame: Int = channels * 2
    private val maxQueuedPackets: Int = (MAX_QUEUE_DURATION_MS / frameMs).coerceAtLeast(2)

    private val queue = ArrayBlockingQueue<AudioPacket>(maxQueuedPackets)
    private val running = AtomicBoolean(false)

    @Volatile private var workerThread: Thread? = null
    @Volatile private var codec: MediaCodec? = null
    @Volatile private var audioTrack: AudioTrack? = null

    fun start() {
        if (!running.compareAndSet(false, true)) return

        val mediaCodec = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_AUDIO_OPUS)
        val format = MediaFormat.createAudioFormat(
            MediaFormat.MIMETYPE_AUDIO_OPUS,
            sampleRate,
            channels
        ).apply {
            setByteBuffer("csd-0", buildOpusHead(sampleRate, channels))
            setByteBuffer("csd-1", longLeBuffer(0L))
            setByteBuffer("csd-2", longLeBuffer(80_000_000L))
            setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 8192)
        }
        mediaCodec.configure(format, null, null, 0)
        mediaCodec.start()
        codec = mediaCodec

        val channelMask = if (channels == 1) AudioFormat.CHANNEL_OUT_MONO else AudioFormat.CHANNEL_OUT_STEREO
        val minBufBytes = AudioTrack.getMinBufferSize(
            sampleRate,
            channelMask,
            AudioFormat.ENCODING_PCM_16BIT
        ).coerceAtLeast(1920)
        val frameBytes = (sampleRate * frameMs / 1000) * channels * 2
        val trackBufferBytes = maxOf(minBufBytes, frameBytes * 2)

        val track = AudioTrack.Builder()
            .setAudioAttributes(
                AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_MEDIA)
                    .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE)
                    .build()
            )
            .setAudioFormat(
                AudioFormat.Builder()
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                    .setSampleRate(sampleRate)
                    .setChannelMask(channelMask)
                    .build()
            )
            .setTransferMode(AudioTrack.MODE_STREAM)
            .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
            .setBufferSizeInBytes(trackBufferBytes)
            .build()

        track.play()
        audioTrack = track
        Log.i(TAG, "Opus AudioDecoder started: ${sampleRate}Hz ${channels}ch ${frameMs}ms (buf=${trackBufferBytes}B)")

        workerThread = Thread({ runDecodeLoop() }, "CableDeck-Audio").apply {
            start()
        }
    }

    /**
     * Takes ownership of [pooledBuffer] and recycles it to [bufferPool] once decoded or dropped.
     */
    fun submitPacket(pooledBuffer: ByteBuffer, length: Int, timestampUs: Long) {
        if (!running.get() || length <= 0) {
            bufferPool.release(pooledBuffer)
            return
        }
        val pkt = AudioPacket(pooledBuffer, length, timestampUs)

        while (true) {
            val oldest = queue.peek() ?: break
            if (timestampUs - oldest.timestampUs > MAX_QUEUE_DURATION_US) {
                val dropped = queue.poll()
                if (dropped != null) {
                    bufferPool.release(dropped.buffer)
                } else {
                    break
                }
            } else {
                break
            }
        }

        if (!queue.offer(pkt)) {
            queue.poll()?.let { bufferPool.release(it.buffer) }
            if (!queue.offer(pkt)) {
                bufferPool.release(pooledBuffer)
            }
        }
    }

    private fun runDecodeLoop() {
        Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO)
        val bufferInfo = MediaCodec.BufferInfo()
        var baseTimestampUs: Long? = null
        var framesWritten = 0L
        var lastPlaybackHeadPos = 0L
        var playbackHeadWraps = 0L
        val syncGate = AudioSyncGate()

        while (running.get()) {
            val pkt = try {
                queue.take()
            } catch (_: InterruptedException) {
                break
            }

            try {
                val mc = codec ?: break
                val track = audioTrack ?: break

                val rawHead = track.playbackHeadPosition.toLong() and 0xFFFF_FFFFL
                if (lastPlaybackHeadPos - rawHead > PLAYBACK_HEAD_WRAP_THRESHOLD) {
                    playbackHeadWraps++
                }
                lastPlaybackHeadPos = rawHead
                val playedFrames = (playbackHeadWraps shl 32) + rawHead
                val bufferedFrames = (framesWritten - playedFrames).coerceAtLeast(0L)
                val bufferedAudioUs = (bufferedFrames * 1_000_000L) / sampleRate

                val rawSkewUs = avSyncClock?.audioSkewUs(pkt.timestampUs, bufferedAudioUs) ?: 0L
                if (syncGate.shouldDrop(rawSkewUs, bufferedAudioUs)) {
                    continue
                }

                if (baseTimestampUs == null) baseTimestampUs = pkt.timestampUs
                val ptsUs = (pkt.timestampUs - baseTimestampUs).coerceAtLeast(0L)

                try {
                    val inputIndex = mc.dequeueInputBuffer(10_000L)
                    if (inputIndex >= 0) {
                        val inputBuffer = mc.getInputBuffer(inputIndex)
                        if (inputBuffer != null && inputBuffer.capacity() >= pkt.length) {
                            inputBuffer.clear()
                            pkt.buffer.position(0)
                            pkt.buffer.limit(pkt.length)
                            inputBuffer.put(pkt.buffer)
                            mc.queueInputBuffer(inputIndex, 0, pkt.length, ptsUs, 0)
                        } else {
                            mc.queueInputBuffer(inputIndex, 0, 0, 0L, 0)
                        }
                    }

                    var outputTimeoutUs = 2_000L
                    while (running.get()) {
                        val outIndex = mc.dequeueOutputBuffer(bufferInfo, outputTimeoutUs)
                        when {
                            outIndex >= 0 -> {
                                val outBuffer = mc.getOutputBuffer(outIndex)
                                if (outBuffer != null && bufferInfo.size > 0) {
                                    outBuffer.position(bufferInfo.offset)
                                    outBuffer.limit(bufferInfo.offset + bufferInfo.size)
                                    val writtenBytes = track.write(
                                        outBuffer,
                                        bufferInfo.size,
                                        AudioTrack.WRITE_BLOCKING
                                    )
                                    if (writtenBytes > 0) {
                                        framesWritten += writtenBytes / bytesPerFrame
                                    }
                                }
                                mc.releaseOutputBuffer(outIndex, false)
                                outputTimeoutUs = 0L
                            }

                            outIndex == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                                outputTimeoutUs = 0L
                            }

                            else -> break
                        }
                    }
                } catch (e: MediaCodec.CodecException) {
                    if (e.isRecoverable) {
                        try { mc.flush() } catch (_: Exception) {}
                    }
                } catch (_: IllegalStateException) {
                    break
                }
            } finally {
                bufferPool.release(pkt.buffer)
            }
        }
    }

    fun release() {
        if (!running.compareAndSet(true, false)) return
        while (true) {
            val pkt = queue.poll() ?: break
            bufferPool.release(pkt.buffer)
        }
        workerThread?.interrupt()
        try { workerThread?.join(500) } catch (_: InterruptedException) {}
        workerThread = null

        val track = audioTrack
        audioTrack = null
        try {
            track?.pause()
            track?.flush()
            track?.stop()
        } catch (_: Exception) {}
        try { track?.release() } catch (_: Exception) {}

        val mc = codec
        codec = null
        try { mc?.stop() } catch (_: Exception) {}
        try { mc?.release() } catch (_: Exception) {}
    }

    companion object {
        private const val TAG = "CableDeckAudio"
        private const val MAX_QUEUE_DURATION_MS = 250
        private const val MAX_QUEUE_DURATION_US = MAX_QUEUE_DURATION_MS * 1_000L
        private const val PLAYBACK_HEAD_WRAP_THRESHOLD = 0x8000_0000L

        internal fun buildOpusHead(sampleRate: Int, channels: Int): ByteBuffer {
            return ByteBuffer.allocate(19).order(ByteOrder.LITTLE_ENDIAN).apply {
                put("OpusHead".toByteArray(StandardCharsets.US_ASCII))
                put(1.toByte())
                put(channels.toByte())
                putShort(0)
                putInt(sampleRate)
                putShort(0)
                put(0.toByte())
                flip()
            }
        }

        private fun longLeBuffer(value: Long): ByteBuffer {
            return ByteBuffer.allocate(8).order(ByteOrder.LITTLE_ENDIAN).apply {
                putLong(value)
                flip()
            }
        }
    }
}
