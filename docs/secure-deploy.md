# 安全部署：Web Server HTTPS +（可选）Signal WSS

> **独立部署不需要 Signal。** Signal 服务仅社区版进行分布式部署时才需要。
> 独立部署版客户端直接连接 web-server：只需配置
> `control_server_url=https://<域名>:7080`，API 与 WebSocket 都直连该 Web Server。
> 本文档描述的是需要独立 Signal 的三级 / 社区分布式模式，仅作为可选方案参考；
> 自建部署可跳过第 2 节里的 `[Signal]` 配置与 `signal_nodes`。

## 1. 证书（含 test.domain / 192.0.2.5 等 SAN）

开发环境直接重新签发一组证书（会覆盖 `certs/` 下的旧证书）：

```powershell
pwsh -File scripts/gen-dev-certs.ps1 -Force
```

脚本默认把以下名称全部写入服务器证书 SAN（`localhost`/`127.0.0.1`/`::1`
由脚本内置，额外地址来自 `-ExtraNames`）：

```text
localhost
127.0.0.1
::1
192.0.2.1
192.0.2.5
192.0.2.138
192.0.2.149
192.0.2.174
test.domain
```

如果只想要题目要求的四项（另外两项 `localhost`/`127.0.0.1` 会自动加入），
可以显式传入：

```powershell
pwsh -File scripts/gen-dev-certs.ps1 -Force `
  -ExtraNames 192.0.2.1,192.0.2.5,test.domain
```

检查 SAN 是否齐全：

```powershell
openssl x509 -in certs/dev-server.crt -noout -ext subjectAltName
# 期望看到 DNS:test.domain、IP Address:192.0.2.5、IP Address:192.0.2.1
```

生成物：

```text
certs/dev-ca.crt        公开 CA，分发给客户端
certs/dev-server.crt    服务端证书
certs/dev-server.key    服务端私钥（只留在服务端目录）
certs/dev-ca.key        CA 私钥（绝不进入 dist / 客户端包）
```

生产环境必须换成正式 CA 签发的证书；客户端只信任对应 CA，不能关闭证书校验。

### 用 test.domain 验证证书

`test.domain` 不需要真的公网可解析，用 curl 的 `--resolve` 把它指向本机即可。
Windows PowerShell：

```powershell
curl.exe --ssl-no-revoke --cacert certs\dev-ca.crt `
  --resolve test.domain:7080:127.0.0.1 `
  https://test.domain:7080/api/v1/policy

curl.exe --ssl-no-revoke --cacert certs\dev-ca.crt `
  --resolve test.domain:8081:127.0.0.1 `
  -H "X-Internal-Token: $env:TAROMESH_INTERNAL_TOKEN" `
  https://test.domain:8081/api/v1/internal/peers
```

> Windows 自带 curl 走 schannel，自签开发 CA 没有吊销信息，需加
> `--ssl-no-revoke`；Linux 的 curl 不需要。

Linux / Git Bash：

```bash
curl --cacert certs/dev-ca.crt \
  --resolve test.domain:7080:127.0.0.1 \
  https://test.domain:7080/api/v1/policy

curl --cacert certs/dev-ca.crt \
  -H "X-Internal-Token: $TAROMESH_INTERNAL_TOKEN" \
  --resolve test.domain:8081:127.0.0.1 \
  https://test.domain:8081/api/v1/internal/peers
```

也可以直接检查 TLS 握手和证书链：

```bash
openssl s_client -connect 127.0.0.1:8081 \
  -servername test.domain \
  -CAfile certs/dev-ca.crt </dev/null
```

需要让远程机器直接用 `https://test.domain:8081` 时，在客户端 hosts 文件加：

```text
192.0.2.5 test.domain
```

## 2. 安全 config.ini

Web Server 的 `[WebServer]`：

```ini
loglevel=info
# 内部 API 共享密钥：与 Signal 侧必须完全一致（跨机部署必须显式配置）
internal_token=<一段足够长的随机串>
signal_nodes=signal-1=https://192.0.2.5:8081
signal_ca_file=certs/dev-ca.crt
tls_cert_file=certs/dev-server.crt
tls_key_file=certs/dev-server.key
```

