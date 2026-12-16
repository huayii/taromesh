/** @type {import('next').NextConfig} */
const nextConfig = {
  // PaaS / 容器友好：`next build` 产出可独立运行的 standalone 目录。
  output: "standalone",
  reactStrictMode: true,
  poweredByHeader: false,
  // Vercel 上通过 NODE_EXTRA_CA_CERTS 信任官方 web-server 的私有 CA。
  // 必须随 /api 函数一起打包，否则更新代理/登录/续费接口无法连接上游。
  outputFileTracingIncludes: {
    "/api/*": ["./certs/dev-ca.crt"],
  },
};

export default nextConfig;
