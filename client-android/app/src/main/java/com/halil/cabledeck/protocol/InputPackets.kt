package com.halil.cabledeck.protocol

import kotlin.math.atan2
import kotlin.math.cos
import kotlin.math.roundToInt
import kotlin.math.sin

/**
 * INPUT (`0x04`) binary payloads, client → host (big-endian).
 */
object InputPackets {
    const val KIND_PEN: Byte = 1
    const val KIND_TOUCH: Byte = 2
    const val PEN_LEN = 16
    const val TOUCH_CONTACT_LEN = 8
    const val MAX_CONTACTS = 10

    const val PEN_IN_RANGE = 0x01
    const val PEN_CONTACT = 0x02
    const val PEN_BARREL = 0x04
    const val PEN_ERASER = 0x08

    const val TOUCH_CONTACT = 0x01
    const val TOUCH_CANCELED = 0x02

    fun norm16(v: Float): Int = (v.coerceIn(0f, 1f) * 65535f).roundToInt()

    fun tiltCentiDegrees(tilt: Float, orientation: Float): Pair<Int, Int> {
        val t = tilt.toDouble().coerceIn(0.0, Math.PI / 2)
        val o = orientation.toDouble()
        val x = Math.toDegrees(atan2(sin(t) * sin(o), cos(t)))
        val y = -Math.toDegrees(atan2(sin(t) * cos(o), cos(t)))
        return (x * 100).roundToInt().coerceIn(-9000, 9000) to (y * 100).roundToInt().coerceIn(-9000, 9000)
    }

    fun pen(state: Int, x: Int, y: Int, pressure: Int, tiltX: Int, tiltY: Int): ByteArray {
        val b = ByteArray(PEN_LEN)
        b[0] = KIND_PEN
        b[1] = state.toByte()
        put16(b, 2, x)
        put16(b, 4, y)
        put16(b, 6, pressure)
        put16(b, 8, tiltX)
        put16(b, 10, tiltY)
        return b
    }

    fun touch(count: Int, ids: IntArray, states: IntArray, xs: IntArray, ys: IntArray, pressures: IntArray): ByteArray {
        val n = count.coerceIn(0, MAX_CONTACTS)
        val b = ByteArray(2 + n * TOUCH_CONTACT_LEN)
        b[0] = KIND_TOUCH
        b[1] = n.toByte()
        for (i in 0 until n) {
            val o = 2 + i * TOUCH_CONTACT_LEN
            b[o] = ids[i].toByte()
            b[o + 1] = states[i].toByte()
            put16(b, o + 2, xs[i])
            put16(b, o + 4, ys[i])
            put16(b, o + 6, pressures[i])
        }
        return b
    }

    private fun put16(b: ByteArray, at: Int, v: Int) {
        b[at] = (v shr 8).toByte()
        b[at + 1] = v.toByte()
    }
}
