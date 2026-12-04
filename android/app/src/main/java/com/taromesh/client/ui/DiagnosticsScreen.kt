package com.taromesh.client.ui

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import com.taromesh.client.core.AppFiles
import com.taromesh.client.core.I18n
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** 诊断页：状态快照 + 守护进程日志尾部 + 导出。 */
@Composable
fun DiagnosticsScreen(viewModel: AppViewModel) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var logTail by remember { mutableStateOf("") }
    var wireguardText by remember { mutableStateOf("") }
    var loading by remember { mutableStateOf(false) }

    suspend fun reload() {
        loading = true
        logTail = withContext(Dispatchers.IO) { readTail(AppFiles.logFile(context).absolutePath) }
        wireguardText = viewModel.wireGuardStatusJson()
        loading = false
    }

    LaunchedEffect(Unit) { reload() }

    LazyColumn(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item {
            SectionCard(I18n.t("Status snapshot")) {
                InfoRow(I18n.t("Tunnel"), viewModel.vpnState.localizedStatus.ifEmpty { I18n.t("Not connected") })
                InfoRow("Peer ID", viewModel.statusInfo.peerId.ifEmpty { "—" }, monospace = true)
                InfoRow(I18n.t("Virtual IP"), viewModel.virtualIp.ifEmpty { "—" }, monospace = true)
                InfoRow(
                    I18n.t("Mesh"),
                    if (viewModel.statusInfo.wireguardRunning) I18n.t("Running") else I18n.t("Not running"),
                )
                if (viewModel.statusInfo.wireguardError.isNotEmpty()) {
                    Text(
                        text = viewModel.statusInfo.wireguardError,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.error,
                    )
                }
                Spacer(Modifier.height(8.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton(
                        onClick = { scope.launch { reload() } },
                        enabled = !loading,
                    ) { Text(I18n.t("Refresh")) }
                    OutlinedButton(onClick = {
                        shareText(context, I18n.t("TaroMesh Diagnostics"), buildString {
                            appendLine("Peer ID: ${viewModel.statusInfo.peerId}")
                            appendLine(I18n.t("Virtual IP: {ip}", "ip" to viewModel.virtualIp))
                            appendLine(I18n.t("Tunnel: {status}", "status" to viewModel.vpnState.localizedStatus))
                            appendLine(wireguardText)
                            appendLine()
                            append(logTail)
                        })
                    }) { Text(I18n.t("Export")) }
                }
            }
        }

        item {
            SectionCard(I18n.t("WireGuard status")) {
                Text(
                    text = wireguardText.ifEmpty { I18n.t("(No status available)") },
                    style = MaterialTheme.typography.bodySmall,
                    fontFamily = FontFamily.Monospace,
                    modifier = Modifier.heightIn(max = 180.dp).verticalScroll(rememberScrollState()),
                )
            }
        }

        item {
            SectionCard(I18n.t("Daemon log (tail)")) {
                Text(
                    text = AppFiles.logFile(context).absolutePath,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Spacer(Modifier.height(6.dp))
                Text(
                    text = logTail.ifEmpty { I18n.t("(Log is empty)") },
                    style = MaterialTheme.typography.bodySmall,
                    fontFamily = FontFamily.Monospace,
                    modifier = Modifier
                        .heightIn(max = 320.dp)
                        .verticalScroll(rememberScrollState())
                        .horizontalScroll(rememberScrollState()),
                )
            }
        }

        item { Spacer(Modifier.height(12.dp)) }
    }
}

/** 读取日志尾部（最多 64 KiB），避免大文件把界面拖死。 */
private fun readTail(path: String, maxBytes: Int = 64 * 1024): String {
    return runCatching {
        val file = java.io.File(path)
        if (!file.exists()) return@runCatching ""
        val length = file.length()
        val start = (length - maxBytes).coerceAtLeast(0)
        java.io.RandomAccessFile(file, "r").use { handle ->
            handle.seek(start)
            val buffer = ByteArray((length - start).toInt())
            handle.readFully(buffer)
            String(buffer, Charsets.UTF_8)
        }
    }.getOrDefault("")
}
