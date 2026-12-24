import { defineConfig } from "cf/config";

export default defineConfig({
  worker: {
    name: "crossh",
    compatibilityDate: "2026-11-27",
    domains: ["crossh.xcrong.me"],
  },
});
