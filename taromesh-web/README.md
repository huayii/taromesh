# taromesh-web

TaroMesh 的面向终端用户的宣传官网 + 账号自助后台（独立域名，可部署到 Vercel 或任意 PaaS）。

- 技术栈：Next.js（App Router）+ React + Tailwind CSS，服务端渲染/静态页面，CDN 友好。
- 无独立数据库：订单、VIP、绑定等状态全部落在 web-server 的 SQLite；网站本身无状态。
- 主题：默认蓝白浅色，右上角可切换深色；选择写入 Cookie `taromesh_theme`，服务端渲染时直接带上 `dark` 类，无首屏闪烁。
- 定位：远程访问工具（自有设备互联 + 远程桌面 + 文件传输），避免使用 VPN / 代理 / 跨境等表述。
- 独立部署（二级模式）：`web-server` + 服务端节点（HTTP / TURN）+ 客户端即可；客户端把 `[Service] control_server_url` 指向自建 `web-server`（其自带 `/ws` 控制通道），**不需要单独部署 Signal**。Signal 仅社区版分布式部署使用。

## 文档中心（/docs）

- 路由：`/docs`（索引）与 `/docs/[slug]`（mesh / remote-desktop / publish / account / clients / server / web-server），中英文由 `src/lib/i18n.ts` 的 `docs` 文案与 `src/lib/docs/content.{zh,en}.ts` 驱动；`/docs/[slug]` 通过 `generateStaticParams` 预渲染，section id 中英文保持一致。
- 截图放在 `public/docs/`：
  - `login-{zh,en}.png` / `register-{zh,en}.png`：本地 `next start` 后由 headless Chrome 截取的真实页面（1440×900）。
  - `mesh-android.png` / `remote-desktop-android.png`：复制自仓库 `artifacts/android/` 的 Android 模拟器实机截图。
  - `publish-{zh,en}.png` / `remote-desktop-session-{zh,en}.png`：按桌面客户端真实布局与品牌程序化绘制的界面示意图（HTML + headless Chrome 渲染），文档图注已注明。
- 下载清单集中在 `src/lib/site-config.ts`：`RELEASE_VERSION`（当前 0.2.2）、`PLATFORMS`（客户端）与 `SERVER_PRODUCTS`（Linux 服务端，amd64/arm64）；链接跟随 GitHub 最新 Release 的制品名（`/releases/latest/download/<asset>`）。
- 下载来源：Vercel 部署（海外）固定走 GitHub Release；EdgeOne Pages 部署（国内）对已在 web-server 登记为当前版本 `local` 的自动更新制品优先走 `https://dl.taromesh.com/api/v1/update/download/...`，未登记的安装包仍回退 GitHub。`TAROMESH_DOWNLOAD_SOURCE=local|github` 可显式覆盖。
- 首页「下载客户端」按钮按浏览器平台/架构推荐下载并跳转到 `/download?platform=<key>&arch=<arch>`，下载页会展示推荐链接并高亮对应平台卡片。

## 目录

```
src/app/(site)/      营销页：首页 / 功能 / 下载 / 软件授权 / 独立部署 / 技术支持 / 登录 / 注册 / 文档中心（/docs）
src/app/(dash)/      控制台：我的节点 / 升级账单 / 品牌定制 / 网络设置 / 审计
src/app/api/         服务端代理：auth / account / billing（浏览器只与本域同源交互）
src/lib/             api(web-server 客户端) / session(cookie) / payment(ZPay) / types
```

## 本地运行

```bash
pnpm install
cp .env.example .env.local   # 填好后端地址与密钥
pnpm dev                     # http://localhost:3000
pnpm build                   # 生产构建（含 tsc 类型检查）
```

## 环境变量

| 变量 | 说明 |
|---|---|
| `TAROMESH_API_BASE_URL` | web-server 基址，不含 `/api/v1`，如 `https://api.example.com` |
| `TAROMESH_SIGNAL_BASE_URL` | signal 公共只读缓存基址（可选；独立部署不需要） |
| `TAROMESH_GITHUB_REPO` | 下载链接用的 GitHub 仓库 `org/repo`（占位 `taromesh/taromesh`） |
| `ZPAY_GATEWAY` | 聚合支付网关（默认 `https://zpayz.cn`） |
| `PAYMENT_APP_ID` / `PAYMENT_APP_SECRET` | 聚合支付商户号 / 密钥 |
| `PAYMENT_NOTIFY_URL` | 支付异步回调，指向本站 `/api/billing/notify` |
| `BILLING_INTERNAL_SECRET` | 与 web-server 的 `TAROMESH_BILLING_SECRET` **必须一致** |
| `PRICE_VIP_YEAR` / `PRICE_DEPLOY_ONCE` | 定价（单位：分） |

