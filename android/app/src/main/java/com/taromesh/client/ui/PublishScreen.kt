package com.taromesh.client.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.ui.unit.dp
import com.taromesh.client.core.I18n
import com.taromesh.client.data.PublishService
import com.taromesh.client.data.ServerInfo

/**
 * 内网穿透页：把手机本机（或手机所在局域网）的 TCP/UDP/HTTP 端口发布到
 * Server 节点的公网入口，外部通过「域名:端口」访问。
 *
 * 复用桌面端已有的 PublishService（IPC add/update/delete/list），Rust 侧零改动。
 */
@Composable
fun PublishScreen(viewModel: AppViewModel) {
    var editing by remember { mutableStateOf<PublishService?>(null) }
    var showEditor by remember { mutableStateOf(false) }
    var customPeer by remember { mutableStateOf("") }
    var customLabel by remember { mutableStateOf("") }

    LaunchedEffect(Unit) {
        viewModel.loadServers()
    }

    LazyColumn(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item { NoticeBar(viewModel.message, viewModel.error, viewModel::clearMessage) }

        item {
            SectionCard(I18n.t("Intranet tunneling")) {
                Text(
                    text = I18n.t("Publish a service port on this phone (or its local network) through a Server node's public entry. For example, run an HTTP service on port 8080 on the phone and access it externally via the Server's domain/port."),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Spacer(Modifier.height(10.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Button(
                        onClick = { editing = null; showEditor = true },
                        modifier = Modifier.weight(1f),
                        enabled = !viewModel.busy,
                    ) { Text(I18n.t("Add publish")) }
                    OutlinedButton(
                        onClick = { viewModel.loadServers() },
                        enabled = !viewModel.busy,
                    ) { Text(I18n.t("Refresh nodes")) }
                }
                if (viewModel.servers.isNotEmpty()) {
                    Spacer(Modifier.height(8.dp))
                    Text(
                        text = I18n.t("Available Server nodes: {count}", "count" to viewModel.servers.size),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }

        item {
            SectionCard(I18n.t("Published ({count})", "count" to viewModel.publishes.size)) {
                if (viewModel.publishes.isEmpty()) {
                    Text(
                        text = I18n.t("No published services yet. Tap 'Add publish' to choose a local port and a Server node."),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                } else {
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        viewModel.publishes.forEach { service ->
                            PublishRow(
                                service = service,
                                onToggle = { viewModel.togglePublish(service) },
                                onEdit = { editing = service; showEditor = true },
                                onDelete = { viewModel.deletePublish(service.id) },
                            )
                        }
                    }
                }
            }
        }

        item {
            SectionCard(I18n.t("Server nodes / Custom targets")) {
                if (viewModel.servers.isEmpty()) {
                    Text(
                        text = I18n.t("No nodes available. Official Servers are provisioned by the control plane; you can also enter the peer's Peer ID manually."),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                } else {
                    viewModel.servers.forEach { server ->
                        InfoRow(
                            label = server.label.ifEmpty { server.peerId },
                            value = if (server.online) I18n.t("Online") else I18n.t("Offline"),
                            monospace = false,
                        )
                    }
                }
                Spacer(Modifier.height(10.dp))
                Text(
                    text = I18n.t("Add a publish target manually"),
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = FontWeight.Medium,
                )
                OutlinedTextField(
                    value = customPeer,
                    onValueChange = { customPeer = it },
                    label = { Text("Peer ID") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(6.dp))
                OutlinedTextField(
                    value = customLabel,
                    onValueChange = { customLabel = it },
                    label = { Text(I18n.t("Note (optional)")) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(8.dp))
                OutlinedButton(
                    onClick = {
                        viewModel.addCustomServer(customPeer.trim(), customLabel.trim())
                        customPeer = ""
                        customLabel = ""
                    },
                    enabled = customPeer.isNotBlank() && !viewModel.busy,
                ) { Text(I18n.t("Add target")) }
            }
        }

        item { Spacer(Modifier.height(12.dp)) }
    }

    if (showEditor) {
        PublishEditorDialog(
            initial = editing,
            servers = viewModel.servers,
            busy = viewModel.busy,
            showAdvancedProtocols = viewModel.features.showAdvancedProtocols,
            onDismiss = { showEditor = false },
            onSave = { id, name, proto, addr, port, peerId, remotePort ->
                if (id == null) {
                    viewModel.addPublish(name, proto, addr, port, peerId, remotePort)
                } else {
                    viewModel.updatePublish(id, name, proto, addr, port, peerId, remotePort)
                }
                showEditor = false
            },
        )
    }
}

@Composable
private fun PublishRow(
    service: PublishService,
    onToggle: () -> Unit,
    onEdit: () -> Unit,
    onDelete: () -> Unit,
) {
    Column {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Surface(
                modifier = Modifier.size(8.dp),
                shape = androidx.compose.foundation.shape.CircleShape,
                color = when {
                    service.disabled -> Color(0xFF6B7280)
                    service.state == "Connected" -> Color(0xFF22C55E)
                    else -> Color(0xFFF59E0B)
                },
            ) {}
            Spacer(Modifier.size(8.dp))
            Column(Modifier.weight(1f)) {
                Text(
                    text = I18n.t("{name} ({proto})", "name" to service.name, "proto" to service.proto.uppercase()),
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = FontWeight.Medium,
                )
                Text(
                    text = I18n.t(
                        "Local {addr}:{port} → {entry}",
                        "addr" to service.localAddr,
                        "port" to service.localPort,
                        "entry" to service.entry,
                    ),
                    style = MaterialTheme.typography.bodySmall,
                    fontFamily = FontFamily.Monospace,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                if (service.lastError.isNotEmpty()) {
                    Text(
                        text = service.lastError,
                        style = MaterialTheme.typography.bodySmall,
                        color = Color(0xFFFCA5A5),
                    )
                }
            }
            Switch(checked = !service.disabled, onCheckedChange = { onToggle() })
        }
        Row(horizontalArrangement = Arrangement.End, modifier = Modifier.fillMaxWidth()) {
            TextButton(onClick = onEdit) { Text(I18n.t("Edit")) }
            TextButton(onClick = onDelete) { Text(I18n.t("Delete"), color = MaterialTheme.colorScheme.error) }
        }
        HorizontalDivider(color = MaterialTheme.colorScheme.surfaceVariant)
    }
}

@Composable
private fun PublishEditorDialog(
    initial: PublishService?,
    servers: List<ServerInfo>,
    busy: Boolean,
    showAdvancedProtocols: Boolean,
    onDismiss: () -> Unit,
    onSave: (String?, String, String, String, Int, String, Int) -> Unit,
) {
    var name by remember { mutableStateOf(initial?.name.orEmpty()) }
    var proto by remember { mutableStateOf(initial?.proto ?: "tcp") }
    var localAddr by remember { mutableStateOf(initial?.localAddr?.ifEmpty { "127.0.0.1" } ?: "127.0.0.1") }
    var localPort by remember { mutableStateOf(initial?.localPort?.toString().orEmpty()) }
    var remotePeer by remember { mutableStateOf(initial?.remotePeerId.orEmpty()) }
    var remotePort by remember { mutableStateOf(initial?.remotePort?.toString().orEmpty()) }
    // WS/WSS 默认隐藏：与桌面端一致，[Publish] show_advanced_protocols=1 才放出。
    // 编辑既有 WS/WSS 服务时即使开关关闭也要保留它自己那一项。
    val protos = buildList {
        addAll(listOf("tcp", "udp", "http", "https"))
        if (showAdvancedProtocols) {
            addAll(listOf("ws", "wss"))
        } else if (proto == "ws" || proto == "wss") {
            add(proto)
        }
    }

    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(if (initial == null) I18n.t("Add publish") else I18n.t("Edit publish")) },
        text = {
            Column(
                modifier = Modifier.heightIn(max = 460.dp).verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                OutlinedTextField(
                    value = name,
                    onValueChange = { name = it },
                    label = { Text(I18n.t("Name")) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                Text(I18n.t("Protocol"), style = MaterialTheme.typography.labelLarge)
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    protos.forEach { option ->
                        OutlinedButton(
                            onClick = { proto = option },
                            enabled = proto == option,
                        ) { Text(option.uppercase()) }
                    }
                }
                OutlinedTextField(
                    value = localAddr,
                    onValueChange = { localAddr = it },
                    label = { Text(I18n.t("Local address (service on this phone)")) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = localPort,
                    onValueChange = { localPort = it.filter(Char::isDigit).take(5) },
                    label = { Text(I18n.t("Local port")) },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                    modifier = Modifier.fillMaxWidth(),
                )
                Text(I18n.t("Publish to Server node"), style = MaterialTheme.typography.labelLarge)
                if (servers.isEmpty()) {
                    Text(
                        text = I18n.t("No nodes to choose from yet. Tap 'Refresh nodes', or add a peer ID manually on the previous page."),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                } else {
                    servers.forEach { server ->
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier
                                .fillMaxWidth()
                                .clickable { remotePeer = server.peerId }
                                .padding(vertical = 2.dp),
                        ) {
                            RadioButton(
                                selected = remotePeer == server.peerId,
                                onClick = { remotePeer = server.peerId },
                            )
                            Column {
                                Text(
                                    text = server.label.ifEmpty { server.peerId },
                                    style = MaterialTheme.typography.bodyMedium,
                                )
                                Text(
                                    text = server.peerId,
                                    style = MaterialTheme.typography.bodySmall,
                                    fontFamily = FontFamily.Monospace,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                    }
                }
                OutlinedTextField(
                    value = remotePeer,
                    onValueChange = { remotePeer = it },
                    label = { Text(I18n.t("Target Peer ID (manual entry allowed)")) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = remotePort,
                    onValueChange = { remotePort = it.filter(Char::isDigit).take(5) },
                    label = { Text(I18n.t("Public port (0 = auto-assign)")) },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        },
        confirmButton = {
            TextButton(
                onClick = {
                    onSave(
                        initial?.id,
                        name.trim(),
                        proto,
                        localAddr.trim(),
                        localPort.toIntOrNull() ?: 0,
                        remotePeer.trim(),
                        remotePort.toIntOrNull() ?: 0,
                    )
                },
                enabled = !busy && name.isNotBlank() && localPort.toIntOrNull() != null &&
                    remotePeer.isNotBlank(),
            ) { Text(I18n.t("Save")) }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text(I18n.t("Cancel")) } },
    )
}
