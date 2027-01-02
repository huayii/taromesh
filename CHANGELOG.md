**English** | [简体中文](CHANGELOG.zh-CN.md)

---

# Changelog

All notable changes to TaroMesh are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versioning follows
[Semantic Versioning](https://semver.org/).

> 0.2.x is evolving quickly: protocols, configuration, IPC, and database schemas may
> change. Back up `config.ini`, SQLite databases, and certificates before upgrading, and
> read the upgrade notes for the target version.

## [Unreleased]

### Fixed

- OpenWrt mesh now performs source translation in both directions: besides
  mesh→LAN, LAN hosts reaching a peer through the mesh are masqueraded to the
  local virtual IP on the mesh egress. This fixes hosts behind two OpenWrt
  devices being unable to ping or reach each other while the routers themselves
  can. fw4 `config nat` rules now use the correct egress zones (`lan` and
  `taromesh`).

### Planned

- See [`ROADMAP.md`](ROADMAP.md).

## [0.2.1] - 2027-01-01

### Fixed

- Simultaneous SDP Offers from both peers no longer corrupt the WebRTC session
  role and SDP generation. A stable peer-ID order selects the single initiator;
  the other side withdraws its Offer, rebuilds as the answerer, and ignores late
  or crossed Answers. This fixes mesh and remote-desktop connections that stayed
  in ICE `Checking` and repeatedly logged `Mid in answer is not in offer` and
  TURN `ChannelBind 403`.
- Legacy peers that still send Offers can now connect to an upgraded peer.
  All nodes should upgrade: two unpatched peers remain affected.

> 0.2.1 supersedes 0.2.0. The 0.2.0 release artifacts were built before this
> fix and should not be treated as fixed clients.

## [0.2.0] - 2027-01-01

### Added

- Multi-form automatic updates: artifacts are selected by platform, architecture,
  runtime, install kind and package variant, and local downloads use stable artifact IDs.
- Installer and portable update flows with same-version coexistence, user-data snapshots,
  rollback, and automatic GUI relaunch.
- Cross-platform update checks and release plumbing for desktop packages, Android APKs,
  iOS store links, and OpenWrt packages and firmware.
- OpenWrt packages now carry runtime metadata (`openwrt-18.06`, `openwrt-19.07`,
  `openwrt-23.05`), preinstall runtime guards, and the HTTPS update dependencies.

### Fixed

- PostgreSQL startup migration creates the multi-form artifact index only after the
  runtime columns exist, preserving existing update artifact rows.
- OpenWrt fw3 SNAT includes set `reload='1'`, so mesh-to-LAN SNAT rules are restored
  after a firewall reload.
- Legacy migration resource downloads keep their original route instead of being
  filtered out by the multi-form artifact selector.
- HC-G60 23.05 source builds select a single libustream provider and inject their
  update runtime instead of leaving the package metadata empty.
- Migration scripts preserve a previously bound user token and retry opkg installs with
  status verification for ip-full and libustream.

---

## [0.1.1] - 2026-11-28

**First public open-source release.** Released under AGPL-3.0-only.

### Added

- **Remote desktop (`_rdp`)**: 9-digit mesh ID + password; control / video / audio / file
  on four independent channels; JPEG, H.264, H.265, VP8, VP9, AV1; hardware encoding with
  software fallback; multi-monitor, top-level window, camera, clipboard (text +
  files/folders), shared whiteboard, microphone audio, file transfer.
- **Virtual mesh**: WireGuard mesh with automatic `100.64.0.0/10` virtual IPs; allowed
  subnets (CIDR), mesh history, active/passive views, P2P / TURN link indicator.
- **NAT traversal**: self-hosted ICE / STUN / TURN; P2P first, TURN fallback; relay-only
  and multiple clients sharing a TURN server.
- **Multi-transport data plane**: QUIC bidirectional streams + DATAGRAM first, SCTP /
  WebRTC fallback; per-service isolation, backpressure and in-flight accounting.
- **Port publishing**: TCP / UDP / HTTP(S) through a server node's public entry; wildcard
  domains for HTTP(S).
- **Control plane**: `web-server` (HTTP API + SQLite + built-in `/ws`) and optional
  `signal`; standalone two-tier deployments no longer need a separate Signal server.
- **Platforms**: Windows / Linux / macOS desktops, iOS / Android controllers, OpenWrt
  nodes, Linux static musl server (`clientd` + `client-web`).
- **Operations**: auto-update, custom branding, users / policies / VIP, audit logs,
  allow/deny lists, TLS, internal API shared secret, peer signatures.
- **Internationalization**: Chinese / English across desktop, mobile, and the web console.
- **Build system**: unified `scripts/build.ps1`; per-platform scripts for Windows / Linux /
  macOS / iOS / Android / OpenWrt; artifacts under `dist/<platform>/`; single version
  source of truth.
- **Documentation**: README, CONTRIBUTING, SECURITY, CODE_OF_CONDUCT, ROADMAP, CHANGELOG,
  `.editorconfig`, and open-source repository cleanup.

### Changed

- **Rebrand**: NodeDock → **TaroMesh** across platforms, binaries, service names,
  directories, and environment variables. External infrastructure domains
  `*.nodedock.dev` / `*.nodedock.net` remain in use as expected.
- **Standalone deployment**: two-tier mode drops the standalone Signal dependency;
  `web-server` includes `/ws`.
- **Web console / website**: blue-white theme, dark mode, remote-access positioning; avoid
  VPN / proxy / cross-border wording.
- **OpenWrt**: split into arm64 and mipsel packages; web UI authentication and router
  features.
- **Build artifacts**: unified under `dist/`; Linux server defaults to musl static with no
  RDP.
- **Dependencies**: str0m 0.24, quinn 0.11, sctp-proto 0.9; local patches remain in
  `vendor/`.
- **Open-source distribution**: added `scripts/export-open-source.ps1`; the Signal server,
  internal debugging / environment notes, internal E2E scripts, and certificates / keys
  are excluded from the public tree.
- **Comment cleanup**: removed historical decisions, dates, and incident notes; kept
  concise current explanations and functional directives. Also removed real accounts,
  internal addresses, and test passwords from examples.

### Fixed

- Fixed TURN relay permission cascading, WireGuard failing over pure TURN, and Windows
  inbound failures.
- Fixed embedded TURN idle timeout and failure to reallocate after relay disconnect.
- Fixed TURN address resolution preferring IPv4 to avoid connecting to the wrong address
  family for dual-stack domains.
- Fixed `clientd` exiting when signaling restarts (`UnexpectedEof` / `BrokenPipe` are now
  treated as transient).
- Fixed `service-installer` generating invalid systemd units with relative paths.
- Fixed macOS Network Extension App Nap, utun renaming, and IPC permission issues.
- Fixed mesh transit→direct switching deleting direct routes and causing 100% packet loss.
- Fixed blurry text with H.264 hardware decoding; added clarity-first / smoothness-first
  modes.
- Fixed peer online / reconnect latency (adaptive refresh + no backoff on first signaling
  connection).
- Fixed large-file throughput collapse under packet loss (SCTP fragmentation / QUIC flow
  control / backpressure).
- Fixed OpenWrt fw4 firewall, duplicate Wi-Fi relay, and blank diagnostics.

### Security

- Added `X-Internal-Token` shared secret to `/api/v1/internal/*` (constant-time
  comparison, fail-closed).
- Management endpoints now require admin for both reads and writes; fixed ordinary users
  reading global node / user data.
- Removed public default credentials: `admin` and `system_server` are randomly generated
  when unset and printed once at startup; legacy public defaults are rotated.
- Added `X-Peer-Signature`; the web server no longer trusts client-supplied `X-Peer-Id`.
- File transfer is restricted to the `shared_dir` root; absolute paths, `..`, and escaping
  symlinks are rejected.
- Removed the hardcoded internal default TURN address to avoid cross-server relay
  mismatches.

### Known limitations

- No dedicated rate limiting for 9-digit ID lookup / allocation yet; add it at the front
  proxy if public.
- Auto-update relies on HTTPS + SHA-256; artifact signature verification is still planned.
- macOS host is subject to TCC; grant Screen Recording / Accessibility in a logged-in
  session.
- iOS / Android are controller-only; no host mode yet.
- Linux Wayland covers GNOME Mutter; pure wlroots (Sway, etc.) is not wired yet.
- Remote-desktop audio currently carries the host microphone only; system playback
  (loopback) is not captured.
- 0.1.x protocols / config / IPC may change; cross-version compatibility is not
  guaranteed.

---

## [0.1.0] - 2026-11-27

Internal milestone, **not publicly released**. Highlights:

- End-to-end remote desktop, mesh, and port publishing;
- Windows / Linux / macOS / iOS / Android / OpenWrt builds;
- Control plane, accounts, branding, audit, and access control;
- QUIC data plane with SCTP fallback;
- Auto-update and a single version source of truth;
- First security hardening batch (internal API auth, management RBAC, random default
  credentials).

See `git log` for earlier history.

---

## Upgrade notes

### 0.1.0 → 0.1.1

- Brand and binary names changed from NodeDock to TaroMesh. Migrate old service names /
  directories with `scripts/migrate-nodedock-to-taromesh.ps1` / `.sh`.
- For standalone deployments, point the client's `[Service] control_server_url` at your
  own `web-server`; a separate Signal server is no longer needed.
- After upgrading an existing deployment, the public default `system_server` token is
  rotated automatically. Server nodes registered with `--user-token` must use the new
  token (or configure a fixed value in advance).
- Back up the SQLite database and `config.ini` before upgrading.

[Unreleased]: https://github.com/taromesh/taromesh/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/taromesh/taromesh/releases/tag/v0.1.1
[0.1.0]: https://github.com/taromesh/taromesh/releases/tag/v0.1.0
