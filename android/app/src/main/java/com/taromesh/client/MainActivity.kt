package com.taromesh.client

import android.Manifest
import android.app.Activity
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.DeviceHub
import androidx.compose.material.icons.filled.Monitor
import androidx.compose.material.icons.filled.Person
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.SwapHoriz
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import com.taromesh.client.core.AppSettings
import com.taromesh.client.core.I18n
import com.taromesh.client.core.UpdateInfo
import com.taromesh.client.core.UpdateManager
import com.taromesh.client.rdp.RdpSession
import com.taromesh.client.ui.AppViewModel
import com.taromesh.client.ui.DiagnosticsScreen
import com.taromesh.client.ui.MeshScreen
import com.taromesh.client.ui.ProfileScreen
import com.taromesh.client.ui.PublishScreen
import com.taromesh.client.ui.TaroMeshTheme
import com.taromesh.client.ui.RemoteDesktopScreen
import com.taromesh.client.ui.SettingsScreen
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {

    private val viewModel: AppViewModel by viewModels()

    /** 通知栏「断开」：后台服务已停，界面也随之退出。 */
    private val stoppedReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            finishAndRemoveTask()
        }
    }
    private var stoppedReceiverRegistered = false

    private val vpnPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult()
    ) { result ->
        if (result.resultCode == Activity.RESULT_OK) {
            viewModel.startVpn()
        } else {
            viewModel.error = I18n.t("System VPN not authorized; cannot start mesh")
        }
    }

    private val notificationPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { /* 拒绝也不影响隧道，只是前台通知不显示 */ }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // 语言必须在 setContent 之前确定：首帧就是用户选定的语言，避免闪一下。
        I18n.apply(this)
        viewModel.attachPermissionLauncher { intent -> vpnPermissionLauncher.launch(intent) }
        requestNotificationPermission()
        viewModel.startPolling()

        if (AppSettings.autoConnect(this) && viewModel.vpn.prepareIntent() == null) {
            viewModel.startVpn()
        }

        setContent {
            TaroMeshTheme {
                TaroMeshRoot(viewModel)
            }
        }
    }

    override fun onStart() {
        super.onStart()
        if (!stoppedReceiverRegistered) {
            ContextCompat.registerReceiver(
                this,
                stoppedReceiver,
                IntentFilter(com.taromesh.client.service.TaroMeshVpnService.ACTION_STOPPED),
                ContextCompat.RECEIVER_NOT_EXPORTED,
            )
            stoppedReceiverRegistered = true
        }
    }

    override fun onStop() {
        if (stoppedReceiverRegistered) {
            runCatching { unregisterReceiver(stoppedReceiver) }
            stoppedReceiverRegistered = false
        }
        super.onStop()
    }

    private fun requestNotificationPermission() {
        if (Build.VERSION.SDK_INT < 33) return
        val granted = ContextCompat.checkSelfPermission(
            this, Manifest.permission.POST_NOTIFICATIONS
        ) == PackageManager.PERMISSION_GRANTED
        if (!granted) {
            notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }
}

private data class TabItem(val key: String, val label: String, val icon: ImageVector)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun TaroMeshRoot(viewModel: AppViewModel) {
    // 导航项随 config.ini 的功能开关变化：禁用的模块连入口一起隐藏。
    val features = viewModel.features
    // 语言也在 remember 的键里：切换语言后 tab 标题要跟着变。
    val language = I18n.lang
    val tabs = remember(features, language) {
        buildList {
            if (features.wireguard) add(TabItem("mesh", I18n.t("Mesh"), Icons.Filled.DeviceHub))
            if (features.publish) add(TabItem("publish", I18n.t("Tunneling"), Icons.Filled.SwapHoriz))
            if (features.rdp) add(TabItem("rdp", I18n.t("Remote Desktop"), Icons.Filled.Monitor))
            add(TabItem("settings", I18n.t("Settings"), Icons.Filled.Settings))
            add(TabItem("profile", I18n.t("Profile"), Icons.Filled.Person))
        }
    }
    var tabKey by rememberSaveable { mutableStateOf(tabs.firstOrNull()?.key ?: "settings") }
    var showDiagnostics by rememberSaveable { mutableStateOf(false) }

