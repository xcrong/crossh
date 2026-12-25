# crossh 官网（website/，Solid + Vite + Cloudflare Worker）

静态页面由 Worker Static Assets 托管，`worker/index.ts` 处理 `/api/*` 动态路径；纯静态资源请求不经过 Worker。
中英双语（按 `navigator.language` 自动判断，可手动切换并记住到 `localStorage`）。
风格与应用内 `crates/crossh-ui/src/palette.rs` 对齐：canvas `#23272e`、accent `#7de0bd`。

不用 GitHub Action。构建、预览和部署走 Cloudflare Workers Builds 与 `cf` CLI。

## 本地开发

```bash
cd website
npm ci
npm run dev
# open http://localhost:5173（cf dev，含 Worker /api/* 路由）

npm run build
npm run preview
# open http://localhost:8000（需要先 build）
```

## 动态接口

`website/cloudflare.config.ts` 通过 `assets.runWorkerFirst: ["/api", "/api/*"]` 把 `/api/*` 交给 Worker，其余请求由静态资源直接返回。
当前接口：

- `GET /api/health`：健康检查。
- `POST /api/pair`：提交 `{"uri":"crossh-remote://...","deviceId":"<16-64位稳定设备ID>"}`，返回 4 位配对码（约 180 秒有效）；按 deviceId 累计使用次数（`usage` 表）。
- `POST /api/pair/redeem`：提交 `{"code":"1234"}`，一次性兑换并立即作废；不存在、已兑换或已过期统一返回 404。

### 配对码服务信任边界与运行细节

- Worker 会暂存**包含 256-bit 令牌的完整配对串**，以便凭 4 位配对码兑换。配对码有效期内（最长 180 秒）任何持有该码的人都能兑换到完整配对串并取得目标设备命令执行权限；过期后由 Durable Object `alarm()` 自动删除，兑换成功时立即删除，不长期保留令牌。设置页、CLI 与 `README.md` 均明确提示；不想上传令牌时可改用配对串直连导入。
- `PairingStore` 是 SQLite-backed Durable Object（生产域名 `crossh.xcrong.me` 使用固定名 `global`，预览/其他 hostname 使用 `preview:<hostname>` 独立 DO 实例/storage，避免预览写入生产数据）：
  - 唯一性生成：4 位数字码最多重试 50 次；创建与统计写入同一事务，失败回滚不留孤儿码。
  - 过期与一次性兑换：`DELETE ... WHERE code = ? AND expires_at > ? RETURNING uri` 原子完成；`alarm()` 在最早到期时间清理过期行与限流记录。
  - 限流：按来源创建 5 次/分钟、全局创建 30 次/分钟、活跃码上限 64；按来源兑换 10 次/分钟、来源失败 5 次/分钟；全局失败熔断为 60 次/分钟且至少 12 个独立来源才触发，避免少量 IP 占满失败计数锁死所有合法兑换。IPv6 来源按 `/64` 聚合，避免单前缀内轮换地址绕过限流。计数持久化在 DO SQLite 的 `rate_limits` 表，驱逐不重置。
  - 输入限制：请求体最多 1 KiB（流式读取计数，不信任 `Content-Length`）；配对 URI、4 位码与设备 ID 在 Worker 侧校验。
- daemon 首次生成并持久化本机匿名 `device_id`（配置根下 `device_id`，0600；并发首次启动以原子硬链接抢占，损坏文件记录警告后重建），每次发布配对码上报同一 ID，仅用于服务端使用量统计，不参与鉴权。
- 配对服务只应返回 `Cache-Control: no-store` 与 `X-Content-Type-Options: nosniff`，错误/日志不得包含配对串或令牌。

后续 KV / Durable Object 绑定加到 `worker.env` 与 `worker.exports`，由 `cf` 生成类型。

## 测试

```bash
cd website
npm test
# node --test worker/*.test.ts：校验规则、API 路由/错误映射、流式请求体上限、限流键与熔断判定
```

## 部署与构建

`website/cloudflare.config.ts` 是唯一配置来源，`npm run deploy`（`cf deploy`）会构建并上传 Worker 与静态资源，同时维护 `crossh.xcrong.me` 的 Custom Domain：

```ts
import { bindings, defineConfig, exports } from "cf/config";
import * as entrypoint from "./worker/index.ts" with { type: "cf-worker" };

export default defineConfig({
  worker: {
    name: "crossh",
    compatibilityDate: "2026-11-27",
    entrypoint,
    assets: {
      runWorkerFirst: ["/api", "/api/*"],
    },
    domains: ["crossh.xcrong.me"],
    previewUrls: true,
    exports: {
      PairingStore: exports.durableObject({ storage: "sqlite" }),
    },
    env: {
      ASSETS: bindings.assets(),
    },
  },
});
```

GitHub 自动构建走 Cloudflare Workers Builds（不是 GitHub Actions）：

- Worker：`crossh`
- 仓库：`xcrong/crossh`，Production branch：`main`，Root directory：`website`
- Build command：`npm run build`
- Deploy command：`npx cf deploy --prebuilt`
- Preview build command：`npm run build`
- Preview command：`npx cf previews deploy --prebuilt`
- Build token：`crossh build token`

推送到 `main` 自动部署生产；其他分支生成 Worker Preview。原 Pages 项目 `crossh` 已移除自定义域名并停用自动部署，只保留作回滚，确认不再需要后可在 Dashboard 删除。

`xcrong.me` 在同一账号下，Custom Domain 的 DNS 记录由 Cloudflare 自动维护，橙云保持开启。
