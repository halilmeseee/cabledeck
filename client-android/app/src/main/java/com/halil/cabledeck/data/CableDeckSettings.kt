package com.halil.cabledeck.data

import android.content.Context
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

enum class ResolutionPreset(
    val width: Int,
    val height: Int,
    val label: String
) {
    RES_2800_1752(2800, 1752, "2800 × 1752"),
    RES_2560_1600(2560, 1600, "2560 × 1600"),
    RES_1920_1200(1920, 1200, "1920 × 1200");

    companion object {
        fun fromName(name: String?): ResolutionPreset =
            entries.firstOrNull { it.name == name } ?: RES_2800_1752
    }
}

enum class AppLanguage(val code: String, val displayName: String) {
    TR("tr", "Türkçe"),
    EN("en", "English");

    companion object {
        fun fromCode(code: String?): AppLanguage =
            entries.firstOrNull { it.code.equals(code, ignoreCase = true) } ?: TR
    }
}

data class CableDeckSettings(
    val resolution: ResolutionPreset = ResolutionPreset.RES_2800_1752,
    val audioEnabled: Boolean = true,
    val sPenEnabled: Boolean = true,
    val touchEnabled: Boolean = true,
    val language: AppLanguage = AppLanguage.TR
)

class SettingsStore(context: Context) {
    private val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    private val _state = MutableStateFlow(load())
    val state: StateFlow<CableDeckSettings> = _state.asStateFlow()

    val current: CableDeckSettings
        get() = _state.value

    private fun load(): CableDeckSettings = CableDeckSettings(
        resolution = ResolutionPreset.fromName(prefs.getString(KEY_RESOLUTION, null)),
        audioEnabled = prefs.getBoolean(KEY_AUDIO_ENABLED, true),
        sPenEnabled = prefs.getBoolean(KEY_SPEN_ENABLED, true),
        touchEnabled = prefs.getBoolean(KEY_TOUCH_ENABLED, true),
        language = AppLanguage.fromCode(prefs.getString(KEY_LANGUAGE, AppLanguage.TR.code))
    )

    fun setResolution(preset: ResolutionPreset) {
        prefs.edit().putString(KEY_RESOLUTION, preset.name).apply()
        _state.value = _state.value.copy(resolution = preset)
    }

    fun setAudioEnabled(enabled: Boolean) {
        prefs.edit().putBoolean(KEY_AUDIO_ENABLED, enabled).apply()
        _state.value = _state.value.copy(audioEnabled = enabled)
    }

    fun setSPenEnabled(enabled: Boolean) {
        prefs.edit().putBoolean(KEY_SPEN_ENABLED, enabled).apply()
        _state.value = _state.value.copy(sPenEnabled = enabled)
    }

    fun setTouchEnabled(enabled: Boolean) {
        prefs.edit().putBoolean(KEY_TOUCH_ENABLED, enabled).apply()
        _state.value = _state.value.copy(touchEnabled = enabled)
    }

    fun setLanguage(language: AppLanguage) {
        prefs.edit().putString(KEY_LANGUAGE, language.code).apply()
        _state.value = _state.value.copy(language = language)
    }

    companion object {
        private const val PREFS_NAME = "cabledeck_prefs"
        private const val KEY_RESOLUTION = "resolution"
        private const val KEY_AUDIO_ENABLED = "audio_enabled"
        private const val KEY_SPEN_ENABLED = "spen_enabled"
        private const val KEY_TOUCH_ENABLED = "touch_enabled"
        private const val KEY_LANGUAGE = "language"
    }
}
