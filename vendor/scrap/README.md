# scrap (vendored)

This is the MIT-licensed `scrap` screen-capture crate (upstream
<https://github.com/quadrupleslap/scrap>, used by RustDesk as the foundation of
its `libs/scrap` capture backend).

TaroMesh vendors it so the `_rdp` host can capture the primary display on
Windows (DXGI), macOS (Quartz) and X11 without pulling in RustDesk's full
`hbb_common`/libyuv/libvpx/aom/vcpkg dependency tree.

Local changes are intentionally limited to packaging:

- `build.rs` emits `cargo:rustc-check-cfg` for the `dxgi`/`quartz`/`x11`
  cfg aliases;
- `winapi 0.2` is a Windows-only dependency and `block` is macOS-only, so the
  other targets do not compile unused platform crates;
- the crate keeps its original Rust 2015 edition and is isolated from the
  workspace lint policy via `#![allow(warnings)]`.

No capture algorithm or platform API behavior was rewritten.
