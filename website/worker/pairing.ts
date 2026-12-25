import { DurableObject } from "cloudflare:workers";
import { PAIR_CODE_TTL_MS } from "./validation.ts";
import {
  MAX_ACTIVE_CODES,
  MAX_CODE_ATTEMPTS,
  MAX_CREATES_GLOBAL,
  MAX_CREATES_PER_IP,
  MAX_FAILED_REDEEMS_GLOBAL,
  MAX_FAILED_REDEEMS_PER_IP,
  MAX_REDEEMS_PER_IP,
  RATE_WINDOW_MS,
  globalFailedLockout,
  rateLimitKey,
} from "./limits.ts";

export { PAIR_CODE_TTL_MS };

export type CreateResult =
  | { ok: true; code: string; expiresAt: number }
  | { ok: false; error: "rate_limited" | "service_unavailable" };

export type RedeemResult =
  | { ok: true; uri: string }
  | { ok: false; error: "not_found" | "rate_limited" };

function randomCode(): string {
  const value = new Uint32Array(1);
  crypto.getRandomValues(value);
  return String(value[0] % 10_000).padStart(4, "0");
}

function isUniqueViolation(error: unknown): boolean {
  const message = error instanceof Error ? error.message : String(error);
  return /unique|primary key|constraint/i.test(message);
}

