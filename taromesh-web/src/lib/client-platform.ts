type NavigatorWithUaData = Navigator & {
  userAgentData?: {
    platform?: string;
    getHighEntropyValues?: (hints: string[]) => Promise<{ architecture?: string; bitness?: string }>;
  };
};

export type DetectedPlatform = {
  platform?: "windows" | "macos" | "linux" | "android" | "ios";
  arch?: "x86_64" | "aarch64" | "universal";
};

/** 根据当前浏览器 / 系统推断官网推荐下载目标。 */
export async function detectBrowserPlatform(): Promise<DetectedPlatform> {
  if (typeof navigator === "undefined") return {};
  const nav = navigator as NavigatorWithUaData;
  const ua = (nav.userAgent || "").toLowerCase();
  const rawPlatform = (nav.userAgentData?.platform || nav.platform || "").toLowerCase();

  if (/android/.test(ua)) return { platform: "android", arch: "universal" };
  if (/iphone|ipad|ipod/.test(ua) || (rawPlatform === "macintel" && nav.maxTouchPoints > 1)) {
    return { platform: "ios" };
  }

  let architecture = "";
  try {
    if (nav.userAgentData?.getHighEntropyValues) {
      const hints = await nav.userAgentData.getHighEntropyValues(["architecture", "bitness"]);
      architecture = (hints.architecture || "").toLowerCase();
    }
  } catch {
    // 浏览器不支持或拒绝高熵信息时回退 UA 判断。
  }

  if (/win/.test(rawPlatform) || /windows/.test(ua)) {
    const arm = architecture === "arm" || /arm64|aarch64/.test(ua);
    return { platform: "windows", arch: arm ? "aarch64" : "x86_64" };
  }
  if (/mac/.test(rawPlatform) || /mac os x|macintosh/.test(ua)) {
    const arm = architecture === "arm";
    const intel = architecture === "x86";
    return { platform: "macos", arch: arm ? "aarch64" : intel ? "x86_64" : "aarch64" };
  }
  if (/linux|x11|cros/.test(rawPlatform) || /linux|x11/.test(ua)) {
    const arm = architecture === "arm" || /aarch64|arm64/.test(ua);
    return { platform: "linux", arch: arm ? "aarch64" : "x86_64" };
  }
  return {};
}

/** 返回官网 /download 推荐跳转地址；未知平台直接落到下载页。 */
export async function buildDownloadTarget(): Promise<string> {
  const detected = await detectBrowserPlatform();
  if (!detected.platform) return "/download";
  const params = new URLSearchParams({ platform: detected.platform });
  if (detected.arch) params.set("arch", detected.arch);
  return `/download?${params.toString()}#platform-${detected.platform}`;
}
