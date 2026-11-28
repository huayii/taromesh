**English** | [简体中文](ROADMAP.zh-CN.md)

---

# TaroMesh Roadmap

> Last updated: 2026-11-28
>
> This is a **directional** roadmap, not a promise or contract. Items are ordered by
> priority and community demand; **no fixed release dates** are attached. Versions, scope,
> and order may change based on feedback, test results, and security needs.

---

## Vision

Make it possible for individuals and small teams to **own and control their remote-access
infrastructure**:

- no dependency on a single vendor's account, servers, or subscription;
- traffic stays on your devices and networks by default, P2P first;
- the control plane can be self-hosted with one command or one small server;
- desktops, phones, and routers can all be nodes;
- performance and security are hard requirements, not marketing words.

TaroMesh is not trying to be "a bigger consumer VPN"; it is aiming to be **auditable,
self-hostable, cross-platform remote-access and mesh infrastructure**.

---

## Design principles

Every roadmap item must respect:

1. **Transport efficiency first**: do not sacrifice mesh / RDP throughput, latency, packet
   loss, or CPU usage.
2. **Clean data plane**: no synchronous disk I/O, blocking waits, or unbounded allocation
   on per-packet / per-frame paths.
3. **Droppable side paths**: audit, statistics, and logs use bounded queues + background
   workers + `try_send`.
4. **Platform consistency**: implement the same feature on every platform where it exists,
   with the same defaults and interactions.
5. **Secure defaults**: deny by default, random credentials, least privilege, explicit
   configuration.
6. **Self-hosting first**: the official service is an optional host, not the only entry.
7. **Rollback-friendly**: every config, database, and upgrade path should be reversible.

---

## Current state (0.1.x)

### Delivered

- 9-digit ID remote desktop: four channels, JPEG / H.264 / H.265 / VP8 / VP9 / AV1, files,
  clipboard, audio, whiteboard, camera.
- WireGuard virtual mesh: virtual IPs, allowed subnets, history, allow/deny lists.
- P2P / TURN traversal: QUIC first, SCTP fallback.
- TCP / UDP / HTTP(S) port publishing.
- Self-hosted control plane: `web-server` + optional `signal`; two-tier mode does not need
  Signal.
- Windows / Linux / macOS desktops, iOS / Android controllers, OpenWrt, Linux static
  server.
- Auto-update, custom branding, RBAC, audit logs, Chinese/English UI.
- Cross-platform build scripts and baseline CI (fmt / clippy / test / frontend / macOS /
  iOS cross-check).

### Known gaps

- No dedicated rate limiting for 9-digit ID lookup / allocation.
- Update artifact signature verification is not enforced yet.
- CI clippy is not `-D warnings`; E2E is not in CI.
- iOS / Android are controller-only; Android host is not implemented.
- macOS host is subject to TCC and requires manual permissions.
- Linux Wayland covers GNOME Mutter only; pure wlroots is not wired.
- Remote-desktop audio is microphone-only; no system playback.
- English documentation and API reference are incomplete.
- No formal release artifacts, SBOM, or reproducible build process yet.

---

## Milestones

| Milestone | Theme | Status | Focus |
|---|---|---|---|
| **0.1.x** | Usable and open source | ✅ In progress | Core features, cross-platform, first public release |
| **0.2** | Deployable and maintainable | 🚧 Next | One-click self-hosting, CI / releases, security hardening, docs |
| **0.3** | Performance and experience | 📋 Planned | Adaptive RDP, QUIC tuning, mobile parity, scale |
| **0.4** | Ecosystem and integration | 💡 Ideas | API / SDK, SSO, observability, enterprise features |
| **1.0** | Stable | 🎯 Long term | Protocol freeze, LTS, security audit, compatibility promises |

Legend: ✅ delivered / 🚧 in progress / 📋 planned / 💡 idea / 🎯 long-term goal

---

## 0.2 — Deployable and maintainable

**Goal**: a new user can complete a self-hosted deployment in 30 minutes without reading
the source, and can upgrade and roll back safely.