/// 单个全局 DO 保管所有 4 位配对码：唯一性、过期和一次性兑换都在同一对象内完成。
export class PairingStore extends DurableObject<Env> {
  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    ctx.storage.sql.exec(`
      CREATE TABLE IF NOT EXISTS codes (
        code TEXT PRIMARY KEY,
        uri TEXT NOT NULL,
        expires_at INTEGER NOT NULL
      )
    `);
    ctx.storage.sql.exec(`
      CREATE TABLE IF NOT EXISTS usage (
        device_id TEXT PRIMARY KEY,
        create_count INTEGER NOT NULL,
        last_created_at INTEGER NOT NULL
      )
    `);
    ctx.storage.sql.exec(`
      CREATE TABLE IF NOT EXISTS rate_limits (
        bucket TEXT NOT NULL,
        key TEXT NOT NULL,
        created_at INTEGER NOT NULL
      )
    `);
    ctx.storage.sql.exec(
      "CREATE INDEX IF NOT EXISTS idx_rate_limits_lookup ON rate_limits (bucket, key, created_at)",
    );
  }

  private recordCreate(deviceId: string, now: number): void {
    const rows = this.ctx.storage.sql
      .exec<{ create_count: number }>(
        "SELECT create_count FROM usage WHERE device_id = ?",
        deviceId,
      )
      .toArray();
    if (rows.length === 0) {
      this.ctx.storage.sql.exec(
        "INSERT INTO usage (device_id, create_count, last_created_at) VALUES (?, 1, ?)",
        deviceId,
        now,
      );
    } else {
      this.ctx.storage.sql.exec(
        "UPDATE usage SET create_count = create_count + 1, last_created_at = ? WHERE device_id = ?",
        now,
        deviceId,
      );
    }
  }

  private pruneRateLimits(now: number): void {
    this.ctx.storage.sql.exec(
      "DELETE FROM rate_limits WHERE created_at <= ?",
      now - RATE_WINDOW_MS,
    );
  }

  private countRate(bucket: string, key: string, now: number): number {
    const rows = this.ctx.storage.sql
      .exec<{ count: number }>(
        "SELECT COUNT(*) AS count FROM rate_limits WHERE bucket = ? AND key = ? AND created_at > ?",
        bucket,
        key,
        now - RATE_WINDOW_MS,
      )
      .toArray();
    return Number(rows[0]?.count ?? 0);
  }

  private countDistinctRate(bucket: string, now: number): number {
    const rows = this.ctx.storage.sql
      .exec<{ count: number }>(
        "SELECT COUNT(DISTINCT key) AS count FROM rate_limits WHERE bucket = ? AND created_at > ?",
        bucket,
        now - RATE_WINDOW_MS,
      )
      .toArray();
    return Number(rows[0]?.count ?? 0);
  }

  private recordRate(bucket: string, key: string, now: number): void {
    this.ctx.storage.sql.exec(
      "INSERT INTO rate_limits (bucket, key, created_at) VALUES (?, ?, ?)",
      bucket,
      key,
      now,
    );
  }

  private consumeRate(
    bucket: string,
    key: string,
    now: number,
    max: number,
  ): boolean {
    this.pruneRateLimits(now);
    if (this.countRate(bucket, key, now) >= max) {
      return false;
    }
    this.recordRate(bucket, key, now);
    return true;
  }

  private async scheduleAlarm(): Promise<void> {
    const rows = this.ctx.storage.sql
      .exec<{ next: number | null }>(
        "SELECT MIN(expires_at) AS next FROM codes",
      )
      .toArray();
    const next = rows[0]?.next;
    if (typeof next === "number" && next > 0) {
      await this.ctx.storage.setAlarm(next);
    } else {
      await this.ctx.storage.deleteAlarm();
    }
  }

  async alarm(): Promise<void> {
    const now = Date.now();
    this.ctx.storage.sql.exec("DELETE FROM codes WHERE expires_at <= ?", now);
    this.pruneRateLimits(now);
    await this.scheduleAlarm();
  }

  async createCode(
    uri: string,
    ip: string,
    deviceId: string,
  ): Promise<CreateResult> {
    const now = Date.now();
    const source = rateLimitKey(ip);
    if (!this.consumeRate("create_ip", source, now, MAX_CREATES_PER_IP)) {
      return { ok: false, error: "rate_limited" };
    }
    if (!this.consumeRate("create_global", "all", now, MAX_CREATES_GLOBAL)) {
      return { ok: false, error: "rate_limited" };
    }
    this.ctx.storage.sql.exec("DELETE FROM codes WHERE expires_at <= ?", now);
    const active = Number(
      this.ctx.storage.sql
        .exec<{ count: number }>("SELECT COUNT(*) AS count FROM codes")
        .toArray()[0]?.count ?? 0,
    );
    if (active >= MAX_ACTIVE_CODES) {
      return { ok: false, error: "service_unavailable" };
    }

    const expiresAt = now + PAIR_CODE_TTL_MS;
    for (let i = 0; i < MAX_CODE_ATTEMPTS; i += 1) {
      const code = randomCode();
      try {
        // 插入与统计在同一事务内：任一步失败都会整体回滚，不会留下
        // 未返回给调用方却仍可兑换的孤儿码。
        this.ctx.storage.transactionSync(() => {
          this.ctx.storage.sql.exec(
            "INSERT INTO codes (code, uri, expires_at) VALUES (?, ?, ?)",
            code,
            uri,
            expiresAt,
          );
          this.recordCreate(deviceId, now);
        });
      } catch (error) {
        if (isUniqueViolation(error)) {
          continue;
        }
        throw error;
      }
      await this.scheduleAlarm();
      return { ok: true, code, expiresAt };
    }
    return { ok: false, error: "service_unavailable" };
  }

  async redeemCode(code: string, ip: string): Promise<RedeemResult> {
    const now = Date.now();
    const source = rateLimitKey(ip);
    if (!this.consumeRate("redeem_ip", source, now, MAX_REDEEMS_PER_IP)) {
      return { ok: false, error: "rate_limited" };
    }
    this.pruneRateLimits(now);
    const failedTotal = this.countRate("fail_global", "all", now);
    const failedSources = this.countDistinctRate("fail_ip", now);
    if (
      this.countRate("fail_ip", source, now) >= MAX_FAILED_REDEEMS_PER_IP ||
      globalFailedLockout(failedTotal, failedSources)
    ) {
      return { ok: false, error: "rate_limited" };
    }

    this.ctx.storage.sql.exec("DELETE FROM codes WHERE expires_at <= ?", now);
    const rows = this.ctx.storage.sql
      .exec<{ uri: string }>(
        "DELETE FROM codes WHERE code = ? AND expires_at > ? RETURNING uri",
        code,
        now,
      )
      .toArray();
    if (rows.length === 0) {
      this.recordRate("fail_ip", source, now);
      this.recordRate("fail_global", "all", now);
      return { ok: false, error: "not_found" };
    }
    await this.scheduleAlarm();
    return { ok: true, uri: rows[0].uri };
  }
}
