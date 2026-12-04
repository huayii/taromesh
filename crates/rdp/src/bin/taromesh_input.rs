//! `taromesh-input`：macOS 键鼠注入助手。

#[cfg(target_os = "macos")]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(index) = args.iter().position(|arg| arg == "--socket") else {
        eprintln!("用法：taromesh-input --socket <path>");
        std::process::exit(2);
    };
    let Some(socket) = args.get(index + 1) else {
        eprintln!("缺少 socket 路径");
        std::process::exit(2);
    };
    if let Err(error) = rdp::input::run_helper(socket) {
        eprintln!("taromesh-input: {error}");
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("taromesh-input 只用于 macOS（被控端键鼠注入助手）");
    std::process::exit(1);
}
