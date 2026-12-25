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
