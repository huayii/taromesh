# str0m / sctp-proto 本地补丁说明

## 为什么 vendor

`RtcSctp::available()` 决定 `Channel::write` 接不接这一帧，而它是：

```rust
let total: usize = self.entries.iter()
    .filter_map(|e| assoc.stream(e.id).ok().and_then(|s| s.buffered_amount().ok()))
    .sum();
self.max_buffered_amount.saturating_sub(total)
```

`self.entries` 与 association 级的队列在 crate 外**完全不可见**。于是当
「缓冲写不进去」发生时，应用侧能读到的数字与 str0m 内部用于判定的数字
**口径不同**，排查完全无从下手。

实测症状（netem `all-severe`）：

    sctp_available  = 608
    our_available   = 608          ← 公式其实是对的
    sctp_entries    = [(0,"Open",16776608), (2,"Open",0)]
    assoc_pending   = 16,771,509
    assoc_inflight  = 5,099

`saturating_sub` 还会把负数**钳到 0**：一旦 `total > max`，`available()`
恒为 0，之后每一次写都被拒，**且永远无法自愈**。

## 补丁内容

### `vendor/str0m`

- `sctp::SctpDebug`（新增公开结构）：`max_buffered_amount` / `available` /
  `entries: Vec<(stream_id, state, buffered_amount)>` /
  `assoc_pending_bytes` / `assoc_inflight_bytes`
- `RtcSctp::debug_entries()`、`RtcSctp::debug_assoc_buffered()`、
  `RtcSctp::max_buffered_amount()`
- `Rtc::_sctp_debug()`（根导出 `str0m::SctpDebug`）

### `vendor/sctp-proto`

- `Association::debug_pending_bytes()` —— `pending_queue` 的字节数
- `Association::debug_inflight_bytes()` —— `inflight_queue` 的字节数

两者原本都是 `pub(crate)`，在 crate 外读不到。

## 结论：这三个数字说明了什么

1. `available()` 的公式**是对的**（`sctp_available == our_available`）。
2. per-stream 的 `buffered_amount` 统计的是 **「写进 SCTP 但还没发出去」**
   的字节 —— 它约等于 association 级的 `pending_queue`。
3. **`pending_queue` 无上限。** `max_buffered_amount` 不是硬上限，只是
   `available()` 用来算余量的软阈值。
4. 所以：**只要我们灌进 SCTP 的速度超过网络带走的速度，缓冲必然被灌满，
   `available()` 必然归零，队首那一帧必然塞不进去 —— 永久且静默的死锁。**

应用侧能看到的 `Channel::buffered_amount()` 恰好就是这个量（实测
`visible_buffered == sctp_entries[0].2`），所以背压**可以**建立在它上面。
