package com.halil.cabledeck.usb

import java.io.IOException
import java.io.InputStream

/**
 * Buffered reader for `/dev/usb_accessory` (f_accessory).
 *
 * [java.io.BufferedInputStream] cannot be used on this fd:
 * - after a short read it calls `in.available()`, i.e. `ioctl(FIONREAD)`, which f_accessory
 *   rejects with `EINVAL`: the first packet larger than one bulk request (the first IDR frame)
 *   ended the session with `IOException("Invalid argument")`;
 * - a large `read(b, off, len)` bypasses its buffer and asks the kernel for `len` bytes; any read
 *   shorter than the data the host sent in that bulk request loses the rest of the request.
 *
 * This stream only ever reads the kernel with its whole buffer (a multiple of 16 KiB, so of every
 * max packet size), never calls `available()`, and returns what one kernel read delivered.
 */
class AccessoryInputStream(
    private val fd: InputStream,
    bufferBytes: Int = DEFAULT_BUFFER_BYTES
) : InputStream() {
    init {
        require(bufferBytes > 0 && bufferBytes % KERNEL_REQUEST_BYTES == 0) {
            "buffer must be a multiple of $KERNEL_REQUEST_BYTES bytes"
        }
    }

    private val buf = ByteArray(bufferBytes)
    private var pos = 0
    private var count = 0

    /** Refills an empty buffer; returns false at end of stream. */
    private fun fill(): Boolean {
        while (true) {
            val n = fd.read(buf, 0, buf.size)
            if (n < 0) return false
            if (n > 0) {
                pos = 0
                count = n
                return true
            }
            // A zero-length read (ZLP) is not end of stream: read again.
        }
    }

    @Throws(IOException::class)
    override fun read(): Int {
        if (pos >= count && !fill()) return -1
        return buf[pos++].toInt() and 0xFF
    }

    @Throws(IOException::class)
    override fun read(b: ByteArray, off: Int, len: Int): Int {
        if (off < 0 || len < 0 || len > b.size - off) throw IndexOutOfBoundsException()
        if (len == 0) return 0
        if (pos >= count && !fill()) return -1
        val n = minOf(len, count - pos)
        System.arraycopy(buf, pos, b, off, n)
        pos += n
        return n
    }

    /** Bytes already buffered; never asks the kernel (f_accessory has no FIONREAD). */
    override fun available(): Int = count - pos

    override fun close() = fd.close()

    companion object {
        /** f_accessory BULK_BUFFER_SIZE: one bulk OUT request. */
        const val KERNEL_REQUEST_BYTES = 16 * 1024
        const val DEFAULT_BUFFER_BYTES = 64 * 1024
    }
}
