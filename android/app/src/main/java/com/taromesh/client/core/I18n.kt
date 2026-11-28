package com.taromesh.client.core

import java.util.Locale

/**
 * 轻量多语言：英文文案作为 msgid，中文映射在 `I18nZh.kt`。
 *
 * 语言默认跟随系统（`Locale.getDefault().language == "zh"` → 中文，否则英文）；
 * 找不到翻译时回退英文（msgid 本身）。UI 进程与守护进程（Rust）各自按同一
 * 规则选择语言，避免界面中文、服务端报错英文的割裂。
 */
object I18n {

    enum class Lang { ZH, EN }

    /** 当前语言（进程启动时按系统设置确定；修改系统语言后重启 App 生效）。 */
    val lang: Lang = if (Locale.getDefault().language.lowercase() == "zh") {
        Lang.ZH
    } else {
        Lang.EN
    }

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