    // 启动自动检查更新：有新版时醒目提示；强制更新（min_version）不可忽略，
    // 引导用户下载安装（侧载 APK）或前往官网下载页。
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var pendingUpdate by remember { mutableStateOf<UpdateInfo?>(null) }
    var updateBusy by remember { mutableStateOf(false) }
    var updateStatus by remember { mutableStateOf("") }
    LaunchedEffect(Unit) {
        val info = UpdateManager.check(context)
        if (info.available) pendingUpdate = info
    }

    pendingUpdate?.let { info ->
        val mandatory = info.mandatory
        val version = info.latestVersion ?: ""
        AlertDialog(
            onDismissRequest = {
                if (!mandatory && !updateBusy) pendingUpdate = null
            },
            title = {
                Text(
                    if (mandatory) I18n.t("Update required")
                    else I18n.t("New version available: {version}", "version" to version)
                )
            },
            text = {
                Column {
                    Text(
                        I18n.t(
                            "Please update to the latest version ({version}).",
                            "version" to version,
                        )
                    )
                    if (!info.notes.isNullOrBlank()) {
                        Spacer(Modifier.height(8.dp))
                        Text(info.notes, style = MaterialTheme.typography.bodySmall)
                    }
                    if (mandatory) {
                        Spacer(Modifier.height(8.dp))
                        Text(
                            I18n.t("This update is mandatory to continue using the app."),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.error,
                        )
                    }
                    if (updateStatus.isNotEmpty()) {
                        Spacer(Modifier.height(8.dp))
                        Text(updateStatus, style = MaterialTheme.typography.bodySmall)
                    }
                }
            },
            confirmButton = {
                Button(
                    enabled = !updateBusy,
                    onClick = {
                        updateBusy = true
                        updateStatus = I18n.t("Downloading and verifying…")
                        scope.launch {
                            try {
                                UpdateManager.downloadAndInstall(context, info)
                                updateStatus = I18n.t("Downloaded; complete installation from the system prompt")
                                if (!mandatory) pendingUpdate = null
                            } catch (error: Exception) {
                                updateStatus = I18n.t("Update failed: {error}", "error" to error.message)
                                // 侧载失败（未授权安装未知应用等）：引导到官网下载页。
                                UpdateManager.openDownloadPage(context)
                            } finally {
                                updateBusy = false
                            }
                        }
                    },
                ) { Text(I18n.t("Update now")) }
            },
            dismissButton = {
                Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    TextButton(onClick = { UpdateManager.openDownloadPage(context) }) {
                        Text(I18n.t("Open download page"))
                    }
                    if (!mandatory) {
                        TextButton(
                            enabled = !updateBusy,
                            onClick = { pendingUpdate = null },
                        ) { Text(I18n.t("Later")) }
                    }
                }
            },
        )
    }

    // 当前 tab 被配置禁用后，回到第一个可见入口。
    LaunchedEffect(tabs) {
        if (tabs.none { it.key == tabKey }) {
            tabKey = tabs.firstOrNull()?.key ?: "settings"
        }
    }

    // 远程桌面会话中按返回键先断开，不要直接退出 App。
    val rdpState by viewModel.rdp.state.collectAsState()
    BackHandler(enabled = rdpState is RdpSession.State.Connected) {
        viewModel.disconnectRdp()
    }

    if (rdpState is RdpSession.State.Connected) {
        // 连接后让画面占满整个窗口（顶部/底部导航不再挤压查看器）；查看器
        // 自己提供 HUD、工具栏和全屏切换。
        RemoteDesktopScreen(viewModel)
        return
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = {
                    Text(
                        if (showDiagnostics) I18n.t("Diagnostics")
                        else tabs.firstOrNull { it.key == tabKey }?.label.orEmpty()
                    )
                }
            )
        },
        bottomBar = {
            NavigationBar {
                tabs.forEach { item ->
                    NavigationBarItem(
                        selected = tabKey == item.key && !showDiagnostics,
                        onClick = {
                            showDiagnostics = false
                            tabKey = item.key
                        },
                        icon = { Icon(item.icon, contentDescription = item.label) },
                        label = { Text(item.label) },
                    )
                }
            }
        },
    ) { padding ->
        Column(Modifier.fillMaxSize().padding(padding)) {
            when {
                showDiagnostics -> DiagnosticsScreen(viewModel)
                tabKey == "mesh" -> MeshScreen(viewModel)
                tabKey == "publish" -> PublishScreen(viewModel)
                tabKey == "rdp" -> RemoteDesktopScreen(viewModel)
                tabKey == "settings" -> SettingsScreen(viewModel) { showDiagnostics = true }
                else -> ProfileScreen(viewModel)
            }
        }
    }
}
