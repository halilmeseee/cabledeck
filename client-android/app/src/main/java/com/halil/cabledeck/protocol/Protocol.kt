package com.halil.cabledeck.protocol

import java.io.EOFException
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * CableDeck v1 wire protocol framing (16-byte Big-Endian header + payload_len bytes):
 * - offset  0..1 : magic        0x55 0x44 ("UD")
 * - offset  2    : packet_type  u8
 * - offset  3    : flags        u8
 * - offset  4..11: timestamp_us u64 BE
 * - offset 12..15: payload_len  u32 BE
 */
object Protocol {
    const val PORT: Int = 27183
    const val VERSION: Int = 1

    const val MAGIC_0: Byte = 0x55 // 'U'
    const val MAGIC_1: Byte = 0x44 // 'D'

    const val HEADER_LEN: Int = 16
    const val MAX_PAYLOAD_LEN: Int = 16 * 1024 * 1024 // 16 MiB
    const val MAX_CONTROL_PAYLOAD_LEN: Int = 64 * 1024 // 64 KiB

    object PacketType {
        const val VIDEO: Byte = 0x01
        const val AUDIO: Byte = 0x02
        const val CONTROL: Byte = 0x03
        const val INPUT: Byte = 0x04
    }

    object Flags {
        const val NONE: Byte = 0x00
        const val KEYFRAME: Byte = 0x01
    }

    fun maxPayloadLengthFor(packetType: Byte): Int {
        return if (packetType == PacketType.CONTROL) {
            MAX_CONTROL_PAYLOAD_LEN
        } else {
            MAX_PAYLOAD_LEN
        }
    }
}

sealed class ProtocolException(message: String) : IOException(message) {
    class BadMagic(val b0: Byte, val b1: Byte) :
        ProtocolException(
            "Bad magic: 0x%02X 0x%02X (expected 0x55 0x44); stream out of sync".format(
                b0.toInt() and 0xFF,
                b1.toInt() and 0xFF
            )
        )

    class PayloadTooLarge(val packetType: Byte, val length: Long, val limit: Int) :
        ProtocolException(
            "Payload too large for type 0x%02X: %d bytes (limit %d)".format(
                packetType.toInt() and 0xFF,
                length,
                limit
            )
        )
}

data class PacketHeader(
    val packetType: Byte,
    val flags: Byte,
    val timestampUs: Long,
    val payloadLen: Int
) {
    val isKeyframe: Boolean
        get() = (flags.toInt() and Protocol.Flags.KEYFRAME.toInt()) != 0

    fun encode(dest: ByteArray = ByteArray(Protocol.HEADER_LEN)): ByteArray {
        require(dest.size >= Protocol.HEADER_LEN) {
            "Header buffer must be at least ${Protocol.HEADER_LEN} bytes"
        }
        val buf = ByteBuffer.wrap(dest, 0, Protocol.HEADER_LEN).order(ByteOrder.BIG_ENDIAN)
        buf.put(Protocol.MAGIC_0)
        buf.put(Protocol.MAGIC_1)
        buf.put(packetType)
        buf.put(flags)
        buf.putLong(timestampUs)
        buf.putInt(payloadLen)
        return dest
    }

    companion object {
        @Throws(ProtocolException::class)
        fun decode(bytes: ByteArray, offset: Int = 0): PacketHeader {
            require(bytes.size - offset >= Protocol.HEADER_LEN) {
                "Need at least ${Protocol.HEADER_LEN} bytes for header"
            }
            val b0 = bytes[offset]
            val b1 = bytes[offset + 1]
            if (b0 != Protocol.MAGIC_0 || b1 != Protocol.MAGIC_1) {
                throw ProtocolException.BadMagic(b0, b1)
            }
            val buf = ByteBuffer.wrap(bytes, offset, Protocol.HEADER_LEN).order(ByteOrder.BIG_ENDIAN)
            buf.position(2)
            val packetType = buf.get()
            val flags = buf.get()
            val timestampUs = buf.getLong()
            val rawLen = buf.getInt().toLong() and 0xFFFF_FFFFL

            val limit = Protocol.maxPayloadLengthFor(packetType)
            if (rawLen > limit.toLong()) {
                throw ProtocolException.PayloadTooLarge(packetType, rawLen, limit)
            }
            return PacketHeader(
                packetType = packetType,
                flags = flags,
                timestampUs = timestampUs,
                payloadLen = rawLen.toInt()
            )
        }
    }
}

data class Packet(
    val header: PacketHeader,
    val payload: ByteArray
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is Packet) return false
        return header == other.header && payload.contentEquals(other.payload)
    }

    override fun hashCode(): Int {
        var result = header.hashCode()
        result = 31 * result + payload.contentHashCode()
        return result
    }
}

object PacketIo {
    @Throws(IOException::class)
    fun readExact(input: InputStream, buffer: ByteArray, offset: Int = 0, length: Int = buffer.size) {
        var total = 0
        while (total < length) {
            val read = input.read(buffer, offset + total, length - total)
            if (read < 0) {
                throw EOFException("Unexpected EOF after $total/$length bytes")
            }
            total += read
        }
    }

    @Throws(IOException::class)
    fun readExactIntoBuffer(input: InputStream, dest: ByteBuffer, length: Int) {
        dest.clear()
        if (length > 0) {
            readExact(input, dest.array(), dest.arrayOffset(), length)
        }
        dest.position(0)
        dest.limit(length)
    }

    @Throws(IOException::class)
    fun skipExact(input: InputStream, length: Int, scratch: ByteArray = ByteArray(8192)) {
        var remaining = length
        while (remaining > 0) {
            val toRead = minOf(remaining, scratch.size)
            val read = input.read(scratch, 0, toRead)
            if (read < 0) {
                throw EOFException("Unexpected EOF while skipping ($remaining bytes remaining)")
            }
            remaining -= read
        }
    }

    @Throws(IOException::class)
    fun readHeader(input: InputStream, headerBuf: ByteArray = ByteArray(Protocol.HEADER_LEN)): PacketHeader {
        readExact(input, headerBuf, 0, Protocol.HEADER_LEN)
        return PacketHeader.decode(headerBuf, 0)
    }

    @Throws(IOException::class)
    fun readPacket(input: InputStream): Packet {
        val header = readHeader(input)
        val payload = if (header.payloadLen == 0) {
            ByteArray(0)
        } else {
            ByteArray(header.payloadLen).also { readExact(input, it, 0, header.payloadLen) }
        }
        return Packet(header, payload)
    }

    @Throws(IOException::class)
    fun writePacket(
        output: OutputStream,
        packetType: Byte,
        flags: Byte,
        timestampUs: Long,
        payload: ByteArray,
        scratchFrame: ByteArray? = null
    ) {
        val limit = Protocol.maxPayloadLengthFor(packetType)
        if (payload.size > limit) {
            throw ProtocolException.PayloadTooLarge(packetType, payload.size.toLong(), limit)
        }
        val totalLen = Protocol.HEADER_LEN + payload.size
        val frame = if (scratchFrame != null && scratchFrame.size >= totalLen) {
            scratchFrame
        } else {
            ByteArray(totalLen)
        }
        PacketHeader(
            packetType = packetType,
            flags = flags,
            timestampUs = timestampUs,
            payloadLen = payload.size
        ).encode(frame)
        if (payload.isNotEmpty()) {
            System.arraycopy(payload, 0, frame, Protocol.HEADER_LEN, payload.size)
        }
        // Single write ensures header + payload leave in one TCP segment under TCP_NODELAY.
        output.write(frame, 0, totalLen)
        output.flush()
    }
}
