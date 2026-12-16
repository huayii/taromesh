# TaroMesh 数据面隐含不变量

本文把代码里**没有写进类型系统、但正确性依赖它**的约束逐条列出来，并给出
验证方式：可执行属性测试、代码级证明（对小型状态机/纯函数），或明确的反例。

> 说明：对 10 万行 Rust 做端到端形式化验证不现实。这里的“证明”是
> **基于具体实现的控制流/状态转移证明（proof sketch）**，凡是能落成测试的
> 都同时给出 `cargo test` 用例。状态标记：
>
> - ✅ 已证明（代码级推导）+ 测试
> - 🧪 仅属性/回归测试覆盖
> - ❌ 找到反例（已修复，附测试）
> - ⚠️ 已知残余风险（未修复，记录在此）

## 1. 会话与待发队列（`crates/client/src/session.rs`）

### I1. 字节账与队列一致

**不变量**：在任意一次 `queue_*` / `flush_*` 调用返回后，

```text
pending_proxy_bytes == Σ pending_proxy_frames[i].len()
```

**证明**：所有写点只有四处——`push_pending`、`queue_pending_proxy`、
`flush_pending_proxy*`、`purge_session_data`。前两者在入队成功时同步加、
`flush` 每写成一帧/丢弃一帧同步减、`purge` 按被移除帧的 `len()` 减。
`rebuild` 与致命错误路径把队列与计数**同时**清零。

**反例（已修复）**：`queue_pending_proxy` 旧实现在超上限时先
`pending_proxy_bytes += len`，随后直接 `return`，帧并未入队。反复过载会把
账面永久抬高；当残留 ≥ `PENDING_PROXY_MAX_BYTES / 2` 时 `overloaded`
再也清不掉，队列已空却永久停发。修复为 return 前回滚该帧长度。

- 测试：`session::tests::property_pending_bytes_matches_queued_frames_on_overflow`
- 状态：❌ → ✅

### I2. 有界性

**不变量**：`pending_proxy_bytes <= PENDING_PROXY_MAX_BYTES + max_frame_len`
（检查发生在加完候选帧之后、回滚之前的那一瞬），返回后再次回到
`pending_proxy_bytes <= PENDING_PROXY_MAX_BYTES`。

**证明**：候选帧要么入队（此时加后不超限），要么回滚。没有无界增长路径。

### I3. 过载滞回

**不变量**：
- `overloaded` 只在一次加账越过 `PENDING_PROXY_MAX_BYTES` 时置位；
- 只在 `pending_proxy_bytes < PENDING_PROXY_MAX_BYTES / 2` 时清除。

**推论**：过载后不会在阈值附近抖动；恢复需要真正排空到半水位以下。
测试：`incoming_gate_closes_well_before_the_hard_drop_limit`。

### I4. 会话代号进程内严格单调

**不变量**：任意两次 `next_generation()` 的返回值严格递增；会话重建不复用
旧代号。

**证明**：`NEXT_SESSION_GENERATION.fetch_add(1, Relaxed)` 是原子自增，
单进程内不可能产生相同或回退的值。`PeerSession::create`/`rebuild` 都从
该全局计数器取值。

**推论**：`AccessListenerHandle.generation != session.generation` 是判断
“监听句柄属于旧会话”的可靠条件，旧句柄永远不会与新会话代号碰撞。

- 测试：`session::tests::property_generation_is_monotonic_across_sessions`
- 状态：✅

### I5. 重建原子清理

**不变量**：`rebuild` 后 `pending_proxy_frames` 为空、`pending_proxy_bytes == 0`、
`tcp_bound_printed == false`、`wg_endpoint/wg_socket` 清空。

**证明**：单一函数内顺序执行，无提前返回。测试覆盖（`rebuild` 用例）。

### I6. 同会话帧序

**不变量**：同一 `session_id` 的控制帧与其前后数据帧保持入队顺序；数据帧
（无会话归属）只在队尾追加。

**证明**：`control_insert_at` 定位“同一 `session_id` 的最后一个位置 +1”，
若无则定位“最后一条控制帧 +1”；数据帧 `push_back`。对同一会话而言，
插入点始终不早于该会话已有的帧，因此相对顺序不变。
状态：✅（未单独测试，逻辑为纯函数，建议补属性测试）。

## 2. QUIC 控制流与能力位（`crates/client/src/quic/session.rs`）

### I7. `control_ready` ⇒ 控制流存在

**不变量**：`control_ready == true` 只在 `open_uni` 成功且 `CONTROL_MAGIC`
写完之后置位；`control_ready == false` 时控制帧不会被计入“已投递”。

**证明**：置 true 位于 `write_all(CONTROL_MAGIC)` 成功之后；协程结束前置
false。`queue_control` 只在调用时槽位为 `Some` 才成功，而 `control_ready`
只在该槽位对应的任务中置位。

