package com.halil.cabledeck

import com.halil.cabledeck.media.AudioSyncGate
import com.halil.cabledeck.protocol.AnnexB
import com.halil.cabledeck.protocol.ByteBufferPool
import com.halil.cabledeck.protocol.InputPackets
import com.halil.cabledeck.protocol.PacketHeader
import com.halil.cabledeck.protocol.PacketIo
import com.halil.cabledeck.protocol.Protocol
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream

class CableDeckCoreTest {

    @Test
    fun packetHeaderRoundTrip() {
        val out = ByteArrayOutputStream()
        val payload = byteArrayOf(1, 2, 3, 4)
        PacketIo.writePacket(
            output = out,
            packetType = Protocol.PacketType.INPUT,
            flags = Protocol.Flags.NONE,
            timestampUs = 123_456L,
            payload = payload,
            scratchFrame = ByteArray(64)
        )
        val packet = PacketIo.readPacket(ByteArrayInputStream(out.toByteArray()))
        assertEquals(Protocol.PacketType.INPUT, packet.header.packetType)
        assertEquals(123_456L, packet.header.timestampUs)
        assertArrayEquals(payload, packet.payload)
    }

    @Test
    fun bufferPoolRecyclesExactBucket() {
        val pool = ByteBufferPool()
        val b1 = pool.acquire(1024)
        pool.release(b1)
        val b2 = pool.acquire(2048)
        assertSame(b1, b2)
    }

    @Test
    fun inputPenPacketFormatMatchesV1() {
        val pkt = InputPackets.pen(
            state = InputPackets.PEN_IN_RANGE or InputPackets.PEN_CONTACT,
            x = 32768,
            y = 16384,
            pressure = 65535,
            tiltX = 1200,
            tiltY = -600
        )
        assertEquals(InputPackets.PEN_LEN, pkt.size)
        assertEquals(InputPackets.KIND_PEN, pkt[0])
        assertEquals((InputPackets.PEN_IN_RANGE or InputPackets.PEN_CONTACT).toByte(), pkt[1])
    }

    @Test
    fun annexBSplitsHevcKeyframeParameterSets() {
        val stream = byteArrayOf(
            0, 0, 0, 1, (32 shl 1).toByte(), 0x01, 0x11, // VPS
            0, 0, 0, 1, (33 shl 1).toByte(), 0x01, 0x22, // SPS
            0, 0, 0, 1, (34 shl 1).toByte(), 0x01, 0x33, // PPS
            0, 0, 0, 1, (19 shl 1).toByte(), 0x01, 0x44  // IDR
        )
        val split = AnnexB.splitKeyframe(stream)
        assertNotNull(split)
        assertTrue(AnnexB.containsIdr(split!!.frameData))
    }

    @Test
    fun audioSyncGateRequiresSustainedSkewAndBacklog() {
        val gate = AudioSyncGate()
        assertFalse(gate.shouldDrop(rawSkewUs = 100_000L, bufferedAudioUs = 10_000L))
        var dropped = false
        repeat(20) {
            if (gate.shouldDrop(rawSkewUs = 120_000L, bufferedAudioUs = 100_000L)) {
                dropped = true
            }
        }
        assertTrue(dropped)
        assertFalse(gate.shouldDrop(rawSkewUs = 10_000L, bufferedAudioUs = 100_000L))
    }

    @Test
    fun helloRequestRoundTrip() {
        val parsed = com.halil.cabledeck.protocol.ControlMessage.fromUtf8Bytes(
            """{"type":"hello_request"}""".toByteArray()
        )
        assertSame(com.halil.cabledeck.protocol.ControlMessage.HelloRequest, parsed)
        val again = com.halil.cabledeck.protocol.ControlMessage.fromUtf8Bytes(parsed.toUtf8Bytes())
        assertSame(com.halil.cabledeck.protocol.ControlMessage.HelloRequest, again)
    }
}
