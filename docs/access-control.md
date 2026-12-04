# 访问控制（黑名单 / 白名单）

## 默认值

| 策略 | 默认 | 说明 |
| --- | --- | --- |
| 黑名单 | 开启 | 名单内 Peer 被拒绝；名单为空时放行所有 Peer |
| 白名单 | 关闭 | 开启后**只有**名单内 Peer 放行 |
| 两者都关闭 | - | 放行所有 Peer，名单数据保留 |

同一时间最多只能开启一种名单。GUI 勾选一个会自动取消另一个；
IPC 同时传 `blacklist_enabled=true` 和 `whitelist_enabled=true` 会报错。

## 生效范围

- **组网/连接**：对端发来的信令（SDP/ICE/QuicHello）会先按本机策略检查；
  非白名单或黑名单 Peer 的请求直接丢弃。被动服务收到 `ConnectRequest`
  时还会再检查一次。
- **发布服务**：Server 节点收到 `PublishRequest` 时按本机策略检查；
  白名单模式下未列入的发布方会被拒绝（原因包含“白名单”）。
- **本机主动建链**：白名单模式下，在线目标不在白名单时也不会作为
  发布/访问候选。
- 策略修改会唤醒刷新任务，已有会话在下一次刷新时按新策略重建。

## 操作位置

客户端 GUI 的 **访问控制** 页：

- 顶部两个开关：黑名单 / 白名单；
- 下方分别是两份名单的添加、查看、移除；
- 白名单开启但为空时会显示警告（此时所有 Peer 都会被拒绝）。

## 断开与拉黑的区别

- **断开**（经我发布 / 被动组网）：只拆除当前会话或动态入口，不写入黑名单；
  对端之后可以重新连接/重新发布。IPC 命令为
  `disconnect_peer { peer_id }`。
- **加入黑名单**：写入永久黑名单，之后该 Peer 的发布/组网请求会被拒绝
  （发布方看到“已被服务器拒绝”），直到从黑名单移除。

## IPC / 远程命令

IPC 命令：

```text
get_access_control
set_access_control { blacklist_enabled, whitelist_enabled }
list_whitelist
add_whitelist { peer_id, reason }
remove_whitelist { peer_id }
disconnect_peer { peer_id }   # 仅断开，不拉黑
```

Web Server 经 Signal 下发到客户端的命令：

```text
access_control_status
access_control_set <blacklist|whitelist|off>
whitelist_list
whitelist_add <peer_id>
whitelist_remove <peer_id>
```

黑名单原有命令保持不变。

## 添加/删除/修改功能后的要求：
- **脚本更新** 检查项目 scripts 和 client-gui/scripts 目录内的脚本，做修改或者添加，保证可用性并实时保持更新。
