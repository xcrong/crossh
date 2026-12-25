import {
  MAX_BODY_BYTES,
  PAIR_CODE_TTL_MS,
  isValidDeviceId,
  isValidPairCode,
  isValidPairingUri,
} from "./validation.ts";
import type { CreateResult, RedeemResult } from "./pairing.ts";

export interface PairingStoreLike {
  createCode(uri: string, ip: string, deviceId: string): Promise<CreateResult>;
  redeemCode(code: string, ip: string): Promise<RedeemResult>;
}

export type StoreGetter = (name: string) => PairingStoreLike;

export function json(data: unknown, status = 200): Response {
  return new Response(JSON.stringify(data), {
    status,
    headers: {
      "content-type": "application/json; charset=utf-8",
      "cache-control": "no-store",
      "x-content-type-options": "nosniff",
    },
  });
}

export function clientIp(request: Request): string {
  return request.headers.get("cf-connecting-ip") ?? "unknown";
}

export async function readJson(
  request: Request,
): Promise<Record<string, unknown> | null> {
  const declared = Number(request.headers.get("content-length") ?? "0");
  if (Number.isFinite(declared) && declared > MAX_BODY_BYTES) {
    return null;
  }
  const reader = request.body?.getReader();
  if (!reader) {
    return null;
  }
  const chunks: Uint8Array[] = [];
  let total = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) {
      break;
    }
    if (!value || value.byteLength === 0) {
      continue;
    }
    total += value.byteLength;
    if (total > MAX_BODY_BYTES) {
      await reader.cancel().catch(() => {});
      return null;
    }
    chunks.push(value);
  }
  const bytes = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, offset);
    offset += chunk.byteLength;
  }
  try {
    const body: unknown = JSON.parse(new TextDecoder().decode(bytes));
    return typeof body === "object" && body !== null && !Array.isArray(body)
      ? (body as Record<string, unknown>)
      : null;
  } catch {
    return null;
  }
}

/// 生产域名使用全局单实例；预览和其他主机按 hostname 隔离 DO 存储，
/// 避免预览请求写入生产的 codes/usage。
export function pairingStoreName(url: URL): string {
  return url.hostname === "crossh.xcrong.me"
    ? "global"
    : `preview:${url.hostname}`;
}

async function handleCreate(
  request: Request,
  getStore: StoreGetter,
  storeName: string,
): Promise<Response> {
  const body = await readJson(request);
  if (
    !body ||
    !isValidPairingUri(body.uri) ||
    !isValidDeviceId(body.deviceId)
  ) {
    return json({ error: "invalid_request" }, 400);
  }
  let result: CreateResult;
  try {
    result = await getStore(storeName).createCode(
      body.uri,
      clientIp(request),
      body.deviceId,
    );
  } catch {
    return json({ error: "service_unavailable" }, 503);
  }
  if (!result.ok) {
    const status = result.error === "rate_limited" ? 429 : 503;
    return json({ error: result.error }, status);
  }
  return json({
    code: result.code,
    expiresAt: result.expiresAt,
    expiresInSeconds: PAIR_CODE_TTL_MS / 1000,
  });
}

async function handleRedeem(
  request: Request,
  getStore: StoreGetter,
  storeName: string,
): Promise<Response> {
  const body = await readJson(request);
  if (!body || !isValidPairCode(body.code)) {
    return json({ error: "invalid_request" }, 400);
  }
  let result: RedeemResult;
  try {
    result = await getStore(storeName).redeemCode(body.code, clientIp(request));
  } catch {
    return json({ error: "service_unavailable" }, 503);
  }
  if (!result.ok) {
    const status = result.error === "rate_limited" ? 429 : 404;
    return json({ error: result.error }, status);
  }
  return json({ uri: result.uri });
}

/// 处理 `/api` 与 `/api/*`；不属于 API 的路径返回 null 交给静态资源。
export async function routeApi(
  request: Request,
  getStore: StoreGetter,
): Promise<Response | null> {
  const url = new URL(request.url);
  const { pathname } = url;

  if (pathname === "/api/health") {
    if (request.method !== "GET") {
      return json({ error: "method_not_allowed" }, 405);
    }
    return json({ ok: true });
  }
  if (pathname === "/api/pair") {
    if (request.method !== "POST") {
      return json({ error: "method_not_allowed" }, 405);
    }
    return handleCreate(request, getStore, pairingStoreName(url));
  }
  if (pathname === "/api/pair/redeem") {
    if (request.method !== "POST") {
      return json({ error: "method_not_allowed" }, 405);
    }
    return handleRedeem(request, getStore, pairingStoreName(url));
  }
  if (pathname === "/api" || pathname.startsWith("/api/")) {
    return json({ error: "not_found" }, 404);
  }
  return null;
}
