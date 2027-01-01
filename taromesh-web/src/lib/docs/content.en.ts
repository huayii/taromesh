// English documentation content. Mirrors content.zh.ts (section ids must match for shared anchors).
// Download links are generated from the default repository (huayii/taromesh) in site-config and RELEASE_VERSION.
import { SITE, RELEASE_VERSION, githubDownloadUrl, githubReleaseUrl, githubBase } from "@/lib/site-config";
import type { DocPage } from "./types";

const v = RELEASE_VERSION;
const dl = (asset: string) => githubDownloadUrl(SITE.repo, asset);
const releases = githubReleaseUrl(SITE.repo);
const gh = (path: string) => `${githubBase(SITE.repo)}${path}`;

export const enDocs: DocPage[] = [
  {
    slug: "mesh",
    group: "guides",
    icon: "network",
    title: "Mesh networking",
    summary: "Join devices on different networks into one encrypted virtual network with a 9-digit mesh ID and access password, and route to the peer's LAN.",
    sections: [
      {
        id: "overview",
        title: "What mesh networking does",
        blocks: [
          {
            type: "p",
            text: "TaroMesh mesh is built on WireGuard: clients automatically receive a virtual IP from `100.64.0.0/10`. Enter the peer's 9-digit mesh ID and access password on the Mesh page to join — no public IP, port forwarding or router configuration required."
          },
          {
            type: "ul",
            items: [
              "**Device interconnection**: reach services on a peer through its virtual IP — SSH, file shares, databases and more.",
              "**Peer subnets**: add allowed IP ranges (for example `198.18.10.0/24`) to a mesh entry to route the peer's LAN through the tunnel.",
              "**Access control**: maintain allow / deny lists on the Access Control page to decide which peers may mesh with or publish to this machine.",
              "**History and one-click rejoin**: meshes you joined are kept in Mesh History, where you can rename, rejoin or delete them."
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "Three independent core modules",
            text: "Mesh, remote desktop and tunnelling each can be enabled on their own, but at least one must stay on. This guide covers mesh only; to control a desktop see [Remote desktop](/docs/remote-desktop), to expose local web / TCP services see [Port publishing](/docs/publish)."
          }
        ]
      },
      {
        id: "prerequisites",
        title: "Before you start",
        blocks: [
          {
            type: "ul",
            items: [
              "Install and start the TaroMesh client on two or more devices — see [Client installation](/docs/clients) for downloads.",
              "Desktop installers register the backend service automatically; with a portable build, click “Install and start backend service” on the Home page. On Android tap “Start backend service” on the Mesh page and allow the system VPN prompt.",
              "Keep `[Wireguard] enabled=1` in `config.ini` (the default). If it was turned off, re-enable it under Settings → Core Modules and restart the backend service.",
              "The device being joined must show its 9-digit mesh ID on the Mesh page and have an access password set."
            ]
          }
        ]
      },
      {
        id: "host",
        title: "Step 1 — prepare the mesh ID and access password",
        blocks: [
          {
            type: "p",
            text: "On the device that others will join:"
          },
          {
            type: "steps",
            items: [
              {
                title: "Open the Mesh page",
                text: "Select “Mesh” in the left navigation of the TaroMesh client."
              },
              {
                title: "Confirm the backend is running and a 9-digit ID was assigned",
                text: "The ID is issued by the server, usually within seconds; the page refreshes every 3 seconds. The Home card also shows the virtual IP and Peer ID."
              },
              {
                title: "Copy the ID and set an access password",
                text: "Click “Copy ID” next to “Mesh ID”; type an access password in the “Access password” field and click “Save”."
              },
              {
                title: "Share the ID and password",
                text: "Send the **9-digit mesh ID** and **access password** to the other device over a trusted channel."
              }
            ]
          },
          {
            type: "image",
            src: "/docs/mesh-android.png",
            alt: "Android client mesh page",
            caption: "Android client · Mesh page (real device screenshot): backend status, virtual IP, Peer ID and the join form."
          },
          {
            type: "note",
            tone: "warn",
            title: "The ID is not a password",
            text: "The 9-digit ID is only an identifier. The access password is what protects the session — do not share it with anyone you do not trust. If it leaks, change it on the Mesh page."
          }
        ]
      },
      {
        id: "join",
        title: "Step 2 — join the mesh from the other device",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "Find the Join Mesh card",
                text: "On the other device open its Mesh page and locate the “Join Mesh” card."
              },
              {
                title: "Choose a name",
                text: "Pick a recognisable name (defaults to `wireguard1`, required)."
              },
              {
                title: "Enter the Mesh ID and access password",
                text: "Put the peer's 9-digit mesh ID in “Mesh ID” and its access password in “Access password”."
              },
              {
                title: "Click “Join with one click”",
                text: "Once joined, the mesh list shows the peer, virtual IP, role (active / passive) and live transfer rate."
              },
              {
                title: "Verify connectivity",
                text: "Reach the peer's virtual IP directly, for example `ping 100.64.x.x` or `http://<virtual-ip>:<port>`."
              }
            ]
          }
        ]
      },
      {
        id: "subnets",
        title: "Route to the peer's LAN subnet",
        blocks: [
          {
            type: "p",
            text: "After joining, if you also need to reach other machines on the peer's LAN — for example a NAS at `198.18.10.20`:"
          },
          {
            type: "steps",
            items: [
              {
                title: "Locate the mesh entry",
                text: "Find the peer you joined in the mesh list."
              },
              {
                title: "Edit Allowed IP ranges",
                text: "Open “Allowed IP ranges” and enter the subnet to route, for example `198.18.10.0/24`. Separate multiple ranges with commas or spaces."
              },
              {
                title: "Save — it applies immediately",
                text: "Saving applies the routes at once; leaving it empty clears them and keeps only virtual-IP routes."
              }
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "Local to this machine",
            text: "Allowed IP ranges are not synced to the peer. If you want the peer to reach your LAN, it has to add the range in its own mesh entry. Ranges must not overlap; when there is no direct link to the target virtual IP, traffic is relayed through the current peer, and direct links are always preferred."
          }
        ]
      },
      {
        id: "history",
        title: "Mesh history and access control",
        blocks: [
          {
            type: "ul",
            items: [
              "Meshes you joined go into Mesh History where you can rename, rejoin or delete them, and filter by name, mesh ID or Peer ID.",
              "The host can set default allowed ranges that newly connected peers receive on first connect (they can still change them later).",
              "On the Access Control page you can block a peer or remove it from the allow list to reject future mesh requests.",
              "“Disconnect” only drops the current session and does not add to the block list; “Add to blacklist” persists until you remove it manually."
            ]
          }
        ]
      },
      {
        id: "config",
        title: "Mesh settings in config.ini",
        blocks: [
          {
            type: "table",
            head: ["Setting", "Description"],
            rows: [
              ["`[Wireguard] enabled`", "`1` enables mesh (default), `0` disables it."],
              [
                "`[Wireguard] backend`",
                "`system` uses the system TUN device; `memory` / `fd` are for in-memory or mobile handover. Leave the default on desktop."
              ],
              ["`[Wireguard] mtu`", "TUN MTU, default `1400`."],
              ["`[Service] control_server_url`", "Your Web Server address for self-hosting; leave empty for community signalling."],
              ["`[Service] relay_servers`", "Custom TURN relays, format `url|username|password`, separated by `;`."],
              [
                "`[Service] user_token`",
                "Account binding token; written automatically when you sign in on the client Account page."
              ]
            ]
          }
        ]
      },
      {
        id: "limits",
        title: "Troubleshooting and limits",
        blocks: [
          {
            type: "ul",
            items: [
              "**Cannot join**: make sure the ID has 9 digits, the password is right and the peer's backend is online; with an allow list enabled, confirm you have been added.",
              "**Virtual IP not ready (Linux)**: usually missing TUN permission. The installer's systemd unit grants `CAP_NET_ADMIN` / `CAP_NET_RAW`; when running the daemon manually, use root or add the capabilities.",
              "**Android backend will not start**: the first connection must be approved in the system VPN dialog, and the foreground service notification must stay alive.",
              "**Self-hosted nodes cannot see community nodes**: self-hosted clients only interconnect with nodes under the same Web Server."
            ]
          }
        ]
      },
      {
        id: "related",
        title: "Related docs",
        blocks: [
          {
            type: "cards",
            items: [
              {
                title: "Remote desktop",
                desc: "Control another computer with a 9-digit ID and password.",
                href: "/docs/remote-desktop",
                icon: "desktop"
              },
              {
                title: "Port publishing",
                desc: "Publish local services through a server node.",
                href: "/docs/publish",
                icon: "tunnel"
              },
              {
                title: "Client installation",
                desc: "Download and install on Windows / Linux / OpenWrt / Android / iOS.",
                href: "/docs/clients",
                icon: "download"
              },
              {
                title: "Server node",
                desc: "Run your own server node for publishing and TURN relay.",
                href: "/docs/server",
                icon: "network"
              }
            ]
          }
        ]
      }
    ]
  },
  {
    slug: "remote-desktop",
    group: "guides",
    icon: "desktop",
    title: "Remote desktop",
    summary: "Start a low-latency remote control session with a 9-digit remote desktop ID and password — screen, keyboard and mouse, files, clipboard, audio and whiteboard.",
    sections: [
      {
        id: "overview",
        title: "What remote desktop does",
        blocks: [
          {
            type: "p",
            text: "Remote desktop is provided by the built-in `_rdp` service. Once enabled on the host, the machine offers control under a 9-digit remote desktop ID and a separate password; a controller that enters both sees the screen and controls keyboard and mouse. Control, video, audio and file traffic run on independent channels and never block each other."
          },
          {
            type: "ul",
            items: [
              "**Video**: JPEG software encoding works everywhere; H.264 / H.265 / VP8 / VP9 / AV1 are also supported when FFmpeg is available (hardware encoders are preferred, with software fallback).",
              "**Picture preference**: clarity first (default, sharper text) or smoothness first (saves bandwidth on slow links).",
              "**Keyboard, mouse and clipboard**: mouse, keyboard, wheel and text input; the clipboard carries text and files / folders (Linux requires `xclip` or `wl-clipboard`).",
              "**File transfer**: use the Files window during a session to move files between the shared directory (`shared_dir`) and your machine.",
              "**Audio, camera and whiteboard**: optionally stream the host microphone and view the camera read-only (FFmpeg required). The whiteboard is an annotation layer composited into the video stream, shared by every controller, and never changes the host's real desktop pixels."
            ]
          }
        ]
      },
      {
        id: "host",
        title: "Host: enable it and get the ID and password",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "Install and start the desktop client",
                text: "Install the TaroMesh desktop client on the host (Windows / Linux; macOS can also host). Android and iOS are controllers only, and OpenWrt has no remote desktop."
              },
              {
                title: "Make sure the module is enabled",
                text: "Open Settings → Core Modules and confirm Remote Desktop is on (`[Rdp] enabled=1`, enabled by default in new versions; old configs without a `[Rdp]` section default to off)."
              },
              {
                title: "Read the 9-digit ID and password",
                text: "Open the Remote Desktop page — the “My remote desktop” area shows the 9-digit ID and access password. If the password is empty, the first start generates an 8-character random password and persists it. Click Save to change it."
              },
              {
                title: "Send the ID and password to the controller",
                text: "Share the 9-digit ID and password over a trusted channel."
              },
              {
                title: "Check permissions and dependencies",
                text: "Linux hosts need a graphical session (X11 or GNOME Wayland) plus FFmpeg, `libxcb-shm`, `libasound2` and other libraries (the desktop installer handles them). On macOS, grant Screen Recording and Accessibility under System Settings → Privacy & Security on first use."
              }
            ]
          },
          {
            type: "note",
            tone: "tip",
            title: "Keep at least one core module on",
            text: "Disabling remote desktop removes the `_rdp` service row; re-enable it and restart the backend service to restore it."
          }
        ]
      },
      {
        id: "connect",
        title: "Controller: connect to a remote desktop",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "Open the Remote Desktop page",
                text: "Open the Remote Desktop page in the TaroMesh client; on Android it is the “Remote Desktop” tab in the bottom bar."
              },
              {
                title: "Fill in the connection details",
                text: "Under “Connect remote desktop” enter a name (for example `Office-PC`), the peer's 9-digit remote desktop ID and its password."
              },
              {
                title: "Click “Connect”",
                text: "The first connection establishes the tunnel and waits for the host's first video frame."
              },
              {
                title: "Take control",
                text: "In the session the toolbar lets you disconnect, go full screen, send keys such as `Esc`, switch between clarity and smoothness, and open file transfer, clipboard, whiteboard, camera and audio."
              },
              {
                title: "Reconnect from Recent connections",
                text: "Recent sessions are stored locally so you can pick them next time; the password is kept only on this machine for autofill and is never sent through signalling."
              }
            ]
          },
          {
            type: "image",
            src: "/docs/remote-desktop-session-en.png",
            alt: "TaroMesh desktop client remote desktop session mockup",
            caption: "Remote desktop session (illustrative mockup drawn programmatically from the real toolbar and branding): the top bar shows session state, codec and latency; the toolbar switches clarity / smoothness, files, clipboard, whiteboard, camera and audio."
          },
          {
            type: "image",
            src: "/docs/remote-desktop-android.png",
            alt: "Android client remote desktop connection page",
            caption: "Android client · remote desktop connection page (real device screenshot): enter a name, the 9-digit ID and password, then connect."
          },
          {
            type: "note",
            tone: "tip",
            title: "Phones are controllers only",
            text: "The Android and iOS clients can control other machines but cannot be controlled as a desktop. Host mode on phones is not available yet."
          }
        ]
      },
      {
        id: "session",
        title: "Working inside a session",
        blocks: [
          {
            type: "ul",
            items: [
              "**Files**: click “Files” in the toolbar to open the file transfer window, browse, upload and download inside the shared directory; paths outside it are rejected.",
              "**Clipboard**: copy text on one side and paste on the other; files and folders are transferred over the file channel automatically.",
              "**Monitors / windows / camera**: switch between multiple monitors, top-level windows and the camera; camera mode is read-only and never injects input.",
              "**Audio**: set `[Rdp] audio_enabled=1` to stream the host microphone with mute and volume controls; system playback (loopback) is not captured yet.",
              "**Whiteboard**: draw in whiteboard mode — strokes are appended through the control channel and composited into every video frame so all controllers see the same annotations."
            ]
          }
        ]
      },
      {
        id: "config",
        title: "Host configuration [Rdp]",
        blocks: [
          {
            type: "table",
            head: ["Setting", "Description"],
            rows: [
              [
                "`enabled`",
                "`1` enables remote desktop on this machine (on by default in the new template; old configs without `[Rdp]` default to off)."
              ],
              [
                "`password`",
                "Access password; when empty, an 8-character random password is generated on first start and stored in the `_rdp` passive service."
              ],
              ["`port`", "Local listening port; `0` lets the system choose (recommended)."],
              [
                "`shared_dir`",
                "Root directory for file transfer, default `rdp-shared`; absolute paths, `..` and escaping symlinks are rejected."
              ],
              [
                "`fps` / `quality` / `max_width`",
                "Frame rate (default `12`), JPEG quality (default `70`) and maximum width before encoding (default `1920`; larger frames are scaled)."
              ],
              ["`codec`", "`auto` / `jpeg` / `vp8` / `vp9` / `av1` / `h264` / `h265`; anything but JPEG needs FFmpeg."],
              [
                "`ffmpeg_path` / `ffmpeg_encoder` / `vaapi_device`",
                "FFmpeg binary (empty = search PATH), forced encoder and Linux VAAPI device."
              ],
              [
                "`audio_enabled` / `audio_device`",
                "Whether to stream the host microphone (default `0`) and the input device name."
              ],
              ["`video_mode`", "Picture preference: `clear` (default, clarity first) or `smooth`."],
              [
                "`allow_multiple`",
                "Allow several controllers at once (default `0`, exclusive). They inject input simultaneously, so use it only for testing."
              ],
              ["`disable_hardware_rendering`", "Disable hardware rendering / decoding on the controller and force software JPEG."]
            ]
          },
          {
            type: "code",
            title: "[Rdp] example",
            lang: "ini",
            code: `[Rdp]
enabled=1
password=your-strong-password
port=0
shared_dir=rdp-shared
fps=12
quality=70
max_width=1920
codec=auto
audio_enabled=0
video_mode=clear`
          }
        ]
      },
      {
        id: "limits",
        title: "Known limits and troubleshooting",
        blocks: [
          {
            type: "ul",
            items: [
              "**Cannot connect**: confirm the host is online, `[Rdp] enabled=1`, the Remote Desktop page shows a 9-digit ID, and the password is correct; also check that the host's access control has not rejected you.",
              "**Black screen or no video**: on Linux, Wayland capture currently covers GNOME Mutter (pure wlroots compositors such as Sway are not wired yet); native Wayland windows are not capturable, XWayland windows are. On macOS check Screen Recording permission.",
              "**No H.264 / high quality**: install FFmpeg (on Windows `winget install Gyan.FFmpeg`), make sure `ffmpeg` is on PATH or set `ffmpeg_path`; without it the client falls back to JPEG. H.265 decoding also depends on the WebView and the OS HEVC decoder.",
              "**No audio**: `audio_enabled=1` streams the host microphone only; system playback is not captured.",
              "**Multiple controllers interfere**: with `allow_multiple=1` every controller injects input at once — only recommended for demos and debugging."
            ]
          }
        ]
      },
      {
        id: "related",
        title: "Related docs",
        blocks: [
          {
            type: "cards",
            items: [
              {
                title: "Mesh networking",
                desc: "Bring devices into one encrypted virtual network first.",
                href: "/docs/mesh",
                icon: "network"
              },
              {
                title: "Client installation",
                desc: "Downloads for Windows / Linux / Android / iOS.",
                href: "/docs/clients",
                icon: "download"
              },
              {
                title: "Port publishing",
                desc: "Expose intranet web, TCP or UDP services.",
                href: "/docs/publish",
                icon: "tunnel"
              },
              {
                title: "Accounts & binding",
                desc: "Sign in and manage devices in the dashboard.",
                href: "/docs/account",
                icon: "shield"
              }
            ]
          }
        ]
      }
    ]
  },
  {
    slug: "publish",
    group: "guides",
    icon: "tunnel",
    title: "Port publishing & tunnelling",
    summary: "Publish a local web, TCP or UDP service through an online server node and get a reachable domain or port — direct P2P first, TURN relay as fallback.",
    sections: [
      {
        id: "overview",
        title: "How port publishing works",
        blocks: [
          {
            type: "p",
            text: "Without a public IP you can still expose a local service by publishing it to an online **server node**: the server node opens a public entry for your service, others connect to that entry, and traffic is forwarded to your machine through an encrypted tunnel."
          },
          {
            type: "ul",
            items: [
              "**HTTP / HTTPS / WS / WSS**: the server node assigns a `<random 5 chars>.<base_domain>` wildcard hostname, no extra port needed. The server must enable `[Http]` and configure `base_domain` and certificates.",
              "**TCP / UDP**: the server node assigns the entry port (not editable in the publishing client UI; editing an existing service preserves its port); the address is `<server address>:<entry port>`.",
              "**Custom domains**: HTTP / HTTPS optionally accepts custom domains (comma separated). Point them at the server node and make sure your certificate covers them.",
              "**Publishing targets**: publish to any online server node that permits you. In server mode the client also has a “Published via this server” view for entries others published through your node.",
              "**Transport**: devices prefer direct P2P links and fall back to an encrypted TURN relay when a direct path is impossible."
            ]
          },
          {
            type: "image",
            src: "/docs/publish-en.png",
            alt: "Desktop client tunnelling page mockup",
            caption: "Desktop client · Tunnelling page (illustrative mockup drawn programmatically from the real layout and branding; the actual UI may differ in details)."
          },
          {
            type: "note",
            tone: "info",
            title: "About WS / WSS",
            text: "WS / WSS are hidden from the protocol list by default and require `[Publish] show_advanced_protocols=1` on the server. They use the same wildcard hostname entry as HTTP / HTTPS with an HTTP Upgrade handshake. Most users only need TCP / UDP / HTTP / HTTPS."
          }
        ]
      },
      {
        id: "prepare",
        title: "Prepare a server node",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "Prepare a publicly reachable Linux server",
                text: "Install `taromesh-server` (`clientd` + `client-web`) as described in the [server node guide](/docs/server), with `[Service] mode=server`, `control_server_url` and `user_token` configured."
              },
              {
                title: "Enable the HTTP / HTTPS entry (optional)",
                text: "In the server's `config.ini` set `[Http] enabled=1`, choose `base_domain` (for example `example.com`, giving `abcde.example.com`), listen addresses and a wildcard certificate (`cert_mode=manual` with `cert_file` / `key_file`, or `cert_mode=auto` for ACME)."
              },
              {
                title: "Open TCP / UDP entry ports",
                text: "Keep `[Publish] enabled=1`, optionally limit entry ports with `[Server] port_begin` / `port_end`, and allow the matching ports in the firewall / cloud security group."
              },
              {
                title: "Provide a relay (recommended)",
                text: "The server node embeds a `[Turn]` relay, or you can run coturn. Configure relays through `[Service] relay_servers` on the client or under Network in the dashboard. Direct connections never use the relay."
              },
              {
                title: "Confirm the target is online",
                text: "The “Publishing targets” list on the client's Tunnelling page should show the server node. Click Refresh if it does not, and check that both ends use the same control plane."
              }
            ]
          }
        ]
      },
      {
        id: "desktop",
        title: "Publish a service (desktop client)",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "Open the Tunnelling page",
                text: "Select “Tunnelling” in the left navigation and find the “Publish a New Service” form."
              },
              {
                title: "Name the service",
                text: "Choose a name peers will see, for example `Home NAS`."
              },
              {
                title: "Pick a protocol",
                text: "TCP, UDP, HTTP or HTTPS (plus WS / WSS when advanced protocols are enabled)."
              },
              {
                title: "Enter the local address and port",
                text: "“Local address” defaults to `127.0.0.1`; put your service's port in “Local port” (for example `8080` for a web app)."
              },
              {
                title: "Choose a publishing target",
                text: "Select an online server node (or paste its Peer ID); “Publish with this” on the targets list fills the form in one click."
              },
              {
                title: "Entry port or domain",
                text: "For TCP / UDP the server assigns the entry port automatically; it is read-only in the publish/edit form (editing an existing service preserves its port). HTTP / HTTPS needs no public port: the server assigns `<5 chars>.<base_domain>` automatically. Custom domains are optional."
              },
              {
                title: "Click “Start publishing”",
                text: "Intermediate states such as “waiting for the server to assign an entry” appear until the entry is ready and the public address is shown."
              },
              {
                title: "Share the address",
                text: "Once published, “My Publishing Services” shows status and public address: a domain for HTTP / HTTPS (with “Open in system browser”) or `<server address>:<entry port>` for TCP / UDP. Send that address to whoever needs access."
              }
            ]
          }
        ]
      },
      {
        id: "server-view",
        title: "Manage entries on the server node",
        blocks: [
          {
            type: "ul",
            items: [
              "A client running with `mode=server` has a “Published via this server” (Served) view on the Tunnelling page listing remote services published through the node: publisher Peer ID, service, protocol, address, rate and last-seen time.",
              "From that view you can change an entry port or access code, disconnect a publish, or add the publisher to the block list.",
              "With `[Publish] enabled=0` the machine publishes nothing and rejects other peers publishing to it.",
              "Entries become unavailable while the publisher is offline and resume automatically when it returns."
            ]
          }
        ]
      },
      {
        id: "config",
        title: "Key configuration",
        blocks: [
          {
            type: "p",
            text: "Relevant `config.ini` settings on the publishing (normal) client:"
          },
          {
            type: "code",
            title: "Publisher [Publish] / [Service]",
            lang: "ini",
            code: `[Publish]
enabled=1
# Show WS/WSS in the protocol list (default 0)
show_advanced_protocols=0

[Service]
# Custom TURN relays, separated by ; — format url|username|password
#relay_servers=turn:relay.example.com:3478?transport=udp|user|pass
#control_server_url=https://web.example.com:7080`
          },
          {
            type: "p",
            text: "Key `config.ini` settings on the server node:"
          },
          {
            type: "table",
            head: ["Setting", "Description"],
            rows: [
              ["`[Service] mode=server`", "Runs the node as a server node that can be selected as a publishing target."],
              ["`[Publish] enabled`", "`1` lets this machine publish and accepts publishes from other peers."],
              ["`[Http] enabled`", "`1` enables the wildcard HTTP / HTTPS publishing entry (ignored by normal clients)."],
              ["`[Http] http_listen` / `https_listen`", "Plain and TLS listen addresses, defaults `0.0.0.0:80` / `0.0.0.0:443`."],
              ["`[Http] base_domain`", "Wildcard root; every published service gets `<random 5 chars>.<base_domain>`."],
              [
                "`[Http] cert_mode`",
                "`manual` (uploaded certificate, default) or `auto` (certmagic auto issue / renew; DNS-01 currently supports `dnspod`)."
              ],
              ["`[Http] cert_file` / `key_file`", "Wildcard certificate and key covering `*.<base_domain>`; shared with TURN/TLS."],
              [
                "`[Server] ipv4` / `ipv6` / `domain`",
                "Public addresses; empty values are filled from the registration source. `domain` is used when showing domain:port."
              ],
              ["`[Server] port_begin` / `port_end`", "Allowed entry port range; empty means unrestricted."],
              [
                "`[Turn] enabled` / `username` / `password`",
                "Embedded TURN relay switch and credentials; `static_auth_secret` takes precedence when set."
              ],
              ["`[Turn] external_ip`", "Public IP to announce; empty uses the `[Server]` address."]
            ]
          }
        ]
      },
      {
        id: "security",
        title: "Security advice and troubleshooting",
        blocks: [
          {
            type: "ul",
            items: [
              "Only publish services you own or are authorised to expose; never expose unhardened admin panels, databases or remote management ports to the internet.",
              "Prefer HTTPS so sensitive data is not sent in clear text, and use a valid certificate for the wildcard domain.",
              "Use the server node's access control (allow / deny lists on the Access Control page) to limit who may publish to it; set `[Publish] enabled=0` when not needed.",
              "Allow only the entry and TURN ports you need in the server node's firewall / cloud security group (see the [server node guide](/docs/server)).",
              "**Publishing fails**: read the message — the target is not a server node, the target is offline, the target's allow / deny list rejected you, authentication failed, or this machine's access policy refused it.",
              "**HTTP hostname does not open**: check `[Http] enabled=1` on the server, that `base_domain` resolves to the server node, that the certificate covers the wildcard domain and that ports 80 / 443 are open."
            ]
          }
        ]
      },
      {
        id: "related",
        title: "Related docs",
        blocks: [
          {
            type: "cards",
            items: [
              {
                title: "Server node installation",
                desc: "Deploy taromesh-server with HTTP publishing and TURN relay.",
                href: "/docs/server",
                icon: "network"
              },
              {
                title: "Web Server installation",
                desc: "Self-host the control plane for accounts, policy and updates.",
                href: "/docs/web-server",
                icon: "globe"
              },
              {
                title: "Mesh networking",
                desc: "Join a peer's virtual network with its 9-digit ID.",
                href: "/docs/mesh",
                icon: "network"
              },
              {
                title: "Remote desktop",
                desc: "Control a desktop with a 9-digit ID and password.",
                href: "/docs/remote-desktop",
                icon: "desktop"
              }
            ]
          }
        ]
      }
    ]
  },
  {
    slug: "account",
    group: "guides",
    icon: "shield",
    title: "Accounts, sign-in and device binding",
    summary: "Register and sign in on the website, manage devices in the dashboard, and bind clients with the same account.",
    sections: [
      {
        id: "overview",
        title: "How accounts work",
        blocks: [
          {
            type: "p",
            text: "TaroMesh accounts live in the **Web Server**. The website (this site), the client Account page and the dashboard all share the same account system:"
          },
          {
            type: "ul",
            items: [
              "**Website account**: download clients, sign in to the dashboard, manage devices, add-on services and orders.",
              "**Client binding**: after signing in on a client, the node shows up under “My devices” in the dashboard and can use the account's policy, relays and branding.",
              "**Self-hosting**: accounts are managed by your own Web Server. Sign in or register from the client Account page; whether self-registration is open depends on your server configuration."
            ]
          }
        ]
      },
      {
        id: "register",
        title: "Create an account",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "Open the registration page",
                text: "Click “Get started” in the top-right corner (or open [`/auth/register`](/auth/register) directly)."
              },
              {
                title: "Choose an account name",
                text: "3–32 characters: letters, digits, underscore `_` or hyphen `-` only."
              },
              {
                title: "Set a password",
                text: "At least 6 characters; a longer, stronger password is recommended."
              },
              {
                title: "Enter email and phone",
                text: "Email is required (used for password recovery); phone is optional."
              },
              {
                title: "Submit",
                text: "Click “Register”. You are signed in automatically and taken to the dashboard."
              }
            ]
          },
          {
            type: "image",
            src: "/docs/register-en.png",
            alt: "TaroMesh website registration page",
            caption: "Website registration page (live screenshot)."
          },
          {
            type: "note",
            tone: "info",
            title: "Forwarded to Web Server",
            text: "Registration and sign-in are proxied by the website backend to the Web Server. If the page reports a failure, check your network and try again."
          }
        ]
      },
      {
        id: "login",
        title: "Sign in to the dashboard",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "Open the sign-in page",
                text: "Click “Log in” in the top-right corner ([`/auth/login`](/auth/login))."
              },
              {
                title: "Enter account and password",
                text: "Use the account and password you registered with."
              },
              {
                title: "Open the dashboard",
                text: "After signing in you land on “My devices”; you can log out or return to the website from the top-right corner."
              },
              {
                title: "Forgot password",
                text: "Five consecutive failures temporarily lock the account for 5 minutes. Use “Forgot password” on the client sign-in screen to reset with an email verification code (requires SMTP to be configured on the Web Server the client connects to)."
              }
            ]
          },
          {
            type: "image",
            src: "/docs/login-en.png",
            alt: "TaroMesh website sign-in page",
            caption: "Website sign-in page (live screenshot)."
          }
        ]
      },
      {
        id: "dashboard",
        title: "What the dashboard offers",
        blocks: [
          {
            type: "table",
            head: ["Page", "Purpose"],
            rows: [
              [
                "My devices",
                "Nodes under your account, online status and last-seen time; add or remove devices (subject to your plan's device limit)."
              ],
              ["Network", "Customise STUN / TURN relay servers (VIP add-on)."],
              [
                "Add-ons / Billing",
                "Buy the VIP add-on or self-host deployment support and create payment orders. Alipay / WeChat Pay in China, PayPal internationally."
              ],
              ["Branding", "Custom product name, logo and contact details (VIP add-on; logo PNG / JPEG up to 2 MB)."],
              [
                "Audit logs",
                "Security events and actions for your account (VIP add-on; requires audit storage on the control plane. The account-scoped query API is not open yet in this version)."
              ]
            ]
          }
        ]
      },
      {
        id: "client",
        title: "Sign in on a client and bind the device",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "Find the sign-in area",
                text: "On the Home or Account page of any TaroMesh client, open the sign-in area (unbound clients prompt “Sign In or Register a User”)."
              },
              {
                title: "Use account + password",
                text: "Enter your account and password and click “Sign in and restart”."
              },
              {
                title: "Token written, device bound",
                text: "The server returns a binding token; the client writes it to `[Service] user_token` in `config.ini` and restarts the backend service. The Account page then lists nodes under that account."
              },
              {
                title: "Or self-register from the client",
                text: "Switch to “Register a New User”, fill in account, password, email (required) and phone (optional) to register and bind this machine automatically."
              },
              {
                title: "Self-hosting: configure the server first",
                text: "If the client should connect to your own Web Server, set `control_server_url` to that address first (see [Client installation](/docs/clients))."
              }
            ]
          },
          {
            type: "code",
            title: "config.ini after binding",
            lang: "ini",
            code: `[Service]
control_server_url=https://web.example.com:7080
user_token=<token written automatically after sign-in>`
          },
          {
            type: "note",
            tone: "tip",
            title: "user_token may stay empty",
            text: "An unbound node still meshes, serves remote desktop and publishes — it simply does not appear under any account's “My devices” and receives no account policy. Never share your token. Removing an online device in the dashboard triggers `reset_token`; the client clears its local token and returns to default settings."
          }
        ]
      },
      {
        id: "selfhost",
        title: "Self-hosting and the server node account",
        blocks: [
          {
            type: "p",
            text: "With self-hosting, accounts live in your own Web Server's database and are separate from community website accounts."
          },
          {
            type: "ul",
            items: [
              "Sign in or register your own account on the client Account page for device management.",
              "A server node belongs to the account identified by `[Service] user_token`. For self-hosting, set `[WebServer] system_server_token` in the Web Server's `config.ini`, or copy the randomly generated `system_server` token from its first-start log, into the server node's `user_token`.",
              "The Web Server admin console uses the `admin` account. Its initial password is random and printed once in the first-start log — sign in and change it immediately.",
              "Failed logins are throttled: five consecutive failures for one account lock it for 5 minutes (HTTP 429)."
            ]
          },
          {
            type: "cards",
            items: [
              {
                title: "Server node installation",
                desc: "How user_token and server nodes are configured.",
                href: "/docs/server",
                icon: "network"
              },
              {
                title: "Web Server installation",
                desc: "system_server token, admin password and databases.",
                href: "/docs/web-server",
                icon: "globe"
              },
              {
                title: "VIP add-on service",
                desc: "Branding, dedicated relays, audit logs and higher quotas.",
                href: "/vip",
                icon: "bolt"
              },
              {
                title: "Technical support",
                desc: "Self-host delivery and priority support.",
                href: "/support",
                icon: "shield"
              }
            ]
          }
        ]
      }
    ]
  },
  {
    slug: "clients",
    group: "deploy",
    icon: "download",
    title: "Client installation (Windows / Linux / OpenWrt / Android / iOS)",
    summary: "Download links, installation steps, system requirements and config.ini locations for every client platform.",
    sections: [
      {
        id: "overview",
        title: "Pick a platform and version",
        blocks: [
          {
            type: "p",
            text: "The current website targets version **0.2.1**. Client packages are published on GitHub Releases; the buttons below point directly at assets of the latest release. If an asset is not available for a given version, pick it on the [release page](releases-link)."
          },
          {
            type: "note",
            tone: "info",
            title: "Check OS and architecture first",
            text: "Windows comes in x64 / arm64; Linux desktop in x86_64 / aarch64; OpenWrt `.ipk` depends on your router's `uname -m`; Android is a universal APK; iOS is not published yet. Clients with remote desktop are dynamically linked and cannot be replaced by the static server package."
          },
          {
            type: "table",
            head: ["Platform", "Role", "Requirements", "Package"],
            rows: [
              ["Windows", "Controller + host", "Windows 10 / 11 (x64 / arm64)", "`.exe` installer / `.zip` portable"],
              [
                "Linux desktop",
                "Controller + host",
                "glibc distro, systemd, graphical session (x86_64 / aarch64)",
                "`.run` install script / `.zip`"
              ],
              ["OpenWrt", "Mesh node / publisher", "Router with a matching architecture and `kmod-tun`", "`.ipk`"],
              ["Android", "Controller only", "Android 8+ (universal APK)", "`.apk`"],
              ["iOS", "Controller only", "iOS 15+", "App Store (not published yet)"],
              ["macOS", "Controller + host", "macOS 13+", "`.dmg` / `.zip` on the release page"]
            ]
          }
        ]
      },
      {
        id: "windows",
        title: "Windows 10 / 11",
        blocks: [
          {
            type: "p",
            text: "Check the architecture first: x64 covers almost every Intel / AMD PC, arm64 is for Windows on Arm devices. Click a link to download directly:"
          },
          {
            type: "cards",
            items: [
              {
                title: "Installer · x64",
                desc: "TaroMesh-Setup-0.2.1-x64.exe",
                href: dl("TaroMesh-Setup-" + v + "-x64.exe"),
                icon: "download"
              },
              {
                title: "Installer · arm64",
                desc: "TaroMesh-Setup-0.2.1-arm64.exe",
                href: dl("TaroMesh-Setup-" + v + "-arm64.exe"),
                icon: "download"
              },
              {
                title: "Portable · x64",
                desc: "TaroMesh-0.2.1-x64.zip",
                href: dl("TaroMesh-" + v + "-x64.zip"),
                icon: "files"
              },
              {
                title: "Portable · arm64",
                desc: "TaroMesh-0.2.1-arm64.zip",
                href: dl("TaroMesh-" + v + "-arm64.zip"),
                icon: "files"
              }
            ]
          },
          {
            type: "steps",
            items: [
              {
                title: "Run the installer",
                text: "Double-click `TaroMesh-Setup-0.2.1-x64.exe` (or the arm64 build), choose a language and finish. The installer requests administrator rights (UAC)."
              },
              {
                title: "What the installer does",
                text: "Program files go to `C:\\Program Files\\TaroMesh\\`, configuration and data to `C:\\ProgramData\\TaroMesh\\`, and a Windows service named TaroMesh (LocalSystem) is registered to start at boot."
              },
              {
                title: "Launch the UI",
                text: "“Run TaroMesh UI” is checked by default on the finish page; later, start it from the Start menu or desktop shortcut."
              },
              {
                title: "Using the portable build",
                text: "Extract `TaroMesh-0.2.1-x64.zip` anywhere and run `client-gui.exe`; on first use click “Install and start backend service” on the Home page (UAC required). A portable directory is never treated as an installed instance, and installers leave it untouched."
              },
              {
                title: "Upgrade and uninstall",
                text: "Upgrading never overwrites an existing `config.ini` or data. Uninstall with `uninstall.exe`; add `/PURGE` to remove configuration and data as well."
              }
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "Runtime and SmartScreen",
            text: "WebView2 Runtime is required (bundled with Windows 11 and recent Windows 10; otherwise install Microsoft Edge WebView2 Runtime). `wintun.dll` ships with the package."
          },
          {
            type: "note",
            tone: "warn",
            title: "What to do when Microsoft Defender SmartScreen warns during installation",
            text: "If double-clicking `TaroMesh-Setup-*.exe` shows “Windows protected your PC / Microsoft Defender SmartScreen”, the installer simply has not built enough download reputation yet; it does not mean the file is corrupted. First verify the file's SHA-256 against `SHA256SUMS` on the release page. Once it matches, click “More info” → “Run anyway” in the prompt and finish the installer. A development self-signed certificate does not remove this prompt. If you prefer not to bypass SmartScreen (or only need the portable build), download `TaroMesh-<version>-x64.zip` (or the arm64 zip), right-click the zip → Properties → check “Unblock” → extract it, then run `client-gui.exe`; on first use, “Install and start backend service” on the Home page requires UAC confirmation."
          }
        ]
      },
      {
        id: "linux",
        title: "Linux desktop",
        blocks: [
          {
            type: "p",
            text: "The Linux desktop edition ships dynamically linked glibc packages for `x86_64` and `aarch64` with the GUI, remote desktop and tray. It needs a graphical session and systemd; on musl systems such as Alpine use the static [server node](/docs/server) package or build from source."
          },
          {
            type: "cards",
            items: [
              {
                title: "Install script · x86_64",
                desc: "taromesh-desktop-0.2.1-linux-x86_64.run",
                href: dl("taromesh-desktop-" + v + "-linux-x86_64.run"),
                icon: "download"
              },
              {
                title: "Archive · x86_64",
                desc: "taromesh-desktop-0.2.1-linux-x86_64.zip",
                href: dl("taromesh-desktop-" + v + "-linux-x86_64.zip"),
                icon: "files"
              },
              {
                title: "Install script · aarch64",
                desc: "taromesh-desktop-0.2.1-linux-aarch64.run",
                href: dl("taromesh-desktop-" + v + "-linux-aarch64.run"),
                icon: "download"
              },
              {
                title: "Archive · aarch64",
                desc: "taromesh-desktop-0.2.1-linux-aarch64.zip",
                href: dl("taromesh-desktop-" + v + "-linux-aarch64.zip"),
                icon: "files"
              }
            ]
          },
          {
            type: "steps",
            items: [
              {
                title: "Make the script executable",
                text: "`chmod +x taromesh-desktop-0.2.1-linux-x86_64.run` (use the aarch64 file name on arm64)."
              },
              {
                title: "Run the installer as root",
                text: "`sudo ./taromesh-desktop-0.2.1-linux-x86_64.run`; add `--lang=en` for English or `--user <desktop-user>` to choose the service user."
              },
              {
                title: "Environment check and dependencies",
                text: "The installer checks x86_64 / glibc, systemd, `/dev/net/tun` and a logged-in graphical session, then installs GTK3, WebKitGTK 4.1, XCB, ALSA, FFmpeg and friends for your distro (Debian/Ubuntu, Fedora/RHEL, openSUSE, Arch). `--skip-deps` skips dependencies and `--no-service` only installs files and menu entries."
              },
              {
                title: "Start from the application menu",
                text: "The service runs as the logged-in desktop user with `CAP_NET_ADMIN` / `CAP_NET_RAW`; remote desktop is unavailable after the graphical session ends."
              },
              {
                title: "Using the .zip or uninstalling",
                text: "Extracting the `.zip` and running `sudo sh install.sh` is equivalent. Uninstall with `sudo /opt/taromesh/uninstall.sh` (keeps config and data) or add `--purge`. Layout: programs in `/opt/taromesh/`, config in `/etc/taromesh/config.ini`, data in `/var/lib/taromesh/`."
              }
            ]
          },
          {
            type: "note",
            tone: "warn",
            title: "glibc baseline",
            text: "The desktop edition is dynamically linked against glibc; the baseline depends on the build host (for example, built on Ubuntu 24.04 it needs glibc ≥ 2.39 on the target). The installer checks with `ldd` and reports too-old versions. Do not install the desktop edition on headless servers — use the server node instead."
          }
        ]
      },
      {
        id: "openwrt",
        title: "OpenWrt routers",
        blocks: [
          {
            type: "p",
            text: "The OpenWrt client is a mesh / publishing node with **no remote desktop**, managed through its built-in web UI. The release page provides `.ipk` packages for runtime baselines such as 23.05, 19.07 and 18.06 (plain and compressed variants); filenames include the OpenWrt major.minor version and the exact opkg architecture. Run `opkg print-architecture` and `cat /etc/openwrt_release` on the router first, then download the matching package."
          },
          {
            type: "cards",
            items: [
              {
                title: "Pick an OpenWrt .ipk on the release page",
                desc: "Choose taromesh-openwrt-<major>.<minor>-<opkg-arch>-<variant>-<version>.ipk for your OpenWrt version and opkg architecture",
                href: releases,
                icon: "download",
                external: true
              }
            ]
          },
          {
            type: "steps",
            items: [
              {
                title: "Update the package index",
                text: "On the router run `opkg update` (or `scp` the .ipk to `/tmp` first)."
              },
              {
                title: "Install the matching package",
                text: "`opkg install /tmp/<downloaded .ipk>`, for example `opkg install /tmp/taromesh-openwrt-19.07-aarch64_cortex-a53-plain-0.2.1.ipk`. Dependencies `kmod-tun`, `libpthread` and `ip-full` are resolved by opkg; if it reports a kernel module mismatch, install the `kmod-tun` matching your firmware first."
              },
              {
                title: "Switching from legacy auto-update",
                text: "Older built-in update scripts do not understand the runtime field and will not receive the newly named packages. Install one IPK matching your OpenWrt version and opkg architecture manually (or reflash the ROM) as above; afterwards built-in auto-update only accepts packages with an exact runtime match."
              },
              {
                title: "Edit the configuration",
                text: "Edit `/etc/taromesh/config.ini`: for self-hosting set `[Service] control_server_url` and `user_token`; the community edition can keep the default signalling. Keep `[Wireguard] enabled=1` and `[Rdp] enabled=0`."
              },
              {
                title: "Restart the service",
                text: "`/etc/init.d/taromesh restart`."
              },
              {
                title: "Open the web console",
                text: "Browse to `http://<router-ip>:7081/`. On first open you set an admin username and password and receive a recovery code — keep it safe, it resets a forgotten password."
              }
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "Configuration and data",
            text: "OpenWrt runs as root and keeps config and the SQLite database under `/etc/taromesh/` (writable overlayfs). Without `kmod-tun` or `ip-full` mesh cannot create its TUN device; install them from the OpenWrt package manager first."
          }
        ]
      },
      {
        id: "android",
        title: "Android 8+",
        blocks: [
          {
            type: "p",
            text: "The Android client is a **controller**: remote desktop, mesh, tunnelling and file transfer. Host mode is not supported."
          },
          {
            type: "cards",
            items: [
              {
                title: "Android package (release)",
                desc: "taromesh-android-release-universal-0.2.1.apk",
                href: dl("taromesh-android-release-universal-" + v + "-.apk"),
                icon: "download"
              },
              {
                title: "Debug build (fallback)",
                desc: "Only if the release page has no release APK: taromesh-android-debug-universal-0.2.1.apk",
                href: dl("taromesh-android-debug-universal-" + v + "-.apk"),
                icon: "devices"
              }
            ]
          },
          {
            type: "steps",
            items: [
              {
                title: "Download the APK",
                text: "Open the release page in your phone browser and download `taromesh-android-release-universal-0.2.1.apk` (or tap the Android button on the [download page](/download))."
              },
              {
                title: "Allow unknown apps",
                text: "Allow your browser / file manager to “install unknown apps” in system settings, then tap the APK to install."
              },
              {
                title: "First launch and VPN authorization",
                text: "Open the app, go to the Mesh page and tap “Start backend service”; allow the connection in the system VPN dialog. The backend runs as a `VpnService` and powers mesh, remote desktop and tunnelling."
              },
              {
                title: "Start using it",
                text: "Once the virtual IP and Peer ID appear, join meshes, publish or use services on the Tunnelling page, or connect to other devices on the Remote Desktop page."
              },
              {
                title: "Settings and account",
                text: "Settings lets you switch Simplified Chinese / English, follow the system language and auto-connect on launch; the Profile tab signs in to your account."
              }
            ]
          },
          {
            type: "note",
            tone: "tip",
            title: "Usage tips",
            text: "Keep the foreground notification alive; some vendors also require allowing TaroMesh in battery optimisation. If a version only publishes a debug build, pick `taromesh-android-debug-universal-0.2.1.apk` on the same release page — debug builds are not meant for daily use."
          }
        ]
      },
      {
        id: "ios",
        title: "iOS 15+",
        blocks: [
          {
            type: "p",
            text: "The TaroMesh iOS client is **not on the App Store yet**; the App Store link below is a placeholder:"
          },
          {
            type: "cards",
            items: [
              {
                title: "App Store (coming soon)",
                desc: "https://apps.apple.com/app/taromesh (placeholder link, live once published)",
                href: "https://apps.apple.com/app/taromesh",
                external: true,
                icon: "download",
                badge: "Placeholder"
              }
            ]
          },
          {
            type: "ul",
            items: [
              "iOS is a controller: join meshes, connect to remote desktops, transfer files and play audio — it cannot be controlled as a host.",
              "The first connection asks you to allow a VPN configuration (Network Extension).",
              "Release timing follows official announcements; until iOS is available, use an Android or desktop client to reach your devices."
            ]
          }
        ]
      },
      {
        id: "macos",
        title: "macOS and other notes",
        blocks: [
          {
            type: "p",
            text: "The macOS 13+ client is also published on GitHub Releases (`.dmg` / `.zip`); on first use grant Screen Recording and Accessibility in System Settings. Its installation steps are not covered here — follow the [release page](releases-link)."
          }
        ]
      },
      {
        id: "config",
        title: "Where config.ini lives",
        blocks: [
          {
            type: "table",
            head: ["Platform", "Configuration file", "Notes"],
            rows: [
              [
                "Windows",
                "`C:\\ProgramData\\TaroMesh\\config.ini`",
                "Created by the installer; portable builds use their extraction directory (or `--config`)."
              ],
              [
                "Linux desktop",
                "`/etc/taromesh/config.ini`",
                "Created by the installer, never overwritten; data and logs in `/var/lib/taromesh/`."
              ],
              ["OpenWrt", "`/etc/taromesh/config.ini`", "Config and the SQLite database both live here."],
              ["Android / iOS", "Built into the app / App Group", "Configured through the app UI; no manual editing needed."]
            ]
          },
          {
            type: "p",
            text: "The most useful client settings (see the `config.ini` template in the package for the full set):"
          },
          {
            type: "table",
            head: ["Setting", "Description"],
            rows: [
              [
                "`[Service] control_server_url`",
                "Your self-hosted Web Server, for example `https://web.example.com:7080`. Empty = community signalling; once set, the client only talks to nodes under that Web Server."
              ],
              [
                "`[Service] signal`",
                "Signalling address (`wss://.../ws`) for the three-tier / community distributed mode. Leave empty for self-hosting."
              ],
              [
                "`[Service] mode`",
                "`normal` for a regular client; `server` makes this node a publishing target (see [Server node](/docs/server))."
              ],
              [
                "`[Service] user_token`",
                "Account binding token; written automatically when signing in on the client Account page."
              ],
              [
                "`[Service] auto_update_url`",
                "Update entry, defaults to `https://update.taromesh.com`; point it at an intranet mirror or disable auto-update for offline deployments."
              ],
              [
                "`[Service] relay_servers`",
                "Custom TURN relays, format `url|username|password`, separated by `;`. Empty uses the control plane policy."
              ],
              [
                "`[Wireguard] enabled` / `[Rdp] enabled` / `[Publish] enabled`",
                "Switches for mesh / remote desktop / tunnelling; keep at least one on. Restart the backend after changing them under Settings → Core Modules."
              ]
            ]
          }
        ]
      },
      {
        id: "verify",
        title: "Checksums and offline deployment",
        blocks: [
          {
            type: "ul",
            items: [
              "The release page includes `SHA256SUMS` — verify checksums after downloading.",
              "Upgrading never overwrites existing configuration or data; offline / intranet deployments can point auto-update at an internal mirror or disable it in `config.ini`.",
              "Self-hosted clients and server nodes must connect to the same Web Server; they cannot interoperate with community nodes.",
              "Android and iOS are controllers only, and OpenWrt has no remote desktop; use a Windows / Linux / macOS desktop to be controlled."
            ]
          }
        ]
      }
    ]
  },
  {
    slug: "server",
    group: "deploy",
    icon: "network",
    title: "Server node installation & configuration (clientd + client-web)",
    summary: "Install the musl static server node on Linux for port publishing, the embedded TURN relay and mesh forwarding — amd64 and arm64.",
    sections: [
      {
        id: "overview",
        title: "What a server node is",
        blocks: [
          {
            type: "p",
            text: "A server node is the TaroMesh daemon running in its built-in server mode. The `taromesh-server` package contains two musl static binaries:"
          },
          {
            type: "ul",
            items: [
              "`clientd`: the daemon handling mesh, port publishing, the embedded TURN relay and the wildcard HTTP / HTTPS entry.",
              "`client-web`: a separate management UI listening on port `7081`. It only reads and writes the control state over local IPC; stopping it does not interrupt `clientd`'s data plane."
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "Linux only · musl static",
            text: "Server nodes are available for **Linux** only, on **amd64 (x86_64)** and **arm64 (aarch64)**. They are fully static musl builds: no GLIBC dependency, no RDP, no desktop, X11 or FFmpeg. Full clients with remote desktop cannot be replaced by the static package."
          }
        ]
      },
      {
        id: "download",
        title: "Download (Linux amd64 / arm64)",
        blocks: [
          {
            type: "p",
            text: "Architecture names: **amd64 is x86_64**, **arm64 is aarch64** in file names. Run `uname -m` on the server before downloading."
          },
          {
            type: "cards",
            items: [
              {
                title: "x86_64 (amd64) · install script",
                desc: "taromesh-server-0.2.1-linux-x86_64.run",
                href: dl("taromesh-server-" + v + "-linux-x86_64.run"),
                icon: "download"
              },
              {
                title: "x86_64 (amd64) · portable archive",
                desc: "taromesh-server-0.2.1-linux-x86_64.zip",
                href: dl("taromesh-server-" + v + "-linux-x86_64.zip"),
                icon: "files"
              },
              {
                title: "aarch64 (arm64) · install script",
                desc: "taromesh-server-0.2.1-linux-aarch64.run",
                href: dl("taromesh-server-" + v + "-linux-aarch64.run"),
                icon: "download"
              },
              {
                title: "aarch64 (arm64) · portable archive",
                desc: "taromesh-server-0.2.1-linux-aarch64.zip",
                href: dl("taromesh-server-" + v + "-linux-aarch64.zip"),
                icon: "files"
              }
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "Package contents",
            text: "A `.run` is a self-extracting installer (`sudo sh xxx.run`). Extract a `.zip` to get a folder with `bin/`, `install.sh`, `uninstall.sh` and `share/config.ini.example`. Every asset is listed on the [release page](releases-link) together with `SHA256SUMS`."
          }
        ]
      },
      {
        id: "install",
        title: "Install and upgrade",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "Upload the package",
                text: "Copy the package for your architecture to the server, for example `/tmp`."
              },
              {
                title: "Run the installer",
                text: "`sudo sh taromesh-server-0.2.1-linux-x86_64.run`; add `--lang=en` for English. With the zip, extract it and run `sudo sh install.sh`."
              },
              {
                title: "What the installer does",
                text: "Installs `ca-certificates` and other dependencies through apt / dnf / yum / zypper / pacman / apk / opkg (`--skip-deps` skips this), creates the `taromesh` system user and registers services: `taromesh-clientd` and `taromesh-clientweb` systemd units, or init scripts of the same names on OpenRC / SysV."
              },
              {
                title: "Know the directories",
                text: "Config in `/etc/taromesh/config.ini` (never overwritten, defaults to `mode=server` on first install); programs in `/opt/taromesh/`; data, logs and SQLite in `/var/lib/taromesh/`. `config.ini` must be writable by the service user because `clientd` writes back the assigned `node_id` and token and `client-web` stores the management UI credentials."
              },
              {
                title: "Verify static linking",
                text: "`file /opt/taromesh/bin/clientd` should report `statically linked`; `ldd /opt/taromesh/bin/clientd` should say it is not a dynamic executable."
              },
              {
                title: "Upgrade",
                text: "Run the new installer: it stops the old service, uninstalls the old program while keeping configuration and data, then installs the new version."
              }
            ]
          },
          {
            type: "note",
            tone: "warn",
            title: "Run both processes as the same user",
            text: "`clientd` and `client-web` must run as the same system user, otherwise Unix socket permissions stop the UI from reaching IPC. They also need the same `--config` and `--home` arguments — the installer-generated units already set these."
          }
        ]
      },
      {
        id: "config",
        title: "config.ini reference",
        blocks: [
          {
            type: "p",
            text: "After installation the configuration lives in `/etc/taromesh/config.ini`. Below is a self-hosted (two-tier) example — replace `web.example.com` with your Web Server and fill in your token:"
          },
          {
            type: "code",
            title: "/etc/taromesh/config.ini (self-hosted example)",
            lang: "ini",
            code: `[Service]
# Self-hosting: API and WebSocket both go straight to your Web Server
control_server_url=https://web.example.com:7080
# Signalling for three-tier / community distributed mode; leave empty for self-hosting
signal=
# Server mode; user_token decides which account owns this node
mode=server
user_token=<Web Server system_server_token or a regular account token>
auto_update_url=https://update.taromesh.com
database=taromesh.db
ipc_port=7420
loglevel=info
log_max_size=20m
log_max_backups=10

[Server]
# Public addresses (empty = filled from control plane); domain is shown as domain:port
ipv4=
ipv6=
domain=
# Allowed entry port range; empty means unrestricted
port_begin=
port_end=

[Wireguard]
enabled=1
backend=system
mtu=1400

[Rdp]
enabled=0

[Publish]
enabled=1
show_advanced_protocols=0

[Http]
enabled=1
http_listen=0.0.0.0:80
https_listen=0.0.0.0:443
base_domain=example.com
cert_mode=manual
cert_file=/etc/taromesh/certs/wildcard.crt
key_file=/etc/taromesh/certs/wildcard.key

[Turn]
enabled=1
udp_listen=0.0.0.0:3478
tcp_listen=0.0.0.0:3478
internal_tcp_listen=127.0.0.1:53490
external_ip=
realm=taromesh
username=taromesh_user
password=change-me
relay_port_begin=49152
relay_port_end=65535

[Web]
listen=0.0.0.0:7081`
          },
          {
            type: "p",
            text: "Key settings:"
          },
          {
            type: "table",
            head: ["Setting", "Description"],
            rows: [
              ["`[Service] mode`", "`server` for server mode; regular clients keep `normal`."],
              [
                "`[Service] control_server_url`",
                "Your self-hosted Web Server address; once set, this node only interoperates with nodes on that control plane."
              ],
              [
                "`[Service] signal`",
                "Only for three-tier / community distributed mode; leave empty for self-hosting and use `control_server_url`."
              ],
              [
                "`[Service] user_token`",
                "Account token used to register the server node. For self-hosting use the Web Server's `system_server_token` (set under `[WebServer]` or printed once in its first-start log)."
              ],
              [
                "`[Service] relay_servers`",
                "Custom TURN relay list, `url|username|password`, separated by `;`; takes precedence over control-plane policy."
              ],
              [
                "`[Wireguard] enabled` / `backend` / `mtu`",
                "Mesh switch, TUN backend (`system`) and MTU (default `1400`). A pure publishing / relay server may disable mesh, but at least one of `[Wireguard]`, `[Rdp]` and `[Publish]` must stay enabled."
              ],
              ["`[Publish] enabled`", "Master switch for publishing; when off the node refuses publishes from other peers."],
              ["`[Publish] show_advanced_protocols`", "Whether to show WS / WSS in the protocol list (default `0`)."],
              ["`[Http] enabled`", "Wildcard HTTP / HTTPS publishing entry (ignored by normal clients)."],
              ["`[Http] http_listen` / `https_listen`", "Listen addresses, defaults `0.0.0.0:80` / `0.0.0.0:443`."],
              ["`[Http] base_domain`", "Wildcard root; each published service gets `<random 5 chars>.<base_domain>`."],
              [
                "`[Http] cert_mode`",
                "`manual` uses `cert_file` / `key_file`; `auto` uses certmagic to issue and renew certificates."
              ],
              [
                "`[Http] acme_email` / `acme_ca` / `dns_provider` / `dnspod_secret_id` / `dnspod_secret_key` / `acme_cert_dir`",
                "ACME options for `cert_mode=auto`; DNS-01 currently supports `dnspod`, empty `acme_ca` means Let's Encrypt production."
              ],
              ["`[Http] turn_sni`", "SNI prefix for TURN/TLS, default `turn.<base_domain>`."],
              ["`[Turn] enabled`", "Embedded TURN relay switch (default `0`)."],
              ["`[Turn] udp_listen` / `tcp_listen`", "TURN listen addresses, defaults `0.0.0.0:3478`."],
              [
                "`[Turn] internal_tcp_listen`",
                "Internal plaintext TURN/TCP listener the 443 TLS multiplexer forwards to, default `127.0.0.1:53490`."
              ],
              [
                "`[Turn] external_ip` / `realm`",
                "Public IP to announce (empty uses the `[Server]` address) and realm (default `taromesh`)."
              ],
              [
                "`[Turn] username` / `password` / `static_auth_secret`",
                "TURN credentials; `static_auth_secret` (TURN REST API shared secret) wins when set."
              ],
              ["`[Turn] relay_port_begin` / `relay_port_end`", "Relay port range, defaults `49152`–`65535`."],
              ["`[Web] listen`", "Management UI listen address, default `0.0.0.0:7081`; restart after changing."],
              [
                "`[Service] loglevel` / `log_max_size` / `log_max_backups`",
                "Log level and rotation (default limit `20m`, 10 backups kept; `0` keeps none)."
              ]
            ]
          }
        ]
      },
      {
        id: "systemd",
        title: "Services, logs and systemd",
        blocks: [
          {
            type: "p",
            text: "Installing with `.run` / `install.sh` enables the services automatically. Common commands:"
          },
          {
            type: "code",
            lang: "bash",
            code: `# Status
systemctl status taromesh-clientd taromesh-clientweb
# Live logs
journalctl -u taromesh-clientd -f
journalctl -u taromesh-clientweb -f
# Restart after editing config
sudo systemctl restart taromesh-clientd taromesh-clientweb`
          },
          {
            type: "p",
            text: "For a manual deployment (extracted zip or `--no-service`) write your own unit, for example:"
          },
          {
            type: "code",
            title: "/etc/systemd/system/taromesh-clientd.service",
            lang: "ini",
            code: `[Unit]
Description=TaroMesh clientd
After=network-online.target
Wants=network-online.target
[Service]
Type=simple
User=taromesh
Group=taromesh
ExecStart=/opt/taromesh/clientd --config /etc/taromesh/config.ini --home /var/lib/taromesh
Restart=always
RestartSec=3
[Install]
WantedBy=multi-user.target`
          },
          {
            type: "p",
            text: "`client-web` uses the same unit with `client-web` as `Description` and `ExecStart`, plus `After=taromesh-clientd.service`. To run them by hand:"
          },
          {
            type: "code",
            lang: "bash",
            code: `sudo mkdir -p /etc/taromesh /var/lib/taromesh
sudo chown taromesh:taromesh /etc/taromesh /var/lib/taromesh
./clientd    --config /etc/taromesh/config.ini --home /var/lib/taromesh
./client-web --config /etc/taromesh/config.ini`
          },
          {
            type: "p",
            text: "The management UI defaults to `http://<server-ip>:7081/` and asks you to set a login password on first open; after signing in you can inspect status and mesh / publish / relay settings. The installer's unit grants `clientd` `CAP_NET_ADMIN` / `CAP_NET_RAW` so it can create the TUN device."
          }
        ]
      },
      {
        id: "ports",
        title: "Ports and firewall",
        blocks: [
          {
            type: "table",
            head: ["Port", "Protocol", "Purpose", "Recommendation"],
            rows: [
              ["7081", "TCP", "client-web management UI", "Admin IPs only, or behind a reverse proxy with HTTPS"],
              ["80 / 443", "TCP", "`[Http]` wildcard HTTP / HTTPS publishing entry (when enabled)", "Open to the internet"],
              ["3478", "UDP + TCP", "Embedded TURN relay (when enabled)", "Open to the internet"],
              ["443", "TCP", "TURN/TLS multiplexer entry `turn.<base_domain>` (when enabled)", "Open to the internet"],
              [
                "49152–65535",
                "UDP",
                "TURN relay port range (when enabled)",
                "Open the configured `relay_port_begin`–`relay_port_end` range"
              ],
              ["7080 or 443", "TCP", "Outbound access to the Web Server (`control_server_url`)", "Outbound only"],
              ["7420 (IPC loopback fallback)", "TCP (loopback)", "Local IPC", "Never expose to the internet"]
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "Cloud security groups",
            text: "Open the same ports in your cloud security group. For an external coturn relay, follow the notes in `docs/turn-relay.md` in the repository (do not set `external-ip`; certificates need `CA:FALSE` and a SAN; the private key must be readable by the container user)."
          },
          {
            type: "image",
            src: "/docs/publish-en.png",
            alt: "Desktop client tunnelling page mockup",
            caption: "Publishing is accessed from the client's Tunnelling page (illustrative mockup; see [Port publishing](/docs/publish))."
          }
        ]
      },
      {
        id: "ops",
        title: "Uninstall, backup and troubleshooting",
        blocks: [
          {
            type: "ul",
            items: [
              "**Uninstall**: `sudo /opt/taromesh/uninstall.sh` stops the services and removes programs while keeping `/etc/taromesh` and `/var/lib/taromesh`; add `--purge` to delete config and data too.",
              "**Backup**: regularly back up `/etc/taromesh/config.ini`, the database, certificates and `rdp-shared` (if used) under `/var/lib/taromesh/`.",
              "**Node missing from the control plane**: check that `control_server_url` is reachable and `user_token` is valid, then read `journalctl -u taromesh-clientd -n 100 --no-pager`.",
              "**Published hostname or port not working**: check that `[Http]` / `[Publish]` are enabled, `base_domain` and the certificate match, firewall / security groups are open, and the server node is online.",
              "**`GLIBC_2.xx not found`**: a dynamically linked old build or the wrong architecture was used. Use the static musl package from this page and confirm `uname -m` matches the package architecture."
            ]
          },
          {
            type: "cards",
            items: [
              {
                title: "Web Server installation",
                desc: "Deploy the control plane first, then point server nodes at it with control_server_url.",
                href: "/docs/web-server",
                icon: "globe"
              },
              {
                title: "Port publishing guide",
                desc: "Publish services from a client, pick server nodes and use custom domains.",
                href: "/docs/publish",
                icon: "tunnel"
              },
              {
                title: "Client installation",
                desc: "Downloads and installation for Windows / Linux / OpenWrt / Android / iOS.",
                href: "/docs/clients",
                icon: "download"
              },
              {
                title: "Self-host overview",
                desc: "The whole control plane in six steps.",
                href: "/self-host",
                icon: "network"
              }
            ]
          }
        ]
      }
    ]
  },
  {
    slug: "web-server",
    group: "deploy",
    icon: "globe",
    title: "Web Server installation & configuration (control plane)",
    summary: "Install the musl static Web Server control plane on Linux: HTTP API, built-in /ws control channel and web admin console — amd64 and arm64.",
    sections: [
      {
        id: "overview",
        title: "What Web Server is",
        blocks: [
          {
            type: "p",
            text: "Web Server is the TaroMesh control plane: HTTP API, the built-in `/ws` control channel, a static web admin console and storage for accounts, devices, policy and orders. It uses SQLite by default and can switch to PostgreSQL. A self-hosted (two-tier) deployment only needs Web Server + one or more server nodes + clients — **no separate Signal service**. Signal is only used by distributed multi-node community deployments."
          },
          {
            type: "ul",
            items: [
              "**Accounts and devices**: stores the accounts shared by the website / clients, node bindings, policy and branding.",
              "**Built-in /ws control channel**: clients and server nodes only connect to your Web Server; no separate signalling is needed.",
              "**Auto-update artifact store**: the `[Update]` section hosts or links update artifacts and manifests.",
              "**Web admin console**: served on the same port as the API, signed in with the `admin` account."
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "Scope",
            text: "Web Server here is the self-hosted control-plane program `web-server`. The marketing and account portal (taromesh-web, Next.js) is a separate project. Web Server is **Linux-only** (amd64 / arm64) and fully static musl."
          }
        ]
      },
      {
        id: "download",
        title: "Download (Linux amd64 / arm64)",
        blocks: [
          {
            type: "p",
            text: "In file names **amd64 is x86_64** and **arm64 is aarch64**. Run `uname -m` before downloading."
          },
          {
            type: "cards",
            items: [
              {
                title: "x86_64 (amd64) · install script",
                desc: "taromesh-web-server-0.2.1-linux-x86_64.run",
                href: dl("taromesh-web-server-" + v + "-linux-x86_64.run"),
                icon: "download"
              },
              {
                title: "x86_64 (amd64) · portable archive",
                desc: "taromesh-web-server-0.2.1-linux-x86_64.zip",
                href: dl("taromesh-web-server-" + v + "-linux-x86_64.zip"),
                icon: "files"
              },
              {
                title: "aarch64 (arm64) · install script",
                desc: "taromesh-web-server-0.2.1-linux-aarch64.run",
                href: dl("taromesh-web-server-" + v + "-linux-aarch64.run"),
                icon: "download"
              },
              {
                title: "aarch64 (arm64) · portable archive",
                desc: "taromesh-web-server-0.2.1-linux-aarch64.zip",
                href: dl("taromesh-web-server-" + v + "-linux-aarch64.zip"),
                icon: "files"
              }
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "All assets",
            text: "A `.run` is a self-extracting installer (`sudo sh xxx.run`); a `.zip` extracts to a folder with `bin/web-server`, `install.sh`, `uninstall.sh` and `share/config.ini.example`. All releases and `SHA256SUMS` are on the [release page](releases-link)."
          }
        ]
      },
      {
        id: "install",
        title: "Install, upgrade and uninstall",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "Run the installer",
                text: "`sudo sh taromesh-web-server-0.2.1-linux-x86_64.run` (add `--lang=en` / `--lang=zh`). With the zip, extract it and run `sudo sh install.sh`. `--no-service` installs files without registering systemd."
              },
              {
                title: "Know the layout",
                text: "Programs in `/opt/taromesh-web-server/`, config in `/etc/taromesh-web-server/config.ini` (never overwritten), working directory and data in `/var/lib/taromesh-web-server/`. Relative paths in the config (such as `./taromesh-web.db` and `./artifacts/update`) resolve against that working directory."
              },
              {
                title: "Service starts automatically",
                text: "The installer registers and starts the systemd service `taromesh-web-server` under the dedicated system user `taromesh`."
              },
              {
                title: "Read the first-start log for the admin password",
                text: "Run the command below and look for the randomly generated `admin` password."
              },
              {
                title: "Sign in and change the password",
                text: "Open `http://<server-ip>:7080`, sign in as `admin` with the password from the log and change it immediately."
              },
              {
                title: "Upgrade and uninstall",
                text: "Run the new installer to upgrade: the old program is replaced while `/etc/taromesh-web-server/config.ini` and `/var/lib/taromesh-web-server/` are preserved. Uninstall with `sudo /opt/taromesh-web-server/uninstall.sh` (keeps config and data) or add `--purge`."
              }
            ]
          },
          {
            type: "code",
            lang: "bash",
            code: `# Read the random admin password printed on first start
sudo journalctl -u taromesh-web-server -n 80 --no-pager`
          },
          {
            type: "note",
            tone: "warn",
            title: "There is no default admin password",
            text: "If `admin_password` is not configured, a random password is generated on first start and printed once in the log. If configured, it seeds the account, but an admin password you already changed is never overwritten. There is no public `admin/admin`-style password."
          }
        ]
      },
      {
        id: "config",
        title: "config.ini reference",
        blocks: [
          {
            type: "p",
            text: "The configuration file is `/etc/taromesh-web-server/config.ini`; the package ships a commented template. After editing run `sudo systemctl restart taromesh-web-server`. Self-hosted example:"
          },
          {
            type: "code",
            title: "/etc/taromesh-web-server/config.ini",
            lang: "ini",
            code: `[WebServer]
# HTTP/HTTPS listen port; HTTPS also needs both certificate settings below
port=7080
loglevel=info
# SQLite by default (relative to the working directory); use a connection string for PostgreSQL
database=./taromesh-web.db
# database=postgres://user:password@127.0.0.1:5432/taromesh

# Generated randomly on first start and printed once; or set the initial password here
#admin_password=
# Session signing secret; empty = random on every start (sign-in lost after restart)
#jwt_secret=

# Built-in account credentials for server node registration; empty = generated and printed once
#system_server_token=
#system_server_password=

# STUN list handed to clients
stun_servers=stun:stun.cloudflare.com:3478,stun:stun.l.google.com:19302
# Support contact included with registration responses
#support_email=support@taromesh.com
#support_phone=

# Optional: let Web Server serve HTTPS directly (both files required)
#tls_cert_file=/etc/taromesh-web-server/certs/server.crt
#tls_key_file=/etc/taromesh-web-server/certs/server.key

[Update]
artifact_dir=./artifacts/update
#external_base_url=https://cdn.example.com/taromesh
channel=stable

[Smtp]
host=smtp.example.com
port=25
from=noreply@example.com
user=noreply@example.com
#password=
domain=example.com
timeout_ms=5000
dry_run=1`
          },
          {
            type: "p",
            text: "Key settings:"
          },
          {
            type: "table",
            head: ["Setting", "Description"],
            rows: [
              ["`[WebServer] port`", "HTTP/HTTPS listen port, default `7080`."],
              ["`[WebServer] loglevel`", "Log level / filter, for example `info` or `web_server=debug`."],
              [
                "`[WebServer] database`",
                "SQLite file path by default (relative to the service working directory). Starting with `postgres://` or `postgresql://` selects PostgreSQL (create the database beforehand; tables are created / migrated automatically)."
              ],
              [
                "`[WebServer] admin_password`",
                "Initial admin password. Empty = random on first start, printed once in the log. An existing admin account whose password was changed is never overwritten."
              ],
              [
                "`[WebServer] jwt_secret`",
                "Session signing secret. Empty = random on every start (users must sign in again after restarts). Set a fixed value in production."
              ],
              [
                "`[WebServer] system_server_token` / `system_server_password`",
                "Token and password of the built-in `system_server` account. Server nodes use this token in their `user_token`. Empty = random on first start, printed once."
              ],
              [
                "`[WebServer] tls_cert_file` / `tls_key_file`",
                "Set both to make Web Server serve HTTPS directly. Without them it speaks plain HTTP — put Caddy / Nginx in front."
              ],
              ["`[WebServer] stun_servers`", "STUN list handed to clients (comma separated)."],
              [
                "`[WebServer] support_email` / `support_phone`",
                "Support contact delivered to clients with registration responses."
              ],
              [
                "`[WebServer] internal_token`",
                "Shared secret for internal APIs (`/api/v1/internal/*`); only needed when connecting a separate Signal, and both sides must match."
              ],
              [
                "`[WebServer] signal_nodes` / `signal_ca_file`",
                "Only for three-tier / community distributed Signal deployments. Leave commented out for self-hosting; no Signal is required."
              ],
              ["`[Update] artifact_dir`", "Directory for locally hosted update artifacts, default `./artifacts/update`."],
              [
                "`[Update] external_base_url`",
                "Optional CDN / reverse-proxy prefix; when set it is prepended to local download URLs."
              ],
              [
                "`[Update] channel`",
                "Default release channel (such as `stable` / `beta`) used when the client does not specify one."
              ],
              [
                "`[Update] signing_public_key`",
                "Reserved manifest / artifact signing public key (Ed25519); currently only passed through."
              ],
              [
                "`[Smtp] host` / `port` / `from` / `user` / `password` / `domain` / `timeout_ms` / `dry_run`",
                "Outgoing mail configuration (for example password-reset codes). `dry_run=1` is debug mode and sends nothing."
              ]
            ]
          }
        ]
      },
      {
        id: "tls",
        title: "HTTPS, reverse proxy and TLS",
        blocks: [
          {
            type: "p",
            text: "Do not run production on plain HTTP. There are two options:"
          },
          {
            type: "ul",
            items: [
              "**Reverse proxy (recommended)**: bind Web Server to `127.0.0.1:7080` (or keep 7080 private), let Caddy / Nginx terminate TLS and forward `443` to 7080. The API, admin console and `/ws` all share one upstream port; the proxy must forward WebSocket upgrades (Caddy does by default; Nginx needs `proxy_http_version 1.1` plus `Upgrade` / `Connection` headers).",
              "**HTTPS directly in Web Server**: set both `tls_cert_file` and `tls_key_file` in `config.ini` (the certificate must cover the domain / IP you use) and restart. Use `https://<domain>:7080` and update the clients' `control_server_url` to `https://` accordingly."
            ]
          },
          {
            type: "code",
            title: "Nginx reverse proxy example",
            lang: "nginx",
            code: `server {
    listen 443 ssl http2;
    server_name web.example.com;
    ssl_certificate     /etc/letsencrypt/live/web.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/web.example.com/privkey.pem;

    location / {
        proxy_pass http://127.0.0.1:7080;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
    }
}`
          },
          {
            type: "p",
            text: "With Caddy, `web.example.com { reverse_proxy 127.0.0.1:7080 }` is enough — Caddy obtains certificates automatically and proxies WebSockets. Use certificates from a real CA in production; self-signed certificates are for development or intranet testing only."
          }
        ]
      },
      {
        id: "database",
        title: "Database: SQLite and PostgreSQL",
        blocks: [
          {
            type: "ul",
            items: [
              "Default: `database=./taromesh-web.db` (SQLite, inside `/var/lib/taromesh-web-server/`) — zero configuration, single file, back up that file regularly.",
              "PostgreSQL: set `database` to `postgres://user:password@127.0.0.1:5432/taromesh` (or `postgresql://`). Create the database beforehand; tables are created and migrated by the service.",
              "After migrating, make sure the `web-server` service user can read and write the database and backup directory, and take a backup before upgrading."
            ]
          }
        ]
      },
      {
        id: "ports",
        title: "Ports, firewall and DNS",
        blocks: [
          {
            type: "table",
            head: ["Port", "Protocol", "Purpose", "Recommendation"],
            rows: [
              [
                "7080",
                "TCP",
                "Web Server HTTP/HTTPS (API, admin console, `/ws`)",
                "Reachable by clients and server nodes; or bind to loopback behind a reverse proxy"
              ],
              ["443", "TCP", "Reverse-proxy HTTPS (optional)", "Open to the internet when using a reverse proxy"],
              ["80", "TCP", "Caddy ACME / HTTP redirect (optional)", "Open to the internet when using Caddy / Let's Encrypt"],
              ["5432", "TCP", "PostgreSQL (if external)", "Reachable only from the Web Server host"],
              ["25 / 465 / 587", "TCP", "SMTP (if email is enabled)", "Outbound as required by your mail provider"]
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "Remember the node side",
            text: "Server nodes need outbound access to Web Server on 7080 (or 443); clients need access to Web Server and to the server nodes' publishing / TURN ports. With HTTPS make sure the certificate chain is complete — clients verify certificates."
          },
          {
            type: "p",
            text: "Suggested order: [install Web Server](/docs/web-server) → [install a server node](/docs/server) with `control_server_url` pointing here → [install clients](/docs/clients) and sign in to bind. See also the [self-host overview](/self-host)."
          }
        ]
      },
      {
        id: "ops",
        title: "Logs, backups and upgrades",
        blocks: [
          {
            type: "code",
            lang: "bash",
            code: `# Service status and logs
sudo systemctl status taromesh-web-server
sudo journalctl -u taromesh-web-server -f

# Back up SQLite (example)
sudo systemctl stop taromesh-web-server
sudo cp /var/lib/taromesh-web-server/taromesh-web.db /var/backups/taromesh-web-$(date +%F).db
sudo systemctl start taromesh-web-server`
          },
          {
            type: "ul",
            items: [
              "The log contains sensitive values such as the server-node token and the initial admin password — do not paste it publicly.",
              "Upgrade: run the new installer or extracted `install.sh`; config and data directories stay untouched. Back up the database and `/etc/taromesh-web-server/` before upgrading.",
              "Health check: `curl -fsS http://127.0.0.1:7080/` returning the page means the service is up. When debugging server-node registration, check the node's `control_server_url` and `user_token`."
            ]
          },
          {
            type: "cards",
            items: [
              {
                title: "Server node installation",
                desc: "Static clientd + client-web package, HTTP publishing and TURN relay.",
                href: "/docs/server",
                icon: "network"
              },
              {
                title: "Client installation",
                desc: "Downloads, installation and config.ini locations per platform.",
                href: "/docs/clients",
                icon: "download"
              },
              {
                title: "Accounts & device binding",
                desc: "system_server token, client binding and account security.",
                href: "/docs/account",
                icon: "shield"
              },
              {
                title: "Self-host overview",
                desc: "The whole control plane in six steps.",
                href: "/self-host",
                icon: "globe"
              }
            ]
          }
        ]
      }
    ]
  }
];
