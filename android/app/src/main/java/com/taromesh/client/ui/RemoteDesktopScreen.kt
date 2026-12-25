package com.taromesh.client.ui

import android.app.Activity
import android.content.ContextWrapper
import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.content.Context
import android.graphics.SurfaceTexture
import android.net.Uri
import android.provider.OpenableColumns
import android.view.Surface
import android.view.TextureView
import android.view.WindowManager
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
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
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
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.viewinterop.AndroidView
import com.taromesh.client.rdp.RdpSession
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.math.abs
import kotlin.math.roundToInt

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
    val context = LocalContext.current
    val activity = remember(context) { context.findActivity() }
    val configuration = LocalConfiguration.current
    val landscape = configuration.orientation == Configuration.ORIENTATION_LANDSCAPE
    var keyboardOpen by remember { mutableStateOf(false) }
    var showFiles by remember { mutableStateOf(false) }
    var showResolution by remember { mutableStateOf(false) }
    /** 左键按住（拖拽/框选用）：按下后移动即拖拽，再点一次松开。 */
    var leftHeld by remember { mutableStateOf(false) }
    /** 全屏时不显示系统状态栏/导航栏与应用内顶部工具栏。 */
    var fullscreen by remember { mutableStateOf(false) }
    /** 看图式缩放/平移；scale=1 时恢复直接遥控鼠标。 */
    var zoom by remember { mutableStateOf(RdpZoomState()) }
    // 最近一次鼠标位置（0..1），右键按钮在当前位置点击。
    val lastNorm = remember { floatArrayOf(0.5f, 0.5f) }

    // 离开查看器时释放按键、恢复系统栏和自动旋转，避免远端残留“按住”。
    DisposableEffect(Unit) {
        onDispose {
            session.mouseButton("left", false)
            applyFullscreen(activity, false)
            activity?.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        }
    }
    LaunchedEffect(fullscreen) { applyFullscreen(activity, fullscreen) }

    val remoteSize by session.remoteSize.collectAsState()
    val codec by session.codec.collectAsState()
    // 用户选择的编码档位（auto/jpeg/h264）：与桌面端三档一致，与「实际在传的
    // 编码」codec 区分开——自动档下 codec 由被控端决定。
    val codecPreference by session.codecPreferenceFlow.collectAsState()
    val resolution by session.resolutionPreference.collectAsState()
    var audioOn by remember { mutableStateOf(session.audioEnabled) }
    val remoteWidth = remoteSize.first
    val remoteHeight = remoteSize.second

    // 横竖屏切换或远端分辨率变化后回到「适应窗口」，避免旧缩放落在新画布外。
    LaunchedEffect(configuration.orientation, remoteWidth, remoteHeight) {
        zoom = RdpZoomState()
    }

    BoxWithConstraints(
        Modifier
            .fillMaxSize()
            .background(Color.Black)
            .clipToBounds()
    ) {
        val viewportWidth = constraints.maxWidth.toFloat()
        val viewportHeight = constraints.maxHeight.toFloat()
        val base = RdpViewport.fit(
            viewportWidth,
            viewportHeight,
            remoteWidth.coerceAtLeast(1).toFloat(),
            remoteHeight.coerceAtLeast(1).toFloat(),
        )
        val density = LocalDensity.current
        val image = frame?.asImageBitmap()
        // 手势层只覆盖画面本身：顶部工具条/底部输入面板是它的兄弟节点，
        // 点按钮不会穿透到远端桌面触发误点击。
        Box(
            Modifier
                .fillMaxSize()
            .pointerInput(viewportWidth, viewportHeight, remoteWidth, remoteHeight) {
                val viewportWidth = size.width.toFloat().coerceAtLeast(1f)
                val viewportHeight = size.height.toFloat().coerceAtLeast(1f)
                val base = RdpViewport.fit(
                    viewportWidth,
                    viewportHeight,
                    remoteWidth.coerceAtLeast(1).toFloat(),
                    remoteHeight.coerceAtLeast(1).toFloat(),
                )

                fun norm(point: Offset): Offset? = RdpViewport.normalized(point, zoom, base)

                fun updateLastNorm(point: Offset) {
                    val n = norm(point) ?: return
                    lastNorm[0] = n.x
                    lastNorm[1] = n.y
                }

                fun moveTo(point: Offset) {
                    val n = norm(point) ?: return
                    lastNorm[0] = n.x
                    lastNorm[1] = n.y
                    session.mouseMove(n.x.toDouble(), n.y.toDouble())
                }

                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    var last = down.position
                    var moved = false
                    var rightClicked = false
                    var twoFinger = false
                    var leftDown = false
                    val startedAt = System.currentTimeMillis()
                    if (zoom.scale <= 1.0001f) moveTo(down.position)
                    while (true) {
                        // 用超时等待：手指按住不动时不会有新事件，长按右键
                        val event = withTimeoutOrNull(120) { awaitPointerEvent() }
                        if (event == null) {
                            if (!moved && !twoFinger && !rightClicked &&
                                System.currentTimeMillis() - startedAt >= 550
                            ) {
                                if (norm(last) != null) {
                                    updateLastNorm(last)
                                    session.mouseMove(lastNorm[0].toDouble(), lastNorm[1].toDouble())
                                    session.mouseButton("right", true)
                                    session.mouseButton("right", false)
                                }
                                rightClicked = true
                            }
                            continue
                        }
                        val pressedChanges = event.changes.filter { it.pressed }
                        val pressed = pressedChanges.size
                        if (pressed == 0) {
                            event.changes.firstOrNull()?.let { last = it.position }
                            break
                        }
                        if (pressed >= 2) {
                            twoFinger = true
                            if (leftDown) {
                                session.mouseButton("left", false)
                                leftDown = false
                            }
                            val before = zoom
                            val zoomChange = event.calculateZoom()
                            val panChange = event.calculatePan()
                            val sum = pressedChanges.fold(Offset.Zero) { acc, c -> acc + c.position }
                            val centroid = sum / pressedChanges.size.toFloat()
                            val previousCentroid = centroid - panChange
                            var next = before
                            val zooming = if (before.scale > 1.0001f) {
                                abs(zoomChange - 1f) > 0.001f
                            } else {
                                zoomChange > 1.02f
                            }
                            if (zooming) {
                                next = RdpViewport.zoomAt(
                                    next, zoomChange, previousCentroid, base,
                                    viewportWidth, viewportHeight,
                                )
                            }
                            if (next.scale > 1.0001f) {
                                next = RdpViewport.panBy(
                                    next, panChange, base, viewportWidth, viewportHeight,
                                )
                                zoom = next
                            } else {
                                zoom = RdpZoomState()
                                // 未放大时的两指拖动保持原来的滚轮语义。
                                if (abs(panChange.x) > 0.5f || abs(panChange.y) > 0.5f) {
                                    session.wheel(panChange.x * 3.0, panChange.y * 3.0)
                                }
                            }
                            last = centroid
                        } else if (!twoFinger) {
                            val change = pressedChanges.first()
                            val delta = change.position - last
                            if (zoom.scale > 1.0001f) {
                                // 放大后单指拖动画面（像看图），不移动远端鼠标。
                                if (delta.getDistance() > 0.2f) {
                                    zoom = RdpViewport.panBy(
                                        zoom, delta, base, viewportWidth, viewportHeight,
                                    )
                                    if (delta.getDistance() > 1.5f) moved = true
                                }
                                updateLastNorm(change.position)
                            } else if (!rightClicked && delta.getDistance() > 3f) {
                                moved = true
                                if (!leftDown) {
                                    // 单指拖动 = 按住左键拖动（选择文字、拖文件、框选）。
                                    session.mouseButton("left", true)
                                    leftDown = true
                                }
                                moveTo(change.position)
                            }
                            last = change.position
                        } else {
                            // 双指后先抬起一根：等剩下那根也抬起，期间不触发点击。
                            last = pressedChanges.firstOrNull()?.position ?: last
                        }
                    }
                    if (leftDown) {
                        session.mouseButton("left", false)
                        leftDown = false
                    }
                    if (!moved && !twoFinger && !rightClicked && norm(last) != null) {
                        updateLastNorm(last)
                        session.mouseMove(lastNorm[0].toDouble(), lastNorm[1].toDouble())
                        session.mouseButton("left", true)
                        session.mouseButton("left", false)
                    }
                }
            },
        ) {
        // 画面本体按远端宽高比放置；缩放围绕左上角展开，再用 pan 平移。
        Box(
            Modifier
                .offset {
                    IntOffset(
                        (base.left + zoom.pan.x).roundToInt(),
                        (base.top + zoom.pan.y).roundToInt(),
                    )
                }
                .size(
                    width = with(density) { base.width.toDp() },
                    height = with(density) { base.height.toDp() },
                )
                .graphicsLayer {
                    scaleX = zoom.scale
                    scaleY = zoom.scale
                    transformOrigin = TransformOrigin(0f, 0f)
                },
        ) {
            when {
                codec == 4 -> AndroidView(
                    // TextureView（而非 SurfaceView）才能跟随外层缩放/平移做双指缩放。
                    factory = { ctx -> createVideoTextureView(ctx, session) },
                    modifier = Modifier.fillMaxSize(),
                )

                image != null -> Image(
                    bitmap = image,
                    contentDescription = I18n.t("Remote desktop screen"),
                    contentScale = ContentScale.FillBounds,
                    modifier = Modifier.fillMaxSize(),
                )
            }
        }

        if (codec != 4 && image == null) {
            Column(
                modifier = Modifier.fillMaxSize(),
                verticalArrangement = Arrangement.Center,
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                CircularProgressIndicator()
                Spacer(Modifier.height(12.dp))
                Text(I18n.t("Connected, waiting for the host's first frame…"), color = Color.White)
            }
        }
        }

        if (fullscreen) {
            Row(
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .padding(8.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                SmallFloatingActionButton(onClick = { keyboardOpen = !keyboardOpen }) {
                    Text("⌨")
                }
                SmallFloatingActionButton(onClick = {
                    activity?.requestedOrientation = if (landscape) {
                        ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                    } else {
                        ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                    }
                }) { Text(I18n.t("Rotate")) }
                SmallFloatingActionButton(onClick = { fullscreen = false }) {
                    Text(I18n.t("Exit fullscreen"))
                }
            }
        } else {
            // 顶部状态条 + 工具条：不要放到底部——底部是 Windows 任务栏/导航条，
            // 横向滚动保持所有按钮可及。
            Column(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .fillMaxWidth()
                    .statusBarsPadding(),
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
                    SmallFloatingActionButton(onClick = { keyboardOpen = !keyboardOpen }) { Text("⌨") }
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
                    // 编码分辨率：0 = 远端原始分辨率（默认不缩放），可手动降档省带宽。
                    SmallFloatingActionButton(onClick = { showResolution = true }) {
                        Text(if (resolution == 0) I18n.t("Orig") else resolution.toString())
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
                    SmallFloatingActionButton(onClick = {
                        activity?.requestedOrientation = if (landscape) {
                            ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                        } else {
                            ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                        }
                    }) { Text(I18n.t("Rotate")) }
                    SmallFloatingActionButton(onClick = { fullscreen = true }) {
                        Text(I18n.t("Fullscreen"))
                    }
                }
            }
        }

        if (notice.isNotEmpty()) {
            Text(
                text = notice,
                color = Color(0xFFFDE68A),
                style = MaterialTheme.typography.bodySmall,
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .then(if (fullscreen) Modifier else Modifier.navigationBarsPadding())
                    .padding(bottom = 24.dp)
                    .background(Color(0xCC000000), RoundedCornerShape(8.dp))
                    .padding(horizontal = 10.dp, vertical = 4.dp),
            )
        }
        if (keyboardOpen) {
            RemoteKeyboardPanel(session, onClose = { keyboardOpen = false })
        }
    }

    if (showFiles) {
        FileBrowserDialog(session, onDismiss = { showFiles = false })
    }
    if (showResolution) {
        AlertDialog(
            onDismissRequest = { showResolution = false },
            title = { Text(I18n.t("Encoding resolution")) },
            text = {
                Column(
                    modifier = Modifier
                        .heightIn(max = 420.dp)
                        .verticalScroll(rememberScrollState()),
                ) {
                    listOf(
                        0 to I18n.t("Original resolution"),
                        2560 to "2560×1440",
                        1920 to "1920×1080",
                        1600 to "1600×900",
                        1280 to "1280×720",
                        1024 to "1024×768",
                        800 to "800×600",
                    ).forEach { (width, label) ->
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier
                                .fillMaxWidth()
                                .clickable {
                                    session.setResolution(width)
                                    showResolution = false
                                }
                                .padding(vertical = 2.dp),
                        ) {
                            RadioButton(
                                selected = resolution == width,
                                onClick = {
                                    session.setResolution(width)
                                    showResolution = false
                                },
                            )
                            Text(label)
                        }
                    }
                }
            },
            confirmButton = {
                TextButton(onClick = { showResolution = false }) { Text(I18n.t("Close")) }
            },
        )
    }

}

