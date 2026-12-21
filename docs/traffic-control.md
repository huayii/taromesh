# 节点流量控制使用说明

节点流量控制用于限制**经过本节点转发的发布服务**的速率和每日流量额度。规则保存在运行 `clientd` 的节点本地，由 `clientd` 在转发路径上执行；`client-web` / 桌面端只是管理界面，不会自己执行规则。

> 适用范围：只对经本节点转发的 **TCP / HTTP(S) / WS(S)** 发布服务生效。UDP 发布、直连 P2P、RDP、9 位 ID 被动访问会话不在本功能计量/限速范围内。

---

## 1. 启用与配置

### 1.1 `config.ini` 开关

```ini
[Traffic]
## 留空 = 按 [Service] mode 默认：mode=server 默认开启，mode=normal 默认关闭且界面不显示入口。
## 显式写 1 = 任何模式都开启；写 0 = 任何模式都关闭。修改后需重启后台服务。
enabled=
```

- `mode=server` 且未写 `[Traffic] enabled`：流量控制默认开启。
- `mode=normal` 且未写 `[Traffic] enabled`：流量控制默认关闭，管理界面左侧不显示「流量控制」入口。
- 显式 `enabled=1/0` 可覆盖模式默认值。
- 环境变量 `TAROMESH_TRAFFIC=0/1` 可临时覆盖配置（便于测试/运维）。
- 也可以在管理界面「设置 → 核心功能模块」勾选「流量控制（发布限速与每日额度）」；未手动改过该项时不会写入显式值，仍保留按 `mode` 取默认的语义。
- **关闭状态下**：守护进程不启动流量维护任务/VIP 查询、不创建流量句柄、不观测 peer、拒绝修改规则；已保存的规则文件保留，重新启用并重启后恢复。
- 生效/修改开关需要重启后台服务（`clientd`）。

### 1.2 文件位置

规则和用量存在 `clientd` 数据目录（与 SQLite 数据库同目录）：

- `traffic-rules.json`：规则列表（JSON 数组）。
- `traffic-rules.usage.json`：额度用量，按 UTC 日保留最近 7 天。

文件损坏时会自动改名为 `*.corrupt-<时间戳>` 隔离并留证，守护进程以空状态启动，不会因为坏文件起不来。

### 1.3 在哪个节点配置

规则是**节点本地**的。典型场景：发布方把服务发布到 Server 节点，在 **Server 节点的「流量控制」页面**配置规则，限制的是发布方。此时规则里的 `peers` 是发布方 Peer ID。

9 位 ID 被动访问、UDP 发布等路径不走这里的发布流量计量。

---

## 2. 管理界面使用

打开 `client-web`（默认 `http://<主机>:7081`）或桌面端，进入左侧「流量控制」。

### 2.1 观测与筛选

页面顶部列出已观测到的 peer，以及当日流量、平均速度和 VIP 身份（VIP 来自控制面，由本节点缓存）：

- 按 Peer ID、身份（全部/VIP/非 VIP）、当日流量 ≥ GB、平均速度 ≥ Mbps 筛选。
- 观测独立于规则开关：即使当前没有任何规则，只要发布方已对本节点发起过发布请求，列表也会显示该 peer（流量显示为 0，之后随转发增长）。

### 2.2 批量应用（简单场景）

1. 勾选需要限制的客户端。
2. 填写「基础限速 Mbps」「每日额度 GB」「超额后 Mbps」。
3. 点击「批量应用」。

效果：为每个勾选的 peer 生成一条独立规则：

- ID 为 `ui-peer-<peerId>`，同名规则会被替换；
- 选择条件仅 `peers: [peerId]`，方向 `both`；
- 基础限速留空 = 不限；每日额度留空 = 不限；
- 只作用于**当前勾选的 peer**，以后新出现的 peer 不会自动套用（需要自动/VIP/域名规则请用规则表单或高级 JSON）；
- 批量应用与后续编辑的规则共用同一个规则集合，保存时会做版本冲突校验。

### 2.3 规则表单（推荐）

