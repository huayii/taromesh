**English** | [简体中文](SECURITY.zh-CN.md)

---

# Security Policy

TaroMesh provides high-privilege capabilities such as **remote desktop, virtual mesh, and
port publishing**. We take security seriously and appreciate responsible disclosure.

> **Do not disclose unfixed vulnerabilities in public issues, discussions, or social
> media.**

---

## Supported versions

| Version | Status | Notes |
|---|---|---|
| `0.1.x` (current) | ✅ Security fixes | Fast-moving; only the latest patch is guaranteed |
| `< 0.1` | ❌ | Internal development versions, unsupported |
| `1.0+` | Planned | A clear support window and LTS policy will be published |

Before 1.0, security fixes land only in the latest version. Deploy from the default branch
or the latest release whenever possible.

---

## Reporting a vulnerability

### Preferred: GitHub Private vulnerability reporting

Go to the repository's **Security → Advisories → Report a vulnerability**. The report is
visible only to maintainers and makes coordinated disclosure easier.

### Alternative: email

If GitHub is not available, email **security@taromesh.com**.

Please include:

- affected version / commit;
- affected platform and component (control plane / data plane / RDP / mesh / TURN / IPC /
  update, etc.);
- reproduction steps or a proof of concept;
- impact assessment (confidentiality / integrity / availability);
- whether it is already public and whether you plan to disclose;
- how you would like to be credited.

**Do not** include real production keys, user data, or other people's private data. Redact
before sending.

### Response targets (best effort)

| Stage | Target |
|---|---|
| Acknowledgement | Within 3 business days |
| Initial assessment | Within 10 business days |
| Fix / mitigation | Usually 30–90 days, depending on severity and complexity |
| Coordinated disclosure | After the fix, by mutual agreement |

Maintainers will keep you informed. If you do not hear back for a long time, please send a
follow-up email.

### Safe harbor

For **good-faith** security research, as long as you do not:

- access, modify, or delete other people's data;
- disrupt service availability;
- perform large-scale scanning, brute force, or social engineering;
- publish unfixed vulnerabilities;

we will not pursue legal action for research on this project. Test only against systems you
own or are authorized to use.

---

## Security model

Understanding these boundaries helps determine whether something is a vulnerability.

### Identity and access

- **The 9-digit ID is an identifier, not a password.** Knowing the ID does not grant access;
  the host password, control-plane authentication, and access-control policy are also
  required.
- The management plane uses HMAC-SHA256 self-signed tickets (12h TTL by default) and
  re-checks the database role. Management endpoints (including reads) require **admin**.
- The peer plane uses `X-Peer-Id` + `X-Peer-Signature` injected by the control plane; the
  web server recomputes the signature with the internal secret and compares it in constant
  time. It does not trust a client-supplied `X-Peer-Id`.
- Service-to-service endpoints under `/api/v1/internal/*` require the
  `X-Internal-Token` shared secret. Co-located deployments share
  `taromesh-internal.token` automatically; cross-host deployments must configure the same
  value explicitly.
- Default administrator and `system_server` credentials are removed: if unset, they are
  **randomly generated** on first start and printed once in the startup log. Change them
  immediately after the first login.

### Transport

- The control plane supports HTTPS / WSS; production must use a real CA certificate.
- The data plane prefers QUIC / DTLS, direct P2P or via TURN relay; TURN carries already
  encrypted payloads.
- WireGuard private keys stay on the local device and are never uploaded. The control plane
  stores only public keys and allocation metadata.
- Auto-update downloads over HTTPS and verifies SHA-256; **artifact signature verification
  is still planned**. In production, ensure the update source is trusted and restrict
  outbound network access.

### Files and input

- Remote-desktop file transfer is restricted to the `[Rdp] shared_dir` root; absolute
  paths, `..`, and escaping symlinks are rejected.
- Remote desktop has its own access password; if empty, a random one is generated on first
  start.
- Clipboard / file / whiteboard / audio use independent channels and must not block the
  control channel.

### Control-plane trust boundaries

- In standalone (two-tier) mode, `web-server` is the single source of truth; clients talk
  only to it.
- In three-tier mode, Signal keeps only the online table and forwards signaling;
  authoritative data stays in `web-server`.
- **Do not expose `web-server` (7080) or Signal (8081) directly to the public internet.**
  If public access is required, put them behind a reverse proxy / WAF / firewall, enable
  TLS, and restrict source addresses.
- The 9-digit ID lookup and allocation endpoints currently **have no dedicated rate
  limiting**; add rate limiting and audit at the front proxy if exposed. This is on the
  roadmap.

---

## Deployment security baseline

Before production, at minimum:

- [ ] Change the administrator password and `system_server` token; never use examples or
      test values
- [ ] For cross-host deployments, configure the same random `internal_token` on
      `web-server` and `signal`
- [ ] Enable HTTPS / WSS with a real CA certificate; do not use self-signed development
      certificates in production
- [ ] Expose only necessary ports; keep `7080` / `8081` internal or behind a reverse proxy
- [ ] Configure dedicated TURN credentials; do not run an open relay
- [ ] Run with least privilege; use a dedicated user and systemd sandboxing on Linux
- [ ] Back up the SQLite database regularly and test restore
- [ ] Enable audit logging, restrict log access, and never log passwords / tokens
- [ ] Subscribe to dependency advisories and run `cargo audit` / `npm audit` /
      `pnpm audit` regularly
- [ ] Never commit `config.ini`, databases, `certs/*.key`, or `*.token`, and never paste
      them into chat tools
- [ ] Read [`CHANGELOG.md`](CHANGELOG.md) before upgrading and keep a rollback copy

See [`docs/secure-deploy.md`](docs/secure-deploy.md) and
[`docs/linux-build.md`](docs/linux-build.md) for deployment details.

---

## Out of scope

The following are generally not treated as vulnerabilities unless you can demonstrate
additional impact:

- Attacks requiring physical access, root / administrator privileges, or a compromised host;
- Social engineering, phishing, malicious browser extensions;
- Abuse of test-environment defaults (e.g. `123456`) — these are not production defaults;
- Denial of service caused solely by excessive traffic / resource exhaustion without
  bypassing existing backpressure or rate limits;
- Publicly known vulnerabilities in third-party dependencies (also report upstream; we
  track upgrades);
- Missing "best practice" headers, cookie attributes, TLS grading, etc. without an actual
  exploit path;
- Features explicitly marked experimental or disabled.

If unsure, report privately and we will assess it together.

---

## Dependencies and supply chain

- Rust dependencies are locked by `Cargo.lock`; the frontend uses `pnpm-lock.yaml`.
- Locally patched third-party crates live in `vendor/` with their original licenses and
  `PATCH-NOTES.md`.
- New dependencies must be license-compatible with AGPL-3.0-only and pass dependency audit.
- We will gradually add `cargo audit`, dependency updates, and SBOM generation to CI;
  contributions are welcome.

---

## Acknowledgments

Researchers who responsibly disclose issues will be credited after the fix is released
(unless they prefer to remain anonymous). Thank you for helping make TaroMesh more secure.
