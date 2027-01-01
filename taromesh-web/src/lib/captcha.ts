import {
  createCipheriv,
  createDecipheriv,
  createHash,
  randomBytes,
  randomInt,
  timingSafeEqual,
} from "node:crypto";

import { CAPTCHA_TOKEN_SECRET } from "./captcha-secret.generated.ts";

export const CAPTCHA_TTL_SECONDS = 300;
const CODE_LENGTH = 5;
const ALPHABET = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const AAD = Buffer.from("taromesh-captcha-v1");
const KEY = createHash("sha256").update(CAPTCHA_TOKEN_SECRET, "utf8").digest();

/** 5x7 点阵字形；渲染成随机旋转/错切的方块，不在 SVG 中输出可读文本。 */
const GLYPHS: Record<string, string[]> = {
  A: ["01110", "10001", "10001", "11111", "10001", "10001", "10001"],
  B: ["11110", "10001", "10001", "11110", "10001", "10001", "11110"],
  C: ["01110", "10001", "10000", "10000", "10000", "10001", "01110"],
  D: ["11110", "10001", "10001", "10001", "10001", "10001", "11110"],
  E: ["11111", "10000", "10000", "11110", "10000", "10000", "11111"],
  F: ["11111", "10000", "10000", "11110", "10000", "10000", "10000"],
  G: ["01110", "10001", "10000", "10111", "10001", "10001", "01111"],
  H: ["10001", "10001", "10001", "11111", "10001", "10001", "10001"],
  J: ["00111", "00010", "00010", "00010", "00010", "10010", "01100"],
  K: ["10001", "10010", "10100", "11000", "10100", "10010", "10001"],
  L: ["10000", "10000", "10000", "10000", "10000", "10000", "11111"],
  M: ["10001", "11011", "10101", "10101", "10001", "10001", "10001"],
  N: ["10001", "10001", "11001", "10101", "10011", "10001", "10001"],
  P: ["11110", "10001", "10001", "11110", "10000", "10000", "10000"],
  Q: ["01110", "10001", "10001", "10001", "10101", "10010", "01101"],
  R: ["11110", "10001", "10001", "11110", "10100", "10010", "10001"],
  S: ["01111", "10000", "10000", "01110", "00001", "00001", "11110"],
  T: ["11111", "00100", "00100", "00100", "00100", "00100", "00100"],
  U: ["10001", "10001", "10001", "10001", "10001", "10001", "01110"],
  V: ["10001", "10001", "10001", "10001", "10001", "01010", "00100"],
  W: ["10001", "10001", "10001", "10101", "10101", "10101", "01010"],
  X: ["10001", "10001", "01010", "00100", "01010", "10001", "10001"],
  Y: ["10001", "10001", "01010", "00100", "00100", "00100", "00100"],
  Z: ["11111", "00001", "00010", "00100", "01000", "10000", "11111"],
  "2": ["01110", "10001", "00001", "00010", "00100", "01000", "11111"],
  "3": ["11110", "00001", "00001", "01110", "00001", "00001", "11110"],
  "4": ["00010", "00110", "01010", "10010", "11111", "00010", "00010"],
  "5": ["11111", "10000", "11110", "00001", "00001", "10001", "01110"],
  "6": ["00110", "01000", "10000", "11110", "10001", "10001", "01110"],
  "7": ["11111", "00001", "00010", "00100", "01000", "01000", "01000"],
  "8": ["01110", "10001", "10001", "01110", "10001", "10001", "01110"],
  "9": ["01110", "10001", "10001", "01111", "00001", "00010", "01100"],
};

type CaptchaPayload = {
  answer: string;
  expiresAt: number;
  nonce: string;
};

function encryptPayload(payload: CaptchaPayload): string {
  const iv = randomBytes(12);
  const cipher = createCipheriv("aes-256-gcm", KEY, iv);
  cipher.setAAD(AAD);
  const ciphertext = Buffer.concat([
    cipher.update(JSON.stringify(payload), "utf8"),
    cipher.final(),
  ]);
  return Buffer.concat([iv, cipher.getAuthTag(), ciphertext]).toString("base64url");
}

function decryptPayload(token: string): CaptchaPayload | null {
  try {
    const raw = Buffer.from(token, "base64url");
    if (raw.length < 12 + 16 + 1) return null;
    const iv = raw.subarray(0, 12);
    const tag = raw.subarray(12, 28);
    const ciphertext = raw.subarray(28);
    const decipher = createDecipheriv("aes-256-gcm", KEY, iv);
    decipher.setAAD(AAD);
    decipher.setAuthTag(tag);
    const plain = Buffer.concat([decipher.update(ciphertext), decipher.final()]).toString("utf8");
    const value = JSON.parse(plain) as Partial<CaptchaPayload>;
    if (
      typeof value.answer !== "string" ||
      typeof value.expiresAt !== "number" ||
      typeof value.nonce !== "string"
    ) {
      return null;
    }
    return { answer: value.answer, expiresAt: value.expiresAt, nonce: value.nonce };
  } catch {
    return null;
  }
}

