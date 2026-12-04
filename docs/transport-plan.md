# 传输层方案：QUIC 数据面（2026-10-17 修订）

> **本文档已于 2026-10-17 修订。** 原文档写于 2026-10-16，其核心结论建立在
> 「必须保留浏览器 / 标准 WebRTC 互通」这个约束上。该约束已被解除，结论随之
> 推翻。**改版前的论证保留在 [§A](#a-旧版为什么判定-quic-性价比低)，以便对照。**

---

## 0. 结论先行

| 选项 | 结论 | 理由 |
|---|---|---|
| **KCP（kcp-rust）** | ❌ 方向就是错的 | KCP 优化**低延迟**而非高吞吐，`brutal` 模式会主动撑爆链路 |
| **升级 str0m** | ✅ **已完成，且必要** | 0.6.3 → 0.24.1。**数据完整性问题已被它彻底解决**（见 §1） |
| **QUIC（quinn）+ BBR** | ✅ **决定要做** | 完整性与多流隔离已到位，剩余瓶颈是 Reno 拥塞控制，BBR 正是对症药 |

**决定：QUIC 数据面与 SCTP 并存，按服务开关。**

---

## 1. str0m 0.24 升级的实际效果

不能只看「版本号变新」，要看场景矩阵。升级前后同一套 netem 场景
（20mbit / 20ms / queue=100 / seed=1，19,738,899 字节大文件）：

| 丢包率 | 升级前送达率 | 升级后送达率 | 升级后耗时 | 升级后吞吐 |
|---|---|---|---|---|
| 0% | 100% | **100%** | 97s | 1.63 Mbit/s |
| 0.5% | 99.6%（缺 75,776） | **100%** ✅ | 169s | 0.93 Mbit/s |
| 1% | 99.6%（缺 72,704） | **100%** ✅ | 207s | 0.76 Mbit/s |
| 1.5% | **85%** | 待测 | | |
| 2% | **73%** | 待测 | | |
| 3% | **57%** | 待测 | | |
| 5% | **36%** | 待测 | | |

**结论一：升级把「丢数据」的问题彻底解决了。** 0.5% / 1% 丢包从「缺 7 万字节」
变成「一个字节不差」。这是 `sctp-proto` 0.3 → 0.10.6 的功劳 —— 新版显式下发
`with_max_data_retransmits(None)`（无限重传），旧版 DATA 重传次数有限，
丢包下必然放弃尾部落后的数据。

**结论二：SCTP 现在不是「坏的」，是「不够快」。** 剩余问题纯粹是吞吐：
丢包率上升时 Reno 把丢包当拥塞信号，带宽从 1.63 塌到 0.76 Mbit/s。
这改变了决策性质 —— 从「救火」变成「提速」，风险低得多。

### 1.1 顺带暴露的配置瓶颈（不是协议问题）

20mbit × 20ms RTT 需要 **400KB 在途**才能跑满链路，而 str0m 的
`sctp_max_buffered_amount` 默认只有 **128KB**。实测在 20mbit 限速下只跑到
**1.63 Mbit/s（限速值的 8%）**，瓶颈就在这个在途窗口上。

这是配置问题，`set_sctp_max_buffered_amount` 两行即可调整，应在 QUIC 落地
之前先验证收益 —— 它能帮我们分清「差距有多少来自配置、多少来自协议」。

---

## 2. 为什么必须换 QUIC：SCTP 的多流是假的

**这是与「多通道」诉求直接冲突的一点，比拥塞控制更致命。**

TCP 业务与 UDP 业务当前共享**同一个 SCTP association**。SCTP 的 TSN 与
接收窗口是 association 级的，因此：

- 一条流出现缺口 → 该流应用层读取阻塞
- association 的 rwnd 被占满时 → **两条流一起卡住**
- 结果：**大文件 TCP 传输期间，UDP 业务的延迟被彻底绑架**

而项目「又快又稳定的多通道传输」要求的恰恰是这两件事互不干扰。

QUIC 的流缓冲是**真正独立**的：一条流有缺口不影响其他流的应用层读取。
这是实质差异，不只是「拥塞控制更好」。

### 2.1 连接迁移可以删掉一大块复杂度

现在 SCTP 关联一断就必须 `rebuild()` 整个 WebRTC 会话。代码里
`session.rs` 的大量状态机、闩锁、stale 判据、重建路径**都是为它存在的**。

QUIC 的 Path Challenge 让 NAT rebinding 不再是灾难：地址变了发个探测，
连接自己迁移。这块复杂度可以直接删除，且是净收益（少一堆容易出错的分支）。

---

## 3. 已定决策

| 决策点 | 选择 | 依据 |
|---|---|---|
| 拥塞控制 | **BBR** | 高 BDP 链路上远超 Reno/Cubic；**不把丢包当拥塞信号**，正好治本项目在 0.5%~1% 丢包下的吞吐塌陷 |
| UDP 承载 | **QUIC DATAGRAM**（RFC 9221） | 不重传、保消息边界、不受 TCP 流影响，语义最接近真实 UDP |
| 落地策略 | **与 SCTP 并存，按服务开关** | 两条路径都在，netem 场景矩阵可直接做 A/B 出数据；风险低、随时可切 |

### 3.1 BBR 的风险项

quinn 的 `Bbr` 源码头部写着：

```
/// Experimental! Use at your own risk.
```

它基于 IETF `draft-cardwell-iccrg-bbr`（BBRv3），是 Google quiche 的移植。
作为对比参考：Cubic 是 Linux TCP 的默认算法，行为保守、久经验证。

**因此「按服务开关」不只是为了 A/B，也是为了 BBR 出问题时能立刻退回
Cubic 或 SCTP。**

---

## 4. 保留 / 移除清单

**保留（上层几乎不用动）**

| 组件 | 说明 |
|---|---|
| 信令（WebSocket） | 仍用于交换候选地址 |
| STUN / TURN 打洞 | **QUIC 自己不做 NAT 穿透**，这是 taromesh 在真实网络下的核心价值，必须保留 |
| `ProxyFrame` 帧格式 | 自定义二进制编码：`[1][json_len: u32 LE][json + payload]`，payload 走原始字节 |
| `netem` 损伤注入 | 注入点在 socket send，与传输层无关 |
| 带宽统计 / `SessionLedger` / overflow 暂存 | 上层逻辑 |

**移除**

| 组件 | 原因 |
|---|---|
| str0m / WebRTC 全套（`engine.rs` 1765 行 + `session.rs` 的 SCTP 部分） | QUIC 取代 |
| DTLS | QUIC 自带 TLS |
| SDP 协商 | 不再需要 |
| 两个 DataChannel（proxy + udp-proxy） | 换成 QUIC 流 + DATAGRAM |
| 关联重建逻辑（`rebuild()` / `reset()` / 闩锁 / stale 判据） | QUIC 连接迁移取代 |

---

## 5. 架构要点

```
每个 peer 一条 QUIC 连接（双向）
├── TCP 服务  → 一条独立的可靠有序流
└── UDP 服务  → QUIC DATAGRAM 帧

打洞：继续用 ICE/STUN/TURN 拿候选地址 → QUIC 在这些地址上建连
     → 后续 NAT rebinding 由 QUIC Path Challenge 自己处理
```

**关键点：QUIC 流是字节流，没有消息边界**，所以 `ProxyFrame` 需要自带
长度前缀 —— 现有的 `[1][json_len: u32 LE][...]` 编码已经满足，可直接复用。

**DATAGRAM 需要双方协商**，quinn 的 `datagram_receive_buffer_size(None)`
关闭即降级，兼容性由 QUIC 协商位自动处理。

---

## 6. POC 阶段已验证 / 未验证

QUIC 传输层（`crates/client/src/quic/`）已就位：配置层支持 BBR / Cubic / Reno
可切换，传输层支持握手、双向流、DATAGRAM。三个冒烟测试进 CI，全绿。

### 已验证

| 项 | 状态 |
|---|---|
| TLS 握手 + 连接建立 | ✅ |
| 双向流端到端（64KB 内容逐字节校验） | ✅ |
| DATAGRAM 协商与收发 | ✅ |
| 超长 DATAGRAM 立即失败（不排队） | ✅ |
| 三种拥塞控制均能完整传完 19.7MB | ✅ |

### POC 期间踩到的三个坑（都已写进代码注释）

1. **两端都调 `open_bi()` 会拿到两条互不相干的流。** QUIC 的流 ID 两端不同
   （客户端 0/2/4…，服务端 1/3/5…）。客户端往 stream 0 写、服务端读 stream 1，
   于是对端永远等不到数据，**且不报任何错**。必须一端 `open_bi()`、另一端
   `accept_bi()`。

2. **服务端不进入 `accept()` 就不会驱动 endpoint。** 客户端的 Initial 包会一直
   堆在 socket 缓冲里没人回，最终 `handshake: timed out` —— 错误信息完全看不出
   真实原因。「先 connect 后 accept」的直觉写法必然超时。

3. **`max_datagram_size()` 是乐观值，不是硬上限。** 它按路径 MTU 减去 QUIC 帧头
   算，**不扣除发送缓冲里已被占用���部分**。实测 loopback 上它报 1288，
   发 1200 字节仍返回 `TooLarge`，而 1024 可以正常发出。
   → **UDP 业务的 MTU 必须取保守值（1024），绝不能照抄这个函数。**

### 未验证：BBR 是否真的优于 Reno

loopback 基准（19.7MB，无丢包）：

| 拥塞控制 | 耗时 | 吞吐 |
|---|---|---|
| bbr | 0.41s | 387.2 Mbit/s |
| cubic | 0.28s | 565.0 Mbit/s |
| reno | 0.36s | 441.2 Mbit/s |

**这张表不能用来证明 BBR 优于 Reno。** 原因：loopback 的 RTT ≈ 0，而
Reno 的 cwnd 靠「每个 RTT 增长一个 MSS」，RTT≈0 时增长极慢；BBR 的带宽估计
则能立即打满。换句话说这里量到的是**零 RTT 下的启动行为**，不是拥塞控制算法
本身的差异。

更能说明问题的是：**Cubic 在这张表里最快**。BBR 有 startup 阶段要探测可用带宽，
loopback 上没有「爬升」的空间可利用，所以反而吃亏。

**BBR 的价值要在有 RTT、有丢包的链路上才体现。** 那正是 `netem` 场景矩阵
（20mbit/20ms/queue=100）的覆盖范围 —— 需要先让 `netem` 能作用于 QUIC 的
socket，才能拿到与 SCTP 可比的 A/B 数据。

### 下一步

1. 给 QUIC 的 socket 套上 `netem` 损伤注入（`netem.send()` 是 async，
   而 `AsyncUdpSocket::try_send` 是同步，需要一个同步判定接口）。
2. 在同一套 loss 阶梯上跑 SCTP 与 QUIC 的 A/B，对比送达率与吞吐。
3. **只有 A/B 证明 BBR 确有收益，才把默认拥塞控制定为 BBR**；否则默认用 Cubic，
   BBR 作为可选。

---
## 7. 待量化（QUIC 落地后）

用同一套 netem 场景矩阵做 SCTP vs QUIC 的 A/B：

- [ ] 丢包阶梯（0.5% / 1% / 1.5% / 2% / 3% / 5%）下的送达率与吞吐
- [ ] **同时跑 TCP + UDP 业务**，看 UDP 延迟是否被大文件传输拖累
      ← 这是 SCTP 结构性做不到、QUIC 应当明显胜出的项
- [ ] NAT rebinding 下连接迁移是否生效（对比 SCTP 必须重建会话）
- [ ] BBR vs Cubic 的实际差异

---

<a id="a-旧版为什么判定-quic-性价比低"></a>
## A. 旧版：为什么判定「QUIC 性价比低」

> 以下是 2026-10-16 版文档的核心论证，保留用于对照。
> **其前提「必须保留浏览器 / 标准 WebRTC 互通」已被解除。**

当时的推理链：

1. SCTP 本身就是可靠传输层（拥塞控制 / 丢包恢复 / 流控齐全），
   再叠一层 QUIC/KCP 就是 TCP-over-TCP meltdown。
2. QUIC 不能塞进 WebRTC DataChannel。
3. 既然要保留互通 → SCTP 必须永久保留 → QUIC 只能是并行加速通道，
   跑两套协议的复杂度和收益不成比例。
4. 而 str0m 只是落后 6 个 minor 版本，先升级性价比更高。

第 4 点是对的，先升级 str0m 也确实是对的（**完整性问题已被它解决**）。
第 3 点随着约束解除而失效，于是整个结论翻转成「应当换 QUIC」。
---

## 7. 数据面固定策略（2026-10-25 起，不再来回切换）

**结论：TCP/UDP 业务默认走 QUIC，QUIC 复用 ICE 已打通的 socket（直连或 TURN 中继）。SCTP 只保留控制/兼容回退，不再作为默认数据面。**

| 业务 | 默认路径 | 说明 |
|---|---|---|
| 发布/访问 TCP | QUIC 双向流 | `ProxyFrame` 经 QUIC stream 传输；不默认走 SCTP DataChannel |
| 发布/访问 UDP | QUIC DATAGRAM | 超 MTU、对端未协商 DATAGRAM 或 QUIC 不可用时才回退 SCTP |
| WireGuard | 原始 UDP 直接复用 ICE socket | gotatun `IceTransport`，不走 QUIC 二次封装，也不走 UDP 代理 |
| 控制帧 | QUIC 控制流 | PublishService/PublishAck/ConnectRequest 等 |

共同点：

1. QUIC 的发送/接收 socket 就是该会话 ICE 选中的 UDP socket（`quic_socket`）；
   点对点不通时，ICE 会切到 TURN 分配，QUIC 报文仍从同一个 TURN 路径走，
   不另开端口、不重新打洞。
2. `TransportMode::Auto` 的语义是 **QUIC 优先**；只有 QUIC 协商/建链失败时
   才回退 SCTP。不要把发布数据默认改回 SCTP。
3. UDP 的 `flush_pending_udp` 只是 QUIC DATAGRAM 不可用时的兼容回退；
   正常情况下 `udp_datagram_sent` 增长，`sctp_written` 不随业务数据增长。
4. 发布速度慢先看 `[ProxyStats] policy_wait_ms` 和 Web Server 的
   `UserPolicy.rate_limit_kbps`（Free 默认 2048 kbps ≈ 256 KB/s；
   未绑定的 `no_user` 默认不限带宽，避免“允许发布但只有几十 KB/s”）。
   这是用户套餐限速，不是 SCTP。若 `sctp_written` 基本不变、`quic_tx_pkts`
   持续增长，说明数据已经走 QUIC。
5. 发布服务添加后若 3 秒内未收到 PublishAck，运行时会幂等重发
   `PublishService`；服务端按 `service_id` 复用已绑定的入口端口。

---

## 8. 策略表排查提示（2026-10-25）

- `policies.user_type` 必须与账号角色匹配：Free → `free_user`，未绑定 → `no_user`。
- Web Server 对**缺失的 user_type 行**会回退 `mock_policy`；`free_user` 的 mock 是
  `rate_limit_kbps=2048`（约 256 KB/s），`no_user` 默认不限带宽。只改 `no_user`
  行不会影响 Free 账号；反过来，给 no_user 显式写 512 仍会限到约 64 KB/s。
- 客户端在启动、绑定/登录时拉取策略；直接修改 `taromesh-web.db` 后必须重启守护进程
  或重新登录，运行中的连接不会自动热更新。
- 速度慢先看 `[ProxyStats] policy_wait_ms`；若 `sctp_written` 基本不变、
  `quic_tx_pkts` 持续增长，说明数据已经走 QUIC，瓶颈在策略或应用层。
