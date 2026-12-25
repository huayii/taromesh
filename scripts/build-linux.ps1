<#
.SYNOPSIS
  Windows -> SSH Linux 远程构建 helper。

  说明：本机原生构建（Windows/Linux/macOS/移动端）统一使用
  scripts/build.ps1；本脚本只负责同步源码到 Linux、远端编译/测试和回传，
  是 Windows 主机没有本地 Linux 工具链时的补充入口。

  在 rustdevhost 上一键同步源码、编译 Linux release、跑 workspace 测试，
  可选把产物复制回本机并部署到第二台 Linux 机器。

.EXAMPLE
  .\scripts\build-linux.ps1
  scripts/build-linux.ps1 -BuildHost "rustdevhost" -SkipTests -SkipDeploy

.EXAMPLE
  # 复用 rustdevhost 上已有的 target 缓存，跳过测试：
  .\scripts\build-linux.ps1 -CargoTargetDir "~/taromesh-linux/target" -SkipTests

.EXAMPLE
  # 只验证 RDP host/client（不构建 GUI/静态 Web）：
  .\scripts\build-linux.ps1 -RdpOnly

.EXAMPLE
  # 无桌面 Linux 服务器版：musl 静态、无 RDP、clientd + client-web
  .\scripts\build-linux.ps1 -Static

.NOTES
  默认构建机：build-host（SSH 别名，按需覆盖）
  默认测试/部署机：deploy-host（SSH 别名，按需覆盖）
  两台机器均使用 SSH 免密登录；sudo 密码仅在后续 E2E 脚本中需要。
#>
[CmdletBinding()]
param(
    [string]$BuildHost = "build-host",
    [string]$DeployHost = "deploy-host",
    [string]$RemoteDir = "taromesh-linux",
    [string]$CargoTargetDir = "",
    [switch]$SkipTests,
    [switch]$SkipDeploy,
    [switch]$NoCopyBack,
    # Skip the Tauri GUI build (Linux GUI needs WebKitGTK/pnpm; RDP tests do not).
    [switch]$SkipGui,
    # Only build/test the RDP host/client probe; do not build web-server/GUI.
    [switch]$RdpOnly,

    # 静态服务器版（musl）：产出 clientd + client-web + web-server + signal。
    #
    # - 无 GLIBC 依赖（目标机可以是任意 x86_64 Linux）；
    # - 不带 RDP（不链接 libxcb/libasound，也不需要桌面环境）；
    # - clientd 保留内嵌 TURN/HTTP 发布；client-web 是独立的管理界面进程；
    # - web-server / signal 是纯服务端 crate，同样按 AGENTS.md 的
    #   「Linux 服务端发布一律 musl 静态」要求全静态链接。
    [switch]$Static,
    # 静态版目标 triple（缺省 x86_64-unknown-linux-musl）。
    [string]$MuslTarget = "x86_64-unknown-linux-musl"
)

$ErrorActionPreference = "Stop"
if ($RdpOnly) { $SkipGui = $true }
if ($Static) { $SkipGui = $true }
$repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$archive = Join-Path $env:TEMP "taromesh-linux-src.tgz"
$manifest = Join-Path $env:TEMP "taromesh-linux-files.txt"
$remoteArchive = "/tmp/taromesh-linux-src.tgz"

function Invoke-Remote {
    param([string]$HostName, [string]$Command)
    & ssh -o BatchMode=yes -o ConnectTimeout=10 $HostName $Command
    if ($LASTEXITCODE -ne 0) {
        throw "远端命令失败（$HostName）：$Command"
    }
}

foreach ($tool in @("ssh", "scp", "tar", "git")) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
        throw "缺少命令：$tool（需要 Git for Windows / Windows OpenSSH）"
    }
}

