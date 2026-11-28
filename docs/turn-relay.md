# TURN 中继：部署与客户端实现要点

本文说明 coturn 中继的部署要点、客户端实现与排障方法。部署侧配置见
`docker/turnserver.conf`、`docker/docker-compose.yml`、`docker/readme.txt`。

---

## 1. 三个 TURN 端点

客户端策略（`common::default_relay_servers`）下发两档，运行时按顺序尝试、
首个成功即用（`client/src/turn.rs::connect_first_working`）：

| URL | 传输 | 说明 |
|---|---|---|
| `turn:HOST:3478?transport=udp` | UDP + TCP | 主力路径，延迟最低 |
| `turns:HOST:443?transport=tcp` | TLS over TCP | 兜底，专为绕过企业防火墙 / DPI |

三种传输均已实测跑通纯中继 E2E（各 49/49）：3478/UDP、3478/TCP、443/TLS。

客户端最终使用的中继列表按以下优先级合并，**按 URL 去重**，连接时按顺序
尝试、取最先成功的一条：

1. `config.ini` 的 `[Service] relay_servers`（格式
   `url|用户名|密码`，多条用 `;` 或换行分隔，GUI 的“设置”页可编辑）；
2. 环境变量 `TAROMESH_RELAY_SERVERS`（旧变量 `TAROMESH_TURN_LIST` 仍兼容）；
3. UserPolicy 下发的 `relays`（未绑定用户使用 `no_user`）；
4. 全局默认 `common::default_relay_servers()`。

前两项可以只覆盖某一条；例如把内网测试 TURN 放在最前面，失败后自动回退到
策略列表。

**443 为什么要用cert/pkey**：TURN 只搬运已由 DTLS 加密的 WebRTC 载荷，中继
本身明文与否不影响业务机密性；用 TLS 的目的是蹭HTTPS 端口让连接能穿过只放行
443 的网络。

---

## 2. 部署侧：四个坑

### 2.1 不要配 `--external-ip`（最关键）

该 coturn 4.14 镜像（2026-06 构建）带一条上游没有的**防环检查**：
`CreatePermission` 的目标 IP 等于"对外宣告的中继 IP"时，**直接回 403**。

多个客户端从同一台服务器分配中继时，各自拿到的 relayed 地址是**同一个 IP**
（仅端口不同），互相申请权限必然撞上这条检查 → ICE 配不出候选对 → 纯中继建链
失败。实测表现是 49 项E2E 只过 25 项，数据面全断。

该拒绝的三个特征（便于与其它403 区分）：

- **reason 为空**：ERROR-CODE 属性只有 4 字节。上游源码里所有 403 都带
  `"Forbidden IP"` 文本，且有"无 reason 则补默认文本"的兜底，空 reason 是判定依据。
- **精确到 /32**：`.122` / `.124` 等邻接 IP 全部放行，排除任何网段规则。
- **不留日志**：走`good_peer_addr` 的每条拒绝路径都会打 `TURN_LOG_FUNC(ERROR)`，
  实际一条都没有，说明请求没走到那里。

不配`external-ip` 时 relayed 落在本机内网 IP，检查不命中，权限正常建立。
**代价是失去公网可达性**——互联网客户端改走 STUN 打洞或直连。

> 注意：写成 `external-ip=192.0.2.149` **等于没写**（宣告地址与不写时完全
> 相同），但只要该字段有值检查就会启用，规避不了。必须完全不写。
>
> 日后若需公网中继：另申请一个公网 IP 起第二个实例挂上去（不同 IP 之间互授
> 权限不会被拦），而不是给本实例加回 `external-ip`。

### 2.2 证书必须显式声明 `CA:FALSE` + SAN

`openssl req -x509 -newkey ... -subj "/CN=..."` 默认签出 `CA:TRUE`。浏览器会
容忍，**rustls 硬性拒绝**：

```
invalid peer certificate: Other(OtherError(CaUsedAsEndEntity))
```

Rust 写的 TURN 客户端连不上、浏览器却能连，极易误判成网络或防火墙问题。
正确写法见 `docker/readme.txt`（`-addext "basicConstraints=CA:FALSE"` +
`subjectAltName` 覆盖实际连接的 IP）。

