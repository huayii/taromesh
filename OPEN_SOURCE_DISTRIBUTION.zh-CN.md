[English](OPEN_SOURCE_DISTRIBUTION.md) | **简体中文**

---

# 开源发布物说明

这是 TaroMesh 的**开源发布树**，由 `scripts/export-open-source.ps1` 从开发工作区生成。

为保护内部基础设施与多节点部署能力，本发布物**有意不包含**：

- `crates/signal/`：多节点 / 分布式部署使用的 Signal 服务端；
- `docs/internal/`：内部调试、环境、E2E 报告与迁移记录；
- 内部 E2E / 调试 / 运维脚本；
- 私钥、服务端证书、Token、SQLite 数据库、构建产物与本地环境文件；
  公开的社区 Signal CA（`certs/dev-ca.crt`）会随发布物提供，供客户端校验 Signal 服务。

**独立部署（二级模式）不需要 Signal**：`web-server` 自带 `/ws` 控制通道，
客户端把 `[Service] control_server_url` 指向自建 `web-server` 即可。

如果你需要多节点 / 分布式信令，请联系维护者获取单独授权或部署方案。
