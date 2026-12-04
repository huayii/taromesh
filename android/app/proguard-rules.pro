# JNI 入口由 Rust 侧按类名/方法名导出，混淆会直接让 System.loadLibrary 后
# 找不到 Java_com_taromesh_client_core_NativeBridge_*。
-keep class com.taromesh.client.core.NativeBridge { *; }
