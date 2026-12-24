# crossh 官网（website/，Solid + Vite）

纯静态输出，中英双语（按 `navigator.language` 自动判断，可手动切换并记住到 `localStorage`）。
风格与应用内 `crates/crossh-ui/src/palette.rs` 对齐：canvas `#23272e`、accent `#7de0bd`。

不用 GitHub Action。出包和预览全部走 Cloudflare Pages 自己的构建。

## 本地预览

```bash
cd website
npm ci
npm run dev
# open http://localhost:5173

npm run build
npm run preview
# open http://localhost:8000（dist/ 产物）
```

## Pages 构建（GitHub 连仓库后自动构建）

Dashboard → Workers & Pages → `crossh` → Settings → Builds & deployments → Connect to Git：

- 仓库：`xcrong/crossh`
- Production branch：`main`
- Root directory：`website`
- Build command：`npm ci && npm run build`
- Output directory：`dist`
- Env：`NODE_VERSION=22`（本地是 Node 26，Pages 用 22 最稳）

推到 `main` 且改了 `website/**` 就会自动构建；牌子是 Pages 自己的 build，不是 Actions。

`website/cloudflare.config.ts` 和 `npm run deploy` 只给手动兜底用（`vite build && cf deploy ./dist`），平时不用管：

```ts
import { defineConfig } from "cf/config";

export default defineConfig({
  worker: {
    name: "crossh",
    compatibilityDate: "2026-11-27",
    domains: ["crossh.xcrong.me"],
  },
});
```

## 绑定 crossh.xcrong.me

Workers & Pages → `crossh` → Custom domains → Set up a custom domain → 输入 `crossh.xcrong.me`，
`xcrong.me` 就在同账号下会自动加 CNAME，橙云保持开启，等证书 Active 后访问验证。