Signal 的 `[Signal]`：

```ini
loglevel=info
# 与 Web Server 的 internal_token 相同
internal_token=<一段足够长的随机串>
web_server_url=https://192.0.2.5:7080
web_server_ca_file=certs/dev-ca.crt
tls_cert_file=certs/dev-server.crt
tls_key_file=certs/dev-server.key
```

要点：

- `signal_nodes` 的每一项现在是 `signal_id=基地址`，**基地址必须带
  `http://` 或 `https://`**。不再有 `signal_server_url` /
  `signal_base_scheme`；裸 `host:port` 会按安全默认补成 `https://`。
- Web Server 会把在线表拉取和对账请求发给 `signal_nodes` 中的**所有**
  Signal；单个节点离线只告警并忽略，至少一个成功就继续，不会因为一个
  死节点丢失其它 Signal 的 Peer。
- Signal 仍然必须提供 **HTTPS 内部 API**（`/api/v1/internal/peers`、
  `/reconcile`、`/peer_command` 等），不能只开 WebSocket。WSS 只是同一
  HTTPS 监听器上的 `/ws` 路径；Web Server 的内部调用走同一个端口。
  这些内部调用自 2026-11 起要求 `X-Internal-Token`（两侧同一把密钥）。
- `web-server`、`signal`、`client`、`client-gui` 都支持 `loglevel`：
  配置文件中的值优先于 `TAROMESH_LOG`（client-gui 用 `[Gui] loglevel`，
  守护进程用 `[Service] loglevel`），例如 `loglevel=debug` 或
  `loglevel=client::signal=trace,info`。
- 客户端诊断日志默认按大小滚动（全平台一致：Windows/Linux/macOS/OpenWrt/
  Android/iOS）：`[Service] log_max_size`（默认 `20m`，支持 `k/m/g` 后缀）
  超过后自动改为带 UTC 时间戳后缀的备份 `<日志名>.YYYYMMDD-HHMMSS`
  （同秒追加 `-N`），`[Service] log_max_backups` 控制最多保留的备份个数
  （默认 10，超出自动删除最旧；`0` = 不保留备份）。

客户端连接 WSS：

```ini
[Service]
signal=wss://192.0.2.5:8081/ws
signal_ca_file=certs/dev-ca.crt
loglevel=info
```

`web-server` 和 `signal` 都同时读取配置文件和 exe 同目录 `config.ini`；
配置文件中出现的键优先于环境变量。

## 2.1 分发带安全配置的客户端包

`client-gui/scripts/package.mjs` 支持 `--secure`：生成 WSS/CA 配置，并把
公开 CA 复制到 `dist/service/certs/dev-ca.crt`（守护进程工作目录是
`service/`，所以配置里用相对路径 `certs/dev-ca.crt`）。CA 私钥不会被打包。

```powershell
# 普通客户端安全包：dist/taromesh
node client-gui/scripts/package.mjs --dist --secure --force-config `
  --signal-url=wss://192.0.2.5:8081/ws

# 服务器版安全包：dist/taromesh-server，mode=server
node client-gui/scripts/package.mjs --dist --server --secure --force-config `
  --signal-url=wss://192.0.2.5:8081/ws

# 也可以使用 client-gui 的 npm script（再补参数）
cd client-gui
pnpm package:secure -- --force-config --signal-url=wss://192.0.2.5:8081/ws
pnpm package:server:secure -- --force-config --signal-url=wss://192.0.2.5:8081/ws
```

- `--secure`：启用 `signal=wss://...` 和 `signal_ca_file=certs/dev-ca.crt`。
- `--force-config`：覆盖已有 `config.ini`；不带时只给新包写配置，避免抹掉
  已部署实例的 `node_id` / 用户修改。
- `--signal-url=...`：证书 SAN 必须包含这里使用的主机名或 IP。
- 把 `dist/taromesh-server` 整个目录复制到 a20039 的 `C:\work\taromesh`，
  先停旧服务再双击 `client-gui.exe`，UAC 安装/重启服务即可用新配置和 CA。

