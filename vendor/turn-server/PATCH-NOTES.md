# turn-server 本地补丁说明

## 为什么 vendor

内嵌 TURN（clientd `[Turn] enabled=1`）依赖 `turn-server 4.1.5` 的
ChannelData 解码。该版本把**整个数据报剩余部分**当作应用数据交付：

```rust
// 4.1.5 原实现
let size = u16::from_be_bytes(bytes[2..4].try_into()?) as usize;
if size > bytes.len() - 4 { return Err(Error::InvalidInput); }
Ok(Self { bytes: &bytes[4..], number })   // ← 含 padding
```

UDP 上 ChannelData 的 Length 字段只统计应用数据，4 字节对齐的 padding 跟在
数据后面但不计入 Length。于是中继转发时 padding 被当成应用数据重新编码，
接收端拿到的载荷比原报文多 0~3 字节。

STUN 报文自带长度、可以忽略尾随字节，所以 ICE 能完成；**DTLS 记录会被多出
的 0 破坏**，dimpl 直接丢弃，表现为「TURN Allocate 成功、ICE Completed，但
DTLS handshake timeout」——组网与发布都不建立。

实测（`embedded_turn_allows_webrtc_connect_over_relay_only`）：
ClientHello 118 字节经中继后变成 120 字节，对端始终不回 ServerHello。

## 补丁内容

### `vendor/turn-server/src/codec/channel_data.rs`

`ChannelData::decode` 按 Length 字段精确切片：

```rust
Ok(Self { bytes: &bytes[4..4 + size], number })
```

TCP/TLS 方向同样受益：provider 只负责把帧补齐到 4 字节边界，
Length 仍是真实应用数据长度，接收端按 Length 取载荷不会把 padding 交出去。

其余代码与 4.1.5 一致。升级 turn-server 时必须重新检查该文件，
上游修复后可删除本补丁。

## 补丁 2：CreatePermission 不再因一个非法对端否决整批

### 问题

`service/routing.rs::create_permission` 对请求里的**每个** `XOR-PEER-ADDRESS`
调用 `verify_ip`（本实现只允许「对端 IP == 服务器接口 external IP」，即同
服务器的 Relay 地址），只要有一个不通过就整批返回 443。客户端会把 Host /
Srflx / Relay 候选放在同一个请求里批量申请，于是：

```
outstanding=[192.168.243.174:44054, 8.134.72.251:55360] -> 443
```

合法的 Relay 权限也被连坐，ICE 中继兜底失效（表现为 relay-only 下 ICE 能
Completed，但数据/DTLS 不走）。现场日志见 `docs/e2e-test-2026-11-27.md`。

### 补丁内容

过滤掉 `verify_ip` 不通过的对端，只对合法对端建立权限；**全部**对端都非法
时仍返回 443。`verify_ip` 的 SSRF 限制保持不变（仍然只允许转发到服务器
自己的 external IP）。

### 验证

- `cargo test -p client --features server`（内嵌 TURN / relay-only 用例）；
- 四端联调：两端 `TAROMESH_RELAY_ONLY=1` 时 TCP/UDP 发布逐字节回显通过，
  且不再出现 `TURN CreatePermission ... 443`（见联调报告 §4.4）。
