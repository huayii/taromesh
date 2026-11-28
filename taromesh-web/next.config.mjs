/** @type {import('next').NextConfig} */
const nextConfig = {
  // PaaS / 容器友好：`next build` 产出可独立运行的 standalone 目录。
  output: "standalone",
  reactStrictMode: true,
  poweredByHeader: false,
};

export default nextConfig;
