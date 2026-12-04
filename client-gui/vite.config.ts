import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Tauri v2 需要固定端口（devUrl），且 `TAURI_DEV_HOST` 用于移动端真机调试。
export default defineConfig(async () => ({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: process.env.TAURI_DEV_HOST || false,
    hmr: process.env.TAURI_DEV_HOST
      ? { protocol: "ws", host: process.env.TAURI_DEV_HOST, port: 1421 }
      : undefined,
    watch: { ignored: ["**/src-tauri/**"] },
  },
  envPrefix: ["VITE_", "TAURI_ENV_*"],
  build: {
    // 前端产物放 `ui-dist/`，**不能**放缺省的 `dist/`——绿色包
    // （`dist/taromesh`，含身份库 config.ini 与运行中的服务）就在 dist 下，
    // vite 构建时会清空 outDir，等于每次构建都删掉用户已部署的实例。
    outDir: "ui-dist",
    emptyOutDir: true,
    target: process.env.TAURI_ENV_PLATFORM == "windows" ? "chrome105" : "safari13",
    minify: !process.env.TAURI_ENV_DEBUG ? "esbuild" : false,
    sourcemap: !!process.env.TAURI_ENV_DEBUG,
  },
}));
