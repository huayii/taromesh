#!/usr/bin/env python3
"""TaroMesh 跨平台图标生成器（唯一实现）。

输入是 assets/branding/ 下的四份矢量母版：
  - taromesh-icon.svg          大尺寸彩色主标（>=64px）
  - taromesh-icon-small.svg    小尺寸彩色母版（<=48px，保留 softShadow/氛围光）
  - taromesh-icon-bg.svg       黑白商标大图
  - taromesh-icon-bg-small.svg 黑白商标小尺寸母版
按目标像素尺寸用 tauri icon（resvg）直接栅格化，再由 Pillow 合成各平台图标。
所有平台图标都由本脚本生成，不要手工修改二进制图标文件。

用法：
  python scripts/gen-icons.py all
  python scripts/gen-icons.py verify --manifest dist/icons/manifest.json
"""
import argparse
import io
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw

REPO_ROOT = Path(__file__).resolve().parent.parent

RESAMPLE = Image.Resampling.LANCZOS
DENSITIES = {"mdpi": 1.0, "hdpi": 1.5, "xhdpi": 2.0, "xxhdpi": 3.0, "xxxhdpi": 4.0}
ANDROID_MAX_SCALE = 0.82
ANDROID_SAFE_RADIUS_DP = 33.0  # 66dp 安全圆半径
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
APPX_SQUARES = [30, 44, 71, 89, 107, 142, 150, 284, 310]

RASTERIZER = None  # type: Rasterizer


# ------------------------------------------------------------------ SVG 变体 ----
def no_bg(svg):
    return re.sub(r'\s*<g id="icon-bg">.*?</g>', "", svg, flags=re.S)


def no_shadow(svg):
    return svg.replace('<g id="icon-mark" filter="url(#softShadow)">', '<g id="icon-mark">')


HALO = """
    <!-- 深色/透明背景：深蓝节点外增加 #E6FFF8 隔离描边 -->
    <g id="node-isolation" fill="none" stroke="#E6FFF8" stroke-linecap="round">
      <circle cx="512" cy="167" r="60" stroke-width="6" opacity="0.72"/>
      <circle cx="811" cy="685" r="60" stroke-width="6" opacity="0.72"/>
      <circle cx="213" cy="685" r="60" stroke-width="6" opacity="0.72"/>
      <circle cx="512" cy="512" r="119" stroke-width="8" opacity="0.55"/>
    </g>
"""


def add_halo(svg):
    marker = "  </g>\n</svg>"
    assert marker in svg, "图标 SVG 结构变化，找不到 icon-mark 结束标签"
    return svg.replace(marker, HALO + marker)


def tight(svg):
    """托盘/通知用：把 viewBox 收紧到 mark 周围的方形区域。"""
    return svg.replace('viewBox="0 0 1024 1024" width="1024" height="1024"',
                       'viewBox="102 74 820 820" width="820" height="820"')


LIGHT_GLOW = """    <radialGradient id="ambientGlow" cx="50%" cy="50%" r="50%">
      <stop offset="0%" stop-color="#BFF7F0" stop-opacity="0.38"/>
      <stop offset="68%" stop-color="#BFF7F0" stop-opacity="0.08"/>
      <stop offset="100%" stop-color="#BFF7F0" stop-opacity="0"/>
    </radialGradient>"""
DARK_GLOW = """    <radialGradient id="ambientGlow" cx="50%" cy="50%" r="50%">
      <stop offset="0%" stop-color="#7FFCE6" stop-opacity="0.18"/>
      <stop offset="68%" stop-color="#7FFCE6" stop-opacity="0.05"/>
      <stop offset="100%" stop-color="#7FFCE6" stop-opacity="0"/>
    </radialGradient>"""


def dark_svg(svg):
    svg = svg.replace('<rect width="1024" height="1024" fill="url(#bgGradient)"/>',
                      '<rect width="1024" height="1024" fill="#0B1B2B"/>')
    if LIGHT_GLOW in svg:
        svg = svg.replace(LIGHT_GLOW, DARK_GLOW)
    return add_halo(svg)


