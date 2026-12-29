import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


class ReleaseDefaultsTests(unittest.TestCase):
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

    def test_website_displays_psb_filing(self):
        src = (ROOT / 'taromesh-web/src/lib/site-config.ts').read_text(encoding='utf-8')
        self.assertIn('津公网安备12011202001333号', src)
        self.assertIn('https://beian.mps.gov.cn/#/query/webSearch', src)


if __name__ == '__main__':
    unittest.main()
