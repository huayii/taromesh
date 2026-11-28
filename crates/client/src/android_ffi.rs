//! Android 的 JNI 入口（cdylib，`System.loadLibrary("client")`）。
#![cfg(target_os = "android")]

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;

use jni::objects::{JClass, JString};
use jni::sys::{jint, jstring};
use jni::JNIEnv;

/// 守护进程是否已经拉起（防止重复 start 导致两个 daemon 抢同一个 IPC socket）。
static STARTED: AtomicBool = AtomicBool::new(false);

/// 把一行诊断写入日志文件（Android 的 stderr 不进 logcat，panic 只能落盘）。
fn append_log(text: &str) {
    if let Ok(path) = std::env::var("TAROMESH_LOG_FILE") {
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(file, "{text}");
        }
    }
}

/// 安装 panic hook：panic 信息同时写 stderr 与 TAROMESH_LOG_FILE。
fn install_panic_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            let message = format!("PANIC: {info}");
            append_log(&message);
            eprintln!("{message}");
        }));
    });
}

/// 启动客户端核心。返回 0 表示线程已拉起；fd 非法返回 -1；重复启动返回 0。
#[no_mangle]
pub extern "system" fn Java_com_taromesh_client_core_NativeBridge_start<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    fd: jint,
    mtu: jint,
    config_path: JString<'local>,
) -> jint {
    if fd < 0 {
        return -1;
    }
    if STARTED.swap(true, Ordering::SeqCst) {
        append_log("taromesh-android: 守护进程已在运行，忽略重复 start");
        return 0;
    }

    install_panic_hook();

    let path = match env.get_string(&config_path) {
        Ok(value) => value.to_string_lossy().into_owned(),
        Err(error) => {
            append_log(&format!("taromesh-android: 读取 config 路径失败: {error}"));
            STARTED.store(false, Ordering::SeqCst);
            return -1;
        }
    };

    let mtu = mtu.clamp(1200, 9000) as u16;
    append_log(&format!(
        "taromesh-android: 启动核心 fd={fd} mtu={mtu} config={path}"
    ));

    // fd 后端读取这些环境变量（wireguard::runtime / fd_tun）。
    std::env::set_var("TAROMESH_WIREGUARD_FD", fd.to_string());
    std::env::set_var("TAROMESH_WIREGUARD_MTU", mtu.to_string());
    std::env::set_var("TAROMESH_WIREGUARD_BACKEND", "fd");

    // 运行目录 = config.ini 所在目录（App 私有 files 目录）。
    let home = std::path::Path::new(&path)
        .parent()
        .map(|dir| dir.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("/data/local/tmp"));
    std::env::set_var("TAROMESH_HOME", &home);
    std::env::set_var("TAROMESH_IPC_SOCKET", home.join("taromesh-ipc.sock"));
    std::env::set_var("TAROMESH_LOG_FILE", home.join("taromesh-android.log"));

    let mut args: Vec<String> = Vec::new();
    if !path.trim().is_empty() {
        args.push("--config".to_owned());
        args.push(path);
    }

    if std::thread::Builder::new()
        .name("taromesh-android".to_owned())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let message = format!("taromesh-android: 创建 Tokio 运行时失败: {error}");
                    eprintln!("{message}");
                    append_log(&message);
                    STARTED.store(false, Ordering::SeqCst);
                    return;
                }
            };
            append_log("taromesh-android: 守护进程线程启动");
            match runtime.block_on(crate::daemon::run_daemon(false, &args)) {
                Ok(()) => append_log("taromesh-android: 守护进程正常退出"),
                Err(error) => {
                    let message = format!("taromesh-android: 守护进程退出: {error:#}");
                    eprintln!("{message}");
                    append_log(&message);
                }
            }
            STARTED.store(false, Ordering::SeqCst);
        })
        .is_err()
    {
        STARTED.store(false, Ordering::SeqCst);
        return -2;
    }
    0
}

/// 设置守护进程的界面语言（`zh` / `en`）。
#[no_mangle]
pub extern "system" fn Java_com_taromesh_client_core_NativeBridge_setLanguage<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    tag: JString<'local>,
) {
    if let Ok(tag) = env.get_string(&tag) {
        if let Some(lang) = common::i18n::Lang::from_tag(&tag.to_string_lossy()) {
            common::i18n::set_lang(lang);
        }
    }
}

/// 请求停止（优雅路径：事件循环收到后退出主流程）。
#[no_mangle]
pub extern "system" fn Java_com_taromesh_client_core_NativeBridge_stop<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    crate::daemon::mark_restart_requested();
}

/// 诊断：守护进程线程是否已拉起。
#[no_mangle]
pub extern "system" fn Java_com_taromesh_client_core_NativeBridge_isStarted<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jint {
    i32::from(STARTED.load(Ordering::SeqCst))
}

/// 解析自动更新基地址：返回 JSON
#[no_mangle]
pub extern "system" fn Java_com_taromesh_client_core_NativeBridge_updateBaseUrl<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    config_path: JString<'local>,
) -> jstring {
    let path = env
        .get_string(&config_path)
        .map(|value| value.to_string_lossy().into_owned())
        .ok();
    let info = crate::update::resolve_update_info(path.as_deref().map(std::path::Path::new));
    let json = serde_json::to_string(&info).unwrap_or_else(|_| "{}".to_owned());
    env.new_string(json)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// 校验文件 SHA-256（返回 1=一致 / 0=不一致 / -1=读取失败）。
#[no_mangle]
pub extern "system" fn Java_com_taromesh_client_core_NativeBridge_updateVerifySha256<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    path: JString<'local>,
    sha256: JString<'local>,
) -> jint {
    let path = match env.get_string(&path) {
        Ok(v) => v.to_string_lossy().into_owned(),
        Err(_) => return -1,
    };
    let sha = match env.get_string(&sha256) {
        Ok(v) => v.to_string_lossy().into_owned(),
        Err(_) => return -1,
    };
    match crate::update::verify_sha256_file(std::path::Path::new(&path), sha.trim()) {
        Ok(true) => 1,
        Ok(false) => 0,
        Err(_) => -1,
    }
}
