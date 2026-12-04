#!/usr/bin/env python3
"""TaroMesh 跨平台图标生成器（唯一实现）。

输入是设计稿的母版 PNG（由 assets/branding/taromesh-icon.svg 栅格化而来），
输出覆盖 Windows / Linux / macOS / Android / iOS / OpenWrt 与 Web 的全部图标。
所有输出路径都显式传入，本文件不含仓库布局知识。

用法（由 scripts/gen-icons.ps1 / scripts/gen-icons.sh 调用）：

    python scripts/gen-icons.py all --master 2048.png \
        --tauri-icons <client-gui/src-tauri/icons> \
        --android-res  <android/app/src/main/res> \
        --ios-appicon  <ios/TaroMeshIOS/Assets.xcassets/AppIcon.appiconset> \
        --ios-preview  <dist/icons/ios> \
        --web-public   <client-gui/public> \
        --web-app      <web/app/public> \
        --openwrt      <openwrt/package/taromesh/files> \
        --preview      <dist/icons>

    python scripts/gen-icons.py record --out dist/icons/manifest.json <paths...>
    python scripts/gen-icons.py verify --manifest dist/icons/manifest.json
"""
import argparse
import base64
import hashlib
import io
import json
import os
import struct
import sys

from PIL import Image, ImageDraw, ImageFilter

# 品牌色（与 assets/branding/taromesh-icon.svg 的渐变端点一致）。
BRAND_INK = "#0B1220"
IOS_LIGHT_BG = (0xFF, 0xFF, 0xFF)
IOS_DARK_BG = (0x0D, 0x17, 0x26)

# Android 自适应图标：108dp 画布，各 launcher 共有的安全区是中间 72dp，
# 实际图形应落在直径 66dp 以内（约 61%）。
ANDROID_SAFE_FILL = 0.58

# Android 各密度（1x = mdpi = 48dp 传统图标 / 108dp 自适应画布）。
DENSITIES = {"mdpi": 1.0, "hdpi": 1.5, "xhdpi": 2.0, "xxhdpi": 3.0, "xxxhdpi": 4.0}

# Windows AppX / MSIX 磁贴资源（Tauri 的 Windows 打包会引用）。
APPX_SQUARES = [30, 44, 71, 89, 107, 142, 150, 284, 310]

# macOS .icns 类型码 → 像素边长（全部为 PNG 负载，macOS 10.13+ 识别）。
ICNS_TYPES = [("ic11", 32), ("ic12", 64), ("ic07", 128), ("ic13", 256),
              ("ic08", 256), ("ic14", 512), ("ic09", 512), ("ic10", 1024)]

# macOS 图标栅格：1024 画布内的 824x824 圆角矩形（Apple 的 macOS 图标规范）。
MACOS_GRID_RATIO = 824 / 1024
MACOS_CORNER_RATIO = 185 / 824
# 图标底板内符号的占位（0.56 = 符号直径约为边长的 56%，四周留出视觉呼吸）。
PLATE_FILL = 0.56
MACOS_PLATE_FILL = 0.54

# iOS 单尺寸图标：符号占画布比例（App Store 会施加圆角，需留安全边）。
IOS_ART_FILL = 0.66

# 传统 iOS 图标尺寸表（同时写进 dist/icons/ios 供上架与人工核对）。
IOS_CLASSIC = [
    ("iphone", "20x20", 1, 20), ("iphone", "20x20", 2, 40), ("iphone", "20x20", 3, 60),
    ("iphone", "29x29", 1, 29), ("iphone", "29x29", 2, 58), ("iphone", "29x29", 3, 87),
    ("iphone", "40x40", 1, 40), ("iphone", "40x40", 2, 80), ("iphone", "40x40", 3, 120),
    ("iphone", "60x60", 2, 120), ("iphone", "60x60", 3, 180),
    ("ipad", "20x20", 1, 20), ("ipad", "20x20", 2, 40),
    ("ipad", "29x29", 1, 29), ("ipad", "29x29", 2, 58),
    ("ipad", "40x40", 1, 40), ("ipad", "40x40", 2, 80),
    ("ipad", "76x76", 1, 76), ("ipad", "76x76", 2, 152),
    ("ipad", "83.5x83.5", 2, 167),
    ("ios-marketing", "1024x1024", 1, 1024),
]