### Deployment and operations

- [ ] One-click self-hosting: Docker Compose (`web-server` + `clientd` + TURN + reverse
      proxy example).
- [ ] First-run wizard: admin password, control-plane URL, certificates, TURN, branding.
- [ ] Health checks and diagnostics bundle: `/healthz`, connectivity self-test, one-click
      redacted log export.
- [ ] Backup / restore / upgrade / rollback scripts and documentation.
- [ ] Better Windows service and Linux systemd installers; macOS LaunchDaemon docs.
- [ ] More OpenWrt targets and upgrade paths.

### Engineering and releases

- [ ] CI `clippy -D warnings` (clear historical warnings first).
- [ ] CI `cargo audit`, `pnpm audit`, dependency updates (Dependabot / Renovate).
- [ ] Cross-platform release artifacts: Windows / Linux / macOS / Android / OpenWrt.
- [ ] Checksums, SBOM, reproducible-build documentation.
- [ ] Windows code signing; macOS notarization docs and scripts.
- [ ] E2E in CI (at least two-node cases in Linux containers).
- [ ] Automated performance regression baselines (mesh throughput, RDP frame rate /
      latency, memory, threads).

### Security

- [ ] Rate limiting and audit for 9-digit ID lookup / allocation.
- [ ] Update artifact signature verification (Ed25519).
- [ ] Optional mTLS / per-peer keys to replace the shared internal API secret.
- [ ] Secret scanning (gitleaks / trufflehog) in CI.
- [ ] Fuzz testing for protocol parsing, file paths, and IPC.
- [ ] Security baseline checker (default credentials, open ports, certificate expiry).

### Documentation and community

- [ ] Complete English documentation (architecture, deployment, API, troubleshooting).
- [ ] API reference (OpenAPI / rustdoc).
- [ ] Deployment cookbook: single host, home, corporate intranet, cloud, pure TURN.
- [ ] Contributor guide and `good first issue` labels.
- [ ] Document release process and version compatibility policy.

---

## 0.3 — Performance and experience

**Goal**: stay stable, clear, and CPU-efficient on real networks (loss, jitter, low
bandwidth, intercontinental links).

### Remote desktop

- [ ] Adaptive bitrate based on RTT / loss / bandwidth / content complexity instead of a
      fixed 2500k CBR.
- [ ] Content-aware quality: clarity for text / code, smoothness for video.
- [ ] Broader AV1 / HEVC hardware encoding; decoder capability detection and fallback.
- [ ] 4K / high refresh rate / independent multi-monitor streams.
- [ ] IME, keyboard mapping, and shortcut conflict handling.
- [ ] System playback audio (loopback) and audio device selection.
- [ ] Resumable file transfer, compression, conflict handling, progress, and rate limits.
- [ ] Reliable transfer of large / image / rich-text clipboard content.

### Data plane

- [ ] QUIC congestion-control A/B (Reno / BBR / BBRv2) with reproducible benchmarks and
      documented defaults.
- [ ] Connection migration (Wi-Fi ↔ cellular, IP changes) and fast reconnect.
- [ ] Feasibility and experiments for multipath / multi-NIC aggregation.
- [ ] MTU discovery and fragmentation strategy for UDP services.
- [ ] Maintenance policy and eventual fate of the SCTP fallback.

### Mesh

- [ ] Full IPv6-only / dual-stack support.
- [ ] Site-to-site (subnet routing) configuration wizard.
- [ ] Larger meshes (100+ nodes) and faster route convergence.
- [ ] Node health, link quality, and automatic path selection.

### Mobile and OpenWrt

- [ ] Android host feasibility prototype (MediaProjection + input injection).
- [ ] iOS host feasibility assessment (ReplayKit / Broadcast Upload Extension + NE);
      document clearly if system limits make it infeasible.
- [ ] Mobile background keep-alive, power, and data usage optimization.
- [ ] Unified OpenWrt LuCI / native web UI experience.

---

