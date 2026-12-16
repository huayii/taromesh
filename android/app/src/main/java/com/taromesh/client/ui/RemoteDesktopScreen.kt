package com.taromesh.client.ui

import android.view.SurfaceHolder
import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.platform.LocalContext
import com.taromesh.client.core.I18n
import com.taromesh.client.core.UpdateManager
import com.taromesh.client.rdp.FileChannel
import com.taromesh.client.rdp.RemoteFile
import kotlinx.coroutines.launch
import java.io.File
import android.view.SurfaceView
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SmallFloatingActionButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import com.taromesh.client.rdp.RdpSession
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.math.abs
import kotlin.math.min

/** 远程桌面控制端页。 */
@Composable
fun RemoteDesktopScreen(viewModel: AppViewModel) {
    val session = viewModel.rdp
    val state by session.state.collectAsState()
    val frame by session.frame.collectAsState()
    val hud by session.hud.collectAsState()
    val notice by session.notice.collectAsState()

    LaunchedEffect(Unit) { viewModel.loadRecentRdp() }

    when (state) {
        is RdpSession.State.Connected -> ConnectedView(viewModel, frame, hud, notice)
        else -> ConnectForm(viewModel, state)
    }
}

/** 生成默认名称：`Rdp1`、`Rdp2`… 取第一个未占用的序号。 */
private fun nextDefaultRdpName(names: List<String>): String {
    val used = names.filter { it.isNotEmpty() }.toSet()
    var index = 1
    while (used.contains("Rdp$index")) index += 1
    return "Rdp$index"
}

