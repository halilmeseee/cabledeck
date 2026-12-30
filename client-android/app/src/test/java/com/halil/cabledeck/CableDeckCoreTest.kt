package com.halil.cabledeck

import com.halil.cabledeck.media.AudioSyncGate
import com.halil.cabledeck.media.AvSyncClock
import com.halil.cabledeck.protocol.AnnexB
import com.halil.cabledeck.protocol.ByteBufferPool
import com.halil.cabledeck.protocol.ControlMessage
import com.halil.cabledeck.protocol.InputPackets
import com.halil.cabledeck.protocol.PacketHeader
import com.halil.cabledeck.protocol.PacketIo
import com.halil.cabledeck.protocol.Protocol
import com.halil.cabledeck.usb.AdbListener
import org.json.JSONObject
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

    @Test
    fun mouseAndKeyPacketsMatchTheHostLayout() {
        assertArrayEquals(
            byteArrayOf(3, 1, 0x80.toByte(), 0, 0xFF.toByte(), 0xFF.toByte(), 0xFF.toByte(), 0x88.toByte(), 0, 120),
            InputPackets.mouse(InputPackets.MOUSE_LEFT, 32768, 65535, -120, 120)
        )
        assertArrayEquals(byteArrayOf(4, 1, 0, 30), InputPackets.key(30, true))
        assertArrayEquals(byteArrayOf(4, 0, 0, 30), InputPackets.key(30, false))
    }

    @Test
    fun configInputIsOptional() {
        val base = """{"type":"config","version":1,"video":{"codec":"h264","width":2800,"height":1752,"fps":120}"""
        val old = ControlMessage.fromJson(JSONObject("$base}")) as ControlMessage.Config
        assertTrue(old.input.isEmpty())
        val new = ControlMessage.fromJson(JSONObject("""$base,"input":["mouse","keyboard"]}""")) as ControlMessage.Config
        assertEquals(setOf("mouse", "keyboard"), new.input)
    }

    @Test
    fun videoWindowReportsAverageAndWorstLatency() {
        var now = 1_000_000L
        val clock = AvSyncClock { now }
        clock.updateLinkStats(500, 0)
        clock.onVideoFrameRendered(now - 10_000)
        clock.onVideoFrameRendered(now - 30_000)
        assertEquals(AvSyncClock.VideoWindow(2, 20_000, 30_000), clock.takeVideoWindow())
        now += 1
        assertEquals(0, clock.takeVideoWindow().frames)
    }

    @Test
    fun onlyAdbMayConnect() {
        assertTrue(AdbListener.isAdbUid(2000))
        assertTrue(AdbListener.isAdbUid(0))
        assertFalse(AdbListener.isAdbUid(10_123))
        assertFalse(AdbListener.isAdbUid(-1))
    }
}
