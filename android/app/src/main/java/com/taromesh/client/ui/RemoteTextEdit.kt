package com.taromesh.client.ui

/** 文本输入框的已提交变化 → 远端控制操作（逐字/退格）。 */
internal sealed interface RemoteTextEdit {
    data class Insert(val text: String) : RemoteTextEdit
    data object Backspace : RemoteTextEdit
}

/**
 * 计算把已发送文本 [previous] 变成 [next] 所需的最少末尾编辑。
 * 中文输入法组合期间（composition != null）调用方不应调用本函数。
 */
internal fun remoteTextEdits(previous: String, next: String): List<RemoteTextEdit> {
    if (previous == next) return emptyList()
    if (next.startsWith(previous)) {
        return listOf(RemoteTextEdit.Insert(next.substring(previous.length)))
    }
    var prefix = 0
    while (prefix < previous.length && prefix < next.length && previous[prefix] == next[prefix]) prefix++
    val edits = mutableListOf<RemoteTextEdit>()
    val removed = previous.substring(prefix).codePointCount(0, previous.length - prefix)
    repeat(removed) { edits += RemoteTextEdit.Backspace }
    if (prefix < next.length) edits += RemoteTextEdit.Insert(next.substring(prefix))
    return edits
}

internal fun applyRemoteTextEdits(previous: String, next: String, send: (RemoteTextEdit) -> Unit) {
    remoteTextEdits(previous, next).forEach(send)
}
