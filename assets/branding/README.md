# TaroMesh 品牌资源

`taromesh-icon.svg` 是主标矢量真源（取自仓库根目录的 `taromesh_icon_design.html`），
`taromesh-icon-small.svg` 是 16–48px 用的精简母版（加粗描边、去掉内部细连线）。

**不要手工修改任何平台的图标二进制。** 全部由脚本生成：

```powershell
pwsh -File scripts/gen-icons.ps1           # Windows 开发机
pwsh -File scripts/gen-icons.ps1 -Check    # 只校验（CI）
```

```bash
bash scripts/gen-icons.sh                  # Linux / macOS 构建机
bash scripts/gen-icons.sh --check
```

生成逻辑集中在 `scripts/gen-icons.py`（Pillow），两个入口脚本只负责用
`tauri icon` 把 SVG 栅格化成母版、调用生成器、写清单并校验。

生成物是源码的一部分，需要一起提交；各平台构建机直接消费它们，
**不在构建机上重新生成**（避免不同 Pillow 版本导致图标漂移）。

完整的输出清单、各平台规格要求与托盘图标状态机的说明见
[`docs/icons.md`](../../docs/icons.md)。