@Composable
private fun ConnectForm(viewModel: AppViewModel, state: RdpSession.State) {
    val context = LocalContext.current
    var serviceId by remember { mutableStateOf("") }
    var password by remember { mutableStateOf("") }
    /** 连接记录的显示名称（默认 RdpN，用户可改；不能为空）。 */
    var name by remember { mutableStateOf("") }
    var nameTouched by remember { mutableStateOf(false) }
    var recentFilter by remember { mutableStateOf("") }
    var renameTarget by remember { mutableStateOf<com.taromesh.client.data.RdpRecent?>(null) }
    var renameText by remember { mutableStateOf("") }
    val connectedState = state as? RdpSession.State.Connecting

    val defaultName = nextDefaultRdpName(viewModel.recentRdp.map { it.name })
    LaunchedEffect(serviceId, viewModel.recentRdp, nameTouched) {
        if (nameTouched) return@LaunchedEffect
        val match = viewModel.recentRdp.firstOrNull { it.serviceId == serviceId }
        name = match?.name?.takeIf { it.isNotBlank() } ?: defaultName
    }

    LazyColumn(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item { NoticeBar(viewModel.message, viewModel.error, viewModel::clearMessage) }

        item {
            SectionCard(I18n.t("Connect remote desktop")) {
                OutlinedTextField(
                    value = name,
                    onValueChange = { name = it; nameTouched = true },
                    label = { Text(I18n.t("Name (required)")) },
                    placeholder = { Text("Rdp1") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(8.dp))
                OutlinedTextField(
                    value = serviceId,
                    onValueChange = { serviceId = it.filter(Char::isDigit).take(9) },
                    label = { Text(I18n.t("Peer's 9-digit remote desktop ID")) },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                    modifier = Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(8.dp))
                OutlinedTextField(
                    value = password,
                    onValueChange = { password = it },
                    label = { Text(I18n.t("Remote desktop password")) },
                    singleLine = true,
                    visualTransformation = PasswordVisualTransformation(),
                    modifier = Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(10.dp))
                Button(
                    onClick = { viewModel.connectRdp(serviceId, password, name) },
                    enabled = connectedState == null && serviceId.length == 9 &&
                        password.isNotEmpty() && name.isNotBlank(),
                    modifier = Modifier.fillMaxWidth(),
                ) { Text(if (connectedState != null) I18n.t("Connecting…") else I18n.t("Connect")) }
                if (connectedState != null) {
                    Spacer(Modifier.height(8.dp))
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        CircularProgressIndicator(Modifier.width(18.dp).height(18.dp), strokeWidth = 2.dp)
                        Spacer(Modifier.width(8.dp))
                        Text(I18n.t("Establishing the tunnel and waiting for the host's first frame…"), style = MaterialTheme.typography.bodySmall)
                    }
                }
                if (state is RdpSession.State.Failed) {
                    Spacer(Modifier.height(8.dp))
                    Text(
                        text = state.message,
                        color = Color(0xFFFCA5A5),
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
                Spacer(Modifier.height(8.dp))
                Text(
                    text = I18n.t("The peer must be running TaroMesh with remote desktop enabled (on by default on desktop). This phone acts as controller only."),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Spacer(Modifier.height(4.dp))
                TextButton(onClick = { UpdateManager.openDownloadPage(context) }) {
                    Text(I18n.t("Download client"))
                }
            }
        }

        item {
            val query = recentFilter.trim().lowercase()
            val filtered = if (query.isEmpty()) viewModel.recentRdp else
                viewModel.recentRdp.filter { item ->
                    item.name.lowercase().contains(query) ||
                        item.serviceId.lowercase().contains(query) ||
                        item.peerId.lowercase().contains(query)
                }
            SectionCard(I18n.t("Recent connections ({count})", "count" to filtered.size)) {
                OutlinedTextField(
                    value = recentFilter,
                    onValueChange = { recentFilter = it },
                    label = { Text(I18n.t("Filter: name / service ID / Peer ID")) },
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
                                viewModel.renameRecentRdp(target.serviceId, renameText)
                                renameTarget = null
                            },
                            enabled = !viewModel.busy && renameText.isNotBlank(),
                        ) { Text(I18n.t("Save name")) }
                        OutlinedButton(onClick = { renameTarget = null }) { Text(I18n.t("Cancel")) }
                    }
                    Spacer(Modifier.height(8.dp))
                }
                if (viewModel.recentRdp.isEmpty()) {
                    Text(
                        text = I18n.t("No records yet."),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                } else if (filtered.isEmpty()) {
                    Text(
                        text = I18n.t("No records matching '{query}'.", "query" to recentFilter.trim()),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                } else {
                    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        filtered.forEach { item ->
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Column(Modifier.weight(1f)) {
                                    Text(
                                        text = item.name.ifEmpty { I18n.t("Unnamed") },
                                        style = MaterialTheme.typography.bodyMedium,
                                        fontWeight = FontWeight.Medium,
                                    )
                                    Text(
                                        text = formatNineDigitId(item.serviceId),
                                        fontFamily = FontFamily.Monospace,
                                        style = MaterialTheme.typography.bodySmall,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                    if (item.peerId.isNotEmpty()) {
                                        Text(
                                            text = item.peerId,
                                            style = MaterialTheme.typography.bodySmall,
                                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                                        )
                                    }
                                }
                                TextButton(onClick = {
                                    serviceId = item.serviceId
                                    password = item.password
                                    name = item.name
                                    nameTouched = true
                                }) { Text(I18n.t("Fill in")) }
                                TextButton(onClick = {
                                    renameTarget = item
                                    renameText = item.name.ifEmpty { item.serviceId }
                                }) { Text(I18n.t("Rename")) }
                                TextButton(onClick = {
                                    serviceId = item.serviceId
                                    password = item.password
                                    name = item.name
                                    nameTouched = true
                                    viewModel.connectRdp(
                                        item.serviceId, item.password,
                                        item.name.ifEmpty { "Rdp" },
                                    )
                                }) { Text(I18n.t("Connect")) }
                                TextButton(onClick = { viewModel.forgetRecentRdp(item.serviceId) }) {
                                    Text(I18n.t("Delete"))
                                }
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
private fun ConnectedView(
    viewModel: AppViewModel,
    frame: android.graphics.Bitmap?,
    hud: String,
    notice: String,
) {
    val session = viewModel.rdp
    val clipboard = LocalClipboardManager.current
    var showTextInput by remember { mutableStateOf(false) }
    var showFiles by remember { mutableStateOf(false) }
    /** 左键按住（拖拽/框选用）：按下后移动即拖拽，再点一次松开。 */
    var leftHeld by remember { mutableStateOf(false) }
    // 最近一次鼠标位置（0..1），右键按钮在当前位置点击。用普通数组而不是
    val lastNorm = remember { floatArrayOf(0.5f, 0.5f) }

    // 离开查看器时确保释放按键，避免远端残留“按住”状态。
    DisposableEffect(Unit) {
        onDispose { session.mouseButton("left", false) }
    }

    val remoteSize by session.remoteSize.collectAsState()
    val codec by session.codec.collectAsState()
    // 用户选择的编码档位（auto/jpeg/h264）：与桌面端三档一致，与「实际在传的
    // 编码」codec 区分开——自动档下 codec 由被控端决定。
    val codecPreference by session.codecPreferenceFlow.collectAsState()
    var audioOn by remember { mutableStateOf(session.audioEnabled) }
    val remoteWidth = remoteSize.first
    val remoteHeight = remoteSize.second

    // 查看器整体接手势：JPEG（Bitmap）与 H.264（SurfaceView）两种上屏方式
    Box(
        Modifier
            .fillMaxSize()
            .background(Color.Black)
            .pointerInput(remoteWidth, remoteHeight) {
                val imageWidth = remoteWidth.coerceAtLeast(1)
                val imageHeight = remoteHeight.coerceAtLeast(1)
                // 坐标换算全部用 px（pointerInput 的 size/position 都是 px）。
                val scale = min(
                    size.width.toFloat() / imageWidth,
                    size.height.toFloat() / imageHeight,
                )
                val offsetX = (size.width - imageWidth * scale) / 2f
                val offsetY = (size.height - imageHeight * scale) / 2f
                val drawnWidth = (imageWidth * scale).coerceAtLeast(1f)
                val drawnHeight = (imageHeight * scale).coerceAtLeast(1f)

                fun normX(x: Float): Double =
                    ((x - offsetX) / drawnWidth).toDouble().coerceIn(0.0, 1.0)

                fun normY(y: Float): Double =
                    ((y - offsetY) / drawnHeight).toDouble().coerceIn(0.0, 1.0)

                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    var last = down.position
                    var moved = false
                    var rightClicked = false
                    var twoFinger = false
                    var lastCentroid = down.position
                    val startedAt = System.currentTimeMillis()

                    fun moveTo(point: Offset) {
                        val nx = normX(point.x)
                        val ny = normY(point.y)
                        lastNorm[0] = nx.toFloat()
                        lastNorm[1] = ny.toFloat()
                        session.mouseMove(nx, ny)
                    }

                    moveTo(down.position)
                    while (true) {
                        // 用超时等待：手指按住不动时不会有新事件，长按右键
                        val event = withTimeoutOrNull(120) { awaitPointerEvent() }
                        if (event == null) {
                            if (!moved && !twoFinger && !rightClicked &&
                                System.currentTimeMillis() - startedAt >= 550
                            ) {
                                moveTo(last)
                                session.mouseButton("right", true)
                                session.mouseButton("right", false)
                                rightClicked = true
                            }
                            continue
                        }
                        val pressed = event.changes.count { it.pressed }
                        if (pressed == 0) break
                        if (pressed >= 2) {
                            twoFinger = true
                            val points = event.changes.filter { it.pressed }.map { it.position }
                            val sum = points.fold(Offset.Zero) { acc, p -> acc + p }
                            val centroid = sum / points.size.toFloat()
                            val dy = centroid.y - lastCentroid.y
                            val dx = centroid.x - lastCentroid.x
                            if (abs(dy) > 2f || abs(dx) > 2f) {
                                // 被控端每 100 单位算一格滚轮；约 35px 手指
                                session.wheel(dx * 3.0, dy * 3.0)
                            }
                            lastCentroid = centroid
                        } else {
                            val change = event.changes.first()
                            val delta = change.position - last
                            if (delta.getDistance() > 3f) {
                                moved = true
                                moveTo(change.position)
                            }
                            last = change.position
                        }
                    }
                    if (!moved && !twoFinger && !rightClicked) {
                        moveTo(last)
                        session.mouseButton("left", true)
                        session.mouseButton("left", false)
                    }
                }
            },
    ) {
        val image = frame?.asImageBitmap()

        when {
            codec == 4 -> {
                // H.264：MediaCodec 直接渲染到 SurfaceView（零拷贝上屏）。
                AndroidView(
                    factory = { context ->
                        SurfaceView(context).also { view ->
                            view.holder.addCallback(object : SurfaceHolder.Callback {
                                override fun surfaceCreated(holder: SurfaceHolder) =
                                    session.attachSurface(holder.surface)

                                override fun surfaceChanged(
                                    holder: SurfaceHolder, format: Int, width: Int, height: Int,
                                ) = Unit

                                override fun surfaceDestroyed(holder: SurfaceHolder) =
                                    session.attachSurface(null)
                            })
                        }
                    },
                    modifier = Modifier.fillMaxSize(),
                )
            }

            image != null -> Image(
                bitmap = image,
                contentDescription = I18n.t("Remote desktop screen"),
                contentScale = ContentScale.Fit,
                modifier = Modifier.fillMaxSize(),
            )

            else -> Column(
                modifier = Modifier.fillMaxSize(),
                verticalArrangement = Arrangement.Center,
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                CircularProgressIndicator()
                Spacer(Modifier.height(12.dp))
                Text(I18n.t("Connected, waiting for the host's first frame…"), color = Color.White)
            }
        }

        // 顶部状态条 + 工具条：**不要放到底部**——底部是 Windows 任务栏/
        Column(
            modifier = Modifier.align(Alignment.TopCenter).fillMaxWidth(),
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(Color(0xCC000000))
                    .padding(horizontal = 12.dp, vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = hud.ifEmpty { I18n.t("Connected") },
                    color = Color.White,
                    style = MaterialTheme.typography.labelMedium,
                )
                Spacer(Modifier.weight(1f))
                TextButton(onClick = { viewModel.disconnectRdp() }) {
                    Text(I18n.t("Disconnect"), color = Color(0xFFFF8080))
                }
            }
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(Color(0xAA000000))
                    .horizontalScroll(rememberScrollState())
                    .padding(horizontal = 8.dp, vertical = 4.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                SmallFloatingActionButton(onClick = { showTextInput = true }) { Text("⌨") }
                SmallFloatingActionButton(onClick = {
                    clipboard.getText()?.text?.let { session.sendClipboard(it) }
                }) { Text("↑") }
                SmallFloatingActionButton(onClick = { session.requestClipboard() }) { Text("↓") }
                SmallFloatingActionButton(onClick = { session.tapKey("Escape", "Escape") }) {
                    Text("Esc")
                }
                SmallFloatingActionButton(onClick = { session.releaseAll() }) { Text(I18n.t("Rls")) }
                SmallFloatingActionButton(onClick = {
                    audioOn = !audioOn
                    session.audioEnabled = audioOn
                }) { Text(if (audioOn) I18n.t("Snd") else I18n.t("Mute")) }
                // 编码三档（自动 / JPEG / H.264）：点一下在 自动 → JPEG → H.264
                // 之间循环，与桌面端的编码选择保持一致。
                SmallFloatingActionButton(onClick = {
                    session.setCodec(
                        when (codecPreference) {
                            "auto" -> "jpeg"
                            "jpeg" -> "h264"
                            else -> "auto"
                        },
                    )
                }) {
                    Text(
                        when (codecPreference) {
                            "jpeg" -> "JPEG"
                            "h264" -> "H264"
                            else -> I18n.t("Auto")
                        },
                    )
                }
                SmallFloatingActionButton(onClick = { showFiles = true }) { Text(I18n.t("Files")) }
                // 左键按住（拖拽/框选）：再点一次松开。
                SmallFloatingActionButton(
                    onClick = {
                        session.mouseButton("left", !leftHeld)
                        leftHeld = !leftHeld
                    },
                    containerColor = if (leftHeld) Color(0xFF2563EB) else Color(0xFF374151),
                    contentColor = Color.White,
                ) { Text(if (leftHeld) I18n.t("L•") else I18n.t("L")) }
                SmallFloatingActionButton(
                    onClick = {
                        session.mouseMove(lastNorm[0].toDouble(), lastNorm[1].toDouble())
                        session.mouseButton("right", true)
                        session.mouseButton("right", false)
                    },
                    containerColor = Color(0xFF374151),
                    contentColor = Color.White,
                ) { Text(I18n.t("R")) }
            }
        }

        if (notice.isNotEmpty()) {
            Text(
                text = notice,
                color = Color(0xFFFDE68A),
                style = MaterialTheme.typography.bodySmall,
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .padding(bottom = 24.dp)
                    .background(Color(0xCC000000), RoundedCornerShape(8.dp))
                    .padding(horizontal = 10.dp, vertical = 4.dp),
            )
        }
    }

    if (showFiles) {
        FileBrowserDialog(session, onDismiss = { showFiles = false })
    }

    if (showTextInput) {
        var text by remember { mutableStateOf("") }
        AlertDialog(
            onDismissRequest = { showTextInput = false },
            title = { Text(I18n.t("Send text to remote")) },
            text = {
                OutlinedTextField(
                    value = text,
                    onValueChange = { text = it },
                    label = { Text(I18n.t("Text (Chinese supported via InputConnection)")) },
                    modifier = Modifier.fillMaxWidth(),
                )
            },
            confirmButton = {
                TextButton(onClick = {
                    if (text.isNotEmpty()) session.text(text)
                    showTextInput = false
                }) { Text(I18n.t("Send")) }
            },
            dismissButton = { TextButton(onClick = { showTextInput = false }) { Text(I18n.t("Cancel")) } },
        )
    }
}


/**
 * 文件通道浏览器：浏览远端共享目录、下载文件、上传本地文件。
 *
 * 协议见 [FileChannel]（4 字节大端长度 + JSON，请求/应答 FIFO）。
 */
@Composable
private fun FileBrowserDialog(session: RdpSession, onDismiss: () -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val channel = remember { FileChannel(session.fileAddress, session.filePassword) }
    var path by remember { mutableStateOf("") }
    var entries by remember { mutableStateOf<List<RemoteFile>>(emptyList()) }
    var status by remember { mutableStateOf(I18n.t("Connecting…")) }
    var busy by remember { mutableStateOf(false) }

    suspend fun reload() {
        busy = true
        try {
            channel.connect()
            entries = channel.list(path)
            status = if (path.isEmpty()) I18n.t("Shared folder root") else path
        } catch (error: Exception) {
            status = error.message ?: I18n.t("Failed to read directory")
        } finally {
            busy = false
        }
    }

    suspend fun download(entry: RemoteFile) {
        busy = true
        try {
            // 落到 App 私有目录：外置存储（/sdcard/Android/data/...）在部分
            val dir = File(context.filesDir, "downloads").apply { mkdirs() }
            val target = File(dir, entry.name)
            var offset = 0L
            target.outputStream().use { out ->
                while (true) {
                    val (data, eof) = channel.read(entry.path, offset)
                    if (data.isNotEmpty()) {
                        out.write(data)
                        offset += data.size
                        status = I18n.t("Downloaded {kb} KB", "kb" to offset / 1024)
                    }
                    if (eof || data.isEmpty()) break
                }
            }
            status = I18n.t("Saved to {path}", "path" to target.absolutePath)
        } catch (error: Exception) {
            status = error.message ?: I18n.t("Download failed")
        } finally {
            busy = false
        }
    }

    suspend fun upload(uri: Uri) {
        busy = true
        try {
            val name = displayName(context, uri) ?: "upload.bin"
            val target = if (path.isEmpty()) name else "$path/$name"
            val input = context.contentResolver.openInputStream(uri)
                ?: throw java.io.IOException(I18n.t("Unable to read the selected file"))
            input.use { stream ->
                var offset = 0L
                val buffer = ByteArray(1 shl 20)
                while (true) {
                    val read = stream.read(buffer)
                    if (read <= 0) break
                    channel.write(target, offset, buffer.copyOf(read), truncate = offset == 0L)
                    offset += read
                    status = I18n.t("Uploaded {kb} KB", "kb" to offset / 1024)
                }
                if (offset == 0L) channel.write(target, 0, ByteArray(0), truncate = true)
            }
            status = I18n.t("Upload complete: {path}", "path" to target)
            entries = channel.list(path)
        } catch (error: Exception) {
            status = error.message ?: I18n.t("Upload failed")
        } finally {
            busy = false
        }
    }

    val uploadLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.OpenDocument()
    ) { uri ->
        if (uri != null) scope.launch { upload(uri) }
    }

    LaunchedEffect(path) { reload() }
    DisposableEffect(Unit) { onDispose { channel.close() } }

    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(I18n.t("File transfer")) },
        text = {
            Column(Modifier.heightIn(max = 420.dp)) {
                Text(
                    text = session.fileAddress.ifEmpty { I18n.t("File channel unavailable") },
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Spacer(Modifier.height(4.dp))
                Text(text = status, style = MaterialTheme.typography.bodyMedium)
                Spacer(Modifier.height(8.dp))
                LazyColumn(Modifier.fillMaxWidth()) {
                    if (path.isNotEmpty()) {
                        item {
                            TextButton(onClick = {
                                path = path.substringBeforeLast('/', "")
                            }) { Text(I18n.t("⬆ Parent folder")) }
                        }
                    }
                    items(entries, key = { it.path }) { entry ->
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(
                                text = (if (entry.isDir) "📁 " else "📄 ") +
                                    entry.name + if (entry.isDir) "" else "  (${entry.size / 1024} KB)",
                                style = MaterialTheme.typography.bodyMedium,
                                modifier = Modifier.weight(1f),
                            )
                            if (entry.isDir) {
                                TextButton(onClick = { path = entry.path }) { Text(I18n.t("Enter")) }
                            } else {
                                TextButton(
                                    onClick = { scope.launch { download(entry) } },
                                    enabled = !busy,
                                ) { Text(I18n.t("Download")) }
                            }
                        }
                    }
                    if (entries.isEmpty() && !busy) {
                        item { Text(I18n.t("Empty folder"), style = MaterialTheme.typography.bodySmall) }
                    }
                }
            }
        },
        confirmButton = {
            TextButton(
                onClick = { uploadLauncher.launch(arrayOf("*/*")) },
                enabled = !busy && session.fileAddress.isNotEmpty(),
            ) { Text(I18n.t("Upload to current folder")) }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text(I18n.t("Close")) } },
    )
}

/** 取 content:// URI 的显示文件名。 */
private fun displayName(context: Context, uri: Uri): String? {
    return runCatching {
        context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
            ?.use { cursor ->
                if (cursor.moveToFirst()) cursor.getString(0) else null
            }
    }.getOrNull()
}