/**
 * 远端键盘输入条：挂在系统输入法上，已提交文本（composition == null）按增量
 * 发 text 事件，退格发 Backspace，中文输入法组合期间不发送拼音字母。
 */
@Composable
private fun BoxScope.RemoteKeyboardPanel(session: RdpSession, onClose: () -> Unit) {
    var field by remember { mutableStateOf(TextFieldValue("")) }
    var committed by remember { mutableStateOf("") }
    val focusRequester = remember { FocusRequester() }
    val keyboard = LocalSoftwareKeyboardController.current
    var modifiers by remember { mutableStateOf(setOf<String>()) }

    LaunchedEffect(Unit) {
        focusRequester.requestFocus()
        kotlinx.coroutines.delay(80)
        keyboard?.show()
    }
    DisposableEffect(Unit) {
        onDispose { keyboard?.hide() }
    }

    Column(
        modifier = Modifier
            .align(Alignment.BottomCenter)
            .fillMaxWidth()
            .background(MaterialTheme.colorScheme.surface.copy(alpha = 0.95f))
            .navigationBarsPadding()
            .imePadding()
            .padding(horizontal = 8.dp, vertical = 6.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            OutlinedTextField(
                value = field,
                onValueChange = { next ->
                    val composing = next.composition != null
                    if (!composing) {
                        applyRemoteTextEdits(committed, next.text) { edit ->
                            when (edit) {
                                is RemoteTextEdit.Insert -> session.text(edit.text)
                                RemoteTextEdit.Backspace -> session.tapKey("Backspace", "Backspace")
                            }
                        }
                        committed = next.text
                    }
                    field = next
                },
                singleLine = true,
                placeholder = { Text(I18n.t("Type here to edit the remote field…")) },
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                keyboardActions = KeyboardActions(onDone = {
                    session.tapKey("Enter", "Enter")
                }),
                modifier = Modifier.weight(1f).focusRequester(focusRequester),
            )
            TextButton(onClick = {
                keyboard?.hide()
                onClose()
            }) { Text(I18n.t("Done")) }
        }
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            RemoteKeyButton("Esc") { session.tapKey("Escape", "Escape") }
            RemoteKeyButton("Tab") { session.tapKey("Tab", "Tab") }
            RemoteKeyButton("⌫") { session.tapKey("Backspace", "Backspace") }
            RemoteKeyButton("⏎") { session.tapKey("Enter", "Enter") }
            RemoteKeyButton("←") { session.tapKey("ArrowLeft", "ArrowLeft") }
            RemoteKeyButton("↑") { session.tapKey("ArrowUp", "ArrowUp") }
            RemoteKeyButton("↓") { session.tapKey("ArrowDown", "ArrowDown") }
            RemoteKeyButton("→") { session.tapKey("ArrowRight", "ArrowRight") }
            listOf(
                Triple("Ctrl", "Control", "ControlLeft"),
                Triple("Alt", "Alt", "AltLeft"),
                Triple("Shift", "Shift", "ShiftLeft"),
            ).forEach { (label, key, code) ->
                val active = modifiers.contains(code)
                RemoteKeyButton(
                    label,
                    active = active,
                    onClick = {
                        if (active) {
                            modifiers = modifiers - code
                            session.key(key, code, false)
                        } else {
                            modifiers = modifiers + code
                            session.key(key, code, true)
                        }
                    },
                )
            }
        }
    }
}

