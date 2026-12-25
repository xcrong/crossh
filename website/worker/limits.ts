export const RATE_WINDOW_MS = 60_000;
export const MAX_CREATES_PER_IP = 5;
export const MAX_CREATES_GLOBAL = 30;
export const MAX_ACTIVE_CODES = 64;
export const MAX_REDEEMS_PER_IP = 10;
export const MAX_FAILED_REDEEMS_PER_IP = 5;
// 全局失败熔断阈值：只有足够多的独立来源同时失败才触发，避免少数 IP 占满计数
// 让所有合法兑换都返回 429；同时把全局猜测速率压回 60 次/分钟。4 位码 + 3 分钟
// TTL 的固有风险仍需要配合活跃码上限与一次性兑换控制。
export const MAX_FAILED_REDEEMS_GLOBAL = 60;
export const MIN_FAILED_SOURCE_KEYS = 12;
export const MAX_CODE_ATTEMPTS = 50;

function expandIpv6(raw: string): string[] | null {
  const withoutZone = raw.split("%")[0];
  const halves = withoutZone.split("::");
  if (halves.length > 2) {
    return null;
  }
  const parse = (value: string) =>
    value.length === 0 ? [] : value.split(":");
  const head = parse(halves[0]);
  const tail = halves.length === 2 ? parse(halves[1]) : [];
  const fill = 8 - head.length - tail.length;
  if (fill < 0 || (halves.length === 2 && fill < 1)) {
    return null;
  }
  const parts = [...head, ...Array<string>(fill).fill("0"), ...tail];
  if (parts.length !== 8) {
    return null;
  }
  const normalized: string[] = [];
  for (const part of parts) {
    if (!/^[0-9a-fA-F]{1,4}$/.test(part)) {
      return null;
    }
    normalized.push(parseInt(part, 16).toString(16));
  }
  return normalized;
}

/// 限流键：IPv6 聚合成 /64，IPv4 映射地址归并到 IPv4，避免在单个前缀内
/// 轮换地址无限创建新桶；非法格式原样返回由调用方处理。
export function rateLimitKey(ip: string): string {
  const raw = ip.trim();
  if (!raw.includes(":")) {
    return raw;
  }
  const mapped = /^::ffff:(\d{1,3}(?:\.\d{1,3}){3})$/i.exec(raw);
  if (mapped) {
    return mapped[1];
  }
  const expanded = expandIpv6(raw);
  if (!expanded) {
    return raw;
  }
  return `${expanded.slice(0, 4).join(":")}::/64`;
}

export function globalFailedLockout(
  failedTotal: number,
  distinctSources: number,
): boolean {
  return (
    failedTotal >= MAX_FAILED_REDEEMS_GLOBAL &&
    distinctSources >= MIN_FAILED_SOURCE_KEYS
  );
}
