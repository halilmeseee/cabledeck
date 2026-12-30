package com.halil.cabledeck.input

import android.os.SystemClock
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import com.halil.cabledeck.protocol.InputPackets
import com.halil.cabledeck.protocol.InputPackets.MAX_CONTACTS
import kotlin.math.roundToInt

fun interface InputPacketSender {
    fun sendInputPacket(payload: ByteArray, timestampUs: Long)
}

interface InputManager {
    fun onTouchEvent(view: View, event: MotionEvent): Boolean
    fun onHoverEvent(view: View, event: MotionEvent): Boolean

    /** Mouse wheel and buttons. */
    fun onGenericMotionEvent(view: View, event: MotionEvent): Boolean

    /** A key of a physical keyboard; `false` leaves it to Android. */
    fun onKeyEvent(event: KeyEvent): Boolean

    /** The window lost the keyboard: whatever is still held would never be released. */
    fun releaseKeys()
}

/**
 * Converts SurfaceView MotionEvents into binary `0x04` INPUT packets, filtering S-Pen and
 * Multi-Touch streams according to the user's live Settings toggles.
 */
class MotionInputManager(
    private val isPenEnabled: () -> Boolean,
    private val isTouchEnabled: () -> Boolean,
    private val isMouseAccepted: () -> Boolean,
    private val isKeyboardAccepted: () -> Boolean,
    private val sender: InputPacketSender
) : InputManager {
    private var penInRange = false
    private var touchActive = false
    private var lastTouchCount = 0
    private var lastPenTimeMs = 0L

    private val pressedKeys = linkedSetOf<Int>()

    private val ids = IntArray(MAX_CONTACTS)
    private val states = IntArray(MAX_CONTACTS)
    private val xs = IntArray(MAX_CONTACTS)
    private val ys = IntArray(MAX_CONTACTS)
    private val pressures = IntArray(MAX_CONTACTS)

    override fun onTouchEvent(view: View, event: MotionEvent): Boolean {
        if (view.width <= 0 || view.height <= 0) return true
        if (event.actionMasked == MotionEvent.ACTION_DOWN) {
            view.requestUnbufferedDispatch(event)
        }
        if (isMouse(event)) {
            if (isMouseAccepted()) sendMouse(view, event)
            return true
        }
        val penIndex = stylusIndex(event)
        if (penIndex >= 0) {
            if (!isPenEnabled()) {
                penInRange = false
                return true
            }
            if (touchActive) cancelTouch(event)
            sendPen(view, event, penIndex, hover = false)
            return true
        }
        if (!isTouchEnabled()) {
            if (touchActive) cancelTouch(event)
            return true
        }
        if (penInRange && event.eventTime - lastPenTimeMs < PEN_TIMEOUT_MS) return true
        sendTouch(view, event)
        return true
    }

    override fun onHoverEvent(view: View, event: MotionEvent): Boolean {
        if (view.width <= 0 || view.height <= 0) return true
        if (isMouse(event)) {
            if (!isMouseAccepted()) return false
            // The exit that precedes every click reports no new position.
            if (event.actionMasked != MotionEvent.ACTION_HOVER_EXIT) sendMouse(view, event)
            return true
        }
        val penIndex = stylusIndex(event)
        if (penIndex < 0) return false
        if (!isPenEnabled()) {
            penInRange = false
            return true
        }
        if (event.actionMasked == MotionEvent.ACTION_HOVER_ENTER) {
            view.requestUnbufferedDispatch(event)
        }
        sendPen(view, event, penIndex, hover = true)
        return true
    }

    override fun onGenericMotionEvent(view: View, event: MotionEvent): Boolean {
        if (view.width <= 0 || view.height <= 0 || !isMouse(event) || !isMouseAccepted()) return false
        when (event.actionMasked) {
            MotionEvent.ACTION_SCROLL -> sendMouse(
                view,
                event,
                (event.getAxisValue(MotionEvent.AXIS_VSCROLL) * InputPackets.WHEEL_NOTCH).roundToInt(),
                (event.getAxisValue(MotionEvent.AXIS_HSCROLL) * InputPackets.WHEEL_NOTCH).roundToInt()
            )
            MotionEvent.ACTION_BUTTON_PRESS,
            MotionEvent.ACTION_BUTTON_RELEASE -> sendMouse(view, event)
            else -> return false
        }
        return true
    }

    override fun onKeyEvent(event: KeyEvent): Boolean {
        if (!isKeyboardAccepted() || event.scanCode == 0 || event.keyCode in LOCAL_KEYS) return false
        // Volume rockers and pen buttons are keyboards to Android, too, but not alphabetic ones.
        if (event.device?.keyboardType != InputDevice.KEYBOARD_TYPE_ALPHABETIC) return false
        val pressed = event.action == KeyEvent.ACTION_DOWN
        // The computer repeats held keys itself.
        val changed = if (pressed) pressedKeys.add(event.scanCode) else pressedKeys.remove(event.scanCode)
        if (changed) sender.sendInputPacket(InputPackets.key(event.scanCode, pressed), event.eventTime * 1000)
        return true
    }

    override fun releaseKeys() {
        val nowUs = SystemClock.uptimeMillis() * 1000
        pressedKeys.forEach { sender.sendInputPacket(InputPackets.key(it, false), nowUs) }
        pressedKeys.clear()
    }

    private fun isMouse(event: MotionEvent): Boolean =
        event.isFromSource(InputDevice.SOURCE_MOUSE) && stylusIndex(event) < 0

    private fun sendMouse(view: View, event: MotionEvent, wheelV: Int = 0, wheelH: Int = 0) {
        sender.sendInputPacket(
            InputPackets.mouse(
                mouseButtons(event.buttonState),
                InputPackets.norm16(event.x / view.width),
                InputPackets.norm16(event.y / view.height),
                wheelV,
                wheelH
            ),
            event.eventTime * 1000
        )
    }

    private fun stylusIndex(event: MotionEvent): Int {
        for (i in 0 until event.pointerCount) {
            val tool = event.getToolType(i)
            if (tool == MotionEvent.TOOL_TYPE_STYLUS || tool == MotionEvent.TOOL_TYPE_ERASER) return i
        }
        return -1
    }

    private fun sendPen(view: View, event: MotionEvent, i: Int, hover: Boolean) {
        val action = event.actionMasked
        val eraser = event.getToolType(i) == MotionEvent.TOOL_TYPE_ERASER
        val barrel = event.buttonState and
            (MotionEvent.BUTTON_STYLUS_PRIMARY or MotionEvent.BUTTON_SECONDARY) != 0
        var state = when {
            hover -> if (action == MotionEvent.ACTION_HOVER_EXIT) 0 else InputPackets.PEN_IN_RANGE
            action == MotionEvent.ACTION_CANCEL -> 0
            action == MotionEvent.ACTION_UP ||
                (action == MotionEvent.ACTION_POINTER_UP && event.actionIndex == i) -> InputPackets.PEN_IN_RANGE
            else -> InputPackets.PEN_IN_RANGE or InputPackets.PEN_CONTACT
        }
        if (state != 0) {
            if (barrel) state = state or InputPackets.PEN_BARREL
            if (eraser) state = state or InputPackets.PEN_ERASER
        }
        penInRange = state != 0
        lastPenTimeMs = event.eventTime
        val w = view.width.toFloat()
        val h = view.height.toFloat()
        val contact = state and InputPackets.PEN_CONTACT != 0

        if (action == MotionEvent.ACTION_MOVE || action == MotionEvent.ACTION_HOVER_MOVE) {
            for (k in 0 until event.historySize) {
                emitPen(
                    state,
                    event.getHistoricalX(i, k) / w,
                    event.getHistoricalY(i, k) / h,
                    if (contact) event.getHistoricalPressure(i, k) else 0f,
                    event.getHistoricalAxisValue(MotionEvent.AXIS_TILT, i, k),
                    event.getHistoricalAxisValue(MotionEvent.AXIS_ORIENTATION, i, k),
                    event.getHistoricalEventTime(k) * 1000
                )
            }
        }
        emitPen(
            state,
            event.getX(i) / w,
            event.getY(i) / h,
            if (contact) event.getPressure(i) else 0f,
            event.getAxisValue(MotionEvent.AXIS_TILT, i),
            event.getAxisValue(MotionEvent.AXIS_ORIENTATION, i),
            event.eventTime * 1000
        )
    }

    private fun emitPen(
        state: Int,
        x: Float,
        y: Float,
        pressure: Float,
        tilt: Float,
        orientation: Float,
        timeUs: Long
    ) {
        val (tx, ty) = InputPackets.tiltCentiDegrees(tilt, orientation)
        sender.sendInputPacket(
            InputPackets.pen(
                state,
                InputPackets.norm16(x),
                InputPackets.norm16(y),
                InputPackets.norm16(pressure),
                tx,
                ty
            ),
            timeUs
        )
    }

    private fun sendTouch(view: View, event: MotionEvent) {
        val action = event.actionMasked
        val w = view.width.toFloat()
        val h = view.height.toFloat()
        var n = 0
        for (i in 0 until event.pointerCount) {
            if (n == MAX_CONTACTS) break
            val tool = event.getToolType(i)
            if (tool != MotionEvent.TOOL_TYPE_FINGER && tool != MotionEvent.TOOL_TYPE_UNKNOWN) continue
            val lifted = action == MotionEvent.ACTION_UP ||
                (action == MotionEvent.ACTION_POINTER_UP && event.actionIndex == i)
            ids[n] = event.getPointerId(i) and 0xFF
            states[n] = when {
                action == MotionEvent.ACTION_CANCEL -> InputPackets.TOUCH_CANCELED
                lifted -> 0
                else -> InputPackets.TOUCH_CONTACT
            }
            xs[n] = InputPackets.norm16(event.getX(i) / w)
            ys[n] = InputPackets.norm16(event.getY(i) / h)
            pressures[n] = InputPackets.norm16(event.getPressure(i))
            n++
        }
        touchActive = n > 0 && action != MotionEvent.ACTION_UP && action != MotionEvent.ACTION_CANCEL
        lastTouchCount = n
        if (n > 0) {
            sender.sendInputPacket(InputPackets.touch(n, ids, states, xs, ys, pressures), event.eventTime * 1000)
        }
    }

    private fun cancelTouch(event: MotionEvent) {
        for (k in 0 until lastTouchCount) states[k] = InputPackets.TOUCH_CANCELED
        sender.sendInputPacket(
            InputPackets.touch(lastTouchCount, ids, states, xs, ys, pressures),
            event.eventTime * 1000
        )
        touchActive = false
        lastTouchCount = 0
    }
}

