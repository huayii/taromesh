/**
 * 为登录/注册验证码生成服务器端签名密钥。
 *
 * 官方与自建部署都不需要在平台控制台新增变量：每次构建生成一份仅存于服务端
 * bundle 的随机密钥。需要在多个实例/构建间共享同一把密钥时，可显式设置
 * TAROMESH_CAPTCHA_SECRET（任意高熵字符串）。生成文件已被 .gitignore 排除。
 */
import { randomBytes } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { fileURLToPath } from "node:url";

const target = fileURLToPath(new URL("../src/lib/captcha-secret.generated.ts", import.meta.url));
mkdirSync(dirname(target), { recursive: true });

const override = (process.env.TAROMESH_CAPTCHA_SECRET ?? "").trim();
let secret = override;
if (!secret && existsSync(target)) {
  const existing = readFileSync(target, "utf8");
  const match = existing.match(/CAPTCHA_TOKEN_SECRET = "([0-9a-f]{64})"/);
  if (match) secret = match[1];
}
if (!secret) {
  secret = randomBytes(32).toString("hex");
}

const contents = [
  "// 构建时生成，请勿提交。参见 scripts/generate-captcha-secret.mjs。",
  `export const CAPTCHA_TOKEN_SECRET = ${JSON.stringify(secret)};`,
  "",
].join("\n");
if (!existsSync(target) || readFileSync(target, "utf8") !== contents) {
  writeFileSync(target, contents, "utf8");
}
console.log("captcha signing secret ready");
