# 企业级审计日志

审计日志分为控制面与服务端本地两层。写入路径都使用**有界队列 + 后台 worker**：
业务请求只做一次非阻塞入队，SQLite 落盘失败或队列满不会阻塞控制通道、视频、
音频或文件传输。

## 1. 数据模型与 Schema

公共模型在 `shared_control::models::AuditLog`：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `id` | INTEGER | 自增主键 |
| `timestamp` | INTEGER | Unix 秒 |
| `actor_id` | TEXT | 管理员账号或上报 Peer ID |
| `actor_ip` | TEXT | 请求来源 IP |
| `event_category` | TEXT | `auth` / `user` / `service` / `tunnel` / `node` / `policy` / `acl` / `admin` |
| `action` | TEXT | 例如 `login`、`server.register`、`acl.command` |
| `target` | TEXT | 被操作对象（账号、Peer、服务 ID 等） |
| `status` | TEXT | `success` / `failure` / `denied` |
| `details` | JSON | 不含密码、Token 或请求正文的结构化上下文 |

控制面 `audit_logs` 表和三个索引在首次启动时自动创建：

- `idx_audit_logs_timestamp`
- `idx_audit_logs_actor_id`
- `idx_audit_logs_event_category`

客户端业务库使用同名 `audit_logs` 表，并额外有 `uploaded` 字段用于商业版增量上报。

## 2. 控制面写入与查询

### 环境开关

```bash
# 默认开启；设为 0/false/off 后不记录任何控制面审计事件
TAROMESH_AUDIT_ENABLED=0

# 可选：服务端保留天数（默认不自动清理）
TAROMESH_AUDIT_RETENTION_DAYS=180
```

客户端另有：

```bash
TAROMESH_AUDIT_ENABLED=0          # 关闭本地审计
TAROMESH_AUDIT_UPLOAD=1           # 强制开启商业版上报
TAROMESH_AUDIT_UPLOAD_INTERVAL=300
TAROMESH_AUDIT_BATCH_SIZE=100
```

### 自动记录

受保护管理面的 `POST` / `PUT` / `DELETE` 请求由审计中间件自动记录，包括
被 `require_admin` 拒绝的 401/403 尝试。记录内容不包含请求正文，避免密码、
Token 进入审计库。

登录、Signal 注册、Server 节点注册、被动服务注册、用户注册和 Peer 绑定在
对应业务处理函数中显式记录。

### 查询 API（仅 Admin）

```http
GET /api/v1/audit/logs?from=1700000000&to=1800000000&event_category=auth&actor_id=admin&page=1&page_size=50
Authorization: Bearer <admin-session-token>
```

支持过滤：

- `from` / `to`：Unix 秒时间范围
- `actor_id`
- `event_category`
- `action`
- `status`
- `target`
- `page` / `page_size`（默认 1 / 50，最大 500）

响应：

```json
{
  "items": [
    {
      "id": 1,
      "timestamp": 1790000000,
      "actor_id": "admin",
      "actor_ip": "127.0.0.1",
      "event_category": "auth",
      "action": "login",
      "target": "admin",
      "status": "success",
      "details": { "role": "Admin" }
    }
  ],
  "total": 1,
  "page": 1,
  "page_size": 50
}
```

非管理员（即使是已登录的 Free/VIP 用户）访问查询或导出接口返回 **403**；
无有效票据返回 **401**。

### CSV 导出

```http
GET /api/v1/audit/logs/export?event_category=auth
Authorization: Bearer <admin-session-token>
```

返回 `text/csv; charset=utf-8`，列顺序为：

```text
id,timestamp,actor_id,actor_ip,event_category,action,target,status,details
```

导出同样受 Admin 权限和过滤条件约束，单次最多 100000 行。

## 3. 客户端本地审计

普通版在本地记录关键事件，并在 client-gui 的「审计日志」页查看：

- P2P 隧道建立/关闭（`tunnel`）
- 被动/发布/访问服务状态变化（`service`）
- 服务生命周期动作
- 本地身份冲突

本地最多保留 **5 天**，由后台维护任务每小时清理。写入走
`AuditSink` 有界队列（4096），队列满时丢弃事件并告警，不等待磁盘 I/O。

## 4. 商业版安全上报

商业版配置：

```ini
[Audit]
enabled=1
upload_enabled=1
upload_interval_secs=300
batch_size=100
```

客户端通过已有 Signal/控制面 WebSocket 中转调用
`POST /api/v1/audit/ingest`。该路径在 Signal 的精确白名单内，Signal 从已鉴权
连接注入 `X-Peer-Id`；请求体同时携带 `token`（客户端 `user_token`）。Web
Server 校验 token 归属账号与该 Peer 的用户绑定一致，拒绝未绑定设备、伪造
`peer_id` 或错误 token。服务端把 `peer_id` 作为 `actor_id`，账号写入
`details.account`，不信任客户端自报的 actor 身份。

上报是独立周期任务，不占用控制/视频/音频/文件传输循环；本地写入也只做有界
队列 `try_send`，队列满时丢弃并告警，绝不让磁盘 I/O 阻塞传输。成功后只把对应
本地 `uploaded` 置 1，失败下轮重试。

## 5. 验证

- `shared_control` schema/model 单元测试
- Web Server 存储层过滤/分页/导出测试
- 客户端本地队列/5 天清理测试
- E2E：管理员查询 200、未登录 401、普通用户 403、CSV 导出 200
- `cargo test --workspace` 与三级 SaaS E2E
