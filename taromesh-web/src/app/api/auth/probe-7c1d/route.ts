import { lookup } from "node:dns/promises";
import { getDefaultAutoSelectFamily } from "node:net";
import { connect, type ConnectionOptions } from "node:tls";

import { headers } from "next/headers";
import { NextResponse } from "next/server";

import { API_BASE, OFFICIAL_API_BASE } from "@/lib/api";
import { apiBaseForHost } from "@/lib/api-base";

// 临时网络诊断端点：定位 Vercel 函数到官方 web-server 的连接失败。诊断后移除。
export const dynamic = "force-dynamic";

type ProbeResult = Record<string, unknown>;

function tlsProbe(host: string, port: number, family: 4 | 6): Promise<ProbeResult> {
  return new Promise((resolve) => {
    const started = Date.now();
    let settled = false;
    const finish = (value: Record<string, unknown>) => {
      if (settled) return;
      settled = true;
      resolve({ host, port, family, elapsedMs: Date.now() - started, ...value });
    };
    const options = { host, port, family, servername: host, timeout: 8000 } as unknown as ConnectionOptions;
    const socket = connect(
      options,
      () => {
        finish({
          connected: true,
          authorized: socket.authorized,
          remoteAddress: socket.remoteAddress,
          cipher: socket.getCipher()?.name,
        });
        socket.end();
      },
    );
    socket.on("timeout", () => {
      finish({ connected: false, error: "TIMEOUT" });
      socket.destroy();
    });
    socket.on("error", (error: NodeJS.ErrnoException) => {
      finish({ connected: false, error: error.code || error.message });
    });
  });
}

async function fetchProbe(url: string): Promise<ProbeResult> {
  const started = Date.now();
  try {
    const response = await fetch(url, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        username: "__diag_probe_nonexistent_abc__",
        password: "probe-only-not-a-password",
      }),
      cache: "no-store",
    });
    const text = await response.text();
    return { url, status: response.status, elapsedMs: Date.now() - started, body: text.slice(0, 200) };
  } catch (error) {
    const failure = error as {
      name?: string;
      message?: string;
      cause?: { code?: string; message?: string };
    };
    return {
      url,
      elapsedMs: Date.now() - started,
      error: failure.name,
      message: failure.message,
      causeCode: failure.cause?.code,
      causeMessage: failure.cause?.message?.slice(0, 400),
    };
  }
}

async function fetchGet(url: string): Promise<ProbeResult> {
  const started = Date.now();
  try {
    const response = await fetch(url, { cache: "no-store" });
    const text = await response.text();
    return { url, status: response.status, elapsedMs: Date.now() - started, body: text.slice(0, 160) };
  } catch (error) {
    const failure = error as {
      name?: string;
      message?: string;
      cause?: { code?: string; message?: string };
    };
    return {
      url,
      elapsedMs: Date.now() - started,
      error: failure.name,
      message: failure.message,
      causeCode: failure.cause?.code,
      causeMessage: failure.cause?.message?.slice(0, 400),
    };
  }
}

function hostOf(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return "";
  }
}

export async function GET() {
  let requestHost = "";
  let forwardedHost = "";
  try {
    const incoming = await headers();
    requestHost = incoming.get("host") ?? "";
    forwardedHost = incoming.get("x-forwarded-host") ?? "";
  } catch {
    // 无请求上下文时保持为空。
  }

  const [dnsResult, probes] = await Promise.all([
    lookup("bj.taromesh.com", { all: true }).catch((error: Error) => ({ error: error.message })),
    Promise.all([
      fetchProbe("https://bj.taromesh.com:7080/api/v1/auth/login"),
      fetchProbe("https://dl.taromesh.com/api/v1/auth/login"),
      fetchProbe("https://example.com/"),
      tlsProbe("bj.taromesh.com", 7080, 4),
      tlsProbe("bj.taromesh.com", 7080, 6),
      tlsProbe("dl.taromesh.com", 443, 4),
      tlsProbe("dl.taromesh.com", 443, 6),
      fetchGet("https://api.ipify.org?format=json"),
      fetchGet("https://update.taromesh.com/api/auth/captcha"),
      fetchGet("https://gm.taromesh.com/"),
      fetchGet("https://gz.taromesh.com/"),
      tlsProbe("gm.taromesh.com", 443, 4),
      tlsProbe("gz.taromesh.com", 443, 4),
    ]),
  ]);

  return NextResponse.json(
    {
      node: process.version,
      defaultAutoSelectFamily: getDefaultAutoSelectFamily(),
      nodeOptions: process.env.NODE_OPTIONS ?? null,
      region: process.env.VERCEL_REGION ?? null,
      vercelEnv: process.env.VERCEL_ENV ?? null,
      requestHost,
      forwardedHost,
      officialBase: OFFICIAL_API_BASE,
      envBaseHost: hostOf(API_BASE),
      resolvedOfficialSiteBase: apiBaseForHost("www.taromesh.com", API_BASE),
      dns: dnsResult,
      probes,
    },
    { headers: { "cache-control": "no-store" } },
  );
}