在「现有规则」旁点击「添加规则」，或用某条规则右侧的「编辑」，通过表单生成规则 JSON，无需手写 JSON：

| 表单项 | 对应 JSON | 说明 |
|---|---|---|
| 规则 ID | `id` | 必填，集合内唯一；用于用量记账，修改 ID 相当于新建规则 |
| 方向 | `direction` | `both`（双向）、`upload`（发布方→访问者，上行）、`download`（访问者→发布方，下行） |
| 身份 | `selector.vip` | 任意（不写）/仅 VIP（`true`）/仅非 VIP（`false`）。VIP 由控制面账号角色认定 |
| 对象 Peer | `selector.peers` | 逗号/空格/换行分隔，多个是「或」；留空不限 |
| 服务 ID | `selector.services` | 同上，对应发布服务 ID |
| 域名 | `selector.domains` | 支持 `example.com`（精确）和 `*.example.com`（仅子域名，不含裸域）；按发布绑定域名集合匹配 |
| 目标 IP 网段 | `selector.destination_ips` | CIDR，如 `10.0.0.0/8`、`127.0.0.1/32`；在发布方节点按真实本地目标匹配 |
| 基础限速 | `base_rate_kbps` | 留空 = 不限；可选 Mbps 或 kbps；与额度是否用完无关始终生效 |
| 每日额度 | `daily_quota.bytes` | 留空/0 = 不限；支持 B/KB/MB/GB（按 1024 换算），按 UTC 自然日累计 |
| 额度用完后 | `daily_quota.exceeded` | 「降速到」→ `{ "throttle": { "kbps": N } }`；「禁止新连接」→ `"block_new_flows"` |
| 超额后速率 | `daily_quota.exceeded.throttle.kbps` | 仅「降速到」时需要，必须 > 0；可选 Mbps/kbps |
| 启用 | `enabled` | `true` 生效；`false` 保留规则但不参与编译 |

保存时表单会校验必填、数字范围、CIDR/域名格式和规则 ID 重复；保存成功后自动更新下方「高级：完整规则 JSON」，再整体提交到 `clientd`。

### 2.4 高级：完整规则 JSON

表单生成的 JSON 可以在「高级：完整规则 JSON」里查看；折叠区域内仍保留文本框，可直接粘贴/批量编辑后点击「保存完整规则」。保存为**整体替换**（不是追加）。所有字段与示例见下一节。

---

## 3. 规则 JSON 字段详解

一条规则（`traffic_policy::Rule`）：

```json
{
  "id": "peer-client-a",
  "enabled": true,
  "selector": {
    "peers": ["client-a"],
    "services": ["svc-http"],
    "domains": [{ "exact": "api.example.com" }, { "subdomain_of": "example.com" }],
    "destination_ips": ["10.0.0.0/8"],
    "vip": false
  },
  "direction": "both",
  "base_rate_kbps": 2000,
  "daily_quota": {
    "bytes": 10737418240,
    "exceeded": { "throttle": { "kbps": 512 } }
  }
}
```

| 字段 | 类型 | 必填 | 说明 |
|---|---|---|---|
| `id` | string | 是 | 规则 ID；同一接口提交重复 ID 且内容不同会被拒绝，内容完全相同合并为一条 |
| `enabled` | bool | 否，默认 `true` | `false` 时规则完全不生效，但仍保存 |
| `selector` | object | 否，默认 `{}` | 空对象 = 匹配所有对象；详见下方组合语义 |
| `selector.peers` | string[] | 否 | 对象 Peer ID 列表（节点视角：Server 节点上为发布方） |
| `selector.services` | string[] | 否 | 发布服务 ID 列表 |
| `selector.domains` | array | 否 | `{ "exact": "域名" }` 或 `{ "subdomain_of": "父域" }`；大小写不敏感、忽略末尾点；`subdomain_of` 不匹配父域本身 |
| `selector.destination_ips` | string[] | 否 | CIDR 文本（`IP/前缀`），只匹配同 IP 族；发布方节点按实际解析的本地目标地址匹配，Server 节点不信任发布方自报地址，因此该字段只在发布方节点生效 |
| `selector.vip` | bool/null | 否 | `true`/`false` 限 VIP/非 VIP；`null`/省略不限。VIP 由控制面账号角色决定，节点只缓存 |
| `direction` | `"upload"`/`"download"`/`"both"` | 否，默认 `"both"` | 相对**发布方**：发布方→访问者 = `upload`，访问者→发布方 = `download` |
| `base_rate_kbps` | number/null | 否 | 基础速率上限，单位 **kbps（千比特/秒）**；`null`/省略 = 不限；不允许 0（关闭请用 `enabled=false` 或 `null`） |
| `daily_quota` | object/null | 否 | 每日额度；`null`/省略 = 不限。`bytes` 为字节数（u64）；`bytes=0` 会立即视为已用完 |
| `daily_quota.exceeded` | object 或 string | 当有额度时必填 | 超额动作：`{ "throttle": { "kbps": N } }`（N>0）或 `"block_new_flows"` |

