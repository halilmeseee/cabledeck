package com.halil.cabledeck.usb

import com.halil.cabledeck.protocol.PacketIo
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.IOException
import java.io.InputStream

class AccessoryInputStreamTest {

    /**
     * Mimics /dev/usb_accessory: every read returns at most one 16 KiB bulk request, and
     * available() fails like FIONREAD on f_accessory ("Invalid argument").
     */
    private class FakeAccessoryFd(private val data: ByteArray) : InputStream() {
        var pos = 0
        val requestedCounts = mutableListOf<Int>()

        override fun read(): Int = throw UnsupportedOperationException()

        override fun read(b: ByteArray, off: Int, len: Int): Int {
            requestedCounts += len
            if (pos >= data.size) return -1
            val n = minOf(len, KERNEL_CHUNK, data.size - pos)
            System.arraycopy(data, pos, b, off, n)
            pos += n
            return n
        }

        override fun available(): Int = throw IOException("Invalid argument")
    }

    @Test
    fun largePacketReadsWithoutCallingAvailable() {
        val data = ByteArray(300_000) { (it * 31 + 7).toByte() }
        val fd = FakeAccessoryFd(data)
        val input = AccessoryInputStream(fd)

        val head = ByteArray(16)
        PacketIo.readExact(input, head)
        val body = ByteArray(data.size - 16)
        PacketIo.readExact(input, body)

        assertArrayEquals(data.copyOfRange(0, 16), head)
        assertArrayEquals(data.copyOfRange(16, data.size), body)
    }

    @Test
    fun everyKernelReadAsksForAFullBuffer() {
        val data = ByteArray(100_000) { it.toByte() }
        val fd = FakeAccessoryFd(data)
        val input = AccessoryInputStream(fd)

        PacketIo.readExact(input, ByteArray(10))
        PacketIo.readExact(input, ByteArray(70_000))
        PacketIo.readExact(input, ByteArray(data.size - 70_010))

        // A read shorter than the bulk request would lose the rest of that request in f_accessory.
        assertTrue(fd.requestedCounts.all { it >= KERNEL_CHUNK && it % 512 == 0 })
        assertEquals(-1, input.read(ByteArray(4), 0, 4))
    }

    companion object {
        const val KERNEL_CHUNK = 16 * 1024
    }
}
