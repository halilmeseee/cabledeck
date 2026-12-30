package com.halil.cabledeck.usb

import android.net.LocalServerSocket
import android.net.LocalSocket
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import android.util.Log
import java.io.IOException

/**
 * Waits for a host that comes in through adb (`localabstract:cabledeck`, Linux hosts).
 *
 * An abstract socket is visible to every app on the device, so only adbd (uid shell, or root on
 * engineering builds) is let in.
 */
class AdbListener(private val onConnected: (SocketPipe) -> Unit) {
    private var server: LocalServerSocket? = null

    @Synchronized
    fun start() {
        if (server != null) return
        val s = try {
            LocalServerSocket(SOCKET_NAME)
        } catch (e: IOException) {
            Log.w(TAG, "Cannot listen on $SOCKET_NAME (another CableDeck running?): ${e.message}")
            return
        }
        server = s
        Thread({ acceptLoop(s) }, "CableDeck-AdbAccept").apply {
            isDaemon = true
            start()
        }
        Log.i(TAG, "Listening for a host on localabstract:$SOCKET_NAME")
    }

    @Synchronized
    fun stop() {
        val s = server ?: return
        server = null
        // Wakes accept(); close() alone does not.
        try { Os.shutdown(s.fileDescriptor, OsConstants.SHUT_RDWR) } catch (_: ErrnoException) {}
        try { s.close() } catch (_: IOException) {}
    }

    private fun acceptLoop(s: LocalServerSocket) {
        while (true) {
            val socket = try {
                s.accept()
            } catch (_: IOException) {
                break
            }
            if (!isActive(s)) {
                closeQuietly(socket)
                break
            }
            val uid = try { socket.peerCredentials.uid } catch (_: IOException) { -1 }
            if (!isAdbUid(uid)) {
                Log.w(TAG, "Rejected a connection from uid $uid")
                closeQuietly(socket)
                continue
            }
            onConnected(SocketPipe(socket))
        }
    }

    @Synchronized
    private fun isActive(s: LocalServerSocket) = server === s

    private fun closeQuietly(socket: LocalSocket) {
        try { socket.close() } catch (_: IOException) {}
    }

    companion object {
        private const val TAG = "CableDeckAdb"
        const val SOCKET_NAME = "cabledeck"
        private const val ROOT_UID = 0
        private const val SHELL_UID = 2000

        internal fun isAdbUid(uid: Int) = uid == ROOT_UID || uid == SHELL_UID
    }
}
