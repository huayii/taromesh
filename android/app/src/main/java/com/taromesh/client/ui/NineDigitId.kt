package com.taromesh.client.ui

/**
 * 9 位组网 / 远程桌面 ID 的展示格式：每 3 位用空格分隔（ToDesk 风格）。
 *
 * 只影响展示；复制、提交、搜索仍然使用不带空格的原始数字串。非 9 位数字的
 * ID（例如 6 位 peer_id `a20001`）原样返回，调用方可统一套用。
 */
fun formatNineDigitId(value: String): String {
    val text = value.trim()
    if (text.length != 9 || !text.all { it.isDigit() }) return text
    return "${text.substring(0, 3)} ${text.substring(3, 6)} ${text.substring(6, 9)}"
}