## 0.4 — Ecosystem and integration

**Goal**: make TaroMesh fit real organizational workflows instead of being an isolated
tool.

- [ ] Public HTTP API with an OpenAPI spec; stable webhook events.
- [ ] Official SDKs (Rust / TypeScript / Python) and examples.
- [ ] SSO: OIDC / SAML; SCIM user and group sync (enterprise direction).
- [ ] Observability: Prometheus metrics, OpenTelemetry traces, structured audit export.
- [ ] Policy engine: access rules by user / device / network / time / geography.
- [ ] Session recording, watermarking, clipboard audit (enterprise compliance; mind
      privacy and performance).
- [ ] Branding and white-label: multi-tenant, custom domains, email templates.
- [ ] Plugin / extension points: auth, notifications, storage, audit backends.
- [ ] Integrations: Ansible, Terraform provider, Kubernetes Operator (idea).

---

## 1.0 — Stable

**Goal**: safe for production with clear compatibility and support commitments.

- [ ] Compatibility promises and migration tools for protocols, configuration, IPC, and
      database schema.
- [ ] Semantic versioning documentation; LTS branch and security support window.
- [ ] Third-party security audit and public report.
- [ ] Reproducible builds, SBOM, signed artifacts, supply-chain transparency.
- [ ] Complete upgrade / rollback / disaster-recovery handbook.
- [ ] Public performance baselines with regression gates.
- [ ] Complete Chinese and English documentation and API reference.
- [ ] Community governance: maintainers, RFC process, release managers.

---

## Exploratory (no commitment)

These may never ship; they are listed for transparency:

- WebTransport as a browser data plane alongside QUIC.
- WASM client / browser read-only controller.
- eBPF-accelerated forwarding / observability (Linux).
- P2P relay mesh (nodes relay for each other, reducing dependence on central TURN).
- Content- and network-aware encoding and routing.
- End-to-end encrypted session recording and forensics.

---

## Non-goals

TaroMesh **does not intend** to be:

- a public anonymity proxy, censorship-circumvention tool, or consumer VPN service;
- a tool for evading network management or accessing geo-restricted content;
- a password manager, endpoint security / EDR, or MDM;
- a closed-source product that requires the official cloud;
- a black box that trades auditability for "one-click hiding".

We only support accessing devices and networks you own or are authorized to access. Follow
local laws and organizational policies.

---

## How to influence the roadmap

- **GitHub Discussions**: describe your scenario, pain points, and proposed approach;
  include your network / platform / scale.
- **Issues / RFCs**: for larger changes, explain the problem, impact, alternatives, tests,
  and rollback.
- **+1 / comments**: show demand strength; include a concrete scenario, not just "+1".
- **PRs**: implementation is the strongest influence; align on the approach first.
- **Test reports**: validating on more platforms / networks is more valuable than new
  features.
- **Docs / translations**: lower the barrier for new users and directly improve adoption.

Maintainers periodically promote high-priority items into milestones. Items outside a
milestone are still welcome for discussion and PRs.

---

## Release cadence and compatibility

- **Patch releases**: security and critical bugs as needed.
- **Minor releases**: batched by theme, typically every 1–2 quarters; no fixed dates.
- **Major releases**: when protocols / configuration / APIs need incompatible changes,
  with migration notes.
- **Deprecation**: announced at least one minor release ahead in `CHANGELOG.md` and docs;
  configuration keys should remain compatible where possible.
- **0.x**: cross-version compatibility is not guaranteed; back up and read upgrade notes.
- **After 1.0**: semantic versioning and a clear migration window.

---

## Participate

The roadmap is not a solo effort by maintainers. You can start by:

1. Reading [`CONTRIBUTING.md`](CONTRIBUTING.md).
2. Describing your use case in Discussions.
3. Picking a `good first issue` or documentation task.
4. Building / running E2E on more platforms and submitting a test report.
5. Deploying TaroMesh in your own environment and reporting real issues.

Thank you to everyone who makes TaroMesh better.