def build_variants(branding_dir, variants_dir):
    branding = Path(branding_dir)
    main = (branding / "taromesh-icon.svg").read_text(encoding="utf-8")
    small = (branding / "taromesh-icon-small.svg").read_text(encoding="utf-8")
    mono = (branding / "taromesh-icon-bg.svg").read_text(encoding="utf-8")
    mono_small = (branding / "taromesh-icon-bg-small.svg").read_text(encoding="utf-8")
    variants = {
        "main": main,
        "small": small,
        "mark": no_shadow(no_bg(main)),
        "tray-mark": add_halo(no_shadow(no_bg(small))),
        "tray-mark-tight": tight(add_halo(no_shadow(no_bg(small)))),
        "dark": dark_svg(main),
        "mono": mono,
        "mono-small": mono_small,
        "mono-small-tight": tight(mono_small),
    }
    Path(variants_dir).mkdir(parents=True, exist_ok=True)
    for name, text in variants.items():
        (Path(variants_dir) / (name + ".svg")).write_text(text, encoding="utf-8")
    return variants


class Rasterizer:
    def __init__(self, tauri_dir, variants_dir, raster_dir):
        self.tauri_dir = Path(tauri_dir)
        self.variants_dir = Path(variants_dir)
        self.raster_dir = Path(raster_dir)
        self.paths = {}
        if not (self.tauri_dir / "node_modules" / "@tauri-apps" / "cli").exists():
            raise SystemExit("缺少 tauri CLI：请先在 %s 执行 pnpm install" % self.tauri_dir)

    def path(self, name, px):
        key = (name, px)
        if key in self.paths:
            return self.paths[key]
        out = self.raster_dir / ("%s@%d" % (name, px))
        expected = out / ("%dx%d.png" % (px, px))
        if not expected.exists():
            out.mkdir(parents=True, exist_ok=True)
            args = ["exec", "tauri", "icon", str(self.variants_dir / (name + ".svg")),
                    "-o", str(out), "-p", str(px)]
            cmd = (["cmd", "/c", "pnpm"] + args) if os.name == "nt" else (["pnpm"] + args)
            proc = subprocess.run(cmd, cwd=str(self.tauri_dir), capture_output=True, text=True)
            if proc.returncode != 0 or not expected.exists():
                raise SystemExit("tauri icon 栅格化失败（%s@%d）：\n%s\n%s" % (
                    name, px, proc.stdout[-1500:], proc.stderr[-1500:]))
        self.paths[key] = expected
        return expected


def img_at(name, size):
    return Image.open(RASTERIZER.path(name, size)).convert("RGBA")


def resize(img, size):
    return img.resize((size, size), RESAMPLE)


def rounded_mask(size, radius_ratio, circle=False, ss=4):
    big = Image.new("L", (size * ss, size * ss), 0)
    draw = ImageDraw.Draw(big)
    if circle:
        draw.ellipse([0, 0, size * ss - 1, size * ss - 1], fill=255)
    else:
        draw.rounded_rectangle([0, 0, size * ss - 1, size * ss - 1],
                               radius=int(round(size * ss * radius_ratio)), fill=255)
    return big.resize((size, size), RESAMPLE)


def with_mask(img, mask):
    out = img.convert("RGBA")
    out.putalpha(mask)
    return out


def save_png(img, path, rgb=False):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    if rgb:
        if img.mode == "RGBA":
            bg = Image.new("RGB", img.size, (255, 255, 255))
            bg.paste(img, mask=img.getchannel("A"))
            img = bg
        else:
            img = img.convert("RGB")
    img.save(path, "PNG", optimize=True)


def mono_silhouette(mono_img):
    gray = mono_img.convert("L")
    alpha = gray.point(lambda v: 255 - v)
    out = Image.new("RGBA", mono_img.size, (255, 255, 255, 255))
    out.putalpha(alpha)
    return out


