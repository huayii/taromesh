package com.taromesh.client.core

import android.content.Context
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.util.Locale

/**
 * 轻量多语言：英文文案作为 msgid，中文映射在 `I18nZh.kt`。
 *
 * 语言选择优先级：
 *  1. 用户在「设置 → 语言」里手动选定的语言（持久化在 SharedPreferences）；
 *  2. 跟随系统（`Locale.getDefault().language == "zh"` → 中文，否则英文）。
 *
 * `lang` 是 Compose 的 `mutableStateOf`：切换语言会让所有读取它的 Composable
 * 自动重组，无需重启 App。找不到翻译时回退英文（msgid 本身）。
 */
object I18n {

    enum class Lang(val code: String) {
        ZH("zh"),
        EN("en");

        /** 语言的自称（语言列表里用它，避免"用当前语言显示别的语言"的割裂）。 */
        val nativeName: String
            get() = when (this) {
                ZH -> "简体中文"
                EN -> "English"
            }
    }

    private const val PREFS = "taromesh_ui"
    private const val KEY_LANG = "language"

    /** 当前语言；写入即触发界面重组。 */
    var lang: Lang by mutableStateOf(Lang.EN)
        private set

    /**
     * 在 Compose 之外（Compose 首帧之前）同步一次语言；已在
     * [MainActivity.onCreate] 里于 setContent 前调用。
     *
     * @param saved 用户手动选择的语言代码；空串/未知表示跟随系统。
     */
    fun apply(context: Context) {
        val saved = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getString(KEY_LANG, "").orEmpty()
        lang = resolve(saved)
    }

    /** 按"手动选择 > 系统语言 > 英文"解析。 */
    fun resolve(saved: String): Lang = when (saved.lowercase()) {
        "zh" -> Lang.ZH
        "en" -> Lang.EN
        else -> if (Locale.getDefault().language.lowercase() == "zh") Lang.ZH else Lang.EN
    }

    /**
     * 手动切换语言并持久化。
     *
     * @param saved 语言代码（"zh"/"en"）；传空串恢复"跟随系统"。
     */
    fun setLanguage(context: Context, saved: String) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit().putString(KEY_LANG, saved).apply()
        lang = resolve(saved)
    }

    /** 当前是否为"跟随系统"（设置页显示用）。 */
    fun followsSystem(context: Context): Boolean =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getString(KEY_LANG, "").orEmpty().isEmpty()

    /** 翻译一条静态文案。 */
    fun t(en: String): String =
        if (lang == Lang.ZH) zhMap[en] ?: en else en

    /**
     * 翻译带占位符的文案：`t("Joined {name}", "name" to name)`。
     * 占位符缺失时保留原样，便于发现漏传参数。
     */
    fun t(en: String, vararg vars: Pair<String, Any?>): String {
        val template = if (lang == Lang.ZH) zhMap[en] ?: en else en
        if (vars.isEmpty()) return template
        var text = template
        for ((key, value) in vars) {
            text = text.replace("{$key}", value?.toString() ?: "{$key}")
        }
        return text
    }

    private val zhMap: Map<String, String> get() = I18nZh.ENTRIES
}
