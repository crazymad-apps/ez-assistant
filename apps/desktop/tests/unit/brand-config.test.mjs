import assert from "node:assert/strict";
import { cp, mkdir, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import {
  extractBrandCliArgument,
  prepareTauriBrandOverlay,
  renderMacosInfoPlist,
  resolveBrandConfig,
  toFrontendBrandConfig,
} from "../../scripts/brand-config.mjs";

const desktopRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const workspaceRoot = resolve(desktopRoot, "../..");

const SAMPLE_SVG = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" fill="#2563eb"/></svg>';
const SAMPLE_PNG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d]);

test("extractBrandCliArgument extracts --brand forms and preserves remaining args", () => {
  assert.deepEqual(
    extractBrandCliArgument(["build", "--brand", "ez-assistant", "--bundles", "app"]),
    { brandSpec: "ez-assistant", remainingArgs: ["build", "--bundles", "app"] },
  );
  assert.deepEqual(
    extractBrandCliArgument(["--brand=./custom/brand.json", "--arch", "x64"]),
    { brandSpec: "./custom/brand.json", remainingArgs: ["--arch", "x64"] },
  );
  assert.throws(() => extractBrandCliArgument(["build", "--brand"]), /--brand requires/);
  assert.throws(() => extractBrandCliArgument(["build", "--brand", "--bundles"]), /--brand requires/);
  assert.throws(() => extractBrandCliArgument(["--brand="]), /non-empty/);
});

test("resolveBrandConfig resolves default Moki and built-in ez-assistant subdirectories", () => {
  const moki = resolveBrandConfig({ desktopRoot, workspaceRoot, env: {} });
  assert.equal(moki.mode, "moki");
  assert.equal(moki.isDefault, true);
  assert.equal(moki.title, "Moki");
  assert.equal(moki.displayName, "Moki · 莫器");
  assert.equal(moki.aboutDisplayName, "莫器 · Moki");
  assert.equal(moki.artifactName, "Moki");
  assert.equal(moki.macosTrayTemplate, true);

  const ez = resolveBrandConfig({ desktopRoot, workspaceRoot, spec: "ez-assistant", env: {} });
  assert.equal(ez.mode, "custom");
  assert.equal(ez.isDefault, false);
  assert.equal(ez.title, "EZ Assistant");
  assert.equal(ez.artifactName, "EZ-Assistant");
  assert.equal(ez.macosTrayTemplate, true);
  assert.notEqual(ez.fingerprint, moki.fingerprint);

  const frontend = toFrontendBrandConfig(ez);
  assert.equal(frontend.mode, "custom");
  assert.equal(frontend.title, "EZ Assistant");
  assert.equal("logoPath" in frontend, false);
});

test("resolveBrandConfig prioritizes .local/brands/<name> and handles minimal Chinese & path configs", async () => {
  const tempRoot = await mkdtemp(join(tmpdir(), "ez-brand-resolve-"));
  try {
    const fakeDesktop = join(tempRoot, "apps/desktop");
    const repoBrandDir = join(fakeDesktop, "brands/acme");
    const localBrandDir = join(tempRoot, ".local/brands/acme");
    const externalDir = join(tempRoot, "external-zh");
    await mkdir(join(fakeDesktop, "brands/moki"), { recursive: true });
    await mkdir(repoBrandDir, { recursive: true });
    await mkdir(localBrandDir, { recursive: true });
    await mkdir(externalDir, { recursive: true });

    await writeFile(join(repoBrandDir, "logo.svg"), SAMPLE_SVG);
    await writeFile(join(repoBrandDir, "brand.json"), JSON.stringify({ title: "Repo Acme", logo: "./logo.svg" }));

    await writeFile(join(localBrandDir, "logo.png"), SAMPLE_PNG);
    await writeFile(join(localBrandDir, "brand.json"), JSON.stringify({ title: "Local Acme", logo: "./logo.png" }));

    // 私有 .local/brands/<name> 优先于公开 apps/desktop/brands/<name>。
    const localWins = resolveBrandConfig({
      desktopRoot: fakeDesktop,
      workspaceRoot: tempRoot,
      spec: "acme",
      env: {},
    });
    assert.equal(localWins.title, "Local Acme");
    assert.equal(localWins.artifactName, "Local-Acme");
    assert.equal(localWins.macosTrayTemplate, false);
    assert.equal(localWins.macosIconPath, localWins.logoPath);

    // 中文标题未显式提供 artifactName 时回退为可移植 ASCII 前缀。
    await writeFile(join(externalDir, "logo.svg"), SAMPLE_SVG);
    await writeFile(join(externalDir, "brand.json"), JSON.stringify({ title: "星云助手", logo: "./logo.svg" }));
    const zhBrand = resolveBrandConfig({
      desktopRoot: fakeDesktop,
      workspaceRoot: tempRoot,
      cwd: tempRoot,
      spec: "./external-zh",
      env: {},
    });
    assert.equal(zhBrand.title, "星云助手");
    assert.equal(zhBrand.artifactName, "ez-assistant");
    assert.equal(zhBrand.copyright, "Copyright © 2026 星云助手. 保留所有权利。");

    // 显式非法输入必须在耗时构建前拒绝。
    await writeFile(join(externalDir, "bad-title.json"), JSON.stringify({ title: "Bad/Title", logo: "./logo.svg" }));
    assert.throws(() => resolveBrandConfig({ desktopRoot: fakeDesktop, workspaceRoot: tempRoot, spec: join(externalDir, "bad-title.json"), env: {} }), /forbidden/);

    await writeFile(join(externalDir, "bad-ext.bmp"), "bmp");
    await writeFile(join(externalDir, "bad-logo.json"), JSON.stringify({ title: "Ok", logo: "./bad-ext.bmp" }));
    assert.throws(() => resolveBrandConfig({ desktopRoot: fakeDesktop, workspaceRoot: tempRoot, spec: join(externalDir, "bad-logo.json"), env: {} }), /Unsupported file extension/);

    assert.throws(() => resolveBrandConfig({ desktopRoot: fakeDesktop, workspaceRoot: tempRoot, spec: "missing-brand", env: {} }), /Unknown brand/);
  } finally {
    await rm(tempRoot, { recursive: true, force: true });
  }
});

