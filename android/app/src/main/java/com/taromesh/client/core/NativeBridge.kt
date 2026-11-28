package com.taromesh.client.core

/**
 * Rust 核心（libclient.so）的 JNI 入口。
 *
 * 只在 `:taromesh_vpn` 进程里加载与调用：fd 是 VpnService.establish() 拿到的
 * TUN 文件描述符，生命周期（含关闭）由 Rust 侧接管，Kotlin 不能再 close。
 */
object NativeBridge {
    init {
        System.loadLibrary("client")
    }

    /**
     * 启动守护进程。返回 0 = 已拉起；-1 = fd/config 非法；-2 = 线程创建失败。
     * 重复调用是幂等的（已运行直接返回 0）。
     */
    @JvmStatic
    external fun start(fd: Int, mtu: Int, configPath: String): Int

    /**
     * 设置守护进程的界面语言（`zh` / `en`），启动前按系统语言调用。
     * 让 IPC/启动错误文案与界面语言保持一致。
     */
    @JvmStatic
    external fun setLanguage(tag: String)

    /** 请求守护进程优雅退出（fd 由 Rust 关闭，接口随之下线）。 */
    @JvmStatic
    external fun stop()

    /** 守护进程线程是否仍在运行（1 = 是）。 */
    @JvmStatic
    external fun isStarted(): Int

    /**
     * 解析自动更新基地址（与守护进程同一套规则）。
     *
     * 返回 JSON：`{"update_base_url": "…"|null, "disabled_reason": "loopback"|
     * "not_configured"|null}`。Kotlin 侧据此发起网络请求，真正做到与桌面端
     * 同源（`TAROMESH_AUTO_UPDATE` > `auto_update_url` > control_server_url
     * 推导 > signal 推导）。
     */
    @JvmStatic
    external fun updateBaseUrl(configPath: String): String

    /** 校验文件 SHA-256（1=一致 / 0=不一致 / -1=读取失败）。 */
    @JvmStatic
    external fun updateVerifySha256(path: String, sha256: String): Int
}