Push-Location $repo
try {
    Write-Host "== [1/6] 打包工作区（tracked + 未忽略的新文件）..." -ForegroundColor Cyan
    # git ls-files also lists tracked files that were deleted locally; tar
    # would fail on those paths. Keep only entries that still exist.
    $files = @(git ls-files -co --exclude-standard | Where-Object {
        Test-Path (Join-Path $repo $_)
    })
    # 前端构建产物都被 .gitignore 排除，但 rust-embed 在编译期读取：
    # - web/dist：web-server 的管理端；
    # - client-gui/ui-dist：client-web / openwrt-web 的管理界面 SPA。
    # web-server 用 rust-embed 把 web/dist 编进二进制；client-web 嵌入
    # client-gui/ui-dist。两者都是 gitignore 产物，必须显式带上。
    $embeddedDirs = @("web\dist", "client-gui\ui-dist")
    foreach ($relative in $embeddedDirs) {
        $dir = Join-Path $repo $relative
        if (-not (Test-Path $dir)) {
            if ($relative -eq "client-gui\ui-dist") {
                throw "缺少 client-gui/ui-dist（client-web 需要嵌入管理界面），请先执行：pnpm --dir client-gui build"
            }
            throw "缺少 web/dist（web-server 需要嵌入前端静态文件），请先构建 web 前端"
        }
        $extra = Get-ChildItem $dir -Recurse -File | ForEach-Object {
            $_.FullName.Substring($repo.Length).TrimStart('\').Replace('\', '/')
        }
        $files = @($files + $extra | Sort-Object -Unique)
    }
    if ($files.Count -eq 0) { throw "git ls-files 没有返回文件" }
    # 必须用 LF：从 Git Bash 调用时 tar 可能是 GNU tar，CRLF 会把每行末尾的
    # \r 当成文件名的一部分（"xxx.tsx\r: Cannot stat"）导致打包失败。
    [System.IO.File]::WriteAllText(
        $manifest,
        ($files -join "`n") + "`n",
        [System.Text.UTF8Encoding]::new($false)
    )
    if (Test-Path $archive) { Remove-Item $archive -Force }
    # Git for Windows 的 GNU tar 会把 "C:\..." 里的冒号当成 rsh 主机名
    # （"Cannot connect to C: resolve failed"），必须显式 --force-local；
    # Windows 自带的 bsdtar 不认识该开关，先探测再决定。
    $tarArgs = @('-czf', $archive, '-T', $manifest)
    if (((& tar --version 2>&1 | Out-String) -match 'GNU tar')) {
        $tarArgs = @('--force-local') + $tarArgs
    }
    & tar @tarArgs
    if ($LASTEXITCODE -ne 0) { throw "tar 打包失败" }
    Write-Host ("    {0:N0} 个文件，{1:N1} MB" -f $files.Count, ((Get-Item $archive).Length / 1MB))

    Write-Host "== [2/6] 同步到 $BuildHost ..." -ForegroundColor Cyan
    Invoke-Remote $BuildHost "mkdir -p `"$RemoteDir`""
    # 保留 target（增量编译），清掉其它旧源码，避免删除过文件残留。
    Invoke-Remote $BuildHost "cd `"$RemoteDir`" && find . -mindepth 1 -maxdepth 1 ! -name target ! -name .git -exec rm -rf {} + || true"
    & scp -o BatchMode=yes $archive "${BuildHost}:$remoteArchive"
    if ($LASTEXITCODE -ne 0) { throw "scp 上传失败" }
    # `-m`（--touch）：解压后把文件 mtime 设为当前时间。tar 保留原始 mtime
    # 时，内容更新但时间戳比 target 里的 fingerprint 还旧，Cargo 会误判
    # “没变化”而继续用旧的 rlib（表现为“字段不存在”这种离奇编译错误）。
    # 依赖目录 target 保留，增量收益仍在；只强制重建 workspace 内的源码。
    Invoke-Remote $BuildHost "cd `"$RemoteDir`" && tar -xzmf `"$remoteArchive`""
    Invoke-Remote $BuildHost "rm -f `"$remoteArchive`""
    # certs/ 是本地开发证书（gitignore/不入 tar），但 Linux E2E 的 WSS/HTTPS
    # 用例需要它；同步源码时一并带过去，避免每轮手工 scp。
    $certsDir = Join-Path $repo "certs"
    if (Test-Path $certsDir) {
        & scp -r -o BatchMode=yes $certsDir "${BuildHost}:$RemoteDir/" 2>$null
        if ($LASTEXITCODE -ne 0) { throw "复制 certs 到构建机失败" }
    } else {
        Write-Host "本地没有 certs/，Linux 上的 WSS/HTTPS E2E 需要先准备证书。" -ForegroundColor Yellow
    }

    Write-Host "== [3/6] 在 $BuildHost 编译并测试 ..." -ForegroundColor Cyan
    $envPrefix = ""
    if ($CargoTargetDir.Trim().Length -gt 0) {
        # Cargo 不展开 ~：在远端命令里写成 "$HOME/..." 让 shell 展开。
        $remoteTarget = $CargoTargetDir.Trim()
        if ($remoteTarget.StartsWith("~/")) {
            $remoteTarget = '$HOME/' + $remoteTarget.Substring(2)
        }
        $envPrefix = "CARGO_TARGET_DIR=`"$remoteTarget`" "
    }
    $skipPrefix = ""
    if ($SkipTests) { $skipPrefix = "SKIP_TESTS=1 " }
    $remoteRelease = "$RemoteDir/target/release"
    if ($Static) {
        Write-Host "== [3/6] 静态 musl 构建 clientd + client-web（无 RDP）..." -ForegroundColor Cyan
        # 目标机只要 x86_64 Linux；构建机需要 musl target 与 musl-gcc：
        #   rustup target add x86_64-unknown-linux-musl
        #   sudo apt-get install -y musl-tools
        # 先给出可执行的缺失提示：musl-gcc 缺失时 C 依赖（ring/sqlite）会以
        # 一长串 cc 报错结束，对使用者没有指引。
        Invoke-Remote $BuildHost 'command -v musl-gcc >/dev/null 2>&1 || { echo "[deps] 缺少 musl-gcc：sudo apt-get install -y musl-tools" >&2; exit 3; }'
        $muslEnv = "export PATH=`"`$HOME/.cargo/bin:`$PATH`"; export CC_x86_64_unknown_linux_musl=musl-gcc; export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=musl-gcc; "
        $staticBuild = "${muslEnv}cd `"$RemoteDir`" && ${envPrefix}(rustup target list --installed | grep -qx `"$MuslTarget`" || rustup target add `"$MuslTarget`") && cargo build --release --locked --target `"$MuslTarget`" --no-default-features --features `"server,web-ui`" -p client --bin clientd --bin client-web"
        Invoke-Remote $BuildHost $staticBuild
        # web-server / signal 是纯服务端 crate（无 rdp feature），按同样的
        # musl target 全静态链接，避免目标机 GLIBC 版本不匹配。
        $staticServers = "${muslEnv}cd `"$RemoteDir`" && ${envPrefix}cargo build --release --locked --target `"$MuslTarget`" -p web-server -p signal"
        Invoke-Remote $BuildHost $staticServers
        if (-not $SkipTests) {
            Write-Host "== [3/6] 运行静态版单元测试 ..." -ForegroundColor Cyan
            Invoke-Remote $BuildHost "${muslEnv}cd `"$RemoteDir`" && ${envPrefix}cargo test -p client --target `"$MuslTarget`" --no-default-features --features `"server,web-ui`" -- --test-threads=4"
        }
        if ($CargoTargetDir.Trim().Length -gt 0) {
            $target = $CargoTargetDir.Trim()
            if ($target.StartsWith("~/")) { $target = $target.Substring(2) }
            if ($target.StartsWith("./")) { $target = $target.Substring(2) }
            $remoteRelease = "$target/$MuslTarget/release"
        } else {
            $remoteRelease = "$RemoteDir/target/$MuslTarget/release"
        }
    } else {
        if ($RdpOnly) {
            Invoke-Remote $BuildHost "cd `"$RemoteDir`" && ${envPrefix}${skipPrefix}bash scripts/rdp-linux-test.sh"
        } else {
            Invoke-Remote $BuildHost "cd `"$RemoteDir`" && ${envPrefix}${skipPrefix}bash scripts/linux-build-test.sh"
        }
        # 任务栏托盘（StatusNotifierItem/AppIndicator）：ksni 需要系统 libdbus-1-dev。
        # 未安装时这一步会失败，先执行：
        #   sudo apt-get install -y libdbus-1-dev pkg-config
        Invoke-Remote $BuildHost "export PATH=`"`$HOME/.cargo/bin:`$PATH`"; cd `"$RemoteDir`" && ${envPrefix}cargo build --release --locked -p client --bin taromesh-tray --features tray-linux"

        if ($SkipGui) {
            Write-Host "== [4/6] 构建 Linux GUI（client-gui）：已跳过 ..." -ForegroundColor DarkGray
        } else {
            Write-Host "== [4/6] 构建 Linux GUI（client-gui）..." -ForegroundColor Cyan
            # GUI 是独立 Tauri workspace，不能靠 workspace 的 cargo build 产出；
            # dist/linux 以前只有守护进程/服务端二进制，漏掉了桌面端。这里在
            # 构建机原生构建，避免 Windows 交叉编译 WebKitGTK 依赖。
            #
            # 先探测 GTK/WebKitGTK 开发包：缺失时 pkg-config 的原始报错（
            # "glib-2.0 was not found in the pkg-config search path"）对使用者
            # 没有任何指引，这里直接给出可执行的安装命令。
            $guiDeps = 'missing=0; for p in "glib-2.0" "gtk+-3.0" "webkit2gtk-4.1" "ayatana-appindicator3-0.1"; do pkg-config --exists "$p" || { echo "[deps] missing $p" >&2; missing=1; }; done; if [ "$missing" -ne 0 ]; then echo "[deps] install: sudo apt-get install -y libgtk-3-dev libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev patchelf" >&2; exit 3; fi'
            Invoke-Remote $BuildHost $guiDeps
            Invoke-Remote $BuildHost "export PATH=`"`$HOME/.cargo/bin:`$HOME/.local/share/pnpm:`$PATH`"; cd `"$RemoteDir/client-gui`" && pnpm install --frozen-lockfile && pnpm tauri build --no-bundle"
        }
    }

    # 静态构建的 remoteRelease 已按 target triple 算好，不能被这里覆盖。
    if (-not $Static -and $CargoTargetDir.Trim().Length -gt 0) {
        $target = $CargoTargetDir.Trim()
        if ($target.StartsWith("~/")) { $target = $target.Substring(2) }
        if ($target.StartsWith("./")) { $target = $target.Substring(2) }
        $remoteRelease = "$target/release"
    }

    if (-not $NoCopyBack) {
        $outDir = if ($Static) { Join-Path $repo "dist\linux-static" } else { Join-Path $repo "dist\linux" }
        Write-Host "== [5/6] 复制 Linux 产物回本机 $outDir ..." -ForegroundColor Cyan
        New-Item -ItemType Directory -Path $outDir -Force | Out-Null
        $bins = if ($Static) {
            @("clientd", "client-web", "web-server")
        } elseif ($RdpOnly) {
            @("rdp-probe")
        } else {
            @("client", "clientd", "service-installer", "ipc-probe", "web-server", "rdp-probe", "taromesh-tray", "taromesh-updater")
        }
        foreach ($bin in $bins) {
            & scp -o BatchMode=yes "${BuildHost}:$remoteRelease/$bin" (Join-Path $outDir $bin)
            if ($LASTEXITCODE -ne 0) {
                if ($bin -eq "rdp-probe") {
                    Write-Host "    rdp-probe 未生成，跳过" -ForegroundColor DarkGray
                } else {
                    throw "复制 $bin 失败"
                }
            }
        }
        if (-not $SkipGui -and -not $Static) {
            # Tauri 使用自己的 src-tauri/target，不在 workspace target 里。
            $guiPath = "$RemoteDir/client-gui/src-tauri/target/release/client-gui"
            & scp -o BatchMode=yes "${BuildHost}:$guiPath" (Join-Path $outDir "client-gui")
            if ($LASTEXITCODE -ne 0) { throw "复制 client-gui 失败" }
        }
        if ($Static) {
            # 留档：二进制 + SHA-256 + 构建信息，进 artifacts/linux-static/。
            $stamp = Get-Date -Format "yyyyMMdd-HHmmss"
            $artifactDir = Join-Path $repo "artifacts/linux-static/$stamp"
            New-Item -ItemType Directory -Path $artifactDir -Force | Out-Null
            foreach ($bin in $bins) {
                $source = Join-Path $outDir $bin
                Copy-Item $source (Join-Path $artifactDir $bin) -Force
            }
            $lines = @(
                "platform=$MuslTarget",
                "features=server,web-ui (rdp disabled)",
                "built_at=$stamp",
                "host=$BuildHost",
                "remote_release=$remoteRelease"
            )
            foreach ($bin in $bins) {
                $hash = (Get-FileHash (Join-Path $artifactDir $bin) -Algorithm SHA256).Hash.ToLowerInvariant()
                $lines += "$bin sha256=$hash"
            }
            # 静态链接证据：file 显示 statically linked，ldd 显示 not a dynamic executable。
            $staticCheck = & ssh -o BatchMode=yes $BuildHost "cd `"$remoteRelease`" && file clientd client-web; ldd clientd 2>&1 || true"
            $lines += "--- static check ---"
            $lines += @($staticCheck)
            [System.IO.File]::WriteAllText(
                (Join-Path $artifactDir "build-info.txt"),
                ($lines -join "`n") + "`n",
                [System.Text.UTF8Encoding]::new($false)
            )
            Write-Host "    归档：$artifactDir"
        }
        if ($Static) {
            # 安装程序：tar.gz + 自解压 .run（依赖/服务/配置/卸载器都在包里）。
            $cargoToml = Get-Content (Join-Path $repo "Cargo.toml") -Raw
            $version = if ($cargoToml -match '(?m)^version = "([^"]+)"') { $Matches[1] } else { "0.0.0" }
            $arch = if ($MuslTarget -match "aarch64|arm64") { "aarch64" } else { "x86_64" }
            Write-Host "== [5/6] 生成 Linux 服务器节点 / Web Server 安装程序..." -ForegroundColor Cyan
            & pwsh -NoProfile -File (Join-Path $repo "scripts/package-linux-installer.ps1") `
                -Repo $repo -BinDir $outDir -OutDir $outDir -Version $version -Arch $arch
            if ($LASTEXITCODE -ne 0) { throw "生成 Linux 服务器节点安装程序失败" }
            & pwsh -NoProfile -File (Join-Path $repo "scripts/package-linux-installer.ps1") `
                -WebServer -Repo $repo -BinDir $outDir -OutDir $outDir -Version $version -Arch $arch
            if ($LASTEXITCODE -ne 0) { throw "生成 Web Server 安装程序失败" }
        }
        if (-not $Static -and -not $RdpOnly -and -not $SkipGui) {
            # 桌面版：client（含 RDP）+ client-gui + 托盘 + 依赖检测。
            $cargoToml = Get-Content (Join-Path $repo "Cargo.toml") -Raw
            $version = if ($cargoToml -match '(?m)^version = "([^"]+)"') { $Matches[1] } else { "0.0.0" }
            $hostArch = (& ssh -o BatchMode=yes $BuildHost "uname -m" 2>$null | Out-String).Trim()
            $arch = if ($hostArch -match "aarch64|arm64") { "aarch64" } else { "x86_64" }
            Write-Host "== [5/6] 生成 Linux 桌面版安装程序（GUI + RDP）..." -ForegroundColor Cyan
            & pwsh -NoProfile -File (Join-Path $repo "scripts/package-linux-installer.ps1") `
                -Desktop -Repo $repo -BinDir $outDir -OutDir $outDir -Version $version -Arch $arch
            if ($LASTEXITCODE -ne 0) { throw "生成 Linux 桌面版安装程序失败" }
        }
        Write-Host "    $outDir"
    } else {
        Write-Host "== [5/6] 跳过复制回本机" -ForegroundColor DarkGray
    }

    if (-not $SkipDeploy -and $DeployHost.Trim().Length -gt 0 -and -not $NoCopyBack) {
        Write-Host "== [6/6] 部署产物到 $DeployHost ..." -ForegroundColor Cyan
        Invoke-Remote $DeployHost "mkdir -p taromesh-linux-bin"
        $localDir = if ($Static) { Join-Path $repo "dist\linux-static" } else { Join-Path $repo "dist\linux" }
        $deployBins = if ($Static) {
            @("clientd", "client-web", "web-server")
        } elseif ($RdpOnly) {
            @("rdp-probe")
        } else {
            @("client", "clientd", "service-installer", "ipc-probe", "web-server", "rdp-probe", "taromesh-tray", "taromesh-updater")
        }
        if (-not $SkipGui -and -not $Static) { $deployBins += "client-gui" }
        $deployed = @()
        foreach ($bin in $deployBins) {
            $localBin = Join-Path $localDir $bin
            if (-not (Test-Path $localBin)) { continue }
            & scp -o BatchMode=yes $localBin "${DeployHost}:taromesh-linux-bin/$bin"
            if ($LASTEXITCODE -ne 0) { throw "部署 $bin 失败" }
            $deployed += "taromesh-linux-bin/$bin"
        }
        # 只给**这次部署的产物**加执行位：目录里还跑着服务自己的运行时状态
        # （taromesh.db / rdp-shared，通常由服务以 root
        # 或别的用户身份创建），`chmod +x *` 会因无权限而整步失败，把一次
        # 成功的构建/部署判成失败。-f 让个别文件的权限问题不阻断流程。
        if ($deployed.Count -gt 0) {
            Invoke-Remote $DeployHost "chmod -f +x $($deployed -join ' ') || true; ls -lh taromesh-linux-bin"
        }
        if ($Static) {
            # 安装程序也放到目标机，方便直接 `sudo sh taromesh-*.run` 验证。
            $installers = Get-ChildItem $localDir -File |
                Where-Object { $_.Name -like "taromesh-*-linux-*" }
            foreach ($installer in $installers) {
                & scp -o BatchMode=yes $installer.FullName "${DeployHost}:taromesh-linux-bin/$($installer.Name)"
                if ($LASTEXITCODE -ne 0) { throw "部署 $($installer.Name) 失败" }
                Invoke-Remote $DeployHost "chmod -f +x `"taromesh-linux-bin/$($installer.Name)`" || true"
            }
        }
    } else {
        Write-Host "== [6/6] 跳过部署" -ForegroundColor DarkGray
    }

    Write-Host "`nLinux 构建/测试流程完成。" -ForegroundColor Green
}
finally {
    Pop-Location
    Remove-Item -LiteralPath $archive -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $manifest -Force -ErrorAction SilentlyContinue
}
