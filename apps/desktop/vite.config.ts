import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { readFileSync } from "node:fs";
import { dirname, extname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { version as app_version } from "./package.json" with { type: "json" };
import { resolveBrandConfig, toFrontendBrandConfig } from "./scripts/brand-config.mjs";
import { readQuickActionsConfig } from "./scripts/quick-actions-config.mjs";

const host = process.env.TAURI_DEV_HOST;
const desktopRoot = resolve(dirname(fileURLToPath(import.meta.url)));
const workspaceRoot = resolve(desktopRoot, "../..");
const VIRTUAL_BRAND_ASSETS_ID = "virtual:brand-assets";
const RESOLVED_VIRTUAL_BRAND_ASSETS_ID = `\0${VIRTUAL_BRAND_ASSETS_ID}`;

function mimeForExtension(extension: string): string {
  switch (extension.toLowerCase()) {
    case ".svg":
      return "image/svg+xml";
    case ".png":
      return "image/png";
    default:
      return "application/octet-stream";
  }
}

function escapeHtml(value: string): string {
  return value
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

export default defineConfig(({ command }) => {
  const brand = resolveBrandConfig({ desktopRoot, workspaceRoot });
  const frontendBrand = toFrontendBrandConfig(brand);
  const faviconExt = extname(brand.logoPath).toLowerCase();
  const faviconFileName = `assets/brand-favicon-${brand.fingerprint}${faviconExt}`;
  const faviconMime = mimeForExtension(faviconExt);
  const allowedFsDirs = [
    desktopRoot,
    workspaceRoot,
    brand.brandDir,
    dirname(brand.logoPath),
    ...(brand.wordmarkPath ? [dirname(brand.wordmarkPath)] : []),
    ...(brand.heroImagePath ? [dirname(brand.heroImagePath)] : []),
  ];

  return {
    plugins: [
      react(),
      {
        name: "brand-assets",
        resolveId(id) {
          if (id === VIRTUAL_BRAND_ASSETS_ID) {
            return RESOLVED_VIRTUAL_BRAND_ASSETS_ID;
          }
          return null;
        },
        load(id) {
          if (id !== RESOLVED_VIRTUAL_BRAND_ASSETS_ID) return null;
          const wordmarkIsSvg = Boolean(brand.wordmarkPath?.toLowerCase().endsWith(".svg"));
          const lines = [
            `export { default as brandLogoUrl } from ${JSON.stringify(brand.logoPath)};`,
            brand.wordmarkPath
              ? `export { default as brandWordmarkUrl } from ${JSON.stringify(brand.wordmarkPath)};`
              : "export const brandWordmarkUrl = null;",
            wordmarkIsSvg
              ? `export { default as brandWordmarkSvg } from ${JSON.stringify(`${brand.wordmarkPath}?raw`)};`
              : "export const brandWordmarkSvg = null;",
            brand.heroImagePath
              ? `export { default as brandHeroImageUrl } from ${JSON.stringify(brand.heroImagePath)};`
              : "export const brandHeroImageUrl = null;",
          ];
          return lines.join("\n");
        },
        configureServer(server) {
          server.middlewares.use((request, response, next) => {
            if (request.url === `/${faviconFileName}`) {
              response.setHeader("Content-Type", faviconMime);
              response.end(readFileSync(brand.logoPath));
              return;
            }
            next();
          });
        },
        transformIndexHtml(html) {
          const titleReplaced = html.replace(
            /<title>[^<]*<\/title>/,
            `<title>${escapeHtml(brand.title)}</title>`,
          );
          return {
            html: titleReplaced,
            tags: [
              {
                tag: "link",
                attrs: {
                  rel: "icon",
                  type: faviconMime,
                  href: `/${faviconFileName}`,
                },
                injectTo: "head",
              },
            ],
          };
        },
      },
      {
        name: "host-web-version",
        generateBundle() {
          this.emitFile({
            type: "asset",
            fileName: faviconFileName,
            source: readFileSync(brand.logoPath),
          });
          this.emitFile({
            type: "asset",
            fileName: "host-web-manifest.json",
            source: JSON.stringify({
              version: app_version,
              brand: {
                mode: brand.mode,
                title: brand.title,
                fingerprint: brand.fingerprint,
              },
            }),
          });
          const notices = readFileSync(new URL("./licenses/entry-visual.txt", import.meta.url), "utf8")
            .replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");
          // 许可证随带内容哈希的发布 assets 内嵌，不扩大 Host 的静态目录白名单。
          this.emitFile({ type: "asset", name: "entry-visual-notices.html", source: `<!doctype html><html lang="en"><meta charset="utf-8"><title>Entry visual notices</title><pre>${notices}</pre></html>` });
        },
      },
    ],
    build: { license: { fileName: "assets/third-party-licenses.md" } },
    define: {
      __APP_VERSION__: JSON.stringify(app_version),
      __BRAND_CONFIG__: JSON.stringify(frontendBrand),
      __QUICK_ACTIONS_CONFIG__: JSON.stringify(readQuickActionsConfig(
        command === "serve" || process.env.EZ_ASSISTANT_BUNDLE_QUICK_ACTIONS === "1"
          || process.env.EZ_ASSISTANT_DEFAULT_HOST_MODE === "enterprise",
      )),
    },
    clearScreen: false,
    server: {
      port: 1420,
      strictPort: true,
      host: host || false,
      fs: {
        allow: [...new Set(allowedFsDirs)],
      },
      hmr: host
        ? {
            protocol: "ws",
            host,
            port: 1421,
          }
        : undefined,
      watch: {
        ignored: ["**/src-tauri/**"],
      },
    },
  };
});
