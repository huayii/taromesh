//! Network Extension（macOS System Extension / iOS Packet Tunnel）管理命令。

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct NeStatus {
    pub platform: &'static str,
    pub state: String,
    pub detail: String,
}

fn platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "ios") {
        "ios"
    } else {
        "other"
    }
}

#[cfg(target_os = "macos")]
fn state_name(raw: i32) -> &'static str {
    match raw {
        0 => "invalid",
        1 => "disconnected",
        2 => "connecting",
        3 => "connected",
        4 => "connecting", // reasserting
        5 => "disconnecting",
        _ => "not_configured",
    }
}

/// 拉起/重启 NE 隧道。`provider_config` 为 App Group 里的 config.ini 路径；
#[tauri::command]
pub async fn ne_start(
    bundle_id: String,
    provider_config: Option<String>,
) -> Result<NeStatus, String> {
    #[cfg(target_os = "macos")]
    {
        let _ = bundle_id;
        let path = match provider_config.map(|value| value.trim().to_owned()) {
            Some(value) if !value.is_empty() => std::path::PathBuf::from(value),
            _ => crate::ne_config_path().ok_or_else(|| "找不到 NE 配置文件".to_owned())?,
        };
        tauri::async_runtime::spawn_blocking(move || crate::ne_bridge::start_tunnel(&path, 20_000))
            .await
            .map_err(|error| format!("NE 启动任务异常: {error}"))??;
        Ok(NeStatus {
            platform: platform(),
            state: state_name(crate::ne_bridge::status(2_000)).to_owned(),
            detail: "已请求启动 NE 隧道".to_owned(),
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (bundle_id, provider_config);
        Err("当前平台不支持 Network Extension 管理".to_owned())
    }
}

#[tauri::command]
pub async fn ne_stop(bundle_id: String) -> Result<NeStatus, String> {
    #[cfg(target_os = "macos")]
    {
        let _ = bundle_id;
        tauri::async_runtime::spawn_blocking(|| crate::ne_bridge::stop_tunnel(10_000))
            .await
            .map_err(|error| format!("NE 停止任务异常: {error}"))??;
        Ok(NeStatus {
            platform: platform(),
            state: "disconnecting".to_owned(),
            detail: "已请求停止 NE 隧道".to_owned(),
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = bundle_id;
        Err("当前平台不支持 Network Extension 管理".to_owned())
    }
}

#[tauri::command]
pub async fn ne_status(bundle_id: String) -> Result<NeStatus, String> {
    #[cfg(target_os = "macos")]
    {
        let _ = bundle_id;
        let raw = crate::ne_bridge::status(2_000);
        Ok(NeStatus {
            platform: platform(),
            state: state_name(raw).to_owned(),
            detail: if raw < 0 {
                "NE 尚未配置".to_owned()
            } else {
                String::new()
            },
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = bundle_id;
        Ok(NeStatus {
            platform: platform(),
            state: "unsupported".to_owned(),
            detail: "当前平台不支持 Network Extension 管理".to_owned(),
        })
    }
}

/// 应用内卸载：停止隧道 → 停用 System Extension → 删除 VPN 配置。
#[tauri::command]
pub async fn ne_deactivate() -> Result<String, String> {
    #[cfg(target_os = "macos")]
    {
        tauri::async_runtime::spawn_blocking(crate::ne_bridge::shutdown)
            .await
            .map_err(|error| format!("NE 卸载任务异常: {error}"))?;
        Ok("已停止并移除 NE 隧道".to_owned())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err("当前平台不支持 Network Extension 管理".to_owned())
    }
}