### 3.1 选择条件组合语义

- 不同类别之间是 **AND**：例如同时写 `peers` 与 `services`，必须 peer 命中且服务命中。
- 同一类别的数组内是 **OR**：`peers: ["a","b"]` 命中任意一个。
- 某一类别为空/省略表示「这一类不限」。
- 所有类别都为空 → 命中所有对象。
- `domains` 匹配的是发布**绑定的域名集合**（内置 `<cname>.<服务器域名>` 与自定义域名），不是 HTTP 请求的 Host；一个发布绑定多个域名时，规则命中其中任一绑定域名就会作用于该发布的全部流量。
- `destination_ips` 只在发布方节点有真实目标地址可供匹配；在 Server 节点配置该字段不会生效（避免信任发布方自报的本地地址）。

### 3.2 单位与精度

- 速率 `kbps` 是 **千比特/秒**：`1 kbps = 125 B/s`，`1 Mbps = 1000 kbps = 125000 B/s`。
- 允许的最大突发为当前速率的 **1 秒**流量；随后按桶速率匀速放行。
- 表单里的额度单位 B/KB/MB/GB 按 1024 换算；批量输入框的 GB 同样按 1024³ 换算，与页面显示一致。
- 额度按“交给下游的载荷字节”记账，不含协议头/隧道封装开销；上行在帧交给发送队列后计数，下行在写入本地目标后计数。

### 3.3 多条规则如何叠加

- 所有启用且命中的规则同时生效。
- **速率**：每条命中规则各自有一个共享令牌桶（键为「规则 + peer + 方向」），连接必须同时通过所有命中的桶；等效速率上限是各规则速率的最小值。
- **额度**：每条命中规则独立累计、独立扣减；同一笔字节会记入所有命中的规则，每条规则各自的 `daily_quota.bytes` 都单独检查，互不合并。
- **动作**：任一命中规则触发 `block_new_flows` 都会禁止新连接；触发 `throttle` 的规则会收紧对应规则的桶速率。

### 3.4 聚合维度（重要）

- **限速**：按「规则 + peer + 方向」共享，**跨服务、跨连接**合计。给一个 peer 配 10 Mbps，它发布的所有服务共享这 10 Mbps；上行和下行各有一份桶（`direction=both` 时两个方向各自最多 10 Mbps）。
- **每日额度**：按「规则 + peer + UTC 日」累计，**同一规则的上下行共用一份额度**，跨服务合并。
- **日切**：按 UTC 自然日，即**北京时间每天 08:00 重置**（不是本地 00:00）。
- **禁止新连接**只阻止之后新建立的连接；已建立连接继续传输。**降速**会在下一次发送数据块时对已有连接生效，无需重连。
- 额度为软上限：单条连接跨过上限的那个数据块（≤64 KiB/方向）可能完整发出，超出部分最多一个数据块；从下一块起执行超额动作。
- 删除规则后其当日已用额度仍保留 7 天：页面在规则不存在时不再显示，但用相同 `rule.id` 重新创建后会继续累计，防止通过“删除再建同名规则”重置额度。修改同一 ID 的规则定义也会沿用当日已用额度。

