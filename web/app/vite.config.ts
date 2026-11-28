import { fileURLToPath } from 'node:url'
import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

// 构建产物直接输出到 `web/dist`，供 `crates/web-server/src/assets.rs`
// 以 rust-embed 在编译期嵌入（folder = "../../web/dist"）。
export default defineConfig({
  plugins: [react()],
  build: {
    outDir: fileURLToPath(new URL('../dist', import.meta.url)),
    emptyOutDir: true,
    assetsDir: 'assets',
  },
})
