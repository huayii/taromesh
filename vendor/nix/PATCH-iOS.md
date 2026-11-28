iOS 修复说明
============

上游 nix 0.31.3 把以下三个符号挂在 apple_targets（macOS + iOS）下，
但 libc 的 aarch64-apple-ios 绑定不提供它们，导致 iOS target 编译失败：

- SockProtocol::KextControl = libc::SYSPROTO_CONTROL（sys/socket/mod.rs）
- sockopt_impl! UtunIfname（libc::SYSPROTO_CONTROL / libc::UTUN_OPT_IFNAME）
- sys_control::SysControlAddr（libc::sockaddr_ctl，feature ioctl）

本目录把这三处 cfg 从 apple_targets 收窄为 target_os = "macos"：
iOS 侧不用这些 API（我们的 iOS 数据面在 NE 里用 raw fd + gotatun 协议层）。

升级 nix 版本时先跑：
  cargo check -p client --lib --target aarch64-apple-ios
若上游已修复 iOS cfg，可删除本 vendor 目录与 [patch.crates-io] 里的 nix 条目。