function randomCode(): string {
  let code = "";
  for (let index = 0; index < CODE_LENGTH; index += 1) {
    code += ALPHABET[randomInt(ALPHABET.length)];
  }
  return code;
}

function glyphMarkup(char: string, index: number): string {
  const rows = GLYPHS[char];
  if (!rows) return "";
  const colors = ["#0f172a", "#1e3a8a", "#7c2d12", "#065f46", "#581c87"];
  const x = 17 + index * 32 + randomInt(-2, 3);
  const y = 18 + randomInt(-3, 4);
  const cx = x + 10;
  const cy = y + 14;
  const angle = randomInt(-13, 14);
  const skew = randomInt(-5, 6);
  const color = colors[randomInt(colors.length)];
  const pixels: string[] = [];
  rows.forEach((row, rowIndex) => {
    [...row].forEach((pixel, columnIndex) => {
      if (pixel !== "1") return;
      pixels.push(
        `<rect x="${(x + columnIndex * 4).toFixed(1)}" y="${(y + rowIndex * 4).toFixed(1)}" width="3.4" height="3.4" rx="0.55"/>`,
      );
    });
  });
  return `<g transform="translate(${cx} ${cy}) rotate(${angle}) skewX(${skew}) translate(${-cx} ${-cy})" fill="${color}">${pixels.join("")}</g>`;
}

function renderSvg(code: string): string {
  const width = 190;
  const height = 64;
  const noise: string[] = [];
  const colors = ["#0f172a", "#1d4ed8", "#9a3412", "#047857", "#7e22ce"];
  for (let index = 0; index < 5; index += 1) {
    noise.push(
      `<line x1="${randomInt(0, width)}" y1="${randomInt(0, height)}" x2="${randomInt(0, width)}" y2="${randomInt(0, height)}" stroke="${colors[randomInt(colors.length)]}" stroke-width="${randomInt(1, 3)}" stroke-opacity="0.22" stroke-linecap="round"/>`,
    );
  }
  for (let index = 0; index < 34; index += 1) {
    noise.push(
      `<circle cx="${randomInt(0, width)}" cy="${randomInt(0, height)}" r="${randomInt(1, 3)}" fill="${colors[randomInt(colors.length)]}" fill-opacity="0.24"/>`,
    );
  }
  const glyphs = [...code].map((char, index) => glyphMarkup(char, index)).join("");
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" role="img" aria-label="verification code"><rect width="${width}" height="${height}" rx="10" fill="#f8fafc"/>${noise.join("")}${glyphs}</svg>`;
}

export type IssuedCaptcha = {
  token: string;
  image: string;
  expiresIn: number;
};

/**
 * 生成一次性展示的验证码。答案只存在于 AES-GCM 加密 token 中，客户端看不到。
 * 测试可通过 codeOverride 固定字符，正式调用只传时间。
 */
export function issueCaptcha(now = Date.now(), codeOverride?: string): IssuedCaptcha {
  const code = codeOverride === undefined ? randomCode() : codeOverride.trim().toUpperCase();
  if (code.length !== CODE_LENGTH || [...code].some((char) => !GLYPHS[char])) {
    throw new Error("invalid captcha code override");
  }
  const payload: CaptchaPayload = {
    answer: code,
    expiresAt: Math.floor(now / 1000) + CAPTCHA_TTL_SECONDS,
    nonce: randomBytes(12).toString("hex"),
  };
  const svg = renderSvg(code);
  return {
    token: encryptPayload(payload),
    image: `data:image/svg+xml;base64,${Buffer.from(svg, "utf8").toString("base64")}`,
    expiresIn: CAPTCHA_TTL_SECONDS,
  };
}

/** 校验答案；大小写不敏感，忽略用户输入里的空白。失败统一返回 false。 */
export function verifyCaptcha(token: string, input: string, now = Date.now()): boolean {
  const payload = decryptPayload(token);
  if (!payload || payload.expiresAt <= Math.floor(now / 1000)) return false;
  const answer = Buffer.from(payload.answer, "utf8");
  const given = Buffer.from((input ?? "").replace(/\s+/g, "").toUpperCase(), "utf8");
  return answer.length === given.length && timingSafeEqual(answer, given);
}