### 2.3 私钥权限必须对容器内 `nobody` 可读

`openssl genrsa -out turn_server.key` 默认生成 **600**。容器内 coturn 以
`nobody` 运行，读不到 key → 加载 pkey 失败 → **整个 TLS 监听被跳过**。

症状极具迷惑性：**重启后 3478 正常、443 消失**，容易误判成证书问题
（2.2）。修法：`chmod 644 turn_server.key`。

### 2.4 不要配 `log-file`

`log-file=/var/log/turn.log` 在容器里必然写不进去（`nobody` 无权限）：

```
ERROR: Cannot open log file for writing: /var/log/turn_YYYY-MM-DD.log
```

这个错误**也会导致 TLS 监听被跳过**，症状与 2.3 一模一样。日志写 stdout
交给 `docker logs` 即可；确需文件日志就挂载可写目录（`- ./logs:/var/log`）
并保证属主对 `nobody` 可写。

---

## 3. 客户端侧：两个坑

### 3.1 TURN over TCP/TLS：三种报文格式的坑

这条链路踩了四个坑，全部表现为"Allocate 能成功、数据面却完全不通"，
因为控制握手与数据面走的是**不同的报文格式**：

1. **不加长度前缀**。`ControlWriter` 曾对控制报文调用 `frame_packet`——
   那是 **ICE-over-TCP 的 RFC 4571** 格式（2 字节大端长度前缀）。而
   **TURN over TCP（RFC 8656）规定 STUN 报文直接发送、不加任何前缀**。
   后果：coturn 读到的首字节不是 magic cookie `0x2112A442`，直接丢弃且
   不回应。抓包特征：客户端反复重发 60 字节 Allocate，服务器只回纯 ACK。
   影响 3478/TCP 与 443/TLS，与 TLS 无关。

2. **必须认 ChannelData**。ChannelBind 之后数据面走的是 ChannelData
   （RFC 5766 §11.4，4 字节头 `channel(2)|length(2)`，channel 落在
   `0x4000..=0x7FFF`），不是 STUN。只认 STUN 的解帧器会把数据面全丢——
   控制握手照样成功，但 SCTP 的 INIT 发出去了、对端数据收不到，表现为
   反复重发 INIT、通道永远建不起来。

3. **ChannelData 总长要向上取整到 4 字节**。§11.5 要求 Data 末尾补齐到
   4 字节边界，而** coturn 把 padding 计入 `length` 字段**。按 `4 + length`
   直切会每条报文少切 1~3 字节，后续全部错位——字节流里周期性出现 3~4
   字节残留，解帧器持续报"无法识别的数据"。这个坑最难察觉：Allocate、
   CreatePermission、ChannelBind 全都成功，`[TURN RELAY]` 也播报了，
   只有数据面死。
   注意别走另一个极端去要求 `length % 4 == 0`——coturn 实发 191 这类
   非对齐值（length 是含 padding 的总长）。

4. **读侧不能谎报传输类型**。喂给 rtc-turn 的 `TransportContext` 里
   `transport_protocol` 曾硬编码 `UDP`；走 TCP/TLS 时必须传 `TCP`
   （`TransportProtocol` 无 TLS 变体），否则 ChannelData 被按 UDP 语义解析。

修法都在 `crates/client/src/turn.rs`：写侧去前缀；读侧用 `TurnStreamDecoder`
同时识别 STUN 与 ChannelData（4 字节对齐 + magic cookie 校验 + 单次左到右
重同步）。单测 `turn_stream_decoder_splits_stun_and_channel_data` 钉死全部行为。

### 3.2 Allocate 未完成时不能用 `?` 直接退出 actor

`TurnActor` 的发送分支曾写成 `self.relayed_addr.context("...")?`——Allocate
响应还没回来时，首包数据就会让整个 actor `bail!` 退出，TURN 会话**永久死掉**，
上层只看到"TURN 发送队列已满或关闭"。UDP 档 Allocate 只要几毫秒、几乎撞不上；
TLS 要多一次握手往返，稳态复现。改法是把该包暂存（`deferred`），
Allocate 成功后按原序补发。

