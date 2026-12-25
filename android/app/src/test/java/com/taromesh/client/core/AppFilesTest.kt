package com.taromesh.client.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.nio.file.Files
import java.util.Collections
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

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

    /**
     * 升级后旧 config 里的 signal= 是上一版包内写的旧信令地址（实测 iPad 上已
     * Connection refused）。迁移只改 signal=，用户态和其它段必须原样保留；
     * 迁移后再跑一次必须稳定（幂等）。
     */
    @Test
    fun migratesStaleServiceSignalOnly() {
        val existing = """
            [Service]
            signal=wss://signal.example.com:8081/ws
            control_server_url=https://self.example
            auto_update_url=https://update.example
            user_token=token-abc

            [Wireguard]
            backend=fd
            mtu=1280

            [Gui]
            node_id=a20024

            [Other]
            signal=keep-me
        """.trimIndent()
        val bundled = existing.replace("wss://signal.example.com:8081/ws", "wss://ws.taromesh.com/ws")
        val desired = AppFiles.iniValue(bundled, "service", "signal")
        assertEquals("wss://ws.taromesh.com/ws", desired)
        val migrated = AppFiles.rewriteServiceSignal(existing, desired!!)
        assertEquals(
            "只应替换 [Service] 的 signal= 一行",
            existing.replace("signal=wss://signal.example.com:8081/ws", "signal=wss://ws.taromesh.com/ws"),
            migrated,
        )
        assertTrue(migrated.indexOf("signal=wss://ws.taromesh.com/ws") < migrated.indexOf("[Wireguard]"))
        assertEquals("再迁移应幂等", migrated, AppFiles.rewriteServiceSignal(migrated, desired))
        assertEquals(desired, AppFiles.iniValue(migrated, "service", "signal"))
    }

    @Test
    fun missingServiceSignalIsInsertedAfterSectionHeader() {
        val existing = "[Service]\nuser_token=token-abc\n\n[Gui]\nnode_id=a20024\n"
        val migrated = AppFiles.rewriteServiceSignal(existing, "wss://ws.taromesh.com/ws")
        assertEquals(
            "[Service]\nsignal=wss://ws.taromesh.com/ws\nuser_token=token-abc\n\n[Gui]\nnode_id=a20024\n",
            migrated,
        )
    }

    @Test
    fun commentedSignalDoesNotCountAsValue() {
        val text = "[Service]\n# signal=wss://old.example/ws\nuser_token=x\n"
        assertEquals(null, AppFiles.iniValue(text, "service", "signal"))
        val migrated = AppFiles.rewriteServiceSignal(text, "wss://ws.taromesh.com/ws")
        assertTrue(migrated.contains("# signal=wss://old.example/ws"))
        assertTrue(migrated.contains("\nsignal=wss://ws.taromesh.com/ws\n"))
        assertEquals("wss://ws.taromesh.com/ws", AppFiles.iniValue(migrated, "service", "signal"))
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

    /**
     * 回归：UI 进程与 :taromesh_vpn 进程会并发刷新 CA。
     * 刷新期间读到的文件必须是完整的旧内容或新内容，绝不能出现 0 字节/半截。
     */
    @Test
    fun concurrentCaRefreshNeverExposesEmptyOrPartialFile() {
        val dir = Files.createTempDirectory("taromesh-ca").toFile()
        try {
            val ca = File(dir, "dev-ca.crt")
            val old = ByteArray(1216) { 1 }
            val new = ByteArray(1216) { 2 }
            AppFiles.syncCaBytes(ca, old)
            AppFiles.syncCaBytes(ca, ByteArray(0))
            assertTrue("空证书不能覆盖已有 CA", ca.readBytes().contentEquals(old))

            val start = CountDownLatch(1)
            val stop = AtomicBoolean(false)
            val bad = Collections.synchronizedList(ArrayList<String>())
            val reader = Thread {
                start.await()
                while (!stop.get()) {
                    val bytes = try {
                        ca.readBytes()
                    } catch (error: Exception) {
                        bad.add(error.message ?: error.javaClass.simpleName)
                        continue
                    }
                    if (!bytes.contentEquals(old) && !bytes.contentEquals(new)) {
                        bad.add("size=${bytes.size}")
                    }
                }
            }.apply { start() }
            val pool = Executors.newFixedThreadPool(4)
            repeat(4) { worker ->
                pool.submit {
                    start.await()
                    repeat(200) { i ->
                        AppFiles.syncCaBytes(ca, if ((i + worker) % 2 == 0) old else new)
                    }
                }
            }
            start.countDown()
            pool.shutdown()
            assertTrue("并发刷新超时", pool.awaitTermination(30, TimeUnit.SECONDS))
            stop.set(true)
            reader.join(5_000)

            assertTrue("刷新过程中出现空/半截证书: $bad", bad.isEmpty())
            val finalBytes = ca.readBytes()
            assertTrue("最终 CA 不完整", finalBytes.contentEquals(old) || finalBytes.contentEquals(new))
            assertEquals("不应残留临时文件", 1, dir.listFiles()?.size ?: -1)
        } finally {
            dir.deleteRecursively()
        }
    }
}
