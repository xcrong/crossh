import assert from "node:assert/strict";
import test from "node:test";

import {
  pairingStoreName,
  routeApi,
  type PairingStoreLike,
  type StoreGetter,
} from "./api.ts";
import type { CreateResult, RedeemResult } from "./pairing.ts";

const URI = `crossh-remote://192.168.0.10:42731#${"a".repeat(64)}@${"b".repeat(64)}`;
const DEVICE_ID = "0123456789abcdef0123456789abcdef";

function request(
  path: string,
  init: RequestInit = {},
  host = "crossh.xcrong.me",
): Request {
  return new Request(`https://${host}${path}`, init);
}

function postJson(body: unknown): RequestInit {
  return {
    method: "POST",
    headers: {
      "content-type": "application/json",
      "cf-connecting-ip": "203.0.113.9",
    },
    body: JSON.stringify(body),
  };
}

function fakeStore(
  create: (uri: string, ip: string, deviceId: string) => Promise<CreateResult>,
  redeem: (code: string, ip: string) => Promise<RedeemResult>,
): { getStore: StoreGetter; names: string[] } {
  const names: string[] = [];
  const store: PairingStoreLike = {
    createCode: (uri, ip, deviceId) => create(uri, ip, deviceId),
    redeemCode: (code, ip) => redeem(code, ip),
  };
  return {
    getStore: (name) => {
      names.push(name);
      return store;
    },
    names,
  };
}

test("健康检查与 API 路由分发", async () => {
  const { getStore } = fakeStore(
    async () => ({ ok: true, code: "0123", expiresAt: 1 }),
    async () => ({ ok: true, uri: URI }),
  );
  const health = await routeApi(request("/api/health"), getStore);
  assert.equal(health?.status, 200);
  assert.deepEqual(await health?.json(), { ok: true });
  assert.equal((await routeApi(request("/api/health", { method: "POST" }), getStore))?.status, 405);
  assert.equal((await routeApi(request("/api/unknown"), getStore))?.status, 404);
  assert.equal((await routeApi(request("/api/pair"), getStore))?.status, 405);
  assert.equal((await routeApi(request("/api/pair/redeem"), getStore))?.status, 405);
  assert.equal(await routeApi(request("/"), getStore), null);
});

test("创建配对码校验、响应与来源隔离", async () => {
  const calls: unknown[] = [];
  const { getStore, names } = fakeStore(
    async (uri, ip, deviceId) => {
      calls.push({ uri, ip, deviceId });
      return { ok: true, code: "0123", expiresAt: 1760000180000 };
    },
    async () => ({ ok: true, uri: URI }),
  );
  const response = await routeApi(
    request(
      "/api/pair",
      postJson({ uri: URI, deviceId: DEVICE_ID }),
      "preview.crossh.workers.dev",
    ),
    getStore,
  );
  assert.equal(response?.status, 200);
  assert.equal(response?.headers.get("cache-control"), "no-store");
  assert.equal(response?.headers.get("x-content-type-options"), "nosniff");
  assert.deepEqual(await response?.json(), {
    code: "0123",
    expiresAt: 1760000180000,
    expiresInSeconds: 180,
  });
  assert.deepEqual(calls, [
    { uri: URI, ip: "203.0.113.9", deviceId: DEVICE_ID },
  ]);
  assert.deepEqual(names, ["preview:preview.crossh.workers.dev"]);
  assert.equal(pairingStoreName(new URL("https://crossh.xcrong.me/api/pair")), "global");

  const missingDevice = await routeApi(
    request("/api/pair", postJson({ uri: URI })),
    getStore,
  );
  assert.equal(missingDevice?.status, 400);
  assert.deepEqual(await missingDevice?.json(), { error: "invalid_request" });
  const badUri = await routeApi(
    request("/api/pair", postJson({ uri: "https://example.com", deviceId: DEVICE_ID })),
    getStore,
  );
  assert.equal(badUri?.status, 400);
});

test("流式超大请求体在没有 Content-Length 时仍被拒绝", async () => {
  let called = false;
  const { getStore } = fakeStore(
    async () => {
      called = true;
      return { ok: true, code: "0123", expiresAt: 1 };
    },
    async () => ({ ok: true, uri: URI }),
  );
  const body = new ReadableStream<Uint8Array>({
    start(controller) {
      controller.enqueue(new TextEncoder().encode(JSON.stringify({ padding: "x".repeat(2048) })));
      controller.close();
    },
  });
  const req = new Request("https://crossh.xcrong.me/api/pair", {
    method: "POST",
    body,
    duplex: "half",
  } as RequestInit);
  const response = await routeApi(req, getStore);
  assert.equal(response?.status, 400);
  assert.equal(called, false);
});

test("创建错误映射为 429/503", async () => {
  const rate = fakeStore(
    async () => ({ ok: false, error: "rate_limited" }),
    async () => ({ ok: true, uri: URI }),
  );
  const limited = await routeApi(
    request("/api/pair", postJson({ uri: URI, deviceId: DEVICE_ID })),
    rate.getStore,
  );
  assert.equal(limited?.status, 429);
  assert.deepEqual(await limited?.json(), { error: "rate_limited" });

  const unavailable = fakeStore(
    async () => ({ ok: false, error: "service_unavailable" }),
    async () => ({ ok: true, uri: URI }),
  );
  const down = await routeApi(
    request("/api/pair", postJson({ uri: URI, deviceId: DEVICE_ID })),
    unavailable.getStore,
  );
  assert.equal(down?.status, 503);

  const thrown = fakeStore(
    async () => {
      throw new Error("boom");
    },
    async () => ({ ok: true, uri: URI }),
  );
  const failed = await routeApi(
    request("/api/pair", postJson({ uri: URI, deviceId: DEVICE_ID })),
    thrown.getStore,
  );
  assert.equal(failed?.status, 503);
});

test("兑换校验与一次性/限流/未找到响应", async () => {
  const calls: unknown[] = [];
  const ok = fakeStore(
    async () => ({ ok: true, code: "0123", expiresAt: 1 }),
    async (code, ip) => {
      calls.push({ code, ip });
      return { ok: true, uri: URI };
    },
  );
  const response = await routeApi(
    request("/api/pair/redeem", postJson({ code: "0123" })),
    ok.getStore,
  );
  assert.equal(response?.status, 200);
  assert.deepEqual(await response?.json(), { uri: URI });
  assert.deepEqual(calls, [{ code: "0123", ip: "203.0.113.9" }]);

  const notFound = fakeStore(
    async () => ({ ok: true, code: "0123", expiresAt: 1 }),
    async () => ({ ok: false, error: "not_found" }),
  );
  assert.equal(
    (
      await routeApi(
        request("/api/pair/redeem", postJson({ code: "9999" })),
        notFound.getStore,
      )
    )?.status,
    404,
  );

  const limited = fakeStore(
    async () => ({ ok: true, code: "0123", expiresAt: 1 }),
    async () => ({ ok: false, error: "rate_limited" }),
  );
  assert.equal(
    (
      await routeApi(
        request("/api/pair/redeem", postJson({ code: "0123" })),
        limited.getStore,
      )
    )?.status,
    429,
  );

  const invalid = await routeApi(
    request("/api/pair/redeem", postJson({ code: "123" })),
    ok.getStore,
  );
  assert.equal(invalid?.status, 400);
});
