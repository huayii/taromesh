# 本地补丁说明（sctp-proto 0.10.6）

本目录是 `[patch.crates-io]` 指向的本地副本，改动只有一处：**补上「窗口更新 SACK」**。

## 改了什么

`src/association/mod.rs`：

1. 新增字段 `last_advertised_rwnd`：记住最后一次通过 SACK 通告出去的接收窗口额度。
2. `create_selective_ack_chunk()` 在生成 SACK 时把该值记下。
3. `gather_outbound_sack_packets()`：除了既有的「收到新数据就发 SACK」之外，
   当接收窗口比**上次通告值**大出 2×MTU 以上时，**补发一次 SACK**。

## 为什么必须补

SCTP 的接收窗口 `a_rwnd` 是接收方的流控承诺。原实现只在**收到新数据**时发 SACK，
于是有这么一条死锁：

```
接收缓冲被填满            → 通告 rwnd 归零
  → 发送方据此停发（pop_pending_data_chunks_to_send 里 data_len > rwnd 直接 break）
  → 发送方没有新数据可发，接收方也就没有新数据可收
  → 双方都不再产生 SACK —— 发送方永远不知道窗口已经打开
  → 只剩 T3-rtx 探询一条退路
```

而 T3-rtx 这条退路很贵：`config.rs` 的 `rto_max` 是 **60 秒**（指数退避），
并且 `Timer::T3RTX` 超时会把 `cwnd` 直接砍到 `1 × MTU`（`ssthresh = max(cwnd/2, 4*MTU)`），
恢复后还要重新慢启动。

表现就是大文件传到一半「卡死」：几十秒到永久不等，且**没有任何错误日志**。

RFC 4960 §6.3.1 明确要求接收方在窗口明显变大时发送 SACK，这一步原本是缺的。

## 为什么平时不会变吵

正常收数据时本来就会发 SACK，`last_advertised_rwnd` 一直是最新值，
差值攒不到 2×MTU。只有「数据停了、窗口却变大」时这条分支才会触发 ——
也就是上面那条死锁刚形成的时候。

## 回归测试

`src/association/association_test.rs`：
`test_window_update_sack_is_sent_when_the_application_drains_the_receive_buffer`

把新分支改成恒假后该测试会失败（已验证），恢复后通过。整包 269 个测试全绿。

跑法（该 crate 已从工作区 `exclude`，可独立构建）：

```
cargo test --manifest-path vendor/sctp-proto/Cargo.toml --lib
```

## 上游

这是上游缺陷而非本地特殊需求，值得回报给 `sctp-proto`。
