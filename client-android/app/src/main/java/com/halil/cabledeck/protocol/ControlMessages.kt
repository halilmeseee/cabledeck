package com.halil.cabledeck.protocol

import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import java.nio.charset.StandardCharsets

object ControlErrorCode {
    const val UNSUPPORTED_VERSION = "unsupported_version"
    const val UNSUPPORTED_CODEC = "unsupported_codec"
    const val DISPLAY_FAILED = "display_failed"
    const val INTERNAL = "internal"
}

sealed class ControlMessage {
    data class Hello(
        val version: Int = Protocol.VERSION,
        val device: DeviceInfo? = null,
        val display: DisplayInfo,
        val video: VideoCaps = VideoCaps(codecs = listOf("hevc"), maxBitrateKbps = 80_000),
        val audio: AudioCaps = AudioCaps(codecs = listOf("opus"))
    ) : ControlMessage()

    data class Config(
        val version: Int,
        val video: VideoConfig,
        val audio: AudioConfig?,
        /** INPUT kinds the host takes beyond pen and touch: `mouse`, `keyboard`. */
        val input: Set<String> = emptySet()
    ) : ControlMessage()

    data class Ping(
        val seq: Long,
        val clientTimeUs: Long,
        /** Capture to decoded image, average of the last statistics window. */
        val latencyUs: Long? = null
    ) : ControlMessage()

    data class Pong(
        val seq: Long,
        val clientTimeUs: Long,
        val hostTimeUs: Long
    ) : ControlMessage()

    object RequestKeyframe : ControlMessage()

    /** Host → client: start over with a fresh `hello` (stale session on a reused accessory). */
    object HelloRequest : ControlMessage()

    data class Error(
        val code: String,
        val message: String
    ) : ControlMessage()

    data class Unknown(val type: String) : ControlMessage()

    fun toUtf8Bytes(): ByteArray = toJson().toString().toByteArray(StandardCharsets.UTF_8)

    fun toJson(): JSONObject = when (this) {
        is Hello -> JSONObject().apply {
            put("type", "hello")
            put("version", version)
            if (device != null) {
                put("device", JSONObject().apply {
                    put("manufacturer", device.manufacturer)
                    put("model", device.model)
                    put("android_sdk", device.androidSdk)
                })
            }
            put("display", JSONObject().apply {
                put("width", display.width)
                put("height", display.height)
                put("refresh_rates", JSONArray().apply {
                    display.refreshRates.forEach { put(it) }
                })
                if (display.densityDpi != null) {
                    put("density_dpi", display.densityDpi)
                }
            })
            put("video", JSONObject().apply {
                put("codecs", JSONArray().apply {
                    video.codecs.forEach { put(it) }
                })
                if (video.maxBitrateKbps != null) {
                    put("max_bitrate_kbps", video.maxBitrateKbps)
                }
            })
            put("audio", JSONObject().apply {
                put("codecs", JSONArray().apply {
                    audio.codecs.forEach { put(it) }
                })
            })
        }

        is Config -> JSONObject().apply {
            put("type", "config")
            put("version", version)
            put("video", JSONObject().apply {
                put("codec", video.codec)
                put("width", video.width)
                put("height", video.height)
                put("fps", video.fps)
                put("bitrate_kbps", video.bitrateKbps)
            })
            if (audio != null) {
                put("audio", JSONObject().apply {
                    put("codec", audio.codec)
                    put("sample_rate", audio.sampleRate)
                    put("channels", audio.channels)
                    put("frame_ms", audio.frameMs)
                })
            } else {
                put("audio", JSONObject.NULL)
            }
            if (input.isNotEmpty()) {
                put("input", JSONArray().apply { input.forEach { put(it) } })
            }
        }

        is Ping -> JSONObject().apply {
            put("type", "ping")
            put("seq", seq)
            put("client_time_us", clientTimeUs)
            latencyUs?.let { put("latency_us", it) }
        }

        is Pong -> JSONObject().apply {
            put("type", "pong")
            put("seq", seq)
            put("client_time_us", clientTimeUs)
            put("host_time_us", hostTimeUs)
        }

        RequestKeyframe -> JSONObject().apply {
            put("type", "request_keyframe")
        }

        HelloRequest -> JSONObject().apply {
            put("type", "hello_request")
        }

        is Error -> JSONObject().apply {
            put("type", "error")
            put("code", code)
            put("message", message)
        }

        is Unknown -> JSONObject().apply {
            put("type", type)
        }
    }