> 生产务必给 web-server 设置稳定的 `WEB_JWT_SECRET`，否则会话票据在服务重启后失效。

## 后端接口约定（web-server）

认证与写操作直连 web-server；匿名只读可选走 signal 的短缓存接口（Signal 只是可选的公共只读缓存，独立部署不需要）。

新增（本仓库）：

- `GET  /api/v1/account/peers?page=&page_size=`（会话）分页 + `last_seen`
- `POST /api/v1/account/peers`（会话）预分配并绑定一个节点，受 `max_peers` 限制
- `DELETE /api/v1/account/peers/:peer_id`（会话）删除绑定；在线设备下发 `reset_token`
- `POST /api/v1/billing/orders` / `GET /api/v1/billing/orders/:id`（会话）下单 / 查单
- `POST /api/v1/billing/activate`（`X-Billing-Secret`）支付回调激活 VIP（幂等 + 金额校验）
- `GET/PUT /api/v1/policy/max-peers`（管理员）各套餐节点上限，默认 100，0 = 不限

signal 新增匿名只读（本地短 TTL 缓存，命中不回源）：`GET /api/v1/branding`、`/api/v1/support`、`/api/v1/update/check`。

## 设备移除（reset_token）

控制台删除在线节点时，web-server 经 Signal 下发 `reset_token`；客户端（共享 runtime，
桌面/iOS/Android/OpenWrt 通用）会：持久化清空 `config.ini` 的 `[Service] user_token` →
丢弃内存凭据 → 重启守护进程，品牌 / TURN / 软件名回到系统默认。离线设备在下次启动被
永久拒绝时也会自动清除本地 `user_token`。

## 部署

- **Vercel（海外访问）**：导入仓库，Root Directory 设为 `taromesh-web`，配置上表环境变量即可。
- **腾讯云 EdgeOne Pages（中国大陆访问）**：由 `.github/workflows/deploy-web.yml` 的 `deploy-edgeone` 任务通过 EdgeOne CLI 发布；发布前需在 GitHub 仓库 Secrets 中添加 `EDGEONE_API_TOKEN`。也可在 `taromesh-web/` 目录手动执行：

  ```bash
  pnpm dlx edgeone pages deploy -n taromesh-web -a chinese-mainland -t "$EDGEONE_API_TOKEN"
  ```

  构建配置见 `edgeone.json`（Node 22、`pnpm build`、输出 `.next`）。EdgeOne 项目的环境变量需与 Vercel 保持一致（至少 `TAROMESH_API_BASE_URL`；支付相关变量另见上表），否则登录/支付等动态接口不可用。
- 自托管：`next.config.mjs` 已开启 `output: "standalone"`，`node .next/standalone/server.js`。

官网域名 `www.taromesh.com` / `taromesh.com` 的账号与账户 API 固定使用官方
web-server，不依赖 Vercel/EdgeOne 项目里可能过期的 `TAROMESH_API_BASE_URL`；
更新代理仍可按原有逻辑回退到官方 web-server。自建部署使用自定义域名时只使用
自己的 `TAROMESH_API_BASE_URL`，不会回退到官方服务器。

由于 Vercel 函数出口到官方源站的 IPv4 路径可能间歇性连接超时，官网账号与账户
API 在上述官方域名下还有 `https://gm.taromesh.com:19443` 备用入口（gmserver
上的 nginx 中继，只转发官网使用的账号/账户路径）：Vercel 运行时优先走中继，
EdgeOne 优先直连官方源站；仅在连接建立前失败时切换，HTTP 错误或请求已发出后
不会重试，避免重复提交。自定义域名不会使用该中继。

登录/注册表单带站内图形验证码，由 Next 服务端生成挑战并用 AES-GCM 加密答案，
不依赖 Cloudflare/Google 等外部验证码服务。`pnpm build` 前的
`scripts/generate-captcha-secret.mjs` 会自动生成仅存在于服务端产物的随机签名
密钥（生成文件已被忽略）；需要跨实例共享时设置 `TAROMESH_CAPTCHA_SECRET`。
登录/注册 API 同时校验验证码，失败会刷新挑战。

## 已知限制 / 后续

- 审计日志页当前为占位，账号维度审计查询接口待补充。
- 「添加节点」= 预分配 peer_id + 绑定；设备使用账号 Token 登录即完成绑定。
- GitHub Actions 跨平台 release 构建与制品回填属于「自动更新」下一任务。
