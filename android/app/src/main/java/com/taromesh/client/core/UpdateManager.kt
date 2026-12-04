package com.taromesh.client.core

import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.core.content.FileProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import okhttp3.Request
import org.json.JSONObject
import java.io.File

/** 一次更新检查的结果。 */
data class UpdateInfo(
    val available: Boolean,
    val latestVersion: String?,
    val notes: String?,
    val url: String?,
    val sha256: String?,
    val mandatory: Boolean,
    val message: String? = null,
)

/**
 * Android 侧自动更新：查询 → 下载 APK → 校验 SHA-256 → 侧载安装。
 *
 * 与桌面端**同源**：更新基地址由 Rust 解析（[NativeBridge.updateBaseUrl]，
 * 规则 = `TAROMESH_AUTO_UPDATE` > `auto_update_url` > control_server_url
 * 推导 > signal 推导），SHA-256
 * 校验也走 Rust（[NativeBridge.updateVerifySha256]），避免两端规则漂移。
 *
 * iOS 无法在 App Store 之外自更新，故 Android 走「侧载 APK」，iOS 只跳转商店。
 */
object UpdateManager {
    private val client = OkHttpClient()

    /** 查询更新（IO 线程）。失败不抛异常，返回 `message` 说明原因。 */
    suspend fun check(context: Context): UpdateInfo = withContext(Dispatchers.IO) {
        val base = baseUrl(context)
            ?: return@withContext UpdateInfo(
                available = false,
                latestVersion = null,
                notes = null,
                url = null,
                sha256 = null,
                mandatory = false,
                message = I18n.t("No update source configured"),
            )
        val endpoint = buildString {
            append(base.trimEnd('/'))
            append("/api/v1/update/check?platform=android&arch=")
            append(abi())
            append("&channel=stable&current_version=")
            append(versionName(context))
        }
        try {
            val request = Request.Builder().url(endpoint).get().build()
            client.newCall(request).execute().use { response ->
                if (!response.isSuccessful) {
                    return@withContext UpdateInfo(
                        false, null, null, null, null, false,
                        I18n.t("Update check failed: HTTP {code}", "code" to response.code),
                    )
                }
                val body = response.body?.string().orEmpty()
                val json = JSONObject(body)
                val available = json.optBoolean("update_available", false)
                if (!available) {
                    return@withContext UpdateInfo(false, null, null, null, null, false, I18n.t("You're up to date"))
                }
                val rawUrl = json.optString("url", "")
                val url = if (rawUrl.startsWith("http://") || rawUrl.startsWith("https://")) {
                    rawUrl
                } else {
                    base.trimEnd('/') + if (rawUrl.startsWith("/")) rawUrl else "/$rawUrl"
                }
                UpdateInfo(
                    available = true,
                    latestVersion = json.optString("latest_version").ifBlank { null },
                    notes = json.optString("notes").ifBlank { null },
                    url = url,
                    sha256 = json.optString("sha256").ifBlank { null },
                    mandatory = false,
                )
            }
        } catch (error: Exception) {
            UpdateInfo(
                false, null, null, null, null, false,
                I18n.t("Update check error: {error}", "error" to error.message),
            )
        }
    }

    /** 下载并校验后拉起系统安装器（侧载）。抛异常表示失败。 */
    suspend fun downloadAndInstall(context: Context, info: UpdateInfo) = withContext(Dispatchers.IO) {
        val url = info.url ?: throw IllegalStateException(I18n.t("Update URL is empty"))
        val sha = info.sha256 ?: throw IllegalStateException(I18n.t("Missing sha256"))
        val target = File(context.cacheDir, "taromesh-update.apk")
        if (target.exists()) target.delete()

        val request = Request.Builder().url(url).get().build()
        client.newCall(request).execute().use { response ->
            if (!response.isSuccessful) {
                throw IllegalStateException(
                    I18n.t("Download failed: HTTP {code}", "code" to response.code)
                )
            }
            val body = response.body ?: throw IllegalStateException(I18n.t("Empty download response"))
            body.byteStream().use { input ->
                target.outputStream().use { output -> input.copyTo(output) }
            }
        }

        val verified = NativeBridge.updateVerifySha256(target.absolutePath, sha)
        if (verified != 1) {
            target.delete()
            throw IllegalStateException(I18n.t("SHA-256 verification failed; installation aborted"))
        }
        install(context, target)
    }

    private fun install(context: Context, apk: File) {
        val uri = FileProvider.getUriForFile(
            context,
            "${context.packageName}.fileprovider",
            apk,
        )
        val intent = Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(uri, "application/vnd.android.package-archive")
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        context.startActivity(intent)
    }

    /** 解析出的更新基地址（null = 未配置/回环禁用）。 */
    private fun baseUrl(context: Context): String? {
        val json = NativeBridge.updateBaseUrl(AppFiles.configFile(context).absolutePath)
        return try {
            val obj = JSONObject(json)
            if (obj.isNull("update_base_url")) {
                null
            } else {
                obj.optString("update_base_url").ifBlank { null }
            }
        } catch (_: Exception) {
            null
        }
    }

    private fun versionName(context: Context): String = try {
        context.packageManager.getPackageInfo(context.packageName, 0).versionName ?: "0.0.0"
    } catch (_: Exception) {
        "0.0.0"
    }

    /** 服务端 `arch` 与桌面端约定一致：aarch64 / x86_64 / arm / x86。 */
    private fun abi(): String {
        val abi = if (Build.SUPPORTED_ABIS.isNotEmpty()) Build.SUPPORTED_ABIS[0] else Build.CPU_ABI
        return when (abi) {
            "arm64-v8a" -> "aarch64"
            "armeabi-v7a", "armeabi" -> "arm"
            "x86_64" -> "x86_64"
            "x86" -> "x86"
            else -> abi
        }
    }
}
