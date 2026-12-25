# TaroMesh 品牌资源

`taromesh-icon.svg` 是大尺寸主标矢量真源（64px 及以上，保留 softShadow 与中心氛围光）；
`taromesh-icon-small.svg` 是 16–48px 小尺寸母版（外环加粗到 120、内核 r30 / 中心内核 r48、去掉三节点切口，保留 softShadow 与氛围光）；
`taromesh-icon-bg.svg` 是黑白商标大图，`taromesh-icon-bg-small.svg` 是 16–48px 黑白商标小尺寸母版（与彩色小图共用同一路径、节点坐标与几何，仅替换颜色、去掉滤镜）。

**不要手工修改任何平台的图标二进制。** 全部由脚本生成：

```powershell
pwsh -File scripts/gen-icons.ps1           # Windows 开发机
pwsh -File scripts/gen-icons.ps1 -Check    # 只校验（CI）
```

```bash
bash scripts/gen-icons.sh                  # Linux / macOS 构建机
bash scripts/gen-icons.sh --check
```

生成逻辑集中在 `scripts/gen-icons.py`：按目标像素尺寸用 `tauri icon` 栅格化 SVG 母版，
再由 Pillow 合成、打包与校验；两个入口脚本只负责探测带 Pillow 的 Python 并调用生成/校验。

生成物是源码的一部分，需要一起提交；各平台构建机直接消费它们，
**不在构建机上重新生成**（避免不同 Pillow 版本导致图标漂移）。

完整的输出清单、各平台规格要求与托盘图标状态机的说明见
[`docs/icons.md`](../../docs/icons.md)。