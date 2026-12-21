import { defineConfig } from "vitest/config";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { version as app_version } from "./package.json" with { type: "json" };
import { resolveBrandConfig, toFrontendBrandConfig } from "./scripts/brand-config.mjs";
import quick_actions_fixture from "./tests/fixtures/quick-actions.json" with { type: "json" };

const desktopRoot = resolve(dirname(fileURLToPath(import.meta.url)));
const workspaceRoot = resolve(desktopRoot, "../..");
const defaultBrand = resolveBrandConfig({ desktopRoot, workspaceRoot, spec: "moki" });
const VIRTUAL_BRAND_ASSETS_ID = "virtual:brand-assets";
const RESOLVED_VIRTUAL_BRAND_ASSETS_ID = `\0${VIRTUAL_BRAND_ASSETS_ID}`;

export default defineConfig({
  plugins: [
    {
      name: "vitest-brand-assets",
      resolveId(id) {
        if (id === VIRTUAL_BRAND_ASSETS_ID) return RESOLVED_VIRTUAL_BRAND_ASSETS_ID;
        return null;
      },
      load(id) {
        if (id !== RESOLVED_VIRTUAL_BRAND_ASSETS_ID) return null;
        return [
          `export { default as brandLogoUrl } from ${JSON.stringify(defaultBrand.logoPath)};`,
          "export const brandWordmarkUrl = null;",
          "export const brandWordmarkSvg = null;",
          "export const brandHeroImageUrl = null;",
        ].join("\n");
      },
    },
  ],
  define: {
    __APP_VERSION__: JSON.stringify(app_version),
    __BRAND_CONFIG__: JSON.stringify(toFrontendBrandConfig(defaultBrand)),
    __QUICK_ACTIONS_CONFIG__: JSON.stringify(quick_actions_fixture),
  },
  test: {
    environment: "jsdom",
    include: ["tests/unit/**/*.test.ts", "tests/unit/**/*.test.tsx"],
    setupFiles: ["./tests/support/setup.ts"],
  },
});
