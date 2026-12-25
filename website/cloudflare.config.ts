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
