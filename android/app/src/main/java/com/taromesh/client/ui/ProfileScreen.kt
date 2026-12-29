package com.taromesh.client.ui

import android.graphics.BitmapFactory
import android.util.Base64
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
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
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
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import com.taromesh.client.core.I18n
import com.taromesh.client.core.UpdateManager
import com.taromesh.client.data.BrandingInfo
import com.taromesh.client.data.UserInfo
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/** 「我的」页：品牌信息、账号/VIP、登录注册与退出。 */
@Composable
fun ProfileScreen(viewModel: AppViewModel) {
    val branding = viewModel.branding
    val user = viewModel.userInfo
    val account = viewModel.statusInfo.account.ifEmpty { user?.account.orEmpty() }
    var mode by remember { mutableStateOf("login") } // login / register
    var confirmLogout by remember { mutableStateOf(false) }

    // 品牌与 VIP 信息来自 IPC（current_user 会经信令中转一次 /users/me），
    LaunchedEffect(account) {
        // 退出登录后回到登录表单（而不是停留在上次的注册模式）。
        if (account.isEmpty()) mode = "login"
        viewModel.loadProfile()
    }

    if (account.isNotEmpty()) {
        LazyColumn(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            item { NoticeBar(viewModel.message, viewModel.error, viewModel::clearMessage) }
            item { BrandCard(branding) }
            item {
                SectionCard(I18n.t("Account")) {
                    InfoRow(I18n.t("Account"), account)
                    RoleRow(user)
                    if (user != null && user.isVip && user.vipExpiresAt > 0) {
                        InfoRow(I18n.t("Expires"), formatDate(user.vipExpiresAt))
                    }
                    InfoRow("Peer ID", viewModel.statusInfo.peerId.ifEmpty { "—" }, monospace = true)
                    InfoRow(I18n.t("Virtual IP"), viewModel.virtualIp.ifEmpty { "—" }, monospace = true)
                    Spacer(Modifier.height(12.dp))
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        OutlinedButton(
                            onClick = { viewModel.refreshProfile() },
                            enabled = !viewModel.busy,
                        ) { Text(I18n.t("Refresh profile")) }
                        OutlinedButton(
                            onClick = { confirmLogout = true },
                            enabled = !viewModel.busy,
                        ) { Text(I18n.t("Sign out")) }
                    }
                    Text(
                        text = I18n.t("Signing out clears this device's identity: the account is removed and a new anonymous Peer ID is requested; the old 9-digit ID becomes invalid. Signing in again assigns a new node ID."),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
            item { Spacer(Modifier.height(12.dp)) }
        }

        if (confirmLogout) {
            AlertDialog(
                onDismissRequest = { confirmLogout = false },
                title = { Text(I18n.t("Sign out?")) },
                text = {
                    Text(
                        I18n.t("Signing out restores the signed-out (unbound) state:\n· Local account info is cleared;\n· The device requests a new anonymous 9-digit ID and the old ID becomes invalid;\n· Mesh/tunneling/remote desktop briefly disconnect while the service restarts.")
                    )
                },
                confirmButton = {
                    TextButton(onClick = {
                        confirmLogout = false
                        viewModel.logout()
                    }) { Text(I18n.t("Sign out")) }
                },
                dismissButton = {
                    TextButton(onClick = { confirmLogout = false }) { Text(I18n.t("Cancel")) }
                },
            )
        }
        return
    }

    var accountField by remember { mutableStateOf("") }
    var passwordField by remember { mutableStateOf("") }
    var emailField by remember { mutableStateOf("") }
    var phoneField by remember { mutableStateOf("") }

    LazyColumn(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 14.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item { NoticeBar(viewModel.message, viewModel.error, viewModel::clearMessage) }
        item { BrandCard(branding) }
        item {
            SectionCard(if (mode == "login") I18n.t("Sign in to your account") else I18n.t("Create account")) {
                OutlinedTextField(
                    value = accountField,
                    onValueChange = { accountField = it },
                    label = { Text(I18n.t("Account")) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(8.dp))
                OutlinedTextField(
                    value = passwordField,
                    onValueChange = { passwordField = it },
                    label = { Text(I18n.t("Password")) },
                    singleLine = true,
                    visualTransformation = PasswordVisualTransformation(),
                    modifier = Modifier.fillMaxWidth(),
                )
                if (mode == "register") {
                    Spacer(Modifier.height(8.dp))
                    OutlinedTextField(
                        value = emailField,
                        onValueChange = { emailField = it },
                        label = { Text(I18n.t("Email (for password recovery)")) },
                        singleLine = true,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Email),
                        modifier = Modifier.fillMaxWidth(),
                    )
                    Spacer(Modifier.height(8.dp))
                    OutlinedTextField(
                        value = phoneField,
                        onValueChange = { phoneField = it },
                        label = { Text(I18n.t("Phone (optional)")) },
                        singleLine = true,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Phone),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
                Spacer(Modifier.height(12.dp))
                Button(
                    onClick = {
                        if (mode == "login") {
                            viewModel.login(accountField.trim(), passwordField) { }
                        } else {
                            viewModel.register(
                                accountField.trim(), passwordField,
                                emailField.trim(), phoneField.trim(),
                            ) { }
                        }
                    },
                    enabled = !viewModel.busy && accountField.isNotBlank() && passwordField.isNotEmpty(),
                    modifier = Modifier.fillMaxWidth(),
                ) { Text(if (mode == "login") I18n.t("Sign in") else I18n.t("Register and sign in")) }
                Spacer(Modifier.height(6.dp))
                Row(horizontalArrangement = Arrangement.Center, modifier = Modifier.fillMaxWidth()) {
                    TextButton(onClick = { mode = if (mode == "login") "register" else "login" }) {
                        Text(if (mode == "login") I18n.t("No account? Register") else I18n.t("Already have an account? Sign in"))
                    }
                }
                Text(
                    text = I18n.t("After signing in, the account token is written to config.ini as user_token and the backend service restarts automatically."),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        item {
            SectionCard(I18n.t("Notes")) {
                Text(
                    text = I18n.t("Mesh, remote desktop, and tunneling work without signing in (as an anonymous peer). Signing in binds nodes, publishing, and plan policies to your account."),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        item { Spacer(Modifier.height(12.dp)) }
    }
}

/** 品牌卡片：Logo + 名称 + 说明 + 联系方式（来自服务端 branding）。 */
@Composable
private fun BrandCard(branding: BrandingInfo?) {
    val name = branding?.name.orEmpty()
    val text = branding?.text.orEmpty()
    val email = branding?.email.orEmpty()
    val phone = branding?.phone.orEmpty()
    if (name.isEmpty() && text.isEmpty() && email.isEmpty() && phone.isEmpty() &&
        branding?.logoBase64.isNullOrEmpty()
    ) {
        return
    }
    val logo = remember(branding?.logoBase64) {
        branding?.logoBase64?.takeIf { it.isNotEmpty() }?.let { encoded ->
            runCatching {
                val bytes = Base64.decode(encoded, Base64.DEFAULT)
                BitmapFactory.decodeByteArray(bytes, 0, bytes.size)
            }.getOrNull()
        }
    }

    val context = LocalContext.current
    SectionCard(I18n.t("Branding")) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            if (logo != null) {
                Image(
                    bitmap = logo.asImageBitmap(),
                    contentDescription = I18n.t("Open website"),
                    modifier = Modifier
                        .size(56.dp)
                        .padding(end = 12.dp)
                        .clickable { UpdateManager.openWebsite(context) },
                )
            }
            Column(Modifier.weight(1f)) {
                if (name.isNotEmpty()) {
                    Text(
                        text = name,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
                if (text.isNotEmpty()) {
                    Text(
                        text = text,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
        if (email.isNotEmpty() || phone.isNotEmpty()) {
            Spacer(Modifier.height(8.dp))
            if (email.isNotEmpty()) InfoRow(I18n.t("Support email"), email)
            if (phone.isNotEmpty()) InfoRow(I18n.t("Support phone"), phone)
        }
        Spacer(Modifier.height(4.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            TextButton(onClick = { UpdateManager.openWebsite(context) }) {
                Text(I18n.t("Open website"))
            }
            TextButton(onClick = { UpdateManager.openDownloadPage(context) }) {
                Text(I18n.t("Download client"))
            }
        }
    }
}

/** 角色行：普通用户 / VIP 等级 + 剩余天数。 */
@Composable
private fun RoleRow(user: UserInfo?) {
    val role = user?.role.orEmpty()
    val label = when {
        user == null -> "—"
        user.isEnterprise -> I18n.t("Enterprise user")
        user.isVip && user.vipDaysLeft > 0 ->
            I18n.t("VIP Lv.{level} · {days} days left", "level" to user.vipLevel, "days" to user.vipDaysLeft)
        user.isVip -> I18n.t("VIP Lv.{level}", "level" to user.vipLevel)
        role.equals("Server", ignoreCase = true) -> I18n.t("Server node")
        else -> I18n.t("Regular user")
    }
    InfoRow(I18n.t("Role"), label)
}

private fun formatDate(seconds: Long): String {
    if (seconds <= 0) return "—"
    return runCatching {
        SimpleDateFormat("yyyy-MM-dd", Locale.getDefault()).format(Date(seconds * 1000))
    }.getOrDefault("—")
}
