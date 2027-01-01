import hashlib
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


class ReleaseDefaultsTests(unittest.TestCase):
    def _read_internal(self, rel):
        """公开导出树不含 openwrt-rom/ 与 migration/；相关断言只在内部仓库执行。"""
        path = ROOT / rel
        if not path.exists():
            self.skipTest(f'{rel} is not part of the public export')
        return path.read_text(encoding='utf-8')

    def test_export_does_not_rewrite_community_signal(self):
        script = (ROOT / 'scripts/export-open-source.ps1').read_text(encoding='utf-8')
        block = script.split('$publicReplace = [ordered]@{', 1)[1].split('\n}', 1)[0]
        self.assertNotIn('ws.taromesh.com', block)
        self.assertIn("$communitySignal = 'wss://ws.taromesh.com/ws'", script)
        self.assertIn('IgnoreCase', script)
        self.assertIn("'example.com'", block)

    def test_appconfig_default_signal_is_community_server(self):
        src = (ROOT / 'crates/appconfig/src/lib.rs').read_text(encoding='utf-8')
        self.assertIn('signal: "wss://ws.taromesh.com/ws".to_owned()', src)

    def test_android_version_uses_buildconfig(self):
        kotlin = (ROOT / 'android/app/src/main/java/com/taromesh/client/ui/SettingsScreen.kt').read_text(encoding='utf-8')
        self.assertIn('BuildConfig.VERSION_NAME', kotlin)
        self.assertIsNone(re.search(r'InfoRow\(I18n\.t\("Version"\),\s*"[0-9]', kotlin))
        self.assertIsNone(re.search(r'text\s*=\s*"v[0-9]+\.', kotlin))

    def test_community_signal_is_kept_in_sanitized_text(self):
        script = (ROOT / 'scripts/export-open-source.ps1').read_text(encoding='utf-8')
        self.assertNotIn("'wss://ws.taromesh.com/ws'     =", script)

    def test_openwrt_web_update_seq_uses_portable_atomic64(self):
        # mipsel_24kc 没有原生 64 位原子操作；OpenWrt 构建里必须用 portable_atomic。
        src = (ROOT / 'crates/client/src/web/mod.rs').read_text(encoding='utf-8')
        self.assertNotIn('use std::sync::atomic::{AtomicU64, Ordering};', src)
        self.assertIn('use portable_atomic::{AtomicU64, Ordering};', src)

    def test_all_openwrt_makefiles_install_update_script(self):
        # 每种 OpenWrt 包定义都必须安装 /usr/sbin/taromesh-update；缺它时
        # 管理界面「检查更新」会提示“本设备未安装自动更新脚本”。
        pkg = ROOT / 'openwrt' / 'package' / 'taromesh'
        for name in ('Makefile', 'Makefile.mips', 'Makefile.generic'):
            text = (pkg / name).read_text(encoding='utf-8')
            self.assertIn(
                'taromesh-update.sh $(1)/usr/sbin/taromesh-update',
                text,
                msg=f'{name} 未安装自动更新脚本',
            )
            # 更新兼容性：每个包都必须写入 runtime 元数据并提供 preinst 守卫，
            # 否则服务端下发的 runtime/install_kind 选择会退化为旧协议。
            self.assertIn(
                '/usr/lib/taromesh/update-runtime',
                text,
                msg=f'{name} 未安装 runtime 元数据',
            )
            self.assertIn(
                'define Package/taromesh/preinst',
                text,
                msg=f'{name} 缺少 runtime preinst 守卫',
            )

    def test_hc60_source_build_injects_update_runtime(self):
        # 整树构建不走 build-rom.sh；它必须同样把 release 基线传给包的
        # update-runtime 元数据和 preinst 守卫，否则 23.05 仍按旧协议升级。
        source = self._read_internal('openwrt-rom/build-rom-src.sh')
        self.assertIn(
            'TAROMESH_RUNTIME="openwrt-$(printf \'%s\' "$RELEASE"',
            source,
        )
        self.assertIn('export TAROMESH_RUNTIME', source)

    def test_all_openwrt_makefiles_install_sta_backup(self):
        # 每种 OpenWrt 包定义都必须安装中继凭据备份 helper 及其开机服务，
        # 否则 Web 保存 WiFi 后调用 taromesh-sta-backup 会失败、重启后 STA 凭据丢失。
        pkg = ROOT / 'openwrt' / 'package' / 'taromesh'
        for name in ('Makefile', 'Makefile.mips', 'Makefile.generic'):
            text = (pkg / name).read_text(encoding='utf-8')
            self.assertIn(
                'taromesh-sta-backup $(1)/usr/sbin/taromesh-sta-backup',
                text,
                msg=f'{name} 未安装 taromesh-sta-backup',
            )
            self.assertIn(
                'taromesh-sta-backup.init $(1)/etc/init.d/taromesh-sta-backup',
                text,
                msg=f'{name} 未安装 taromesh-sta-backup init',
            )
            self.assertIn(
                'ln -sf ../init.d/taromesh-sta-backup $(1)/etc/rc.d/S96taromesh-sta-backup',
                text,
                msg=f'{name} 未启用 taromesh-sta-backup 开机服务',
            )

    def test_rom_devices_include_https_tls_stack(self):
        # 管理界面自动更新走 HTTPS；ImageBuilder 固件必须自带 libustream 和 CA 根证书，
        # 否则 uclient-fetch 报 SSL support not available，检查更新失败。
        conf = self._read_internal('openwrt-rom/devices.conf')
        checked = 0
        for raw in conf.splitlines():
            line = raw.strip()
            if not line or line.startswith('#'):
                continue
            cols = [c.strip() for c in line.split(';')]
            key, release, targetdir = cols[0], cols[2], cols[3]
            if targetdir == 'source':
                continue
            extra = cols[4].split()
            tls_pkg = 'libustream-mbedtls20150806' if release.startswith('19.07') else 'libustream-mbedtls'
            self.assertIn(tls_pkg, extra, msg=f'{key} 缺少 {tls_pkg}')
            self.assertIn('ca-bundle', extra, msg=f'{key} 缺少 ca-bundle')
            checked += 1
        self.assertGreaterEqual(checked, 4)

    def test_all_openwrt_makefiles_depend_on_https_stack(self):
        # 自动更新脚本走 HTTPS；ipk 必须声明运行时依赖，装到裸 OpenWrt 时才能自动补齐
        # uclient-fetch 所需的 libustream 与 CA 根证书，否则检查更新报 SSL 不可用。
        pkg = ROOT / 'openwrt' / 'package' / 'taromesh'
        for name in ('Makefile', 'Makefile.mips', 'Makefile.generic'):
            text = (pkg / name).read_text(encoding='utf-8')
            self.assertIn('+libustream-mbedtls', text, msg=f'{name} 缺少 libustream 依赖')
            self.assertIn('+ca-bundle', text, msg=f'{name} 缺少 ca-bundle 依赖')

    def test_nanopi_migration_installs_missing_tls_provider(self):
        # 旧 NanoPi 19.07.1 镜像只有 uclient-fetch，没有 libustream provider；
        # aarch64 taromesh ipk 声明 libustream-mbedtls 依赖后，迁移脚本必须先补齐，
        # 否则 opkg install taromesh 直接因依赖缺失失败。
        update = self._read_internal('migration/update.shell.sh')
        slug = 'libustream-mbedtls20150806_2020-03-13-40b563b1-1_aarch64_cortex-a53.ipk'
        payload = ROOT / 'migration/payload' / slug
        if not payload.exists():
            self.skipTest('migration/payload is not part of the public export')
        digest = hashlib.sha256(payload.read_bytes()).hexdigest()
        self.assertIn(f'SHA_LIBUSTREAM_ARM64="{digest}"', update)
        self.assertIn(slug, update)
        self.assertIn("grep -q '^libustream-mbedtls'", update)
        self.assertLess(update.index('opkg_install_verified "$WORK/libustream.ipk"'),
                        update.index('opkg_install_verified "$WORK/taromesh.ipk"'))
        # 旧镜像首次卸载旧包后曾出现 opkg 返回非 0、稍后手动安装成功；
        # 安装必须有重试 + 安装后 status 校验，并在失败时保留 opkg 输出。
        for marker in ('opkg_install_verified "$WORK/ip-full.ipk"',
                       'while [ "$attempt" -lt 4 ]', 'opkg-install.out', '安装返回 rc='):
            self.assertIn(marker, update)
        self.assertIn('set_ini "$CONFIG" Service user_token "$prev_token"', update)
        publish = self._read_internal('migration/publish_artifacts.py')
        self.assertIn("('SHA_LIBUSTREAM_ARM64','" + slug + "')", publish)

    def test_website_displays_psb_filing(self):
        src = (ROOT / 'taromesh-web/src/lib/site-config.ts').read_text(encoding='utf-8')
        self.assertIn('津公网安备12011202001333号', src)
        self.assertIn('https://beian.mps.gov.cn/#/query/webSearch', src)

    def test_macos_intel_assets_use_version_arch_names_and_unlock_keychain(self):
        workflow = (ROOT / '.github/workflows/macos.yml').read_text(encoding='utf-8')
        # 站点与更新清单都按 taromesh-macos-<ver>-x86_64.{dmg,zip} 命名。
        self.assertIn('taromesh-macos-$ver-x86_64.dmg', workflow)
        self.assertIn('taromesh-macos-$ver-x86_64.zip', workflow)
        self.assertIn('asset = f"taromesh-macos-{ver}-x86_64.zip"', workflow)
        # 默认 keychain 5 分钟自动锁定会让 codesign 一直等待并拖到 job 超时。
        self.assertIn('security set-keychain-settings -lut 21600 build.keychain', workflow)


if __name__ == '__main__':
    unittest.main()
