import { NextRequest } from "next/server";

// 自动更新制品代理：部分网络无法直连 GitHub Releases。
// 仅放行发布清单中明确支持的 OpenWrt 文件名，不接受任意 URL/版本路径。
export const dynamic = "force-dynamic";

const ASSETS: Record<string, Record<string, (version: string) => string>> = {
  openwrt: {
    aarch64: (v) => `taromesh-openwrt-aarch64_cortex-a53-plain-${v}.ipk`,
    x86_64: (v) => `taromesh-openwrt-x86_64-plain-${v}.ipk`,
    mips: (v) => `taromesh-openwrt-mipsel_24kc-compressed-${v}.ipk`,
  },
};

const FORWARD_HEADERS = [
  "content-type",
  "content-length",
  "content-range",
  "accept-ranges",
  "etag",
  "last-modified",
];

export async function GET(
  request: NextRequest,
  context: { params: Promise<{ platform: string; arch: string; version: string }> },
): Promise<Response> {
  const { platform, arch, version } = await context.params;
  const builder = ASSETS[platform]?.[arch];
  if (!builder || !/^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/.test(version)) {
    return Response.json({ message: "未知的更新制品" }, { status: 404 });
  }
  const repo = process.env.TAROMESH_GITHUB_REPO ?? "huayii/taromesh";
  const asset = builder(version);
  const target = `https://github.com/${repo}/releases/download/v${version}/${asset}`;
  const headers = new Headers();
  const range = request.headers.get("range");
  if (range) headers.set("range", range);
  let upstream: Response;
  try {
    upstream = await fetch(target, { headers, cache: "no-store", redirect: "follow" });
  } catch (error) {
    return Response.json(
      { message: `更新制品下载失败: ${error instanceof Error ? error.message : "unknown"}` },
      { status: 502 },
    );
  }
  const outHeaders = new Headers();
  for (const name of FORWARD_HEADERS) {
    const value = upstream.headers.get(name);
    if (value) outHeaders.set(name, value);
  }
  return new Response(upstream.body, { status: upstream.status, headers: outHeaders });
}