internal fun mouseButtons(buttonState: Int): Int {
    var b = 0
    if (buttonState and MotionEvent.BUTTON_PRIMARY != 0) b = b or InputPackets.MOUSE_LEFT
    if (buttonState and MotionEvent.BUTTON_SECONDARY != 0) b = b or InputPackets.MOUSE_RIGHT
    if (buttonState and MotionEvent.BUTTON_TERTIARY != 0) b = b or InputPackets.MOUSE_MIDDLE
    if (buttonState and MotionEvent.BUTTON_BACK != 0) b = b or InputPackets.MOUSE_BACK
    if (buttonState and MotionEvent.BUTTON_FORWARD != 0) b = b or InputPackets.MOUSE_FORWARD
    return b
}

/** Keys that keep acting on the tablet. */
private val LOCAL_KEYS = setOf(
    KeyEvent.KEYCODE_VOLUME_UP,
    KeyEvent.KEYCODE_VOLUME_DOWN,
    KeyEvent.KEYCODE_VOLUME_MUTE,
    KeyEvent.KEYCODE_BRIGHTNESS_UP,
    KeyEvent.KEYCODE_BRIGHTNESS_DOWN,
    KeyEvent.KEYCODE_POWER,
    KeyEvent.KEYCODE_SLEEP,
    KeyEvent.KEYCODE_WAKEUP,
    KeyEvent.KEYCODE_HOME,
    KeyEvent.KEYCODE_APP_SWITCH
)

private const val PEN_TIMEOUT_MS = 500L