# ------------------------------------------------------------------ 基础 ----

def load_rgba(path):
    return Image.open(path).convert("RGBA")


# --plan 模式：不直接落盘，而是把每个输出文件序列化成 JSON，由调用方
# （scripts/gen-icons.ps1 或 CI）负责写入。这样在受限沙箱/只读挂载下也能
# 生成图标，也便于先审阅再落盘。
PLAN = None


def _emit(path, data):
    """写出一个文件：普通模式直接落盘，--plan 模式收集到 PLAN。"""
    absolute = os.path.abspath(path)
    if PLAN is not None:
        PLAN.append({"path": absolute, "data": base64.b64encode(data).decode("ascii")})
        return
    ensure_dir(os.path.dirname(absolute))
    with open(absolute, "wb") as handle:
        handle.write(data)


def ensure_dir(path):
    """建目录；--plan 模式只需要「知道」目录，不真的创建。"""
    if PLAN is not None or not path:
        return
    try:
        os.makedirs(path, exist_ok=True)
    except (OSError, PermissionError):
        # 计划模式之外的权限失败交给后续 open() 报错，错误信息更具体。
        pass


def save_png(image, path):
    buffer = io.BytesIO()
    image.save(buffer, "PNG", optimize=True)
    _emit(path, buffer.getvalue())


def write_text(path, text):
    _emit(path, text.encode("utf-8"))


def hex_to_rgb(value):
    value = value.lstrip("#")
    return tuple(int(value[i:i + 2], 16) for i in (0, 2, 4))


def trimmed(master):
    """裁掉母版的透明外边距：后面所有尺寸都按「可见图形」对齐。"""
    box = master.getbbox()
    if box is None:
        raise SystemExit("母版 PNG 是全透明的，无法生成图标")
    return master.crop(box)


