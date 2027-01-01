package com.taromesh.client.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import com.taromesh.client.core.I18n
import com.taromesh.client.core.UpdateManager
import com.taromesh.client.data.AccessService
import com.taromesh.client.data.MeshPeer
import com.taromesh.client.data.formatRate

/** 生成默认名称：`wireguard1`、`wireguard2`… 取第一个未占用的序号。 */
private fun nextDefaultName(names: List<String>, prefix: String): String {
    val used = names.filter { it.isNotEmpty() }.toSet()
    var index = 1
    while (used.contains("$prefix$index")) index += 1
    return "$prefix$index"
}

/** 组网页：隧道开关、加入/离开、成员列表、本机 9 位 ID。 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun MeshScreen(viewModel: AppViewModel) {
    val clipboard = LocalClipboardManager.current
    val context = LocalContext.current
    var joinId by remember { mutableStateOf("") }
    var joinPassword by remember { mutableStateOf("") }
    /** 加入组网的显示名称（默认 wireguardN，用户可改；不能为空）。 */
    var joinName by remember { mutableStateOf("") }
    var nameTouched by remember { mutableStateOf(false) }
    var historyFilter by remember { mutableStateOf("") }
    var renameTarget by remember { mutableStateOf<AccessService?>(null) }
    var renameText by remember { mutableStateOf("") }
    var newPassword by remember { mutableStateOf("") }
    var showPassword by remember { mutableStateOf(false) }

    val defaultName = nextDefaultName(viewModel.accessRows.map { it.name }, "wireguard")
    LaunchedEffect(defaultName, nameTouched) {
        if (!nameTouched) joinName = defaultName
    }

    val running = viewModel.vpnState.running
    val connected = viewModel.ipcReady && viewModel.statusInfo.wireguardRunning

    LazyColumn(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item {
            NoticeBar(viewModel.message, viewModel.error, viewModel::clearMessage)
        }

        item {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.End,
            ) {
                TextButton(onClick = { UpdateManager.openDownloadPage(context) }) {
                    Text(I18n.t("Download client"))
                }
            }
        }

        item {
            SectionCard(I18n.t("Backend service")) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Surface(
                        modifier = Modifier.size(10.dp),
                        shape = CircleShape,
                        color = when {
                            !running -> Color(0xFF6B7280)
                            connected -> Color(0xFF22C55E)
                            else -> Color(0xFFF59E0B)
                        },
                    ) {}
                    Spacer(Modifier.size(8.dp))
                    Text(
                        text = viewModel.vpnState.localizedStatus.ifEmpty { I18n.t("Not connected") },
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Spacer(Modifier.weight(1f))
                    Text(
                        text = "${formatRate(viewModel.upPerSec)} ↑  ${formatRate(viewModel.downPerSec)} ↓",
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Spacer(Modifier.height(8.dp))
                if (viewModel.virtualIp.isNotEmpty()) InfoRow(I18n.t("Virtual IP"), viewModel.virtualIp, monospace = true)
                if (viewModel.statusInfo.peerId.isNotEmpty()) {
                    InfoRow("Peer ID", viewModel.statusInfo.peerId, monospace = true)
                }
                if (viewModel.statusInfo.account.isNotEmpty()) {
                    InfoRow(I18n.t("Account"), viewModel.statusInfo.account)
                }
                if (viewModel.vpnState.error.isNotEmpty()) {
                    Text(
                        text = viewModel.vpnState.error,
                        color = Color(0xFFFCA5A5),
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
                Spacer(Modifier.height(10.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Button(
                        onClick = { if (running) viewModel.stopVpn() else viewModel.requestStartVpn() },
                        modifier = Modifier.weight(1f),
                        enabled = !viewModel.busy,
                        colors = ButtonDefaults.buttonColors(
                            containerColor = if (running) MaterialTheme.colorScheme.error
                            else MaterialTheme.colorScheme.primary
                        ),
                    ) { Text(if (running) I18n.t("Stop backend service") else I18n.t("Start backend service")) }
                    OutlinedButton(
                        onClick = { viewModel.restartVpn() },
                        enabled = running && !viewModel.busy,
                    ) { Text(I18n.t("Restart")) }
                }
                Spacer(Modifier.height(6.dp))
                Text(
                    text = I18n.t("The backend service runs on VpnService and powers mesh, remote desktop, and tunneling. The first connection requires system VPN authorization."),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }

        item {
            SectionCard(I18n.t("Join mesh")) {
                OutlinedTextField(
                    value = joinName,
                    onValueChange = { joinName = it; nameTouched = true },
                    label = { Text(I18n.t("Name (required)")) },
                    placeholder = { Text("wireguard1") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(8.dp))
                OutlinedTextField(
                    value = joinId,
                    onValueChange = { joinId = it.filter { ch -> ch.isDigit() }.take(9) },
                    label = { Text(I18n.t("9-digit mesh ID")) },
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(8.dp))
                OutlinedTextField(
                    value = joinPassword,
                    onValueChange = { joinPassword = it },
                    label = { Text(I18n.t("Access password")) },
                    singleLine = true,
                    visualTransformation = PasswordVisualTransformation(),
                    modifier = Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(10.dp))
                Button(
                    onClick = {
                        viewModel.joinMesh(joinId, joinPassword, joinName)
                        joinId = ""
                        joinPassword = ""
                        nameTouched = false
                    },
                    enabled = !viewModel.busy && joinName.isNotBlank() &&
                        joinId.length == 9 && joinPassword.isNotEmpty(),
                    modifier = Modifier.fillMaxWidth(),
                ) { Text(I18n.t("Join")) }
                Spacer(Modifier.height(6.dp))
                Text(
                    text = I18n.t("The backend service is started first if needed; member status refreshes every 3 seconds."),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }

        if (viewModel.localId.isNotEmpty()) {
            item {
                SectionCard(I18n.t("Local mesh info")) {
                    InfoRow(I18n.t("Mesh ID"), formatNineDigitId(viewModel.localId), monospace = true)
                    Spacer(Modifier.height(6.dp))
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            text = I18n.t("Access password: "),
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Text(
                            text = if (showPassword) viewModel.localPassword else "••••••",
                            style = MaterialTheme.typography.bodyMedium,
                            fontFamily = FontFamily.Monospace,
                            modifier = Modifier.weight(1f),
                        )
                        TextButton(onClick = { showPassword = !showPassword }) {
                            Text(if (showPassword) I18n.t("Hide") else I18n.t("Show"))
                        }
                        TextButton(onClick = {
                            clipboard.setText(AnnotatedString(viewModel.localPassword))
                            viewModel.message = I18n.t("Password copied")
                        }) { Text(I18n.t("Copy")) }
                    }
                    OutlinedTextField(
                        value = newPassword,
                        onValueChange = { newPassword = it },
                        label = { Text(I18n.t("Change mesh password (min. 4 characters)")) },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    Spacer(Modifier.height(8.dp))
                    OutlinedButton(
                        onClick = {
                            viewModel.updateMeshPassword(newPassword)
                            newPassword = ""
                        },
                        enabled = !viewModel.busy,
                    ) { Text(I18n.t("Update password")) }
                }
            }
        }

        item {
            SectionCard(I18n.t("Joined meshes ({count})", "count" to viewModel.peers.size)) {
                if (viewModel.peers.isEmpty()) {
                    Text(
                        text = I18n.t("No members yet. Join with a peer's 9-digit ID and password to see members and their virtual IPs."),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                } else {
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        viewModel.peers.forEach { peer ->
                            PeerRow(peer) { viewModel.leaveMesh(peer) }
                        }
                    }
                }
            }
        }

        val idleHistory = viewModel.accessRows.filter { !it.joined }
        if (idleHistory.isNotEmpty()) {
            item {
                val query = historyFilter.trim().lowercase()
                val filtered = if (query.isEmpty()) idleHistory else idleHistory.filter { row ->
                    row.name.lowercase().contains(query) ||
                        row.serviceId.lowercase().contains(query) ||
                        row.peerId.lowercase().contains(query)
                }
                SectionCard(I18n.t("Mesh history ({count})", "count" to filtered.size)) {
                    OutlinedTextField(
                        value = historyFilter,
                        onValueChange = { historyFilter = it },
                        label = { Text(I18n.t("Filter: name / mesh ID / Peer ID")) },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    Spacer(Modifier.height(8.dp))
                    if (renameTarget != null) {
                        OutlinedTextField(
                            value = renameText,
                            onValueChange = { renameText = it },
                            label = { Text(I18n.t("Name (required)")) },
                            singleLine = true,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        Spacer(Modifier.height(6.dp))
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Button(
                                onClick = {
                                    val target = renameTarget ?: return@Button
                                    viewModel.renameAccessService(target.id, renameText)
                                    renameTarget = null
                                },
                                enabled = !viewModel.busy && renameText.isNotBlank(),
                            ) { Text(I18n.t("Save name")) }
                            OutlinedButton(onClick = { renameTarget = null }) { Text(I18n.t("Cancel")) }
                        }
                        Spacer(Modifier.height(8.dp))
                    }
                    if (filtered.isEmpty()) {
                        Text(
                            text = I18n.t("No records matching '{query}'.", "query" to historyFilter.trim()),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    } else {
                        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            filtered.forEach { row ->
                                HistoryRow(
                                    viewModel = viewModel,
                                    row = row,
                                    onRename = {
                                        renameTarget = row
                                        renameText = row.name.ifEmpty { row.serviceId }
                                    },
                                )
                            }
                        }
                    }
                }
            }
        }

        item { Spacer(Modifier.height(12.dp)) }
    }
}

@Composable
private fun PeerRow(peer: MeshPeer, onLeave: () -> Unit) {
    Column {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Surface(
                modifier = Modifier.size(8.dp),
                shape = CircleShape,
                color = if (peer.live) Color(0xFF22C55E) else Color(0xFF6B7280),
            ) {}
            Spacer(Modifier.size(8.dp))
            Column(Modifier.weight(1f)) {
                Text(
                    text = formatNineDigitId(peer.serviceId.ifEmpty { peer.peerId }),
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = FontWeight.Medium,
                    fontFamily = FontFamily.Monospace,
                )
                val detail = buildString {
                    append(peer.roleText)
                    if (peer.virtualIp.isNotEmpty()) append(" · ${peer.virtualIp}")
                    if (peer.transport.isNotEmpty()) append(" · ${peer.transport}")
                }
                Text(
                    text = detail,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                if (peer.allowips.isNotEmpty()) {
                    Text(
                        text = I18n.t("Allowed networks") + ": " + peer.allowips.joinToString(", "),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        fontFamily = FontFamily.Monospace,
                    )
                }
            }
            TextButton(onClick = onLeave) { Text(I18n.t("Disconnect")) }
        }
        HorizontalDivider(color = MaterialTheme.colorScheme.surfaceVariant)
    }
}

@Composable
private fun HistoryRow(viewModel: AppViewModel, row: AccessService, onRename: () -> Unit) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f)) {
            Text(
                text = row.name.ifEmpty { I18n.t("Unnamed") },
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = FontWeight.Medium,
            )
            Text(
                text = formatNineDigitId(row.serviceId.ifEmpty { row.peerId }),
                style = MaterialTheme.typography.bodySmall,
                fontFamily = FontFamily.Monospace,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Text(
                text = stateText(row.state),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        TextButton(onClick = onRename, enabled = !viewModel.busy) { Text(I18n.t("Rename")) }
        TextButton(
            onClick = { viewModel.rejoin(row.serviceId, row.password, row.name) },
            enabled = !viewModel.busy,
        ) { Text(I18n.t("Rejoin")) }
    }
}

fun stateText(state: String): String = when (state) {
    "Disconnected" -> I18n.t("Not connected")
    "Connecting" -> I18n.t("Connecting")
    "Connected" -> I18n.t("Connected")
    "AuthFailed" -> I18n.t("Wrong password")
    "PeerOffline" -> I18n.t("Peer offline")
    "BlacklistRejected", "Blacklisted" -> I18n.t("Rejected by peer")
    "AccessDenied" -> I18n.t("Access denied")
    "Stopped" -> I18n.t("Paused")
    else -> state
}