## 3. 生成发布目录

```powershell
# 构建 release 并生成 dist/web-server + dist/signal
.\scripts\package-servers.ps1 -Build

# 使用已构建好的 Windows 二进制（Linux 二进制取 dist/linux）
.\scripts\package-servers.ps1

# 只打 Windows 包
.\scripts\package-servers.ps1 -SkipLinux
```

每个目录包含：

```text
dist/web-server/
  web-server.exe        Windows
  web-server            Linux
  config.ini            已启用 HTTPS
  certs/                CA + server 证书/私钥
  data/                 运行后生成 SQLite
  run.cmd / run.sh
  README.txt

dist/signal/
  signal.exe
  signal
  config.ini            已启用 WSS
  certs/
  run.cmd / run.sh
  README.txt
```

启动顺序：

```powershell
dist\web-server\run.cmd
dist\signal\run.cmd
```

```bash
chmod +x dist/web-server/run.sh dist/signal/run.sh
(cd dist/web-server && ./run.sh)
(cd dist/signal && ./run.sh)
```

访问：

```text
https://127.0.0.1:7080
wss://127.0.0.1:8081/ws
```

## 4. E2E

Windows（需要本机 8080 有可访问的 Tomcat/HTTP 静态服务，提供
`db-derby-10.10.2.0-bin.zip` 大文件测试）：

```powershell
# 内部两节点 E2E（-Tls -UseConfig），由维护者运行
```

Linux（rustdevhost 构建机或 devserver 测试机；按需设置
`TAROMESH_BIN` / `TAROMESH_CERTS`）：

```bash
bash scripts/linux-e2e-secure.sh
```

两个脚本都会：

- 通过 config.ini 启动 web-server / signal；
- 验证 HTTPS/WSS 以及两端内调 HTTPS + CA；
- 让客户端通过 WSS 注册；
- 跑发布/访问/组网/管理命令等完整 E2E。

实际结果（2026-10-26）：

```text
Windows: PASS 95  FAIL 0
Linux:   PASS 77  FAIL 0
```

## 5. 注意事项

- 管理员初始口令**没有默认值**：不配置 `admin_password` 时首次启动随机生成，
  只在启动日志里打印一次；配置了就用配置值。不存在 "admin/admin" 这种公开口令。
- 内部 API（`/api/v1/internal/*`）要求 `X-Internal-Token`，值来自
  `internal_token` / `TAROMESH_INTERNAL_TOKEN`。同机部署（两个可执行文件同目录）
  未配置时自动共用 `taromesh-internal.token`；**跨机部署必须两边配置同一个值**，
  否则注册、对账、策略推送、踢下线全部 401。
- 登录节流：Web Server 的管理员入口和客户端账号口令登录共用同一计数器；
  同一账号连续失败 5 次后锁定 5 分钟（HTTP 429，提示剩余时间）。
- `certs/dev-server.key` 是服务端私钥，只能放在服务端目录，不能分发给客户端。
- 客户端只拿 `certs/dev-ca.crt`。
- `dist/` 是构建产物目录，不入库。
- 如果服务监听的地址不是 `127.0.0.1`，需要重新签发包含该 IP/域名的证书，
  并在 config.ini 中把 URL 和证书 SAN 对齐。
## 内置账号与“普通端不绑定用户”

- `admin`：Web 管理后台账号。`admin_password` 未配置时随机生成（只在首次播种日志里
  打印一次）；**已有数据库不会被配置覆盖**（幂等），只有新建库才按配置播种。
- `system_server`：Server 节点默认归属账号。`system_server_password` 未配置时随机生成；
  **显式配置每次启动都会重算哈希**，所以存量库补上配置后即可用新口令登录
  （`POST /api/v1/users/login`，账号 `system_server`）。
- 普通客户端允许不绑定用户：`POST /api/v1/users/peers` 对空 token / 未绑定 token
  返回 `200 {success:true, account:"", peers:[]}`，不再返回 400/403；客户端在
  `user_token` 为空时也不会再向控制面发请求——组网页不应因此显示“查询失败”。