@Composable
private fun RemoteKeyButton(
    label: String,
    active: Boolean = false,
    onClick: () -> Unit,
) {
    SmallFloatingActionButton(
        onClick = onClick,
        containerColor = if (active) Color(0xFF2563EB) else Color(0xFF374151),
        contentColor = Color.White,
    ) { Text(label) }
}

/** H.264 解码输出用 TextureView 承载，外层缩放/平移才会对视频生效。 */
private fun createVideoTextureView(context: Context, session: RdpSession): TextureView {
    var surface: Surface? = null
    return TextureView(context).apply {
        surfaceTextureListener = object : TextureView.SurfaceTextureListener {
            override fun onSurfaceTextureAvailable(
                surfaceTexture: SurfaceTexture,
                width: Int,
                height: Int,
            ) {
                surface?.release()
                val next = Surface(surfaceTexture)
                surface = next
                session.attachSurface(next)
            }

            override fun onSurfaceTextureSizeChanged(
                surfaceTexture: SurfaceTexture,
                width: Int,
                height: Int,
            ) = Unit

            override fun onSurfaceTextureDestroyed(surfaceTexture: SurfaceTexture): Boolean {
                session.attachSurface(null)
                surface?.release()
                surface = null
                return true
            }

            override fun onSurfaceTextureUpdated(surfaceTexture: SurfaceTexture) = Unit
        }
    }
}

/** 全屏切换：隐藏/恢复系统栏并允许内容进入刘海区域。 */
private fun applyFullscreen(activity: Activity?, fullscreen: Boolean) {
    val window = activity?.window ?: return
    val controller = WindowCompat.getInsetsController(window, window.decorView)
    controller.systemBarsBehavior =
        WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
    if (fullscreen) {
        controller.hide(WindowInsetsCompat.Type.systemBars())
    } else {
        controller.show(WindowInsetsCompat.Type.systemBars())
    }
    if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.P) {
        val attributes = window.attributes
        attributes.layoutInDisplayCutoutMode = if (fullscreen) {
            WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
        } else {
            WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_DEFAULT
        }
        window.attributes = attributes
    }
}

private tailrec fun Context.findActivity(): Activity? = when (this) {
    is Activity -> this
    is ContextWrapper -> baseContext.findActivity()
    else -> null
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
