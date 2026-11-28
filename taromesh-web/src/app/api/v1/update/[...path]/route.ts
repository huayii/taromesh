import { API_BASE } from "@/lib/api";

// 客户端自动更新入口的反向代理。

export const dynamic = "force-dynamic";

/** 原样透传的响应头（下载需要 Range/长度，检查接口需要 content-type）。 */
const FORWARD_HEADERS = [
  "content-type",
  "content-length",
  "content-range",
  "accept-ranges",
  "etag",
  "last-modified",
  "content-disposition",
  "cache-control",
];

async function proxy(
  request: Request,
  context: { params: Promise<{ path: string[] }> },
): Promise<Response> {
  if (!API_BASE) {
    return Response.json(
      { message: "服务端未配置 TAROMESH_API_BASE_URL" },
      { status: 500 },
    );
  }
  const { path } = await context.params;
  const incoming = new URL(request.url);
  const suffix = path.map((segment) => encodeURIComponent(segment)).join("/");
  const target = `${API_BASE}/api/v1/update/${suffix}${incoming.search}`;

  const headers = new Headers();
  const accept = request.headers.get("accept");
  if (accept) headers.set("accept", accept);
  const range = request.headers.get("range");
  if (range) headers.set("range", range);

  let upstream: Response;
  try {
    upstream = await fetch(target, {
      method: "GET",
      headers,
      cache: "no-store",
      redirect: "follow",
    });
  } catch (error) {
    return Response.json(
      { message: `更新服务不可达: ${error instanceof Error ? error.message : "unknown"}` },
      { status: 502 },
    );
  }

  const outHeaders = new Headers();
  for (const name of FORWARD_HEADERS) {
    const value = upstream.headers.get(name);
    if (value) outHeaders.set(name, value);
  }
  return new Response(upstream.body, {
    status: upstream.status,
    headers: outHeaders,
  });
}

export const GET = proxy;
