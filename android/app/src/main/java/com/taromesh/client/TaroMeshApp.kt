package com.taromesh.client

import android.app.Application
import com.taromesh.client.core.AppFiles

/**
 * App 进程入口：首次启动把 assets 里的 config.ini / CA 复制到私有目录并
 * 改写成 Android 形态（fd 后端、MTU 1280、不做被控端）。
 *
 * 幂等：已存在的配置归用户所有，不会被覆盖。
 */
class TaroMeshApp : Application() {
    override fun onCreate() {
        super.onCreate()
        AppFiles.bootstrap(this)
    }
}
