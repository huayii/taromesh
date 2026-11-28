cd docker/certs

【证书必须显式声明 CA:FALSE 与 SAN，否则 rustls 客户端一律拒绝】
  openssl req -x509 -newkey rsa:2048 -nodes \
    -keyout turn_server.key -out turn_server.crt -days 365 -sha256 \
    -subj "/CN=turn.example.com" \
    -addext "basicConstraints=CA:FALSE" \
    -addext "keyUsage=digitalSignature,keyEncipherment" \
    -addext "extendedKeyUsage=serverAuth" \
    -addext "subjectAltName=DNS:turn.example.com,IP:192.0.2.149"

  为什么不能只用 `openssl req -x509 -newkey ... -subj "/CN=..."`：
  默认签出的证书 Basic Constraints 是 CA:TRUE。浏览器会容忍，但 rustls
  硬性拒绝，报 invalid peer certificate: CaUsedAsEndEntity —— Rust 写的
  TURN 客户端连不上、浏览器却能连，极易误判成网络或防火墙问题。
  同时必须用 subjectAltName 覆盖实际连接的 IP，否则主机名校验失败。

  自检（两个 md5 必须一致）：
    openssl x509 -noout -modulus -in turn_server.crt | openssl md5
    openssl rsa  -noout -modulus -in turn_server.key | openssl md5
    openssl x509 -in turn_server.crt -noout -text | grep -A2 'Basic Constraints\|Subject Alternative'

启动：
docker compose up -d

（等价的手工写法。注意命令里没有 --external-ip：
docker run -d \
  --name taromesh-coturn \
  --network=host \
  --restart=unless-stopped \
  -v /opt/coturn/turnserver.conf:/etc/coturn/turnserver.conf:ro \
  -v /opt/coturn/certs:/etc/coturn/certs:ro \
  coturn/coturn:4.14-alpine \
  --log-file=stdout
）

【turnserver.conf 里不要配 log-file】
  容器内 coturn 以 nobody 运行，/var/log 属 root，写文件必然失败：
    ERROR: Cannot open log file for writing: /var/log/turn_YYYY-MM-DD.log
  该错误会让 TLS 监听（依赖 cert/pkey 初始化）被整体跳过，症状是"重启后
  只有 3478 在听、443 消失"，很容易被误判成证书问题。
  日志写 stdout 交给 docker logs 收集即可；确需文件日志就挂载可写目录
  （docker-compose.yml 加 `- ./logs:/var/log`）并确保属主对 nobody 可写。

端口说明：
  3478 = 纯 TURN，UDP 与 TCP 都监听，URL 为 turn:主机:3478?transport=udp
  443  = TURN over TLS（即 TURNS），URL 为 turns:主机:443?transport=tcp
         用 turnserver.conf 的 cert/pkey 握手加密，作用是蹭 HTTPS 端口
         绕过企业防火墙/DPI；握手有一次性开销，之后吞吐与 3478 相同。
         中继搬运的始终是已由 DTLS 加密的 WebRTC 载荷，本身明文与否不影响
         业务机密性。

注意（多客户端共用同一 TURN 的场景）：
  不要传 --external-ip。该镜像（coturn 4.14，2026-06 构建）带防环检查，
  CreatePermission 的目标 IP 命中自身对外宣告的中继 IP 时直接回 403 且无
  reason。多个客户端从同一服务器分配中继时，各自拿到的是同一个中继 IP
  （仅端口不同），互授权限必然撞上该检查，纯中继建链失败。不配 external-ip
  时中继地址落在服务器内网 IP（192.0.2.149），检查不命中，权限可正常
  建立。写成 external-ip=192.0.2.149 等于没写，规避不了。
  代价是失去公网可达性——互联网客户端改走 STUN 打洞或直连。
  复现与验证见仓库根目录 scripts/dev/tmp_turn_probe.py（UDP）与 scripts/dev/tmp_turn_probe_tls.py（TLS）。