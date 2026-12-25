import { defineConfig } from "cf/config";

// oxlint-disable-next-line import/no-default-export -- Configuration loaders require a default export.
export default defineConfig({
  worker: {
    assets: { notFoundHandling: "single-page-application" },
    compatibilityDate: "2026-07-30",
    name: "biwa-docs",
    observability: { logs: { enabled: true }, traces: { enabled: true } },
    previewUrls: true,
    // The infra project manages the hostname, so none is declared here. cf
    // enables workers.dev by default when no route or domain is declared.
    workersDev: false,
  },
});