### I8. 控制流失败可重试

**不变量**：一次开流失败后，槽位 `control_tx` 必须回到 `None`，使后续
`start_extras()` / `update_caps()` 能重新尝试。

**反例（已修复）**：旧实现失败路径直接 `return`，槽位永久为 `Some`，
`update_caps` 只在 hello 到达时调用，控制面此后永久退回 SCTP。
修复：失败/流结束时用 `same_channel` 校验后清空槽位。

- 测试：`quic::session_test::control_writer_retries_after_open_failure`
- 状态：❌ → ✅

### I9. 控制 writer 至多一个

**不变量**：任一时刻至多一个控制流 writer 任务。

**证明**：进入时持锁检查 `Some` 即返回；清空槽位只允许“当前槽位仍等于
本次 sender”时发生，避免旧任务误删新任务的 sender。
状态：✅（并发竞态由 `same_channel` + 单锁收窄到可接受范围）。

### I10. DATAGRAM 读循环至多一次

**不变量**：`start_datagram_reader` 至多 spawn 一次。

**证明**：`datagram_started.swap(true, AcqRel)` 只有第一次返回 false；
`datagram_tx` 在构造后不可变，`None` 时不存在“以后再补”的路径。
状态：✅

### I11. 能力位单调（本连接内）

**不变量**：`update_caps` 只做按位或，已通告的 control/datagram 能力不会
被后续 hello 清掉。

**证明**：`control: old || new`、`datagram: old || new`。
**边界**：这是有意的单调性；连接重建会新建 `QuicSession`，能力从新 hello
重新开始，不会把旧连接的“已通告”错误继承。

### I12. 中继路径无孤儿 QUIC 会话

**不变量**：relay-only / 路径策略不允许 QUIC 时，会话不存在 `quic_endpoint`、
不启动 accept 循环；即使收到为它建立的 QUIC 会话也必须主动关闭。

**证明**：runtime 只在 `quic_allowed_on_path` 为真时建端点；hub 在
`add_session` 对不允许的路径调用 `ready.session.shutdown(...)` 后返回。
状态：✅（代码路径；建议后续用 E2E 日志断言覆盖）。

## 3. TURN 客户端（`crates/client/src/turn.rs`）

### I13. 可靠帧不丢

**不变量**：SCTP over DTLS 的应用数据（DTLS content type 23）进入
`flush_writes` 后，只有两种结局：`try_send_bulk` 成功，或存入
`pending_bulk` 在下一轮补投；不存在“队列满 → 丢弃”的路径。

**证明**：`is_reliable_dtls_record` 为真的分支只调用 `try_send_bulk`；
`Ok(false)` 时 `break` 并保存；下一轮 `flush_writes` **先**补投 `pending_bulk`，
仍满则直接返回，不继续 `poll_write`。

**推论**：`pending_bulk.is_some()` 期间队列内帧序不变（不会越过未投递帧
去发后续帧）。

- 测试：`turn::tests::property_reliable_dtls_application_data`
- 状态：🧪（帧分类已测；actor 级补投顺序建议再加集成测试）

### I14. `pending_bulk` 有界

**不变量**：`pending_bulk` 至多持有 **一条** TURN 报文。

**证明**：类型为 `Option<Vec<u8>>`，只在队列满时写入一次并 `break`。
状态：✅

### I15. 分配失效可自愈

**不变量**：Allocate 成功后连续 2 次事务超时 ⇒ driver 返回错误退出，
上层移除会话并重新 Allocate；任意 Allocate/Refresh/CreatePermission 成功
都会把连续计数清零。

**证明**：`tx_timeout_streak` 只在 `Event::TransactionTimeout` 且
`relayed_addr.is_some()` 时自增，成功事件清零；≥2 时返回 `Err`。
状态：🧪（`turn` 现有单测覆盖分类逻辑；建议补 actor 级用例）

### I15b. Allocate 前暂存包按到达顺序补发

**不变量**：Allocate 完成前进入 `deferred` 的出站包，补发顺序等于到达顺序。

**反例（已修复）**：旧实现逐包 `push_front`，而补发是
`std::mem::take(&mut deferred)` 从队首遍历——整批包被**反序**重放。
修复为 `push_back`（`defer_until_allocated`）。

- 测试：`turn::tests::property_deferred_replays_in_arrival_order`
- 状态：❌ → ✅

### I16. 队列有界

**不变量**：TURN 的出/入站与 TCP/TLS 写队列均为固定容量
（4096/128/`STREAM_CONTROL_QUEUE`/`STREAM_BULK_QUEUE`），不存在无界
`mpsc::unbounded_channel`。

**证明**：构造点均为 `mpsc::channel(N)`；`is_reliable` 分支用 `await`
背压而非扩容。
状态：✅

## 4. WireGuard / ICE（`wireguard/runtime.rs`、`wireguard/ice_transport.rs`）

