import crypto from "node:crypto";

// ZPay（或兼容的易支付/聚合支付）服务端封装。
const GATEWAY = (process.env.ZPAY_GATEWAY ?? "https://zpayz.cn").replace(/\/+$/, "");
const PID = process.env.PAYMENT_APP_ID ?? "";
const KEY = process.env.PAYMENT_APP_SECRET ?? "";
const NOTIFY_URL = process.env.PAYMENT_NOTIFY_URL ?? "";

/** 海外收款 PayPal：账号可由环境变量覆盖，默认用项目账号。 */
export const PAYPAL_BUSINESS = process.env.PAYPAL_BUSINESS ?? "billing@example.com";

/** 美元定价（PayPal 不支持 CNY 定价）。 */
export const PAYPAL_USD: Record<string, number> = {
  vip_year: Number(process.env.PAYPAL_VIP_USD ?? 29),
  deploy_once: Number(process.env.PAYPAL_DEPLOY_USD ?? 299),
};

export type PayType = "alipay" | "wxpay" | "paypal";

export function paymentConfigured(): boolean {
  return PID.length > 0 && KEY.length > 0 && NOTIFY_URL.length > 0;
}

export function md5(input: string): string {
  return crypto.createHash("md5").update(input, "utf8").digest("hex");
}

function buildSign(params: Record<string, string>, key: string): string {
  const pairs = Object.keys(params)
    .filter((k) => k !== "sign" && k !== "sign_type" && params[k] !== "" && params[k] !== undefined)
    .sort()
    .map((k) => `${k}=${params[k]}`)
    .join("&");
  return md5(pairs + key);
}

export function createPayUrl(opts: {
  orderId: string;
  amountFen: number;
  name: string;
  payType: PayType;
  returnUrl?: string;
}): string | null {
  if (!paymentConfigured()) return null;
  const params: Record<string, string> = {
    pid: PID,
    type: opts.payType,
    out_trade_no: opts.orderId,
    notify_url: NOTIFY_URL,
    return_url: opts.returnUrl ?? "",
    name: opts.name,
    money: (opts.amountFen / 100).toFixed(2),
  };
  const sign = buildSign(params, KEY);
  const query = new URLSearchParams({ ...params, sign, sign_type: "MD5" }).toString();
  return `${GATEWAY}/submit.php?${query}`;
}

/**
 * PayPal 收款链接（donate 页面，无需 API 密钥）。
 *
 * 订单仍需人工核对：创建 web-server 订单后把 `custom=<order_id>` 带上，
 * 用户支付完把订单号发给支持邮箱即可开通。
 */
export function createPaypalUrl(opts: {
  orderId: string;
  plan: string;
  returnUrl?: string;
}): string | null {
  const usd = PAYPAL_USD[opts.plan];
  if (!PAYPAL_BUSINESS || !usd) return null;
  const params = new URLSearchParams({
    business: PAYPAL_BUSINESS,
    currency_code: "USD",
    amount: usd.toFixed(2),
    item_name: `TaroMesh ${opts.plan}`,
    custom: opts.orderId,
  });
  if (opts.returnUrl) params.set("return", opts.returnUrl);
  return `https://www.paypal.com/donate/?${params.toString()}`;
}

export function verifyNotify(params: Record<string, string>): boolean {
  if (!KEY) return false;
  const provided = (params.sign ?? "").toLowerCase();
  if (!provided) return false;
  const expected = buildSign(params, KEY).toLowerCase();
  try {
    return crypto.timingSafeEqual(Buffer.from(provided, "hex"), Buffer.from(expected, "hex"));
  } catch {
    return provided === expected;
  }
}
