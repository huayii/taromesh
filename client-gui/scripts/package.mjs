// 组装绿色免安装包。
//
// 目标布局（拷贝整个目录到任何机器即可运行）：
//
//   taromesh/
//     client-gui(.exe)          桌面端
//     service/
//       client(.exe)            普通守护进程（系统服务的可执行文件）
//       clientd(.exe)           服务器版独立守护进程（--server 包）
//       service-installer(.exe) 服务安装器（提权后注册服务）
//       taromesh-*.db             SQLite 库（运行时生成，跟随目录）
//
// 用法：
//   node scripts/package.mjs            # 只把守护进程/安装器放进 target/<mode>/service
//   node scripts/package.mjs --dist     # 额外产出 dist/taromesh 绿色包
//   node scripts/package.mjs --server --dist   # 服务器版绿色包（dist/taromesh-server）
//   node scripts/package.mjs --dist --secure   # 分发 WSS/HTTPS 安全配置（复制开发 CA）
//   node scripts/package.mjs --dist --secure --signal-url=wss://test.domain:8081/ws
//
// secure 模式会在 dist/service/certs/dev-ca.crt 放公开 CA，并在 config.ini 中
// 启用 `signal=wss://…` 和 `signal_ca_file=certs/dev-ca.crt`；CA 私钥
// （certs/dev-ca.key）永远不会被打包。
//
// 前提：守护进程已构建（普通包 cargo build --release -p client；
// 服务器包 cargo build --release -p client --features server --bins）。
import { existsSync, mkdirSync, copyFileSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const guiRoot = resolve(here, "..");
const repoRoot = resolve(guiRoot, "..");

// 版本号单一真源：打包前把根 Cargo.toml 的版本同步到 Tauri/package/About 等
// 非 Rust 清单，避免绿色包里的版本号漂移。
execFileSync(process.execPath, [join(repoRoot, "scripts/sync-version.mjs")], { stdio: "inherit" });
const mode = process.env.TAURI_ENV_DEBUG ? "debug" : "release";
const isWindows = process.platform === "win32";
const exe = (name) => (isWindows ? `${name}.exe` : name);

const server = process.argv.includes("--server");
const cargoTarget = join(repoRoot, "target", mode);
const tauriTarget = join(guiRoot, "src-tauri", "target", mode);
const serviceDir = join(tauriTarget, "service");

function fail(message) {
  console.error(`[package] ${message}`);
  process.exit(1);
}

// —— 1) 守护进程 + 安装器放进 service 目录 ——
const artifacts = [
  { from: join(cargoTarget, exe("client")), to: join(serviceDir, exe("client")) },
  {
    from: join(cargoTarget, exe("service-installer")),
    to: join(serviceDir, exe("service-installer")),
  },
];
if (server) {
  artifacts.push({
    from: join(cargoTarget, exe("clientd")),
    to: join(serviceDir, exe("clientd")),
  });
}
for (const item of artifacts) {
  if (!existsSync(item.from)) {
    fail(
      `缺少构建产物 ${item.from}\n` +
        (server
          ? `请先执行: cargo build ${mode === "debug" ? "" : "--release "}-p client --features server --bins`
          : `请先执行: cargo build ${mode === "debug" ? "" : "--release "}-p client`),
    );
  }
}
mkdirSync(serviceDir, { recursive: true });
for (const item of artifacts) {
  copyFileSync(item.from, item.to);
  console.log(`[package] ${item.to}`);
}

// —— 1.2) 独立托盘（taromesh-tray） ——
//
// service-installer 会在安装/重启服务时拉起 `service/taromesh-tray` 并注册
// 登录任务；漏掉它，托盘不会出现，client-gui 的“保存并重启后台服务”
// 也就没有提权通道（只能回退到守护进程自重启）。
const trayFrom = join(cargoTarget, exe("taromesh-tray"));
if (existsSync(trayFrom)) {
  const trayTo = join(serviceDir, exe("taromesh-tray"));
  copyFileSync(trayFrom, trayTo);
  console.log(`[package] ${trayTo}`);
} else {
  console.warn(
    `[package] 警告：缺少 ${trayFrom}，绿色包不会包含托盘；` +
      "请先构建 taromesh-tray（Windows: cargo build --release -p client --bin taromesh-tray）",
  );
}

// —— 1.5) Windows：把 wintun.dll 放进 service 目录 ——
//
// Windows 的 TUN 后端（`backend=system`）在**运行时动态加载** wintun.dll
// （tun crate 调 `wintun::load()`），不是静态链接——绿色包不带它，组网
// 服务就建不起来（表现为"守护进程未开启组网服务"）。
// DLL 随 wintun-bindings crate 分发在 cargo registry 里，按架构取一份。
function copyWintunDll(targetDir) {
  if (!isWindows) return null;
  const registryRoots = [
    join(process.env.USERPROFILE ?? "", ".cargo", "registry", "src"),
    process.env.CARGO_HOME ? join(process.env.CARGO_HOME, "registry", "src") : null,
  ].filter(Boolean);
  const archDir = {
    x64: "amd64",
    arm64: "arm64",
    arm: "arm",
    ia32: "x86",
  }[process.arch];
  if (!archDir) return null;
  for (const root of registryRoots) {
    if (!existsSync(root)) continue;
    for (const crateDir of readdirSync(root)) {
      const base = join(root, crateDir);
      let entries = [];
      try {
        entries = readdirSync(base);
      } catch {
        continue;
      }
      for (const entry of entries) {
        if (!entry.startsWith("wintun-bindings-")) continue;
        const dll = join(base, entry, "wintun", "bin", archDir, "wintun.dll");
        if (!existsSync(dll)) continue;
        const dest = join(targetDir, "wintun.dll");
        copyFileSync(dll, dest);
        console.log(`[package] ${dest}（Windows 组网后端需要）`);
        return dest;
      }
    }
  }
  console.warn(
    "[package] 警告：没找到 wintun.dll（cargo registry 里没有 wintun-bindings）——" +
      "Windows 上用 backend=system 时组网服务会建不起来",
  );
  return null;
}

// —— 2) 可选：产出/更新绿色包 dist/taromesh ——
//
// **就地更新，绝不 rmSync 整个目录**：dist/taromesh 可能就是用户正在运行的
// 部署实例（身份库 taromesh-*.db、用户改过的 config.ini、运行中的服务）——
// 先删后拷会在服务运行时删一半崩掉，静默时则直接吞掉用户身份与配置。
// 文件被占用（服务/GUI 正在运行）且内容已一致时跳过；内容不同时才报错
// 提示先停服务，避免"以为更新了其实没有"。
if (process.argv.includes("--dist")) {
  const secure = process.argv.includes("--secure");
  const forceConfig = process.argv.includes("--force-config");
  const signalArg = process.argv.find((arg) => arg.startsWith("--signal-url="));
  const secureSignal = signalArg
    ? signalArg.slice("--signal-url=".length)
    : "";
  const guiExe = join(tauriTarget, exe("client-gui"));
  if (!existsSync(guiExe)) {
    fail(`缺少 GUI 可执行文件 ${guiExe}\n请先执行: pnpm tauri build`);
  }
  const dist = join(guiRoot, "dist", server ? "taromesh-server" : "taromesh");
  mkdirSync(join(dist, "service"), { recursive: true });

  /** 就地覆盖一个文件：被占用时内容一致则跳过，不一致才失败。 */
  function update(dest, from, { optional = false } = {}) {
    const same =
      existsSync(dest) &&
      statSync(dest).size === statSync(from).size &&
      Buffer.compare(readFileSync(dest), readFileSync(from)) === 0;
    if (same) return;
    try {
      copyFileSync(from, dest);
    } catch (error) {
      if (optional) {
        // 托盘通常常驻运行、文件被锁。把新版本放成 .new，提示用户在退出
        // 旧托盘（注销/重启）后替换；不阻断其余文件打包。
        const alternate = `${dest}.new`;
        copyFileSync(from, alternate);
        console.warn(
          `[package] 警告：${dest} 被占用，已写入 ${alternate}；` +
            "请在退出旧托盘后把它重命名为正式文件名。",
        );
        return;
      }
      fail(
        `无法更新 ${dest}：${error.message}\n` +
          `该文件可能被运行中的服务/GUI 占用，请先停止后台服务与界面再打包。`,
      );
    }
    console.log(`[package] ${dest}`);
  }

  update(join(dist, exe("client-gui")), guiExe);
  for (const item of artifacts) {
    update(join(dist, "service", item.to.split(/[\\/]/).pop()), item.from);
  }
  // 托盘同样要进绿色包（service-installer 从 service/taromesh-tray 拉起）。
  const trayBuilt = join(serviceDir, exe("taromesh-tray"));
  if (existsSync(trayBuilt)) {
    update(join(dist, "service", exe("taromesh-tray")), trayBuilt, { optional: true });
  }
  // 自动更新器：放在绿色包**根目录**（与 client-gui 同级，不在 service/ 下）。
  // GUI 会把它复制到临时目录后提权拉起，避免锁住自身所在的绿色目录。
  const updaterBuilt = join(cargoTarget, exe("taromesh-updater"));
  if (existsSync(updaterBuilt)) {
    update(join(dist, exe("taromesh-updater")), updaterBuilt, { optional: true });
  } else {
    console.warn(
      "[package] 警告：缺少 taromesh-updater——请以 --features update 构建：\n" +
        "  cargo build --release -p client --features update --bin taromesh-updater",
    );
  }
  // wintun.dll：先落到 serviceDir（该目录不会被运行中的进程锁），再就地
  // 同步进绿色包——服务运行时 DLL 被加载锁住，但内容一致会被 update 跳过。
  const wintunSrc = copyWintunDll(serviceDir);
  if (wintunSrc) {
    update(join(dist, "service", "wintun.dll"), wintunSrc);
  }
  // 附一份说明，方便别人知道这包怎么用。
  const readme = [
    server ? "TaroMesh 绿色免安装包（服务器版）" : "TaroMesh 绿色免安装包",
    "",
    "1) 双击 client-gui 启动桌面端；",
    "2) 首次启动若检测不到后台服务，会弹出授权对话框，点确认即自动注册系统服务；",
    "3) config.ini 是配置真源：普通/服务器模式（[Service] mode）、信令地址、",
    "   用户 Token、服务器地址与端口范围都在里面；",
    ...(server
      ? [
          "4) 服务器模式使用独立守护进程 service/clientd（config.ini 的 [Service] mode=server）；",
          "   user_token 可以留空，首次启动在首页「注册新用户」或「绑定已有 Token」，",
          "   成功后会写回配置并重启服务；",
          "5) 装好后可在「经我发布」页查看经本服务器发布服务的远程节点，并一键拉黑；",
          "6) [Http]/[Turn] 可启用泛域名 HTTP/HTTPS 发布与 443 端口复用；",
          "   证书必须覆盖 *.<base_domain> 与 <turn_sni>.<base_domain>；",
        ]
      : ["4) service/ 目录是守护进程与其数据（SQLite 库、配置），别删——删了会丢身份。"]),
    "",
    "· 远程桌面：JPEG 可直接使用；H.264/H.265/VP8/VP9/AV1、摄像头和硬件",
    "   编码需要外部 FFmpeg。把 ffmpeg 加入 PATH，或在 [Rdp] 填写",
    "   ffmpeg_path（例如 C:\\Users\\<用户>\\scoop\\shims\\ffmpeg.exe）。",
    "   Linux VAAPI 还要配置 vaapi_device；声音采集由系统音频库提供。",
    ...(secure
      ? [
          "",
          "安全部署：",
          `- config.ini 使用 ${secureSignal}；`,
          "- 公开 CA 已复制到 service/certs/dev-ca.crt，config.ini 通过相对路径",
          "  signal_ca_file=certs/dev-ca.crt 引用（守护进程工作目录是 service/）；",
          "- 证书必须包含实际访问的主机名/IP；开发证书 SAN 见 certs/ 生成命令；",
          "- certs/dev-ca.key 不会进入发布包，请只在内网开发环境使用开发 CA。",
        ]
      : []),
    "",
    "整个目录可以拷到别的机器直接用（需要相同架构的操作系统）。",
    "复制目录再跑一个实例时，必须先删除/移走 service 下的 taromesh.db 与",
    "taromesh-identity.db（以及 config.ini 里的 node_id/user_token），否则会继承",
    "原实例的 Peer ID、9 位组网 ID 和 WireGuard 私钥，出现两台机器同一个组网 ID。",
    "只复制程序与 config.ini，首次启动会自动申请新的 Peer ID 与组网 ID。",
  ].join("\n");
  writeFileSync(join(dist, "使用说明.txt"), readme, "utf8");
  // 安全包：只分发公开 CA，绝不包含 dev-ca.key。守护进程 cwd 是 service/，
  // 因此 CA 放 service/certs，config.ini 用相对路径 certs/dev-ca.crt。
  if (secure) {
    const caSource = join(repoRoot, "certs", "dev-ca.crt");
    if (!existsSync(caSource)) {
      fail(`secure 模式缺少开发 CA: ${caSource}\n请先运行 scripts/gen-dev-certs.ps1`);
    }
    const caDir = join(dist, "service", "certs");
    mkdirSync(caDir, { recursive: true });
    update(join(caDir, "dev-ca.crt"), caSource);
  }
  // 默认配置：普通包仅在不存在时写入，避免覆盖已部署实例的 node_id/用户修改；
  // secure 包使用 --force-config 才覆盖已有配置（WSS + CA 必须显式迁移）。
  const configTemplate = join(guiRoot, "config.default.ini");
  const configTarget = join(dist, "config.ini");
  const configMissing = !existsSync(configTarget);
  if (existsSync(configTemplate) && (configMissing || (secure && forceConfig))) {
    let text = readFileSync(configTemplate, "utf8");
    if (secure) {
      text = text.replace(/^signal=.*$/m, `signal=${secureSignal}`);
      // 模板里的 CA 行可能已被启用（开发机本地 wss 配置），也可能仍是注释：
      // 两种写法都要归一到同一路径，否则 secure 包会引用一个不存在的 CA。
      text = text.replace(/^#?signal_ca_file=.*$/m, "signal_ca_file=certs/dev-ca.crt");
    } else if (/^signal_ca_file=\S/m.test(text)) {
      // 非 secure 包不会复制 dev-ca.crt：模板若启用了自定义 CA，
      // 守护进程会因读不到证书而 TLS 失败。宁可当场提示，不做静默降级。
      console.warn(
        "[package] 警告：config.default.ini 启用了 signal_ca_file，但非 secure 包不携带 CA；" +
          "请用 --secure 打包，或确认目标机器已有该证书。",
      );
    }
    if (server) text = text.replace(/^mode=normal$/m, "mode=server");
    writeFileSync(configTarget, text, "utf8");
    console.log(`[package] ${configTarget}（${configMissing ? "新建" : "secure 覆盖"}）`);
  } else if (secure && existsSync(configTarget)) {
    console.warn(
      `[package] 已存在 ${configTarget}，未改动；需要切换 WSS/CA 请加 --force-config`,
    );
  }
  console.log(`[package] 绿色包: ${dist}`);
  console.log(`[package] 内容: ${readdirSync(dist).join(", ")}`);
}