### I17. ICE 路由指向当前 socket

**不变量**：对每个已登记的 peer，`ice_routes` 与 `IceTransport.routes`
中的发送器就是该会话**当前**的 `quic_socket`；远端地址变化时旧键被删除。

**证明**：runtime 在 `wg_endpoint != path.remote || socket_changed`
时先 `remove_ice_route(旧地址)` 再 `set_ice_route(新地址, 当前 socket)`；
`socket_changed` 用 `Arc::ptr_eq` 判断，覆盖“地址不变但 socket 重建”。
状态：✅（单事件循环内顺序执行；两把锁之间有一瞬不一致，见 I18）

### I18. 路由表双写一致性（残余风险）

⚠️ `WireGuardRuntime.ice_routes` 与 `IceTransport.routes` 是两把独立锁，
`set_ice_route` 顺序更新。并发读者可能在一瞬看到只更新了一半的状态。
当前只有事件循环线程写、数据面只读，窗口极短；未观察到故障，但**不是**
严格原子。若要形式化，需要合并为一个结构或使用版本号/RCU。

### I19. 原始 WG socket 不依赖 QUIC

**不变量**：直连/中继路径只要能构造发送 socket，WireGuard 就能工作，
不要求 QUIC 端点存在；中继路径无 TURN 分配时必须显式失败，不能返回
“能建但发不出”的 socket。

**证明**：`build_ice_socket` 与 `build_endpoint_on` 解耦；relay 且
`turn_tx` 为 `None` 时返回 `Err(AddrNotAvailable)`。
- 测试：`quic::hub::test::property_build_ice_socket_independent_of_quic_hub`
- 状态：✅

## 5. 事件循环（`crates/client/src/runtime.rs`）

### I20. 单轮工作量有界，且 TURN 批量不超过 DTLS 队列

**不变量**：
- 每个 `select!` 分支每轮最多处理有界条数（TURN 16 / SCTP 与 UDP 64），
  不出现“一个分支持续 ready 饿死其它分支”；
- **TURN 入站批量必须 < dimpl 的 `max_queue_rx`（30）**，否则
  `handle_input` 会丢 DTLS 记录，SCTP 重传并塌窗。

**反例（已修复）**：TURN 入站曾与其它分支一样按 64 批量，纯中继 19 MB
传输在 30s 后截断（19.807/19.923 MB），日志刷屏
`Receive queue full (max 30)` 并触发会话重建。修复为
`TURN_INBOUND_BATCH = 16`。

- 测试：`runtime::tests::turn_inbound_batch_fits_dtls_rx_queue`
- 状态：❌ → ✅

### I21. 数据面无阻塞磁盘 I/O

**不变量**：逐包/逐帧路径不执行同步文件 I/O、不获取跨连接全局锁、不做
无界分配。

**证明方式**：静态审查 + 现有 `[LoopStage]` 耗时告警。日志/审计均走
`try_send` + 后台 worker（见 AGENTS.md）。状态：🧪（靠约定与告警，非证明）

## 6. 中继服务端（`vendor/turn-server/src/server/provider/tcp.rs`）

### I22. 控制帧必达、可靠帧背压、不可靠帧可丢

**不变量**：`connection_forwarder` 中
- 控制帧：`control_tx.send().await`（必达，可能阻塞本连接转发行）；
- DTLS 应用数据：`bulk_tx.send().await`（背压，不丢）；
- 其它业务帧：`bulk_tx.try_send()`（满则丢）。

**证明**：分支由 `frame_is_control` / `is_reliable_dtls_record` 决定，
互斥且完备。测试：`property_reliable_dtls_application_data`。
状态：🧪

## 7. 已知残余风险清单

| 编号 | 风险 | 影响 | 建议 |
| --- | --- | --- | --- |
| R1 | I18 双路由表非原子 | 极短窗口内读到旧发送器 | 合并结构或版本号 |
| R2 | `queue_control` 成功但 writer 恰好退出 | 该控制帧丢失（at-most-once） | 用 `control_ready` 二次确认或回退重入队 |
| R3 | 中继路径 QUIC 会话必须显式 shutdown | 漏关会留下“入站进、出站不出”的孤儿 | E2E 日志断言 `relay path keeps SCTP` |
| R4 | 过载时新帧被拒（非排队） | 调用方必须依赖有界入站通道回压 | 检查所有 `enqueue_frame` 调用点 |
| R5 | 跨平台 `cfg` 分支无法在本机全部编译验证 | Linux/macOS/iOS/Android 行为未证明 | 各平台构建 + 属性测试同步 |

## 8. 如何运行相关测试

```bash
cargo test -p client -- session::tests
cargo test -p client -- quic::
cargo test -p client -- turn::tests
cargo check --workspace --all-targets
```

数据面 E2E（本机回环，无需外网）：

```powershell
pwsh -File scripts/e2e/e2e_two_node.ps1
```
