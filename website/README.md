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
目前只有 `GET /api/health`。设备配对码等后续接口挂在 `/api/*` 下；需要 KV、Durable Object 等绑定时加到 `worker.env`，由 `cf` 生成类型。

## 部署与构建

`website/cloudflare.config.ts` 是唯一配置来源，`npm run deploy`（`cf deploy`）会构建并上传 Worker 与静态资源，同时维护 `crossh.xcrong.me` 的 Custom Domain：

```ts
import { bindings, defineConfig } from "cf/config";

export default defineConfig({
  worker: {
    name: "crossh",
    compatibilityDate: "2026-11-27",
    entrypoint: "worker/index.ts",
    assets: {
      runWorkerFirst: ["/api", "/api/*"],
    },
    domains: ["crossh.xcrong.me"],
    previewUrls: true,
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