---

## 4. 常用示例

### 4.1 对某个发布方：基础 2 Mbps，每日 10 GB，超额降到 512 kbps

```json
[
  {
    "id": "peer-client-a",
    "enabled": true,
    "selector": { "peers": ["client-a"] },
    "direction": "both",
    "base_rate_kbps": 2000,
    "daily_quota": {
      "bytes": 10737418240,
      "exceeded": { "throttle": { "kbps": 512 } }
    }
  }
]
```

### 4.2 超过额度后禁止新连接

```json
[
  {
    "id": "block-over-quota",
    "enabled": true,
    "selector": { "peers": ["client-a"] },
    "direction": "both",
    "base_rate_kbps": null,
    "daily_quota": { "bytes": 5368709120, "exceeded": "block_new_flows" }
  }
]
```

### 4.3 仅限制非 VIP 的下载

```json
[
  {
    "id": "non-vip-download",
    "enabled": true,
    "selector": { "vip": false },
    "direction": "download",
    "base_rate_kbps": 1024,
    "daily_quota": null
  }
]
```

### 4.4 按域名限制某个 HTTP 发布

```json
[
  {
    "id": "domain-quota",
    "enabled": true,
    "selector": {
      "domains": [{ "exact": "abc12.example.com" }, { "subdomain_of": "example.com" }]
    },
    "direction": "both",
    "base_rate_kbps": null,
    "daily_quota": { "bytes": 1073741824, "exceeded": { "throttle": { "kbps": 256 } } }
  }
]
```

### 4.5 只限制某个服务 + 目标 IP 网段

```json
[
  {
    "id": "svc-ip-limit",
    "enabled": true,
    "selector": {
      "services": ["traffic-tcp"],
      "destination_ips": ["127.0.0.1/32"]
    },
    "direction": "upload",
    "base_rate_kbps": 500,
    "daily_quota": null
  }
]
```

---

## 5. 界面/接口与管理约定

- 页面上的规则保存是整体替换；服务端带 `expected_revision` 乐观并发校验，两个管理员同时编辑时旧版本保存会报错，需要刷新后再改。
- 观测/用量/速度每 5 秒自动刷新，不覆盖正在编辑的规则表单或 JSON 文本；也可点「刷新」。
- VIP 信息来自控制面 `/api/v1/peers/roles`，节点只缓存；查询失败保留上次结果，控制面明确不返回的 peer 会撤销 VIP 判定。仅支持该接口的控制面才能提供 VIP 自动规则。
- 管理 API（经 `client-web` 的 `POST /api/call`，需登录会话）：

  | 命令 | 用途 |
  |---|---|
  | `{"cmd":"list_traffic_rules"}` | 返回 `rules`、`revision`、`enabled` |
  | `{"cmd":"replace_traffic_rules","rules":[...],"expected_revision":N}` | 整体替换规则（`expected_revision` 可省略，省略则不校验版本）；成功返回新 `rules`/`revision` |
  | `{"cmd":"traffic_usage"}` | 返回 `usage`（命中规则的额度用量）与 `peers`（观测流量/平均速度） |
  | `{"cmd":"list_traffic_vip_peers"}` | 当前缓存的 VIP peer 列表（只读） |

- 本机 `ipc-probe` 也可直接调试：`traffic-rules`、`replace-traffic-rules '<JSON>'`、`traffic-usage`、`traffic-vip-peers`。
- 关闭流量控制时保存规则会返回错误；规则文件不会被删除。

---

## 6. 已知边界

- 只处理 TCP / HTTP(S) / WS(S) 发布；UDP 发布不计量不限速；直连 P2P、RDP 等不经过本功能。
- 目标 IP 规则只在发布方节点生效；Server 节点的域名规则按绑定域名集合匹配。
- 日切为 UTC 00:00（北京时间 08:00）。
- 额度是软上限，允许一个数据块尾差。
- 限速与用量为进程内实时状态，规则/用量持久化有约 1 秒检查点窗口；服务异常退出最多损失最后约 1 秒用量计数。
