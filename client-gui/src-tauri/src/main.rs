// Windows 发布版不弹控制台窗口；其它平台保持默认。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    client_gui_lib::run()
}
