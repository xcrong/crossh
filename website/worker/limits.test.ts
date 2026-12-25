import assert from "node:assert/strict";
import test from "node:test";

import {
  MAX_FAILED_REDEEMS_GLOBAL,
  MIN_FAILED_SOURCE_KEYS,
  globalFailedLockout,
  rateLimitKey,
} from "./limits.ts";

test("IPv6 轮换地址聚合到 /64", () => {
  const first = rateLimitKey("2001:db8:1:2:aaaa:bbbb:cccc:dddd");
  const second = rateLimitKey("2001:db8:1:2::1");
  assert.equal(first, "2001:db8:1:2::/64");
  assert.equal(second, first);
  assert.equal(rateLimitKey("::1"), "0:0:0:0::/64");
  assert.equal(rateLimitKey("2001:0db8:0001:0002::"), first);
});

test("IPv4 与映射地址保持原样", () => {
  assert.equal(rateLimitKey("203.0.113.7"), "203.0.113.7");
  assert.equal(rateLimitKey("::ffff:203.0.113.7"), "203.0.113.7");
  assert.equal(rateLimitKey("not-an-ip"), "not-an-ip");
});

test("全局失败熔断需要足够多的独立来源", () => {
  assert.equal(globalFailedLockout(MAX_FAILED_REDEEMS_GLOBAL, 1), false);
  assert.equal(
    globalFailedLockout(MAX_FAILED_REDEEMS_GLOBAL, MIN_FAILED_SOURCE_KEYS),
    true,
  );
  assert.equal(
    globalFailedLockout(MAX_FAILED_REDEEMS_GLOBAL - 1, MIN_FAILED_SOURCE_KEYS),
    false,
  );
});
