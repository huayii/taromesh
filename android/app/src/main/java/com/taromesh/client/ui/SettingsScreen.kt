package com.taromesh.client.ui

import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import com.taromesh.client.BuildConfig
import com.taromesh.client.R
import com.taromesh.client.core.AppSettings
import com.taromesh.client.core.I18n
import com.taromesh.client.core.UpdateInfo
import com.taromesh.client.core.UpdateManager
import com.taromesh.client.data.formatRate
import kotlinx.coroutines.launch

/** App ICP 备案号（国内 App 上架展示；与官网网站备案号 -1 区分）。 */
private const val APP_ICP_FILING = "津ICP备2026020180号-2A"
private const val MIIT_FILING_URL = "https://beian.miit.gov.cn/"

/** 设置页：后台服务开关、自动连接、电池优化引导、诊断入口。 */
@Composable
fun SettingsScreen(viewModel: AppViewModel, onOpenDiagnostics: () -> Unit) {
    val context = LocalContext.current
    var autoConnect by remember { mutableStateOf(AppSettings.autoConnect(context)) }
    val running = viewModel.vpnState.running

    LazyColumn(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item { NoticeBar(viewModel.message, viewModel.error, viewModel::clearMessage) }

        item {
            SectionCard(I18n.t("Backend service")) {
                InfoRow(I18n.t("Status"), viewModel.vpnState.localizedStatus.ifEmpty { I18n.t("Not connected") })
                InfoRow(I18n.t("Virtual IP"), viewModel.virtualIp.ifEmpty { "—" }, monospace = true)
                InfoRow(
                    I18n.t("Upload / Download"),
                    "${formatRate(viewModel.upPerSec)} / ${formatRate(viewModel.downPerSec)}",
                )
                Spacer(Modifier.height(10.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Button(
                        onClick = { if (running) viewModel.stopVpn() else viewModel.requestStartVpn() },
                        modifier = Modifier.weight(1f),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = if (running) MaterialTheme.colorScheme.error
                            else MaterialTheme.colorScheme.primary
                        ),
                    ) { Text(if (running) I18n.t("Stop backend service") else I18n.t("Start backend service")) }
                    OutlinedButton(
                        onClick = { viewModel.restartVpn() },
                        enabled = running,
                    ) { Text(I18n.t("Restart")) }
                }
                Spacer(Modifier.height(10.dp))
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(I18n.t("Auto-connect on launch"), Modifier.weight(1f))
                    Switch(checked = autoConnect, onCheckedChange = {
                        autoConnect = it
                        AppSettings.setAutoConnect(context, it)
                    })
                }
                Text(
                    text = I18n.t("The backend service is a VpnService tunnel; mesh, remote desktop, and tunneling all depend on it."),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }

        item {
            SectionCard(I18n.t("Language")) {
                val followsSystem = I18n.followsSystem(context)
                var current by remember { mutableStateOf(I18n.lang) }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    I18n.Lang.entries.forEach { lang ->
                        val selected = !followsSystem && current == lang
                        if (selected) {
                            Button(onClick = { }) {
                                Text(lang.nativeName)
                            }
                        } else {
                            OutlinedButton(onClick = {
                                I18n.setLanguage(context, lang.code)
                                current = lang
                                viewModel.refreshFeatures()
                            }) { Text(lang.nativeName) }
                        }
                    }
                }
                Spacer(Modifier.height(8.dp))
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(I18n.t("Follow system"), Modifier.weight(1f))
                    Switch(
                        checked = followsSystem,
                        onCheckedChange = { follow ->
                            if (follow) {
                                I18n.setLanguage(context, "")
                                current = I18n.resolve("")
                            }
                            viewModel.refreshFeatures()
                        },
                    )
                }
                Text(
                    text = I18n.t("Switching language applies immediately; no restart required."),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }

        item {
            SectionCard(I18n.t("Background keep-alive")) {
                Text(
                    text = batteryText(context),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Spacer(Modifier.height(8.dp))
                OutlinedButton(onClick = { openBatterySettings(context) }) {
                    Text(I18n.t("Open battery optimization settings"))
                }
                Text(
                    text = I18n.t("Some vendor ROMs kill background processes aggressively. Adding TaroMesh to the battery optimization allowlist significantly reduces disconnects."),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }

        item {
            SectionCard(I18n.t("Remote Desktop")) {
                InfoRow(I18n.t("Codec"), I18n.t("JPEG (default) / H.264 hardware decoding (switchable in the viewer)"))
                Text(
                    text = I18n.t("Quality and frame rate are determined by the host's [Rdp] settings; the viewer scales to fit the screen."),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }

        item {
            SectionCard(I18n.t("Diagnostics")) {
                TextButton(onClick = onOpenDiagnostics) { Text(I18n.t("Diagnostics and logs")) }
                Text(
                    text = I18n.t("View Peer ID, virtual IP, WireGuard status, and the daemon log tail; export the log file."),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }

        item {
            SectionCard(I18n.t("About")) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Image(
                        // API 26+ 上 R.mipmap.ic_launcher 是 adaptive-icon XML，
                        // Compose painterResource 只支持矢量图/位图，加载会崩溃。
                        painter = painterResource(R.mipmap.ic_launcher_foreground),
                        contentDescription = I18n.t("Open website"),
                        modifier = Modifier
                            .size(48.dp)
                            .clip(RoundedCornerShape(12.dp))
                            .clickable { UpdateManager.openWebsite(context) },
                    )
                    Spacer(Modifier.width(12.dp))
                    Column {
                        Text(
                            text = "TaroMesh",
                            style = MaterialTheme.typography.titleMedium,
                        )
                        Text(
                            text = "v${BuildConfig.VERSION_NAME}",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
                Spacer(Modifier.height(8.dp))
                InfoRow(I18n.t("Version"), BuildConfig.VERSION_NAME)
                if (I18n.lang == I18n.Lang.ZH) {
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(vertical = 3.dp),
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Text(
                            text = I18n.t("ICP filing"),
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Text(
                            text = APP_ICP_FILING,
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.primary,
                            modifier = Modifier.clickable {
                                UpdateManager.openUrl(context, MIIT_FILING_URL)
                            },
                        )
                    }
                }
                InfoRow(I18n.t("Positioning"), I18n.t("Remote controller + mesh + intranet tunneling"))
                Text(
                    text = I18n.t("Android {release} (API {sdk})", "release" to Build.VERSION.RELEASE, "sdk" to Build.VERSION.SDK_INT),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Spacer(Modifier.height(8.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton(onClick = { UpdateManager.openWebsite(context) }) {
                        Text(I18n.t("Open website"))
                    }
                    OutlinedButton(onClick = { UpdateManager.openDownloadPage(context) }) {
                        Text(I18n.t("Download client"))
                    }
                }
            }
        }

        item {
            var checking by remember { mutableStateOf(false) }
            var status by remember { mutableStateOf("") }
            var update by remember { mutableStateOf<UpdateInfo?>(null) }
            val scope = rememberCoroutineScope()
            SectionCard(I18n.t("Software update")) {
                if (status.isNotEmpty()) {
                    Text(
                        text = status,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                val pendingInfo = update
                if (pendingInfo != null) {
                    if (pendingInfo.mandatory) {
                        Spacer(Modifier.height(4.dp))
                        Text(
                            text = I18n.t("Mandatory update"),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.error,
                        )
                    }
                    if (!pendingInfo.notes.isNullOrBlank()) {
                        Spacer(Modifier.height(4.dp))
                        Text(
                            text = pendingInfo.notes,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
                Spacer(Modifier.height(8.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton(
                        enabled = !checking,
                        onClick = {
                            checking = true
                            status = I18n.t("Checking…")
                            scope.launch {
                                val info = UpdateManager.check(context)
                                update = if (info.available) info else null
                                status = if (info.available) {
                                    I18n.t("New version available: {version}", "version" to (info.latestVersion ?: ""))
                                } else {
                                    info.message ?: I18n.t("You're up to date")
                                }
                                checking = false
                            }
                        },
                    ) { Text(I18n.t("Check for updates")) }
                    val pending = update
                    if (pending != null) {
                        Button(
                            enabled = !checking,
                            onClick = {
                                checking = true
                                status = I18n.t("Downloading and verifying…")
                                scope.launch {
                                    try {
                                        UpdateManager.downloadAndInstall(context, pending)
                                        status = I18n.t("Downloaded; complete installation from the system prompt")
                                    } catch (error: Exception) {
                                        status = I18n.t("Update failed: {error}", "error" to error.message)
                                    } finally {
                                        checking = false
                                    }
                                }
                            },
                        ) { Text(I18n.t("Update to {version}", "version" to (pending.latestVersion ?: I18n.t("new version")))) }
                    }
                }
            }
        }

        item { Spacer(Modifier.height(12.dp)) }
    }
}

private fun batteryText(context: Context): String {
    val manager = context.getSystemService(Context.POWER_SERVICE) as? PowerManager
        ?: return I18n.t("Unable to read battery optimization status")
    val ignoring = manager.isIgnoringBatteryOptimizations(context.packageName)
    return if (ignoring) {
        I18n.t("Added to the battery optimization allowlist (more stable in background)")
    } else {
        I18n.t("Not yet added to the battery optimization allowlist")
    }
}

private fun openBatterySettings(context: Context) {
    val intent = Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)
    runCatching { context.startActivity(intent) }
        .onFailure {
            runCatching {
                context.startActivity(Intent(Settings.ACTION_SETTINGS))
            }
        }
}

/** 供诊断/分享使用：打开系统分享面板导出日志。 */
fun shareText(context: Context, title: String, text: String) {
    val intent = Intent(Intent.ACTION_SEND).apply {
        type = "text/plain"
        putExtra(Intent.EXTRA_SUBJECT, title)
        putExtra(Intent.EXTRA_TEXT, text)
    }
    context.startActivity(Intent.createChooser(intent, title))
}
