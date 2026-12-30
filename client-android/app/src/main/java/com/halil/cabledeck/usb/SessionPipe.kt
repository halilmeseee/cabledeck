package com.halil.cabledeck.usb

import android.net.LocalSocket
import android.os.ParcelFileDescriptor
import java.io.BufferedInputStream
import java.io.Closeable
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream

/** The byte pipe a session runs over; [close] from any thread ends pending reads and writes. */
interface SessionPipe : Closeable {
    val input: InputStream
    val output: OutputStream

    /** For logs: `AOA2` or `ADB`. */
    val name: String
}

/** `/dev/usb_accessory`: see [AccessoryInputStream] for the constraints of its reads. */
class AccessoryPipe(private val pfd: ParcelFileDescriptor) : SessionPipe {
    private val rawInput = FileInputStream(pfd.fileDescriptor)
    private val rawOutput = FileOutputStream(pfd.fileDescriptor)

    override val input: InputStream = AccessoryInputStream(rawInput, RX_BUFFER_BYTES)
    override val output: OutputStream = rawOutput
    override val name = "AOA2"

    override fun close() {
        try { pfd.close() } catch (_: IOException) {}
    }
}

/** A stream the host opened through adb (see [AdbListener]). */
class SocketPipe(private val socket: LocalSocket) : SessionPipe {
    override val input: InputStream = BufferedInputStream(socket.inputStream, RX_BUFFER_BYTES)
    override val output: OutputStream = socket.outputStream
    override val name = "ADB"

    override fun close() {
        // close() alone leaves a read that is already blocked waiting.
        try { socket.shutdownInput() } catch (_: IOException) {}
        try { socket.shutdownOutput() } catch (_: IOException) {}
        try { socket.close() } catch (_: IOException) {}
    }
}

private const val RX_BUFFER_BYTES = 64 * 1024