### 3.3 必须支持加载自定义信任根

自建 TURN 默认用自签证书，而 `RootCertStore` 只含公共 CA 时会报
`UnknownIssuer`，`turns:` 这条兜底链路形同虚设。

用环境变量 `TAROMESH_TURN_CA_FILE` 指定 PEM 文件（Linux/macOS 用 `:` 分隔，
Windows 用 `;`）即可追加信任根，见 `connect_tls_from`。

测试Tls 443中继可以设置下面的环境变量：
$env:TAROMESH_RELAY_ONLY = '1'
$env:TAROMESH_TURN_CA_FILE = "E:\projects\taromesh\docker\certs\turn_server.crt"
$env:TAROMESH_TURN_LIST = "turns:192.0.2.149:443?transport=tcp|user|password;turn:192.0.2.149:3478?transport=tcp|user|password;turn:192.0.2.149:3478?transport=udp|user|password"

---

## 4. 排查工具

仓库根目录两个探针，脱离客户端直接对服务器发原始 STUN/TURN 报文：

| 文件 | 用途 |
|---|---|
| `scripts/dev/tmp_turn_probe.py` | UDP 端点：Allocate + CreatePermission 权限矩阵 |
| `scripts/dev/tmp_turn_probe_tls.py` | TLS 端点：同上，走 turns:443 |

```powershell
# 默认打 3478/UDP
python scripts/dev/tmp_turn_probe.py

# 切到443/TLS
$env:TURN_HOST='192.0.2.149'; $env:TURN_PORT='443'
python scripts/dev/tmp_turn_probe_tls.py
```

探针会打印 ERROR-CODE 的 **reason 原文**——这是区分"coturn 的 403"与
"补丁版的无 reason 403"最快的手段。

抓包对照（服务器上）：

```bash
sudo timeout 25 tcpdump -i any -nn -s0 'udp port 3478' # 或 'tcp port 443'
```

---

## 5. 自定义/测试中继：`config.ini` 与 `TAROMESH_RELAY_SERVERS`

策略里的中继由 Web-Server 按用户类型下发；本机可以再往前插入自己的中继
（内网测试 TURN、临时换端口验证 TLS 兜底链路等）。两种写法等价：

```powershell
# config.ini（GUI“设置”页也会写这一项）
[Service]
relay_servers=turn:127.0.0.1:3478?transport=udp|user|password;turns:127.0.0.1:443?transport=tcp|user|password

# 或环境变量
$env:TAROMESH_RELAY_SERVERS = "turn:127.0.0.1:3478?transport=udp|user|password"
```

语法：`;` 或换行分隔多个条目，每个是 `url|username|credential`。

- 优先级：config.ini → `TAROMESH_RELAY_SERVERS` → UserPolicy → 全局默认；
  合并时按 URL 去重，先出现的来源优先。旧变量 `TAROMESH_TURN_LIST` 仍兼容，
  但优先级低于新变量。
- 合并在 `main.rs` 装配 `SessionEnv` 时发生，且**在 `local_candidate_ips` 之前**；
  否则网卡选路会按旧的中继地址排优先级。
- 解析不了的条目（scheme 不是 `turn:`/`turns:`、空 URL）跳过；所有来源都
  为空时仍有全局默认列表兜底。
- `TAROMESH_TURN_CA_FILE`（第 3.2 节）与它配套：走 `turns:` 时通常还要指定
  自签证书路径。

启动日志会打印 `中继列表已按优先级合并去重` 及各来源数量、最终 URL 列表，
便于确认生效顺序。

---

## 6. 验收

```powershell
cargo check --workspace --all-targets   # 0 error / 0 warning
cargo test  --workspace                 # 全绿
# 内部两节点 E2E：纯中继（含 TCP & UDP 数据面）与默认 P2P 路径
```

`-RelayOnly` 会断言两端激活路径均为 `[TURN RELAY]` 且全程无 `[P2P DIRECT]`，
用于确保"纯中继"不是靠P2P 直连蒙混过关。E2E 前置条件：`127.0.0.1:8080` 有
Tomcat、相关端口空闲、二进制为最新 `cargo build` 产物。