def fit_alpha(img, size, fill):
    box = img.getchannel("A").getbbox()
    art = img.crop(box) if box else img
    inner = max(1, int(round(size * fill)))
    art = art.resize((inner, inner), RESAMPLE)
    canvas = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    canvas.alpha_composite(art, ((size - inner) // 2, (size - inner) // 2))
    return canvas


def gradient_rect(size, start=(255, 255, 255), end=(241, 250, 255)):
    img = Image.new("RGB", (size, size))
    px = img.load()
    denom = max(1, 2 * (size - 1))
    for y in range(size):
        for x in range(size):
            t = (x + y) / denom
            px[x, y] = tuple(int(round(start[i] + (end[i] - start[i]) * t)) for i in range(3))
    return img


def rgba_bytes(img):
    return img.convert("RGBA").tobytes()


def mark_only_scaled(mark_img, canvas, scale):
    inner = int(round(canvas * scale))
    art = resize(mark_img, inner)
    out = Image.new("RGBA", (canvas, canvas), (0, 0, 0, 0))
    off = (canvas - inner) // 2
    out.alpha_composite(art, (off, off))
    return out


def write_text(path, text):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def copy_file(src, dst):
    dst = Path(dst)
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src, dst)



# ------------------------------------------------------------------ 容器格式 ----
def bmp_dib(img):
    rgba = img.convert("RGBA")
    w, h = rgba.size
    header = struct.pack("<IiiHHIIiiII", 40, w, h * 2, 1, 32, 0, w * h * 4, 0, 0, 0, 0)
    data = rgba.tobytes()
    rows = bytearray()
    for y in range(h - 1, -1, -1):
        row = data[y * w * 4:(y + 1) * w * 4]
        for i in range(0, len(row), 4):
            r, g, b, a = row[i:i + 4]
            rows += bytes((b, g, r, a))
    mask_row = ((w + 31) // 32) * 4
    alpha = rgba.getchannel("A")
    mask = bytearray()
    for y in range(h - 1, -1, -1):
        rowmask = bytearray(mask_row)
        for x in range(w):
            if alpha.getpixel((x, y)) < 128:
                rowmask[x // 8] |= 0x80 >> (x % 8)
        mask += rowmask
    return header + bytes(rows) + bytes(mask)


def write_ico(path, frames):
    """frames: {size: RGBA image}；<=128 用 BMP DIB，256 用 PNG。"""
    sizes = sorted(frames)
    directories = []
    blobs = []
    offset = 6 + 16 * len(sizes)
    for size in sizes:
        img = frames[size].convert("RGBA")
        assert img.size == (size, size)
        if size >= 256:
            buf = io.BytesIO()
            img.save(buf, "PNG", optimize=True)
            data = buf.getvalue()
        else:
            data = bmp_dib(img)
        directories.append(struct.pack("<BBBBHHII", 0 if size >= 256 else size,
                                       0 if size >= 256 else size, 0, 0, 1, 32,
                                       len(data), offset))
        blobs.append(data)
        offset += len(data)
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "wb") as fh:
        fh.write(struct.pack("<HHH", 0, 1, len(sizes)))
        for entry in directories:
            fh.write(entry)
        for blob in blobs:
            fh.write(blob)
    return sizes


def ico_sizes(path):
    data = Path(path).read_bytes()
    _, kind, count = struct.unpack_from("<HHH", data, 0)
    sizes = []
    for i in range(count):
        w, h = struct.unpack_from("<BB", data, 6 + 16 * i)
        sizes.append((w or 256, h or 256))
    return sizes


def write_icns(path, images):
    types = [("icp4", 16), ("icp5", 32), ("ic11", 32), ("icp6", 64), ("ic12", 64),
             ("ic07", 128), ("ic08", 256), ("ic13", 256), ("ic09", 512),
             ("ic14", 512), ("ic10", 1024)]
    chunks = []
    for code, size in types:
        buf = io.BytesIO()
        images[size].save(buf, "PNG", optimize=True)
        payload = buf.getvalue()
        chunks.append(code.encode("ascii") + struct.pack(">I", len(payload) + 8) + payload)
    body = b"".join(chunks)
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"icns" + struct.pack(">I", len(body) + 8) + body)


XPM_CHARS = ".#+@$%&*=-;:>,<~^?!/|()[]{}0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"


def write_xpm(img, path, max_colors=56):
    rgba = img.convert("RGBA")
    w, h = rgba.size
    rgb = Image.new("RGB", (w, h), (255, 255, 255))
    rgb.paste(rgba, mask=rgba.getchannel("A"))
    q = rgb.quantize(colors=max_colors, method=Image.Quantize.MEDIANCUT,
                     dither=Image.Dither.NONE)
    raw_palette = q.getpalette() or []
    palette = [tuple(raw_palette[i * 3:i * 3 + 3]) for i in range(max_colors)]
    alpha = rgba.getchannel("A")
    pixels = q.load()
    colors = {}
    rows = []
    for y in range(h):
        chars = []
        for x in range(w):
            if alpha.getpixel((x, y)) < 128:
                chars.append(" ")
                continue
            idx = pixels[x, y]
            if idx not in colors:
                if len(colors) >= len(XPM_CHARS):
                    idx = min(colors, key=lambda k: sum((palette[k][c] - palette[idx][c]) ** 2 for c in range(3)))
                else:
                    colors[idx] = XPM_CHARS[len(colors)]
            chars.append(colors[idx])
        rows.append("".join(chars))
    lines = ["/* XPM */", "static char * taromesh_xpm[] = {",
             '"%d %d %d 1",' % (w, h, len(colors) + 1),
             '"  c None",']
    for idx, ch in colors.items():
        r, g, b = palette[idx]
        lines.append('"%s c #%02X%02X%02X",' % (ch, r, g, b))
    for i, row in enumerate(rows):
        lines.append('"%s"%s' % (row, "," if i < len(rows) - 1 else ""))
    lines.append("};")
    write_text(path, "\n".join(lines) + "\n")


# ------------------------------------------------------------------ 清单 ----
def sha256_file(path):
    import hashlib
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



MAIN_HI = None
SIL = None
SCALE = 0.755
FG_RADIUS_DP = 0.0
VARIANTS_DIR = None


def generate_ios(args):
    ios = Path(args.ios_appicon)
    ios.mkdir(parents=True, exist_ok=True)
    save_png(img_at("main", 1024), ios / "AppIcon-1024.png", rgb=True)
    save_png(img_at("dark", 1024), ios / "AppIcon-1024-dark.png", rgb=True)
    white = Image.new("RGBA", (1024, 1024), (255, 255, 255, 255))
    white.putalpha(fit_alpha(SIL, 1024, 0.72).getchannel("A"))
    save_png(white, ios / "AppIcon-1024-tinted.png")
    contents = {"images": [
        {"filename": "AppIcon-1024.png", "idiom": "universal", "platform": "ios", "size": "1024x1024"},
        {"appearances": [{"appearance": "luminosity", "value": "dark"}],
         "filename": "AppIcon-1024-dark.png", "idiom": "universal", "platform": "ios", "size": "1024x1024"},
        {"appearances": [{"appearance": "luminosity", "value": "tinted"}],
         "filename": "AppIcon-1024-tinted.png", "idiom": "universal", "platform": "ios", "size": "1024x1024"},
    ], "info": {"author": "xcode", "version": 1}}
    write_text(ios / "Contents.json", json.dumps(contents, indent=2) + "\n")

    def image_for(px):
        if px <= 48:
            return img_at("small", px)
        if px <= 64:
            return img_at("main", px)
        return resize(MAIN_HI, px)

    # 经典多尺寸集（Tauri iOS init 使用）
    classic = Path(args.ios_classic_appicon)
    classic.mkdir(parents=True, exist_ok=True)
    images = []
    for idiom, size_text, scale, px in IOS_CLASSIC:
        name = "AppIcon-%s@%dx.png" % (size_text, scale)
        save_png(image_for(px), classic / name, rgb=True)
        images.append({"filename": name, "idiom": idiom, "scale": "%dx" % scale, "size": size_text})
    write_text(classic / "Contents.json", json.dumps(
        {"images": images, "info": {"author": "xcode", "version": 1}},
        indent=2, ensure_ascii=False) + "\n")

    # App 内置品牌图（设置「关于」/「我的」Tab 的 App 图标兜底，不依赖守护进程 IPC）
    brand_set = ios.parent / "BrandLogo.imageset"
    brand_set.mkdir(parents=True, exist_ok=True)
    for name, size in (("BrandLogo.png", 64), ("BrandLogo@2x.png", 128), ("BrandLogo@3x.png", 256)):
        save_png(resize(MAIN_HI, size), brand_set / name)
    write_text(brand_set / "Contents.json", json.dumps({
        "images": [
            {"filename": "BrandLogo.png", "idiom": "universal", "scale": "1x"},
            {"filename": "BrandLogo@2x.png", "idiom": "universal", "scale": "2x"},
            {"filename": "BrandLogo@3x.png", "idiom": "universal", "scale": "3x"},
        ],
        "info": {"author": "xcode", "version": 1},
    }, indent=2) + "\n")

    # 上架素材 / 人工核对预览
    preview = Path(args.ios_preview)
    preview.mkdir(parents=True, exist_ok=True)
    for idiom, size_text, scale, px in IOS_CLASSIC:
        save_png(image_for(px), preview / ("AppIcon-%s@%dx.png" % (size_text, scale)), rgb=True)
    print("ios      %s" % ios)


def generate_windows(args):
    win = Path(args.tauri_icons)
    win.mkdir(parents=True, exist_ok=True)
    frames = {}
    for size in (16, 24, 32, 48, 64, 128, 256):
        frames[size] = img_at("small", size) if size <= 48 else img_at("main", size)
    write_ico(win / "icon.ico", frames)
    print("windows  icon.ico %s" % (ico_sizes(win / "icon.ico"),))
    for size in APPX_SQUARES:
        img = img_at("small", size) if size <= 48 else img_at("main", size)
        save_png(img, win / ("Square%dx%dLogo.png" % (size, size)))
    save_png(img_at("main", 50), win / "StoreLogo.png")
    for name, size in (("tray-template.png", 18), ("tray-template@2x.png", 36),
                       ("tray-template@3x.png", 54)):
        icon = Image.new("RGBA", (size, size), (0, 0, 0, 255))
        icon.putalpha(mono_silhouette(img_at("mono-small-tight", size)).getchannel("A"))
        save_png(icon, win / name)
    for name, size, src in (("32x32.png", 32, "small"), ("64x64.png", 64, "main"),
                            ("128x128.png", 128, "main"), ("128x128@2x.png", 256, "main"),
                            ("icon.png", 512, "main")):
        save_png(img_at(src, size), win / name)
    if args.app_icon:
        save_png(img_at("main", 1024), args.app_icon)
    print("windows  %s" % win)


def generate_macos(args):
    win = Path(args.tauri_icons)
    images = {}
    for size in (16, 32, 64, 128, 256, 512, 1024):
        base = img_at("small", size) if size <= 48 else img_at("main", size)
        images[size] = with_mask(base, rounded_mask(size, 224 / 1024))
    write_icns(win / "icon.icns", images)
    print("macos    %s" % (win / "icon.icns"))


def generate_android(args):
    def one(res_dir):
        res = Path(res_dir)
        for stale in ("drawable/ic_notification.xml",
                      "drawable/ic_launcher_foreground.xml",
                      "values/ic_launcher_background.xml"):
            target = res / stale
            if target.exists():
                target.unlink()
        for density, factor in DENSITIES.items():
            folder = res / ("mipmap-" + density)
            folder.mkdir(parents=True, exist_ok=True)
            canvas = int(round(108 * factor))
            save_png(gradient_rect(canvas), folder / "ic_launcher_background.png")
            save_png(mark_only_scaled(img_at("mark", 1024), canvas, SCALE),
                     folder / "ic_launcher_foreground.png")
            mono_layer = mark_only_scaled(SIL, canvas, SCALE)
            white_mono = Image.new("RGBA", (canvas, canvas), (255, 255, 255, 255))
            white_mono.putalpha(mono_layer.getchannel("A"))
            save_png(white_mono, folder / "ic_launcher_monochrome.png")
            legacy = int(round(48 * factor))
            base = img_at("small", legacy) if legacy <= 48 else img_at("main", legacy)
            save_png(with_mask(base, rounded_mask(legacy, 0.22)), folder / "ic_launcher.png")
            save_png(with_mask(base, rounded_mask(legacy, 0.5, circle=True)),
                     folder / "ic_launcher_round.png")
            notif = int(round(24 * factor))
            save_png(mono_silhouette(img_at("mono-small-tight", notif)),
                     res / ("drawable-" + density) / "ic_notification.png")
        anydpi = res / "mipmap-anydpi-v26"
        anydpi.mkdir(parents=True, exist_ok=True)
        adaptive = """<?xml version="1.0" encoding="utf-8"?>
<!-- 自适应图标（API 26+）：浅色渐变底板 + 去除底板的彩色 icon-mark 前景。 -->
<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">
    <background android:drawable="@drawable/ic_launcher_background" />
    <foreground android:drawable="@mipmap/ic_launcher_foreground" />
    <monochrome android:drawable="@mipmap/ic_launcher_monochrome" />
</adaptive-icon>
"""
        write_text(anydpi / "ic_launcher.xml", adaptive)
        write_text(anydpi / "ic_launcher_round.xml", adaptive)
        drawable = res / "drawable"
        drawable.mkdir(parents=True, exist_ok=True)
        write_text(drawable / "ic_launcher_background.xml", """<?xml version="1.0" encoding="utf-8"?>
<shape xmlns:android="http://schemas.android.com/apk/res/android" android:shape="rectangle">
    <gradient android:angle="315" android:startColor="#FFFFFF" android:endColor="#F1FAFF" />
</shape>
""")
        print("android  %s" % res)

    one(args.android_res)
    if args.android_res_tauri:
        one(args.android_res_tauri)


def generate_web(args):
    manifest = {
        "name": "TaroMesh", "short_name": "TaroMesh",
        "description": "TaroMesh 组网与远程桌面控制台",
        "start_url": "/", "display": "standalone",
        "background_color": "#F1FAFF", "theme_color": "#F1FAFF",
        "icons": [
            {"src": "favicon-192x192.png", "sizes": "192x192", "type": "image/png"},
            {"src": "favicon-512x512.png", "sizes": "512x512", "type": "image/png"},
            {"src": "favicon-512x512.png", "sizes": "512x512", "type": "image/png", "purpose": "any maskable"},
        ],
    }
    manifest_text = json.dumps(manifest, indent=2, ensure_ascii=False) + "\n"
    for rel in args.web_public:
        directory = Path(rel)
        directory.mkdir(parents=True, exist_ok=True)
        for size in (16, 32, 48):
            save_png(img_at("small", size), directory / ("favicon-%dx%d.png" % (size, size)))
        save_png(img_at("main", 180), directory / "apple-touch-icon.png", rgb=True)
        save_png(resize(MAIN_HI, 192), directory / "favicon-192x192.png")
        save_png(resize(MAIN_HI, 512), directory / "favicon-512x512.png")
        write_ico(directory / "favicon.ico", {size: img_at("small", size) for size in (16, 24, 32, 48)})
        copy_file(Path(args.branding) / "taromesh-icon.svg", directory / "taromesh-icon.svg")
        write_text(directory / "site.webmanifest", manifest_text)
        print("web      %s" % directory)


def generate_openwrt(args):
    luci = Path(args.openwrt)
    luci.mkdir(parents=True, exist_ok=True)
    save_png(img_at("main", 64), luci / "taromesh.png")
    save_png(img_at("small", 32), luci / "taromesh_small.png")
    luci_art = img_at("tray-mark-tight", 32)
    write_xpm(luci_art, luci / "taromesh.xpm")
    for size in (32, 48, 64, 128, 256):
        src = "small" if size <= 48 else "main"
        save_png(img_at(src, size), luci / ("taromesh-%d.png" % size))
    copy_file(Path(args.branding) / "taromesh-icon.svg", luci / "taromesh-icon.svg")
    copy_file(Path(args.branding) / "taromesh-icon-small.svg", luci / "taromesh-icon-small.svg")
    copy_file(Path(args.branding) / "taromesh-icon-bg.svg", luci / "taromesh-icon-mono.svg")
    copy_file(Path(args.branding) / "taromesh-icon-bg-small.svg", luci / "taromesh-icon-mono-small.svg")
    print("openwrt  %s" % luci)


def generate_assets(args):
    brand = Path(args.brand_logo)
    brand.mkdir(parents=True, exist_ok=True)
    for size in (64, 128, 256):
        save_png(resize(MAIN_HI, size), brand / ("brand-logo-%d.png" % size))
    tray = Path(args.tray_assets)
    tray.mkdir(parents=True, exist_ok=True)
    for size in (22, 44, 64):
        colour = img_at("tray-mark-tight", size)
        gray = colour.copy()
        pixels = gray.load()
        for y in range(size):
            for x in range(size):
                r, g, b, a = pixels[x, y]
                luma = int(0.299 * r + 0.587 * g + 0.114 * b)
                pixels[x, y] = (luma, luma, luma, a)
        for suffix, image in (("color", colour), ("gray", gray)):
            save_png(image, tray / ("tray-%s-%d.png" % (suffix, size)))
            (tray / ("tray-%s-%d.rgba" % (suffix, size))).write_bytes(rgba_bytes(image))
    print("brand    %s" % brand)
    print("tray     %s" % tray)


def generate_previews(args):
    previews = Path(args.preview)
    previews.mkdir(parents=True, exist_ok=True)
    for size in (16, 24, 32, 48):
        save_png(img_at("small", size), previews / ("taromesh-%d.png" % size))
    for size in (64, 128, 256, 512, 1024):
        img = img_at("main", 64) if size == 64 else resize(MAIN_HI, size)
        save_png(img, previews / ("taromesh-%d.png" % size))
    save_png(resize(MAIN_HI, 1024), previews / "taromesh-app-1024.png")
    save_png(resize(MAIN_HI, 512), previews / "taromesh-app-512.png")
    save_png(resize(img_at("dark", 1024), 512), previews / "taromesh-dark-512.png")
    save_png(resize(img_at("mono", 1024), 512), previews / "taromesh-mono-512.png")
    save_png(img_at("tray-mark-tight", 64), previews / "taromesh-tray-64.png")
    save_png(img_at("small", 48), previews / "about-profile-48.png")
    save_png(resize(MAIN_HI, 512), previews / "taromesh-windows-512.png")
    save_png(resize(MAIN_HI, 512), previews / "taromesh-ios-512.png")
    save_png(with_mask(resize(MAIN_HI, 512), rounded_mask(512, 224 / 1024)),
             previews / "taromesh-macos-512.png")
    save_png(with_mask(resize(MAIN_HI, 512), rounded_mask(512, 0.5, circle=True)),
             previews / "taromesh-android-round-512.png")
    print("preview  %s" % previews)


def compute_android_scale():
    import math
    alpha = img_at("mark", 1024).getchannel("A")
    w, h = alpha.size
    px = alpha.load()
    cx = cy = (w - 1) / 2.0
    max_radius = 0.0
    for y in range(h):
        for x in range(w):
            if px[x, y] > 8:
                dist = ((x - cx) ** 2 + (y - cy) ** 2) ** 0.5
                if dist > max_radius:
                    max_radius = dist
    radius_ratio = max_radius / w * 108.0
    scale = min(ANDROID_MAX_SCALE, ANDROID_SAFE_RADIUS_DP / radius_ratio)
    scale = math.floor(scale * 1000) / 1000
    return scale, radius_ratio * scale


def collect_outputs(args):
    roots = [args.tauri_icons, args.android_res, args.ios_appicon,
             str(Path(args.ios_appicon).parent / "BrandLogo.imageset"),
             args.ios_classic_appicon, args.ios_preview, args.openwrt,
             args.tray_assets, args.brand_logo, args.preview, args.manifest]
    if args.android_res_tauri:
        roots.append(args.android_res_tauri)
    roots.extend(args.web_public or [])
    files = set()
    for root in roots:
        root = Path(root)
        if root.is_file():
            if root.suffix.lower() in (".png", ".ico", ".icns"):
                files.add(root.resolve())
            continue
        if not root.exists():
            continue
        for path in root.rglob("*"):
            if path.is_file() and path.suffix.lower() in (".png", ".ico", ".icns"):
                files.add(path.resolve())
    return sorted(files, key=lambda p: p.as_posix())


def cmd_all(args):
    global RASTERIZER, VARIANTS_DIR, MAIN_HI, SIL, SCALE, FG_RADIUS_DP
    if not args.web_public:
        args.web_public = [str(REPO_ROOT / "client-gui/public"),
                           str(REPO_ROOT / "web/app/public"),
                           str(REPO_ROOT / "taromesh-web/public")]
    tmp = tempfile.mkdtemp(prefix="taromesh-icons-")
    try:
        variants_dir = Path(tmp) / "variants"
        raster_dir = Path(tmp) / "raster"
        build_variants(args.branding, variants_dir)
        VARIANTS_DIR = variants_dir
        RASTERIZER = Rasterizer(args.tauri_dir, variants_dir, raster_dir)
        MAIN_HI = Image.open(RASTERIZER.path("main", 2048)).convert("RGBA")
        SIL = mono_silhouette(img_at("mono", 1024))
        SCALE, FG_RADIUS_DP = compute_android_scale()
        print("android  adaptive fg=%.3f radius=%.2fdp (safe<=33dp)" % (SCALE, FG_RADIUS_DP))

        generate_ios(args)
        generate_windows(args)
        generate_macos(args)
        generate_android(args)
        generate_web(args)
        generate_openwrt(args)
        generate_assets(args)
        generate_previews(args)

        entries = []
        for path in collect_outputs(args):
            rel = path.relative_to(REPO_ROOT).as_posix()
            info = describe(path)
            info["path"] = rel
            entries.append(info)
        manifest = {"files": entries}
        write_text(args.manifest, json.dumps(manifest, indent=2, ensure_ascii=False) + "\n")
        print("manifest %s（%d 个文件）" % (args.manifest, len(entries)))

        # 关键规格自检
        ios = Path(args.ios_appicon)
        for name in ("AppIcon-1024.png", "AppIcon-1024-dark.png"):
            with Image.open(ios / name) as im:
                assert im.size == (1024, 1024) and im.mode == "RGB", (name, im.size, im.mode)
        assert ico_sizes(Path(args.tauri_icons) / "icon.ico") == [
            (s, s) for s in (16, 24, 32, 48, 64, 128, 256)]
        assert FG_RADIUS_DP <= ANDROID_SAFE_RADIUS_DP + 1e-6, FG_RADIUS_DP
        print("图标生成完成。")
        return 0
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def cmd_verify(args):
    with open(args.manifest, encoding="utf-8") as handle:
        manifest = json.load(handle)
    failures = []
    for entry in manifest.get("files", []):
        path = Path(entry["path"])
        if not path.is_absolute():
            path = REPO_ROOT / path
        if not path.is_file():
            failures.append("缺少文件：%s" % entry["path"])
            continue
        info = describe(path)
        if (info["width"], info["height"]) != (entry["width"], entry["height"]):
            failures.append("尺寸漂移：%s → %dx%d（清单 %dx%d）"
                            % (entry["path"], info["width"], info["height"],
                               entry["width"], entry["height"]))
        if entry.get("corner_alpha") is not None and info["corner_alpha"] is not None:
            if entry["corner_alpha"] != info["corner_alpha"]:
                failures.append("角部透明度漂移：%s" % entry["path"])
        if path.name.lower().endswith(".png") and entry.get("sha256") != info["sha256"]:
            failures.append("内容漂移：%s" % entry["path"])
    if failures:
        for failure in failures:
            print("FAIL " + failure, file=sys.stderr)
        return 1
    print("图标校验通过：%d 个文件" % len(manifest.get("files", [])))
    return 0


def add_path_args(parser):
    parser.add_argument("--branding", default=str(REPO_ROOT / "assets/branding"))
    parser.add_argument("--tauri-dir", default=str(REPO_ROOT / "client-gui"),
                        help="含 tauri CLI（node_modules/@tauri-apps/cli）的目录")
    parser.add_argument("--tauri-icons", default=str(REPO_ROOT / "client-gui/src-tauri/icons"))
    parser.add_argument("--app-icon", default=str(REPO_ROOT / "client-gui/app-icon.png"))
    parser.add_argument("--android-res", default=str(REPO_ROOT / "android/app/src/main/res"))
    parser.add_argument("--android-res-tauri", default=str(REPO_ROOT / "client-gui/src-tauri/icons/android"))
    parser.add_argument("--ios-appicon", default=str(REPO_ROOT / "ios/TaroMeshIOS/Assets.xcassets/AppIcon.appiconset"))
    parser.add_argument("--ios-classic-appicon", default=str(REPO_ROOT / "client-gui/src-tauri/icons/ios"))
    parser.add_argument("--ios-preview", default=str(REPO_ROOT / "dist/icons/ios"))
    parser.add_argument("--web-public", action="append", default=[])
    parser.add_argument("--openwrt", default=str(REPO_ROOT / "openwrt/package/taromesh/files"))
    parser.add_argument("--tray-assets", default=str(REPO_ROOT / "crates/client/assets"))
    parser.add_argument("--brand-logo", default=str(REPO_ROOT / "crates/client/assets"))
    parser.add_argument("--preview", default=str(REPO_ROOT / "dist/icons"))
    parser.add_argument("--manifest", default=str(REPO_ROOT / "dist/icons/manifest.json"))


def main(argv):
    parser = argparse.ArgumentParser(description="TaroMesh 跨平台图标生成器")
    sub = parser.add_subparsers(dest="command", required=True)

    p = sub.add_parser("all", help="生成全部平台图标并写入清单")
    add_path_args(p)
    p.set_defaults(func=cmd_all)

    p = sub.add_parser("verify", help="按清单校验已生成的图标")
    p.add_argument("--manifest", default=str(REPO_ROOT / "dist/icons/manifest.json"))
    p.set_defaults(func=cmd_verify)

    args = parser.parse_args(argv)
    return args.func(args) or 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
