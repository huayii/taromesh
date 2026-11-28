fn main() {
    println!("cargo:rustc-check-cfg=cfg(dxgi,quartz,x11)");
    if cfg!(windows) {
        println!("cargo:rustc-cfg=dxgi");
    } else if cfg!(target_os = "macos") {
        println!("cargo:rustc-cfg=quartz");
    } else if cfg!(unix) {
        println!("cargo:rustc-cfg=x11");
    }
}
