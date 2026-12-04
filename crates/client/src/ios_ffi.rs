//! Network Extension（iOS / macOS System Extension）的 FFI 入口（staticlib）。
#![cfg(any(target_os = "ios", target_os = "macos"))]

use std::ffi::c_char;
use std::io::Write;
use std::sync::Once;

/// 把一行诊断写入 NE 日志文件（appex 的 stderr 不进统一日志，panic 只能落盘）。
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

/// 设置守护进程的界面语言（`zh` / `en`）。宿主（App / NE）在启动前调用，
#[no_mangle]
pub extern "C" fn taromesh_ios_set_language(tag: *const c_char) {
    if tag.is_null() {
        return;
    }
    if let Ok(tag) = unsafe { std::ffi::CStr::from_ptr(tag) }.to_str() {
        if let Some(lang) = common::i18n::Lang::from_tag(tag) {
            common::i18n::set_lang(lang);
        }
    }
}

/// 启动客户端核心。返回 0 表示线程已拉起；fd 非法返回 -1。
#[no_mangle]
pub extern "C" fn taromesh_ios_start(fd: i32, mtu: u16, config_path: *const c_char) -> i32 {
    if fd < 0 {
        return -1;
    }
    install_panic_hook();
    append_log(&format!(
        "taromesh-ios: 启动核心 fd={fd} mtu={mtu} config={}",
        if config_path.is_null() {
            "(null)"
        } else {
            unsafe { std::ffi::CStr::from_ptr(config_path) }
                .to_str()
                .unwrap_or("(invalid)")
        }
    ));
    // edition 2021：set_var 是安全操作。这些值被 fd 后端读取
    std::env::set_var("TAROMESH_WIREGUARD_FD", fd.to_string());
    std::env::set_var("TAROMESH_WIREGUARD_MTU", mtu.max(1200).to_string());
    std::env::set_var("TAROMESH_WIREGUARD_BACKEND", "fd");

    let mut args: Vec<String> = Vec::new();
    if !config_path.is_null() {
        if let Ok(path) = unsafe { std::ffi::CStr::from_ptr(config_path) }.to_str() {
            let path = path.trim();
            if !path.is_empty() {
                args.push("--config".to_owned());
                args.push(path.to_owned());
            }
        }
    }

    if std::thread::Builder::new()
        .name("taromesh-ios".to_owned())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let message = format!("taromesh-ios: 创建 Tokio 运行时失败: {error}");
                    eprintln!("{message}");
                    append_log(&message);
                    return;
                }
            };
            append_log("taromesh-ios: 守护进程线程启动");
            match runtime.block_on(crate::daemon::run_daemon(false, &args)) {
                Ok(()) => append_log("taromesh-ios: 守护进程正常退出"),
                Err(error) => {
                    let message = format!("taromesh-ios: 守护进程退出: {error:#}");
                    eprintln!("{message}");
                    append_log(&message);
                }
            }
        })
        .is_err()
    {
        return -2;
    }
    0
}

/// 请求停止（优雅路径：事件循环收到后退出主流程）。
#[no_mangle]
pub extern "C" fn taromesh_ios_stop() {
    crate::daemon::mark_restart_requested();
}

/// macOS System Extension 使用的别名（同一实现；iOS 保留旧名兼容）。
#[no_mangle]
pub extern "C" fn taromesh_ne_start(fd: i32, mtu: u16, config_path: *const c_char) -> i32 {
    taromesh_ios_start(fd, mtu, config_path)
}

#[no_mangle]
pub extern "C" fn taromesh_ne_stop() {
    taromesh_ios_stop();
}

/// 解析自动更新基地址，返回 JSON 字符串
#[no_mangle]
pub extern "C" fn taromesh_ios_update_base_url(config_path: *const c_char) -> *mut c_char {
    let path = if config_path.is_null() {
        None
    } else {
        unsafe { std::ffi::CStr::from_ptr(config_path) }
            .to_str()
            .ok()
            .map(str::trim)
            .filter(|p| !p.is_empty())
    };
    let info = crate::update::resolve_update_info(path.map(std::path::Path::new));
    let json = serde_json::to_string(&info).unwrap_or_else(|_| "{}".to_owned());
    std::ffi::CString::new(json)
        .map(|c| c.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// 释放 [`taromesh_ios_update_base_url`] 返回的字符串。
#[no_mangle]
pub extern "C" fn taromesh_ios_string_free(ptr: *mut c_char) {
    if !ptr.is_null() {
        unsafe { drop(std::ffi::CString::from_raw(ptr)) };
    }
}