test("prepareTauriBrandOverlay preserves platform window settings, escapes Info.plist, and cleans up on default switch", async () => {
  const tempRoot = await mkdtemp(join(tmpdir(), "ez-brand-overlay-"));
  try {
    const fakeDesktop = join(tempRoot, "apps/desktop");
    const fakeSrcTauri = join(fakeDesktop, "src-tauri");
    await mkdir(fakeSrcTauri, { recursive: true });
    for (const file of [
      "tauri.conf.json",
      "tauri.macos.conf.json",
      "tauri.windows.conf.json",
      "tauri.linux.conf.json",
      "Info.plist",
    ]) {
      await cp(join(desktopRoot, "src-tauri", file), join(fakeSrcTauri, file));
    }

    const brandADir = join(tempRoot, "brand-a");
    await mkdir(brandADir, { recursive: true });
    await writeFile(join(brandADir, "logo.svg"), SAMPLE_SVG);
    await writeFile(join(brandADir, "brand.json"), JSON.stringify({ title: "Acme & Co", logo: "./logo.svg" }));

    const brandA = resolveBrandConfig({ desktopRoot, workspaceRoot, spec: brandADir, env: {} });
    const fakeIconRunner = async ({ outputDir }) => {
      for (const file of ["icon.icns", "icon.ico", "32x32.png", "64x64.png", "128x128.png", "128x128@2x.png", "icon.png"]) {
        await writeFile(join(outputDir, file), `fake-${file}`);
      }
    };

    const macOverlay = await prepareTauriBrandOverlay({
      brand: brandA,
      target: "aarch64-apple-darwin",
      isDev: false,
      desktopRoot: fakeDesktop,
      iconRunner: fakeIconRunner,
    });
    assert.equal(macOverlay.overlayConfigPath, "src-tauri/binaries/brand/tauri.brand.conf.json");
    assert.equal(macOverlay.env.EZ_ASSISTANT_BRAND_TRAY_TEMPLATE, "false");
    const macConfig = JSON.parse(await readFile(join(fakeSrcTauri, "binaries/brand/tauri.brand.conf.json"), "utf8"));
    assert.equal(macConfig.productName, "Acme & Co");
    assert.equal(macConfig.app.windows[0].title, "Acme & Co");
    assert.equal(macConfig.app.windows[0].titleBarStyle, "Overlay");
    assert.equal(macConfig.app.windows[0].hiddenTitle, true);
    assert.equal(macConfig.bundle.macOS.infoPlist, "binaries/brand/Info.plist");

    const plist = await readFile(join(fakeSrcTauri, "binaries/brand/Info.plist"), "utf8");
    assert.match(plist, /Acme &amp; Co 需要访问局域网/);
    assert.match(plist, /_ez-assistant\._tcp/);

    // Windows 覆盖保留无边框窗口配置并使用 Windows 图标集合。
    await prepareTauriBrandOverlay({
      brand: brandA,
      target: "x86_64-pc-windows-msvc",
      isDev: true,
      desktopRoot: fakeDesktop,
      iconRunner: fakeIconRunner,
    });
    const winConfig = JSON.parse(await readFile(join(fakeSrcTauri, "binaries/brand/tauri.brand.conf.json"), "utf8"));
    assert.equal(winConfig.productName, "Acme & Co Dev");
    assert.equal(winConfig.app.windows[0].decorations, false);
    assert.deepEqual(winConfig.bundle.icon, [
      "binaries/brand/icons/windows/icon.ico",
      "binaries/brand/icons/windows/32x32.png",
      "binaries/brand/icons/windows/128x128.png",
      "binaries/brand/icons/windows/128x128@2x.png",
    ]);

    // Linux 覆盖同步 shortDescription / longDescription。
    await prepareTauriBrandOverlay({
      brand: brandA,
      target: "x86_64-unknown-linux-gnu",
      desktopRoot: fakeDesktop,
      iconRunner: fakeIconRunner,
    });
    const linuxConfig = JSON.parse(await readFile(join(fakeSrcTauri, "binaries/brand/tauri.brand.conf.json"), "utf8"));
    assert.equal(linuxConfig.bundle.shortDescription, "Acme & Co Desktop");
    assert.equal(linuxConfig.app.windows[0].title, "Acme & Co");

    // 切回默认 Moki 时彻底清除 binaries/brand 目录，防止残留污染。
    const moki = resolveBrandConfig({ desktopRoot, workspaceRoot, env: {} });
    const defaultOverlay = await prepareTauriBrandOverlay({
      brand: moki,
      target: "aarch64-apple-darwin",
      desktopRoot: fakeDesktop,
      iconRunner: fakeIconRunner,
    });
    assert.equal(defaultOverlay.overlayConfigPath, null);
    assert.equal(defaultOverlay.env.EZ_ASSISTANT_BRAND_TRAY_ICON, "");
    assert.equal(await stat(join(fakeSrcTauri, "binaries/brand")).then(() => true, () => false), false);
  } finally {
    await rm(tempRoot, { recursive: true, force: true });
  }
});

test("renderMacosInfoPlist rejects templates missing NSLocalNetworkUsageDescription", () => {
  assert.throws(() => renderMacosInfoPlist("<plist><dict></dict></plist>", "Acme"), /NSLocalNetworkUsageDescription/);
});