def artwork(source, size, fill=0.86, bold=1):
    """把（已裁剪的）图形缩放到 size*fill，居中放进 size 画布。

    bold > 1 时先轻微膨胀 alpha，供 16~32px 的小尺寸使用：母版的细线
    在极小的像素格里会断掉，加粗后轮廓才立得住。
    """
    canvas = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    inner = max(1, int(round(size * fill)))
    art = source.resize((inner, inner), Image.LANCZOS)
    if bold > 1:
        alpha = art.getchannel("A").filter(ImageFilter.MaxFilter(bold))
        art.putalpha(alpha)
    offset = ((size - inner) // 2, (size - inner) // 2)
    canvas.alpha_composite(art, offset)
    return canvas


# 尺寸 <= 该阈值时改用「小尺寸精简母版」（更粗的描边、去掉内部细连线），
# 否则完整标识在 16~48px 会糊成一团。没有提供精简母版时退回自动加粗。
SMALL_SOURCE_MAX = 48


def bold_for(size):
    """小尺寸（<=32px）用更粗的描边，避免细节在像素格里糊掉。"""
    return 3 if size <= 32 else 1


def pick_source(size, source, small_source=None):
    """按输出尺寸选择母版：小尺寸优先用精简版。"""
    if small_source is not None and size <= SMALL_SOURCE_MAX:
        return small_source
    return source


def rounded_plate(size, colour_hex, radius_ratio, inset=0.0):
    """圆角/圆形底板（4x 超采样后缩小，边缘更干净）。"""
    colour = hex_to_rgb(colour_hex)
    scale = 4
    big = Image.new("RGBA", (size * scale, size * scale), (0, 0, 0, 0))
    draw = ImageDraw.Draw(big)
    pad = int(round(size * scale * inset))
    draw.rounded_rectangle(
        [pad, pad, size * scale - 1 - pad, size * scale - 1 - pad],
        radius=int(round((size * scale - pad * 2) * radius_ratio)),
        fill=colour + (255,),
    )
    return big.resize((size, size), Image.LANCZOS)


def plated(source, size, fill=0.72, radius_ratio=0.22, inset=0.0, bold=None):
    """底板 + 符号：应用图标（Windows/Linux/Android 传统图标/Web）。"""
    if bold is None:
        bold = bold_for(size)
    plate = rounded_plate(size, BRAND_INK, radius_ratio, inset)
    plate.alpha_composite(artwork(source, size, fill, bold))
    return plate


def _save_ico(frames, path):
    buffer = io.BytesIO()
    frames[-1].save(buffer, format="ICO",
                    sizes=[(f.width, f.height) for f in frames])
    _emit(path, buffer.getvalue())


def write_icns(path, source):
    """写出 .icns：PNG 负载的 ic07/ic08/... 类型码，macOS 10.13+ 全部支持。

    macOS 的图标规范是「1024 画布内 824x824 圆角矩形」，直接铺满会在 Dock
    里比系统图标大一圈，所以这里按栅格收进内边距。
    """
    entries = []
    for type_code, size in ICNS_TYPES:
        buffer = io.BytesIO()
        plated(source, size, fill=MACOS_PLATE_FILL, radius_ratio=MACOS_CORNER_RATIO,
               inset=(1 - MACOS_GRID_RATIO) / 2).save(buffer, "PNG", optimize=True)
        payload = buffer.getvalue()
        entries.append(type_code.encode("ascii") + struct.pack(">I", len(payload) + 8) + payload)
    body = b"".join(entries)
    data = b"icns" + struct.pack(">I", len(body) + 8) + body
    _emit(path, data)


# ------------------------------------------------------- Android 矢量 ----

def notification_vector():
    """通知栏小图标：纯白剪影 VectorDrawable（系统按状态栏主题着色）。"""
    return """<?xml version="1.0" encoding="utf-8"?>
<!-- 由 scripts/gen-icons.py 从 assets/branding/taromesh-icon.svg 生成，请勿手改。
     通知栏小图标必须是纯白剪影（系统会按状态栏主题着色）。 -->
<vector xmlns:android="http://schemas.android.com/apk/res/android"
    android:width="24dp"
    android:height="24dp"
    android:viewportWidth="512"
    android:viewportHeight="512">
    <group
        android:pivotX="256"
        android:pivotY="249"
        android:scaleX="0.9"
        android:scaleY="0.9">
        <path
            android:pathData="M255,66 C302,91 344,119 365,160 C385,199 369,229 333,250 C371,264 407,294 413,335 C420,382 379,419 331,416 C297,414 275,389 256,357 C237,389 215,414 181,416 C133,419 92,382 99,335 C105,294 141,264 179,250 C143,229 127,199 147,160 C168,119 210,91 255,66Z"
            android:fillColor="#00000000"
            android:strokeColor="#FFFFFFFF"
            android:strokeWidth="36"
            android:strokeLineCap="round"
            android:strokeLineJoin="round" />
        <path
            android:pathData="M255,91 L255,220 M190,253 C214,238 234,229 255,220 C277,229 298,238 322,253 M255,292 L255,361"
            android:fillColor="#00000000"
            android:strokeColor="#FFFFFFFF"
            android:strokeWidth="28"
            android:strokeLineCap="round" />
        <path
            android:pathData="M255,176 C282,176 305,198 305,225 C305,252 282,274 255,274 C228,274 207,252 207,225 C207,198 228,176 255,176Z"
            android:fillColor="#FFFFFFFF" />
        <path
            android:pathData="M255,357 L255,411"
            android:fillColor="#00000000"
            android:strokeColor="#FFFFFFFF"
            android:strokeWidth="28"
            android:strokeLineCap="round" />
    </group>
</vector>
"""


ADAPTIVE_ICON = """<?xml version="1.0" encoding="utf-8"?>
<!-- 自适应图标（API 26+）：前景是品牌渐变的符号，背景是深色底板。
     由 scripts/gen-icons.py 生成，请勿手改。 -->
<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">
    <background android:drawable="@color/ic_launcher_background" />
    <foreground android:drawable="@mipmap/ic_launcher_foreground" />
    <monochrome android:drawable="@mipmap/ic_launcher_monochrome" />
</adaptive-icon>
"""

ADAPTIVE_ICON_ROUND = """<?xml version="1.0" encoding="utf-8"?>
<!-- 圆形自适应图标：内容与方形一致，圆形遮罩由系统 launcher 施加。 -->
<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">
    <background android:drawable="@color/ic_launcher_background" />
    <foreground android:drawable="@mipmap/ic_launcher_foreground" />
    <monochrome android:drawable="@mipmap/ic_launcher_monochrome" />
</adaptive-icon>
"""

COLORS_XML = """<?xml version="1.0" encoding="utf-8"?>
<!-- 由 scripts/gen-icons.py 生成，请勿手改。 -->
<resources>
    <color name="ic_launcher_background">%s</color>
</resources>
""" % BRAND_INK

# ---------------------------------------------------------------- 各平台 ----

def generate_desktop(source, tauri_dir, small_source=None):
    """Windows/Linux/macOS 桌面端：Tauri 的全部图标尺寸 + 托盘模板图。

    注意：Tauri 的 tauri.conf.json 直接引用这些文件名，改名会破坏打包。
    """
    ensure_dir(tauri_dir)

    # 普通 PNG：保留透明背景（Linux 的 .desktop / macOS Dock 都会用）。
    for name, size, fill in (("32x32.png", 32, 0.92), ("64x64.png", 64, 0.9),
                             ("128x128.png", 128, 0.88), ("128x128@2x.png", 256, 0.86),
                             ("icon.png", 512, 0.86)):
        save_png(artwork(pick_source(size, source, small_source), size, fill, bold_for(size)),
                 os.path.join(tauri_dir, name))

    # Windows 应用图标：多尺寸 .ico（16 → 256，PNG 内嵌，带底板）。
    ico_sizes = [16, 24, 32, 48, 64, 96, 128, 256]
    frames = [plated(pick_source(size, source, small_source), size,
                     fill=PLATE_FILL, bold=bold_for(size)) for size in ico_sizes]
    _save_ico(frames, os.path.join(tauri_dir, "icon.ico"))

    # macOS 应用图标（按 Apple 栅格收进内边距）。
    write_icns(os.path.join(tauri_dir, "icon.icns"), source)

    # Windows AppX / MSIX 磁贴。
    for size in APPX_SQUARES:
        save_png(plated(source, size, fill=PLATE_FILL),
                 os.path.join(tauri_dir, "Square%dx%dLogo.png" % (size, size)))
    save_png(plated(source, 50, fill=PLATE_FILL), os.path.join(tauri_dir, "StoreLogo.png"))

    # macOS 菜单栏模板图：纯黑剪影 + 透明（系统按明暗自动反色）。
    # 托盘图标要「实心」，不能直接缩细线，否则菜单栏里只剩噪点。
    for name, size in (("tray-template.png", 18), ("tray-template@2x.png", 36),
                       ("tray-template@3x.png", 54)):
        save_png(tray_template(pick_source(size, source, small_source), size),
                 os.path.join(tauri_dir, name))


def tray_template(source, size):
    mask = artwork(source, size * 4, fill=0.94, bold=5).getchannel("A")
    mask = mask.resize((size, size), Image.LANCZOS)
    icon = Image.new("RGBA", (size, size), (0, 0, 0, 255))
    icon.putalpha(mask)
    return icon


def generate_android(source, res_dir, small_source=None):
    """Android：传统位图 + 自适应图标分层 + 主题图标 + 通知栏剪影。"""
    for density, factor in DENSITIES.items():
        folder = os.path.join(res_dir, "mipmap-" + density)
        ensure_dir(folder)
        legacy = int(round(48 * factor))       # 传统 48dp 图标
        adaptive = int(round(108 * factor))    # 自适应图标 108dp 画布

        # 方形/圆角 launcher 位图（API < 26 与不读自适应图标的场景）。
        legacy_source = pick_source(legacy, source, small_source)
        save_png(plated(legacy_source, legacy, fill=PLATE_FILL, radius_ratio=0.22,
                        bold=bold_for(legacy)), os.path.join(folder, "ic_launcher.png"))
        save_png(plated(legacy_source, legacy, fill=PLATE_FILL * 0.94, radius_ratio=0.5,
                        bold=bold_for(legacy)),
                 os.path.join(folder, "ic_launcher_round.png"))

        # 自适应图标前景：透明底 + 安全区内的符号（系统再套遮罩与视差）。
        save_png(artwork(source, adaptive, ANDROID_SAFE_FILL),
                 os.path.join(folder, "ic_launcher_foreground.png"))

        # Monochrome 层（Android 13+ 主题图标）：纯白剪影。
        mono = Image.new("RGBA", (adaptive, adaptive), (0xFF, 0xFF, 0xFF, 255))
        mono.putalpha(artwork(source, adaptive, ANDROID_SAFE_FILL * 1.05).getchannel("A"))
        save_png(mono, os.path.join(folder, "ic_launcher_monochrome.png"))

    anydpi = os.path.join(res_dir, "mipmap-anydpi-v26")
    write_text(os.path.join(anydpi, "ic_launcher.xml"), ADAPTIVE_ICON)
    write_text(os.path.join(anydpi, "ic_launcher_round.xml"), ADAPTIVE_ICON_ROUND)
    write_text(os.path.join(res_dir, "values", "ic_launcher_background.xml"), COLORS_XML)
    write_text(os.path.join(res_dir, "drawable", "ic_notification.xml"), notification_vector())


def _ios_icon(source, size, background, fill=IOS_ART_FILL):
    """合成单张 iOS 图标：不透明底板 + 符号（App Store 拒绝带 alpha 的图）。"""
    canvas = Image.new("RGBA", (size, size), background + (255,))
    canvas.alpha_composite(artwork(source, size, fill, bold_for(size)))
    return canvas.convert("RGB")


def _ios_silhouette(source, size, fill=IOS_ART_FILL):
    """iOS 18 tinted 外观：白色剪影 + 透明底，系统按用户主题上色。"""
    white = Image.new("RGBA", (size, size), (0xFF, 0xFF, 0xFF, 255))
    white.putalpha(artwork(source, size, fill).getchannel("A"))
    return white


def write_ios_appicon(source, appicon_dir):
    """Xcode 15/16 的单尺寸 1024 图标（含 iOS 18 的 dark/tinted 外观）。"""
    ensure_dir(appicon_dir)
    save_png(_ios_icon(source, 1024, IOS_LIGHT_BG),
             os.path.join(appicon_dir, "AppIcon-1024.png"))
    save_png(_ios_icon(source, 1024, IOS_DARK_BG),
             os.path.join(appicon_dir, "AppIcon-1024-dark.png"))
    save_png(_ios_silhouette(source, 1024),
             os.path.join(appicon_dir, "AppIcon-1024-tinted.png"))
    contents = {
        "images": [
            {"filename": "AppIcon-1024.png", "idiom": "universal",
             "platform": "ios", "size": "1024x1024"},
            {"appearances": [{"appearance": "luminosity", "value": "dark"}],
             "filename": "AppIcon-1024-dark.png", "idiom": "universal",
             "platform": "ios", "size": "1024x1024"},
            {"appearances": [{"appearance": "luminosity", "value": "tinted"}],
             "filename": "AppIcon-1024-tinted.png", "idiom": "universal",
             "platform": "ios", "size": "1024x1024"},
        ],
        "info": {"author": "xcode", "version": 1},
    }
    write_text(os.path.join(appicon_dir, "Contents.json"),
               json.dumps(contents, indent=2, ensure_ascii=False) + "\n")


def write_ios_preview(source, preview_dir):
    """dist/icons/ios：全尺寸 iOS 图标（上架素材 + 人工核对）。"""
    ensure_dir(preview_dir)
    for idiom, size_text, scale, pixels in IOS_CLASSIC:
        save_png(_ios_icon(source, pixels, IOS_LIGHT_BG),
                 os.path.join(preview_dir, "AppIcon-%s@%dx.png" % (size_text, scale)))


def write_ios_classic_appicon(source, appicon_dir):
    """经典多尺寸 AppIcon.appiconset（iOS 15 及更早的 Xcode 工程）。"""
    ensure_dir(appicon_dir)
    images = []
    for idiom, size_text, scale, pixels in IOS_CLASSIC:
        name = "AppIcon-%s@%dx.png" % (size_text, scale)
        save_png(_ios_icon(source, pixels, IOS_LIGHT_BG),
                 os.path.join(appicon_dir, name))
        images.append({"filename": name, "idiom": idiom,
                       "scale": "%dx" % scale, "size": size_text})
    write_text(os.path.join(appicon_dir, "Contents.json"),
               json.dumps({"images": images,
                           "info": {"author": "xcode", "version": 1}},
                          indent=2, ensure_ascii=False) + "\n")


WEB_MANIFEST = """{
  "name": "TaroMesh",
  "short_name": "TaroMesh",
  "description": "TaroMesh 组网与远程桌面控制台",
  "start_url": "/",
  "display": "standalone",
  "background_color": "#0B1220",
  "theme_color": "#0B1220",
  "icons": [
    { "src": "favicon-192x192.png", "sizes": "192x192", "type": "image/png" },
    { "src": "favicon-512x512.png", "sizes": "512x512", "type": "image/png" },
    { "src": "favicon-512x512.png", "sizes": "512x512", "type": "image/png", "purpose": "any maskable" }
  ]
}
"""


def generate_web(source, public_dirs, svg_text="", small_source=None):
    """Web / 管理端 favicon（标签页、书签、PWA 安装）。"""
    created = []
    for directory in public_dirs:
        if not directory:
            continue
        ensure_dir(directory)
        save_png(plated(pick_source(32, source, small_source), 32, fill=PLATE_FILL),
                 os.path.join(directory, "favicon-32x32.png"))
        save_png(plated(source, 192, fill=PLATE_FILL), os.path.join(directory, "favicon-192x192.png"))
        save_png(plated(source, 512, fill=PLATE_FILL), os.path.join(directory, "favicon-512x512.png"))
        frames = [plated(pick_source(size, source, small_source), size,
                         fill=PLATE_FILL, bold=bold_for(size))
                  for size in (16, 32, 48)]
        _save_ico(frames, os.path.join(directory, "favicon.ico"))
        write_text(os.path.join(directory, "site.webmanifest"), WEB_MANIFEST)
        if svg_text:
            write_text(os.path.join(directory, "taromesh-icon.svg"), svg_text)
        created.append(directory)
    return created


def generate_openwrt(source, files_dir, small_source=None):
    """OpenWrt：LuCI 菜单图标与包内品牌图。"""
    ensure_dir(files_dir)
    save_png(plated(pick_source(64, source, small_source), 64, fill=PLATE_FILL),
             os.path.join(files_dir, "taromesh.png"))
    save_png(plated(pick_source(32, source, small_source), 32, fill=PLATE_FILL, bold=bold_for(32)),
             os.path.join(files_dir, "taromesh_small.png"))


def generate_brand_logo(source, out_dir):
    """内置品牌 logo（编进守护进程的 About 页/侧边栏/窗口图标）。

    与各平台应用图标同源，但**带底板**：界面里是放在白色卡片上的小方块，
    透明底会显得飘，深色底板才立得住。
    """
    ensure_dir(out_dir)
    for size in (64, 128, 256):
        save_png(plated(source, size, fill=PLATE_FILL),
                 os.path.join(out_dir, "brand-logo-%d.png" % size))
    print("brand    %s" % out_dir)

def generate_tray_assets(source, small_source, out_dir):
    """托盘位图：编译期嵌入 taromesh-tray 二进制，运行期零 I/O。

    三档尺寸（22 / 44 / 64）各出「品牌彩色」与「灰色」两帧，PNG 供人工核对、
    `.rgba`（原始 RGBA 字节）供 include_bytes! 直接使用。
    """
    ensure_dir(out_dir)
    for size in (22, 44, 64):
        src = pick_source(size, source, small_source)
        colour = artwork(src, size, 0.94, bold=5 if size <= 32 else 3)
        gray = colour.copy()
        pixels = gray.load()
        for y in range(size):
            for x in range(size):
                r, g, b, a = pixels[x, y]
                luma = int(0.299 * r + 0.587 * g + 0.114 * b)
                pixels[x, y] = (luma, luma, luma, a)
        for suffix, image in (("color", colour), ("gray", gray)):
            save_png(image, os.path.join(out_dir, "tray-%s-%d.png" % (suffix, size)))
            _emit(os.path.join(out_dir, "tray-%s-%d.rgba" % (suffix, size)),
                  image.tobytes())
    print("tray     %s" % out_dir)

def generate_preview(source, preview_dir, small_source=None):
    """dist/icons：跨平台预览图，便于人工核对。"""
    ensure_dir(preview_dir)
    for size in (16, 24, 32, 48, 64, 128, 256, 512, 1024):
        save_png(artwork(pick_source(size, source, small_source), size, 0.9, bold_for(size)),
                 os.path.join(preview_dir, "taromesh-%d.png" % size))
    save_png(plated(source, 512, fill=PLATE_FILL),
             os.path.join(preview_dir, "taromesh-app-512.png"))
    save_png(plated(source, 512, fill=PLATE_FILL, radius_ratio=0.24),
             os.path.join(preview_dir, "taromesh-windows-512.png"))
    save_png(plated(source, 512, fill=MACOS_PLATE_FILL, radius_ratio=MACOS_CORNER_RATIO,
                    inset=(1 - MACOS_GRID_RATIO) / 2),
             os.path.join(preview_dir, "taromesh-macos-512.png"))
    save_png(plated(source, 512, fill=PLATE_FILL * 0.94, radius_ratio=0.5),
             os.path.join(preview_dir, "taromesh-android-round-512.png"))
    save_png(_ios_icon(source, 512, IOS_LIGHT_BG),
             os.path.join(preview_dir, "taromesh-ios-512.png"))
    save_png(tray_template(pick_source(64, source, small_source), 64),
             os.path.join(preview_dir, "taromesh-tray-64.png"))

# ------------------------------------------------------------------ 校验 ----

def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def describe(path):
    image = Image.open(path)
    width, height = image.size
    corners = None
    if image.mode in ("RGBA", "LA", "P"):
        rgba = image.convert("RGBA")
        corners = [rgba.getpixel((0, 0))[3], rgba.getpixel((width - 1, 0))[3],
                   rgba.getpixel((0, height - 1))[3],
                   rgba.getpixel((width - 1, height - 1))[3]]
    return {"path": path, "width": width, "height": height, "mode": image.mode,
            "corner_alpha": corners, "bytes": os.path.getsize(path),
            "sha256": sha256_file(path)}


def cmd_all(args):
    global PLAN
    if args.plan:
        PLAN = []
    with open(args.master, "rb") as handle:
        raw = io.BytesIO(handle.read())
    source = trimmed(load_rgba(raw))
    small_source = None
    if args.small and os.path.isfile(args.small):
        with open(args.small, "rb") as handle:
            small_source = trimmed(load_rgba(io.BytesIO(handle.read())))
    svg_text = ""
    if args.svg and os.path.isfile(args.svg):
        with open(args.svg, encoding="utf-8") as handle:
            svg_text = handle.read()

    produced = []
    if args.tauri_icons:
        generate_desktop(source, args.tauri_icons, small_source)
        produced.append(args.tauri_icons)
        print("desktop  %s" % args.tauri_icons)
    if args.android_res:
        generate_android(source, args.android_res, small_source)
        produced.append(args.android_res)
        print("android  %s" % args.android_res)
    if args.android_res_tauri:
        # Tauri 的 android init 从这个目录取图标（与 app/src/main/res 同样的分层）。
        generate_android(source, args.android_res_tauri, small_source)
        produced.append(args.android_res_tauri)
        print("android-tset %s" % args.android_res_tauri)
    if args.ios_appicon:
        write_ios_appicon(source, args.ios_appicon)
        produced.append(args.ios_appicon)
        print("ios      %s" % args.ios_appicon)
    if args.ios_classic_appicon:
        # Tauri 的 ios init 读取经典多尺寸 AppIcon 集。
        write_ios_classic_appicon(source, args.ios_classic_appicon)
        produced.append(args.ios_classic_appicon)
        print("ios-tset %s" % args.ios_classic_appicon)
    if args.ios_preview:
        write_ios_preview(source, args.ios_preview)
        produced.append(args.ios_preview)
        print("ios-md   %s" % args.ios_preview)
    web_dirs = [directory for directory in (args.web_public or []) if directory]
    if args.web_app:
        web_dirs.append(args.web_app)
    if web_dirs:
        for directory in generate_web(source, web_dirs, svg_text, small_source):
            produced.append(directory)
            print("web      %s" % directory)
    if args.openwrt:
        generate_openwrt(source, args.openwrt, small_source)
        produced.append(args.openwrt)
        print("openwrt  %s" % args.openwrt)
    if args.tray_assets:
        generate_tray_assets(source, small_source, args.tray_assets)
        produced.append(args.tray_assets)
    if args.brand_logo:
        generate_brand_logo(source, args.brand_logo)
        produced.append(args.brand_logo)
    if args.preview:
        generate_preview(source, args.preview, small_source)
        produced.append(args.preview)
        print("preview  %s" % args.preview)
    if args.plan:
        payload = {"files": PLAN}
        with open(args.plan, "w", encoding="utf-8", newline="\n") as handle:
            json.dump(payload, handle, ensure_ascii=False)
        print("plan     %s（%d 个文件）" % (args.plan, len(PLAN)))
        PLAN = None
    return 0


def cmd_apply(args):
    """把 --plan 生成的文件真正写盘（由受信任的宿主进程调用）。"""
    with open(args.plan, encoding="utf-8") as handle:
        payload = json.load(handle)
    written = 0
    for entry in payload.get("files", []):
        path = entry["path"]
        data = base64.b64decode(entry["data"])
        os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
        with open(path, "wb") as handle:
            handle.write(data)
        written += 1
    print("apply    %d 个文件" % written)
    return 0


def cmd_record(args):
    """把生成结果写成清单（dist/icons/manifest.json），供发布/CI 核对。"""
    manifest = {"files": []}
    for path in args.paths:
        if os.path.isfile(path):
            manifest["files"].append(describe(path))
    write_text(args.out, json.dumps(manifest, indent=2, ensure_ascii=False) + "\n")
    print("manifest %s（%d 个文件）" % (args.out, len(manifest["files"])))
    return 0


def cmd_verify(args):
    with open(args.manifest, encoding="utf-8") as handle:
        manifest = json.load(handle)
    failures = []
    for entry in manifest.get("files", []):
        path = entry["path"]
        if not os.path.isfile(path):
            failures.append("缺少文件：%s" % path)
            continue
        info = describe(path)
        if (info["width"], info["height"]) != (entry["width"], entry["height"]):
            failures.append("尺寸漂移：%s → %dx%d（清单 %dx%d）"
                            % (path, info["width"], info["height"],
                               entry["width"], entry["height"]))
        if entry.get("corner_alpha") is not None and info["corner_alpha"] is not None:
            if entry["corner_alpha"] != info["corner_alpha"]:
                failures.append("角部透明度漂移：%s" % path)
        if path.lower().endswith(".png") and entry.get("sha256") != info["sha256"]:
            failures.append("内容漂移：%s" % path)
    if failures:
        for failure in failures:
            print("FAIL " + failure, file=sys.stderr)
        return 1
    print("图标校验通过：%d 个文件" % len(manifest.get("files", [])))
    return 0


def main(argv):
    parser = argparse.ArgumentParser(description="TaroMesh 跨平台图标生成器")
    sub = parser.add_subparsers(dest="command", required=True)

    p = sub.add_parser("all", help="生成全部平台图标")
    p.add_argument("--master", required=True, help="母版 PNG（1024 或更大）")
    p.add_argument("--small", help="小尺寸精简母版 PNG（<=48px 使用）")
    p.add_argument("--svg", help="母版 SVG（随 web 包一起发布）")
    p.add_argument("--tauri-icons")
    p.add_argument("--android-res")
    p.add_argument("--android-res-tauri", help="Tauri android init 用的资源目录")
    p.add_argument("--ios-appicon")
    p.add_argument("--ios-classic-appicon", help="经典多尺寸 AppIcon 集（Tauri ios init）")
    p.add_argument("--ios-preview")
    p.add_argument("--web-public", action="append", default=[],
                   help="Web 静态资源目录（可重复指定）")
    p.add_argument("--web-app")
    p.add_argument("--openwrt")
    p.add_argument("--preview")
    p.add_argument("--tray-assets", help="托盘位图输出目录（crates/client/assets）")
    p.add_argument("--brand-logo", help="内置品牌 logo 输出目录（crates/client/assets）")
    p.add_argument("--plan", help="不落盘，改为把这些输出序列化为 JSON（配合 apply）")
    p.set_defaults(func=cmd_all)

    p = sub.add_parser("apply", help="把 --plan 生成的文件写盘")
    p.add_argument("--plan", required=True)
    p.set_defaults(func=cmd_apply)

    p = sub.add_parser("record", help="记录生成结果清单")
    p.add_argument("--out", required=True)
    p.add_argument("paths", nargs="+")
    p.set_defaults(func=cmd_record)

    p = sub.add_parser("verify", help="按清单校验已生成的图标")
    p.add_argument("--manifest", required=True)
    p.set_defaults(func=cmd_verify)

    args = parser.parse_args(argv)
    return args.func(args) or 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))