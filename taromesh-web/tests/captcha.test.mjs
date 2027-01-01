import test from "node:test";
import assert from "node:assert/strict";

import { CAPTCHA_TTL_SECONDS, issueCaptcha, verifyCaptcha } from "../src/lib/captcha.ts";

test("a correct answer verifies case-insensitively and tolerates spaces", () => {
  const issued = issueCaptcha(Date.now(), "ABCDE");
  assert.equal(verifyCaptcha(issued.token, "ABCDE"), true);
  assert.equal(verifyCaptcha(issued.token, "abc de"), true);
  assert.equal(verifyCaptcha(issued.token, "ABCDF"), false);
  assert.equal(verifyCaptcha(issued.token, "ABCD"), false);
  assert.equal(Buffer.from(issued.token, "base64url").includes(Buffer.from("ABCDE")), false);
});

test("the image is a self-contained SVG without readable answer text", () => {
  const issued = issueCaptcha(Date.now(), "ABCDE");
  assert.match(issued.image, /^data:image\/svg\+xml;base64,/);
  const svg = Buffer.from(issued.image.split(",")[1], "base64").toString("utf8");
  assert.match(svg, /^<svg /);
  assert.equal(svg.includes("ABCDE"), false);
  assert.equal(svg.includes("<text"), false);
  assert.match(svg, /<rect /);
  assert.match(svg, /<line /);
});

test("tokens expire and tampering is rejected", () => {
  const issuedAt = 1_900_000_000_000;
  const issued = issueCaptcha(issuedAt, "ABCDE");
  assert.equal(
    verifyCaptcha(issued.token, "ABCDE", issuedAt + (CAPTCHA_TTL_SECONDS - 1) * 1000),
    true,
  );
  assert.equal(verifyCaptcha(issued.token, "ABCDE", issuedAt + CAPTCHA_TTL_SECONDS * 1000), false);
  assert.equal(verifyCaptcha(issued.token, "ABCDE", issuedAt + CAPTCHA_TTL_SECONDS * 1000 + 1000), false);
  assert.equal(verifyCaptcha(`${issued.token}x`, "ABCDE", issuedAt), false);
  assert.equal(verifyCaptcha("not-a-token", "ABCDE", issuedAt), false);
});

test("tokens are randomized and an invalid override is rejected", () => {
  const first = issueCaptcha(Date.now(), "ABCDE");
  const second = issueCaptcha(Date.now(), "ABCDE");
  assert.notEqual(first.token, second.token);
  assert.throws(() => issueCaptcha(Date.now(), "ABCDE1"));
});
