package com.halil.cabledeck.protocol

import java.nio.ByteBuffer
import java.util.concurrent.ConcurrentLinkedQueue

/**
 * Lock-free bucketed [ByteBuffer] pool for zero-allocation 120 Hz video and 100 Hz audio packet RX.
 * Buffers are backed by heap arrays so `InputStream.read(buf.array(), ...)` and MediaCodec
 * `inputBuffer.put(buf)` execute without intermediate array copies.
 */
class ByteBufferPool {
    private val buckets = Array(BUCKET_SIZES.size) { ConcurrentLinkedQueue<ByteBuffer>() }

    fun acquire(minCapacity: Int): ByteBuffer {
        val bucketIdx = bucketIndexFor(minCapacity)
        if (bucketIdx >= 0) {
            val recycled = buckets[bucketIdx].poll()
            if (recycled != null) {
                recycled.clear()
                return recycled
            }
            return ByteBuffer.allocate(BUCKET_SIZES[bucketIdx])
        }
        return ByteBuffer.allocate(minCapacity)
    }

    fun release(buffer: ByteBuffer?) {
        if (buffer == null || !buffer.hasArray()) return
        val cap = buffer.capacity()
        for (i in BUCKET_SIZES.indices) {
            if (cap == BUCKET_SIZES[i]) {
                val queue = buckets[i]
                if (queue.size < MAX_PER_BUCKET[i]) {
                    buffer.clear()
                    queue.offer(buffer)
                }
                return
            }
        }
    }

    private fun bucketIndexFor(size: Int): Int {
        for (i in BUCKET_SIZES.indices) {
            if (size <= BUCKET_SIZES[i]) return i
        }
        return -1
    }

    companion object {
        private val BUCKET_SIZES = intArrayOf(
            4 * 1024,        // Opus audio & small control frames
            64 * 1024,       // Typical HEVC P-frames
            512 * 1024,      // High-motion HEVC P-frames & small IDR keyframes
            2 * 1024 * 1024  // Large 2800x1752 IDR keyframes
        )
        private val MAX_PER_BUCKET = intArrayOf(24, 16, 8, 4)
    }
}
