package com.taromesh.client.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * config.ini 的移动端改写规则（纯文本处理，不依赖 Android 运行时）。
 *
 * 与 iOS ConfigBootstrap 必须一致：backend=fd、mtu=1280、CA 绝对路径。
 *
 * **[Rdp] enabled 必须保持原值**：它是"本机被控端"开关（Android 已被 cfg
 * 编译掉），却同时被 UI 当作"远程桌面控制端"入口的显示条件。首版把它强制
 * 写成 0，导致"控制别的设备"入口整块消失，这里用用例钉住。
 *
 * 特别注意第 3 个用例：首版实现 `split('\n')` 后逐行 append 却没把换行补回去，
 * 生成的一整行 config 让 INI 解析不到任何键（信令回落到 127.0.0.1、守护进程
 * 永远停在“正在启动”）。换行必须逐行保留。
 */
class AppFilesTest {

    private val sample = """
        [Service]
        signal=wss://198.18.18.5:8081/ws
        signal_ca_file=certs/dev-ca.crt
        user_token=

        [Wireguard]
        enabled=1
        backend=system
        mtu=1400

        [Rdp]
        enabled=1
        fps=12
    """.trimIndent()

    @Test
    fun rewritesMobileShape() {
        val text = AppFiles.rewriteForAndroid(sample, "/data/user/0/com.taromesh.client/files/certs/dev-ca.crt")
        assertTrue("backend 必须改成 fd", text.contains("backend=fd"))
        assertTrue("MTU 必须是 1280", text.contains("mtu=1280"))
        assertTrue(
            "CA 必须改成绝对路径",
            text.contains("signal_ca_file=/data/user/0/com.taromesh.client/files/certs/dev-ca.crt"),
        )
        // [Rdp] enabled 不能被改写：它是 UI「远程桌面」入口的显示条件。
        assertTrue("[Rdp] enabled 必须保持 1", text.contains("[Rdp]\nenabled=1"))
        assertTrue("[Wireguard] enabled 保持原值", text.contains("enabled=1"))
    }

    @Test
    fun preservesLineStructure() {
        val text = AppFiles.rewriteForAndroid(sample, "/abs/dev-ca.crt")
        assertEquals(
            "行数必须与原文一致（曾被压成一整行）",
            sample.count { it == '\n' },
            text.count { it == '\n' },
        )
        val lines = text.split('\n').map { it.trim() }
        assertTrue(lines.contains("backend=fd"))
        assertTrue(lines.contains("mtu=1280"))
        assertTrue("[Rdp] enabled 保持 1", lines.contains("enabled=1"))
        assertTrue(lines.contains("fps=12"))
        assertTrue(lines.contains("signal=wss://198.18.18.5:8081/ws"))
        assertTrue(lines.any { it.startsWith("signal_ca_file=") })
    }

    @Test
    fun rewriteIsStable() {
        val once = AppFiles.rewriteForAndroid(sample, "/abs/dev-ca.crt")
        val twice = AppFiles.rewriteForAndroid(once, "/abs/dev-ca.crt")
        assertEquals(once, twice)
    }

    @Test
    fun keepsUnknownLinesUntouched() {
        val text = AppFiles.rewriteForAndroid(sample, "/abs/dev-ca.crt")
        assertTrue(text.contains("fps=12"))
        assertTrue(text.contains("user_token="))
    }

    /** 历史安装（config 已存在且 [Rdp] enabled=0）要能被修回 1。 */
    @Test
    fun repairsLegacyRdpDisabled() {
        val legacy = sample.replace("[Rdp]\nenabled=1", "[Rdp]\nenabled=0")
        assertTrue("样例应表示历史配置", legacy.contains("[Rdp]\nenabled=0"))
        val fixed = AppFiles.rewriteRdpEnabled(legacy, "1")
        assertTrue("应修回 enabled=1", fixed.contains("[Rdp]\nenabled=1"))
        assertFalse("不应残留 enabled=0", fixed.contains("enabled=0"))
        // 其它段落/键不受影响。
        assertTrue(fixed.contains("[Wireguard]\nenabled=1"))
        assertTrue(fixed.contains("fps=12"))
        assertEquals("行数不变", legacy.count { it == '\n' }, fixed.count { it == '\n' })
        // 幂等。
        assertEquals(fixed, AppFiles.rewriteRdpEnabled(fixed, "1"))
    }

    @Test
    fun detectsLineEndingCorruption() {
        val corrupted = sample.replace("\n", "") + "x".repeat(600)
        assertTrue(AppFiles.isCorruptedConfig(corrupted))
        assertFalse("正常模板不能被误判", AppFiles.isCorruptedConfig(sample))
    }
}