    companion object {
        @Throws(JSONException::class)
        fun fromUtf8Bytes(payload: ByteArray): ControlMessage {
            val text = String(payload, StandardCharsets.UTF_8)
            return fromJson(JSONObject(text))
        }

        @Throws(JSONException::class)
        fun fromJson(obj: JSONObject): ControlMessage {
            return when (val type = obj.optString("type", "")) {
                "hello" -> {
                    val deviceObj = obj.optJSONObject("device")
                    val device = deviceObj?.let {
                        DeviceInfo(
                            manufacturer = it.optString("manufacturer", ""),
                            model = it.optString("model", ""),
                            androidSdk = it.optInt("android_sdk", 0)
                        )
                    }
                    val displayObj = obj.getJSONObject("display")
                    val ratesArr = displayObj.getJSONArray("refresh_rates")
                    val rates = List(ratesArr.length()) { ratesArr.getInt(it) }
                    val videoObj = obj.getJSONObject("video")
                    val vCodecsArr = videoObj.getJSONArray("codecs")
                    val vCodecs = List(vCodecsArr.length()) { vCodecsArr.getString(it) }
                    val audioObj = obj.getJSONObject("audio")
                    val aCodecsArr = audioObj.getJSONArray("codecs")
                    val aCodecs = List(aCodecsArr.length()) { aCodecsArr.getString(it) }

                    Hello(
                        version = obj.getInt("version"),
                        device = device,
                        display = DisplayInfo(
                            width = displayObj.getInt("width"),
                            height = displayObj.getInt("height"),
                            refreshRates = rates,
                            densityDpi = if (displayObj.has("density_dpi") && !displayObj.isNull("density_dpi")) {
                                displayObj.getInt("density_dpi")
                            } else {
                                null
                            }
                        ),
                        video = VideoCaps(
                            codecs = vCodecs,
                            maxBitrateKbps = if (videoObj.has("max_bitrate_kbps") && !videoObj.isNull("max_bitrate_kbps")) {
                                videoObj.getInt("max_bitrate_kbps")
                            } else {
                                null
                            }
                        ),
                        audio = AudioCaps(codecs = aCodecs)
                    )
                }

                "config" -> {
                    val videoObj = obj.getJSONObject("video")
                    val video = VideoConfig(
                        codec = videoObj.getString("codec"),
                        width = videoObj.getInt("width"),
                        height = videoObj.getInt("height"),
                        fps = videoObj.getInt("fps"),
                        bitrateKbps = videoObj.optInt("bitrate_kbps", 0)
                    )
                    val audioObj = if (obj.has("audio") && !obj.isNull("audio")) {
                        obj.optJSONObject("audio")
                    } else {
                        null
                    }
                    val audio = audioObj?.let {
                        AudioConfig(
                            codec = it.getString("codec"),
                            sampleRate = it.optInt("sample_rate", 48_000),
                            channels = it.optInt("channels", 2),
                            frameMs = it.optInt("frame_ms", 10)
                        )
                    }
                    Config(
                        version = obj.getInt("version"),
                        video = video,
                        audio = audio,
                        input = obj.optJSONArray("input")
                            ?.let { a -> (0 until a.length()).mapTo(mutableSetOf()) { a.optString(it) } }
                            ?: emptySet()
                    )
                }

                "ping" -> Ping(
                    seq = obj.getLong("seq"),
                    clientTimeUs = obj.getLong("client_time_us"),
                    latencyUs = if (obj.has("latency_us")) obj.getLong("latency_us") else null
                )

                "pong" -> Pong(
                    seq = obj.getLong("seq"),
                    clientTimeUs = obj.getLong("client_time_us"),
                    hostTimeUs = obj.getLong("host_time_us")
                )

                "request_keyframe" -> RequestKeyframe

                "hello_request" -> HelloRequest

                "error" -> Error(
                    code = obj.optString("code", ControlErrorCode.INTERNAL),
                    message = obj.optString("message", "")
                )

                else -> Unknown(type)
            }
        }
    }
}

data class DeviceInfo(
    val manufacturer: String,
    val model: String,
    val androidSdk: Int
)

data class DisplayInfo(
    val width: Int,
    val height: Int,
    val refreshRates: List<Int>,
    val densityDpi: Int? = null
)

data class VideoCaps(
    val codecs: List<String>,
    val maxBitrateKbps: Int? = null
)

data class AudioCaps(
    val codecs: List<String>
)

data class VideoConfig(
    val codec: String,
    val width: Int,
    val height: Int,
    val fps: Int,
    val bitrateKbps: Int
)

data class AudioConfig(
    val codec: String,
    val sampleRate: Int,
    val channels: Int,
    val frameMs: Int
)
