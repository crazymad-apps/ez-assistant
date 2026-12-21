import { createHash } from "node:crypto";
import { spawn } from "node:child_process";
import { existsSync, readFileSync, statSync } from "node:fs";
import { copyFile, mkdir, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const DEFAULT_DESKTOP_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const DEFAULT_WORKSPACE_ROOT = resolve(DEFAULT_DESKTOP_ROOT, "../..");
const DEFAULT_BRAND_NAME = "moki";

const BRAND_NAME_PATTERN = /^[a-zA-Z0-9][a-zA-Z0-9._-]{0,63}$/;
const ARTIFACT_NAME_PATTERN = /^[a-zA-Z0-9][a-zA-Z0-9._-]{0,120}$/;
const TITLE_FORBIDDEN_PATTERN = /[\x00-\x1f\x7f/\\:*?"<>|]/;

const ICON_EXTENSIONS = new Set([".svg", ".png"]);
const HERO_EXTENSIONS = new Set([".svg", ".png", ".jpg", ".jpeg", ".webp"]);

export const BRAND_ENV_VAR = "EZ_ASSISTANT_BRAND";
export const LEGACY_BRAND_ENV_VAR = "EZ_ASSISTANT_BRAND_CONFIG";

/** 从命令行参数提取 `--brand <名称或路径>` / `--brand=<名称或路径>`，返回剩余参数。 */
export function extractBrandCliArgument(argv) {
  let brandSpec = null;
  const remainingArgs = [];
  for (let index = 0; index < argv.length; index += 1) {
    const token = argv[index];
    if (token === "--brand") {
      const next = argv[index + 1];
      if (!next || next.startsWith("--")) {
        throw new Error("--brand requires a brand name or path to a brand directory / brand.json");
      }
      brandSpec = next;
      index += 1;
      continue;
    }
    if (token.startsWith("--brand=")) {
      const value = token.slice("--brand=".length);
      if (!value) {
        throw new Error("--brand requires a non-empty brand name or path");
      }
      brandSpec = value;
      continue;
    }
    remainingArgs.push(token);
  }
  return { brandSpec, remainingArgs };
}

/**
 * 解析并校验品牌配置。
 *
 * 查找规则：
 * 1. 显式 `spec` > `EZ_ASSISTANT_BRAND` > `EZ_ASSISTANT_BRAND_CONFIG` > 默认 `moki`。
 * 2. 纯品牌名按二级目录查找：优先 `<workspace>/.local/brands/<name>/brand.json`，其次 `apps/desktop/brands/<name>/brand.json`。
 * 3. 包含路径分隔符、以 `.` 开头或以 `.json` 结尾时，按显式目录或文件路径解析。
 */
export function resolveBrandConfig(options = {}) {
  const desktopRoot = resolve(options.desktopRoot ?? DEFAULT_DESKTOP_ROOT);
  const workspaceRoot = resolve(options.workspaceRoot ?? resolve(desktopRoot, "../.."));
  const cwd = resolve(options.cwd ?? process.cwd());
  const env = options.env ?? process.env;
  const rawSpec = (
    options.spec
    ?? env[BRAND_ENV_VAR]
    ?? env[LEGACY_BRAND_ENV_VAR]
    ?? ""
  ).trim();
  const spec = rawSpec || DEFAULT_BRAND_NAME;

  const defaultMokiConfigPath = resolve(desktopRoot, "brands", DEFAULT_BRAND_NAME, "brand.json");
  const configPath = resolveBrandConfigPath({ spec, cwd, desktopRoot, workspaceRoot });
  const brandDir = dirname(configPath);

  let rawText;
  try {
    rawText = readFileSync(configPath, "utf8");
  } catch (error) {
    throw new Error(`Unable to read brand config at ${configPath}: ${error.message}`);
  }

  let parsed;
  try {
    parsed = JSON.parse(rawText);
  } catch (error) {
    throw new Error(`Invalid JSON in brand config ${configPath}: ${error.message}`);
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error(`Brand config ${configPath} must be a JSON object`);
  }

  const preset = parsed.preset === undefined ? "custom" : requireEnum(parsed.preset, ["moki", "custom"], "preset", configPath);
  const title = requireValidTitle(parsed.title, configPath);
  const displayName = optionalNonEmptyString(parsed.displayName, "displayName", configPath) ?? title;
  const aboutDisplayName = optionalNonEmptyString(parsed.aboutDisplayName, "aboutDisplayName", configPath) ?? displayName;
  const artifactName = resolveArtifactName(parsed.artifactName, title, configPath);
  const copyright = optionalNonEmptyString(parsed.copyright, "copyright", configPath)
    ?? `Copyright © 2026 ${title}. 保留所有权利。`;

  const logoPath = requireAssetFile(parsed.logo, "logo", brandDir, configPath, ICON_EXTENSIONS);
  const macosIconPath = optionalAssetFile(parsed.macosIcon, "macosIcon", brandDir, configPath, ICON_EXTENSIONS) ?? logoPath;
  const windowsIconPath = optionalAssetFile(parsed.windowsIcon, "windowsIcon", brandDir, configPath, ICON_EXTENSIONS) ?? logoPath;
  const hasExplicitMacosTrayIcon = parsed.macosTrayIcon !== undefined && parsed.macosTrayIcon !== null;
  const macosTrayIconPath = optionalAssetFile(parsed.macosTrayIcon, "macosTrayIcon", brandDir, configPath, ICON_EXTENSIONS) ?? logoPath;
  const macosTrayTemplate = parsed.macosTrayTemplate === undefined
    ? (preset === "moki" || hasExplicitMacosTrayIcon)
    : requireBoolean(parsed.macosTrayTemplate, "macosTrayTemplate", configPath);
  const wordmarkPath = optionalAssetFile(parsed.wordmark, "wordmark", brandDir, configPath, ICON_EXTENSIONS);
  const heroImagePath = optionalAssetFile(parsed.heroImage, "heroImage", brandDir, configPath, HERO_EXTENSIONS);

  const isDefault = configPath === defaultMokiConfigPath && preset === "moki";
  const fingerprint = computeBrandFingerprint({
    preset,
    title,
    displayName,
    aboutDisplayName,
    artifactName,
    copyright,
    macosTrayTemplate,
    assets: [
      ["logo", logoPath],
      ["macosIcon", macosIconPath],
      ["windowsIcon", windowsIconPath],
      ["macosTrayIcon", macosTrayIconPath],
      ["wordmark", wordmarkPath],
      ["heroImage", heroImagePath],
    ],
  });

  return Object.freeze({
    spec,
    configPath,
    brandDir,
    mode: preset,
    isDefault,
    title,
    displayName,
    aboutDisplayName,
    artifactName,
    copyright,
    logoPath,
    macosIconPath,
    windowsIconPath,
    macosTrayIconPath,
    macosTrayTemplate,
    wordmarkPath,
    heroImagePath,
    fingerprint,
  });
}

/** 返回可注入前端 `__BRAND_CONFIG__` 的只读元数据投影（不包含本机绝对路径）。 */
export function toFrontendBrandConfig(brand) {
  return {
    mode: brand.mode,
    title: brand.title,
    displayName: brand.displayName,
    aboutDisplayName: brand.aboutDisplayName,
    copyright: brand.copyright,
    hasWordmark: brand.wordmarkPath !== null,
    hasHeroImage: brand.heroImagePath !== null,
    fingerprint: brand.fingerprint,
  };
}

/** 结合 `--target` 三元组或宿主平台识别目标桌面 OS。 */
export function resolveTargetOs(targetTriple, hostPlatform = process.platform) {
  if (typeof targetTriple === "string" && targetTriple.trim()) {
    if (targetTriple.includes("apple-darwin")) return "macos";
    if (targetTriple.includes("windows")) return "windows";
    if (targetTriple.includes("linux")) return "linux";
    throw new Error(`Unsupported Tauri target triple for brand packaging: ${targetTriple}`);
  }
  if (hostPlatform === "darwin") return "macos";
  if (hostPlatform === "win32") return "windows";
  return "linux";
}

/**
 * 准备构建期 Tauri 品牌覆盖目录（位于已被 Git 忽略的 `src-tauri/binaries/brand/`）。
 *
 * 每次调用都会先彻底清空旧目录，避免 A 品牌、B 品牌与默认 Moki 连续构建时发生素材串用。
 * 默认 Moki 品牌直接复用仓库已有生成图标与配置，不额外调用 `tauri icon`。
 */
export async function prepareTauriBrandOverlay({
  brand,
  target = null,
  isDev = false,
  desktopRoot = DEFAULT_DESKTOP_ROOT,
  iconRunner = defaultTauriIconRunner,
}) {
  const resolvedDesktopRoot = resolve(desktopRoot);
  const srcTauriRoot = resolve(resolvedDesktopRoot, "src-tauri");
  const brandOutputRoot = resolve(srcTauriRoot, "binaries", "brand");

  // 严格限定清理目标，防止误删其他目录。
  if (dirname(brandOutputRoot) !== resolve(srcTauriRoot, "binaries")) {
    throw new Error("Unexpected brand staging directory");
  }
  await rm(brandOutputRoot, { recursive: true, force: true });

  const productName = isDev ? `${brand.title} Dev` : brand.title;
  const baseEnv = {
    [BRAND_ENV_VAR]: brand.configPath,
    EZ_ASSISTANT_BRAND_TITLE: brand.title,
    EZ_ASSISTANT_BRAND_TRAY_TEMPLATE: brand.macosTrayTemplate ? "true" : "false",
  };

  if (brand.isDefault) {
    return {
      productName,
      overlayConfigPath: null,
      env: {
        ...baseEnv,
        EZ_ASSISTANT_BRAND_TRAY_ICON: "",
      },
    };
  }

  const targetOs = resolveTargetOs(target);
  const platformConfigPath = resolve(srcTauriRoot, `tauri.${targetOs}.conf.json`);
  const platformConfig = JSON.parse(await readFile(platformConfigPath, "utf8"));
  const platformWindows = Array.isArray(platformConfig.app?.windows)
    ? platformConfig.app.windows.map((windowConfig) => ({
      ...windowConfig,
      title: brand.title,
    }))
    : undefined;

  const iconsRoot = join(brandOutputRoot, "icons");
  await mkdir(iconsRoot, { recursive: true });

  const overlay = {
    productName,
    ...(platformWindows ? { app: { windows: platformWindows } } : {}),
    bundle: {},
  };

  let generatedTrayIconPath = "";

  if (targetOs === "macos") {
    const macosIconsDir = join(iconsRoot, "macos");
    await mkdir(macosIconsDir, { recursive: true });

    await generateIconsInto(brand.macosIconPath, ["icon.icns"], macosIconsDir, resolvedDesktopRoot, iconRunner);
    await generateTrayIcon(brand.macosTrayIconPath, join(macosIconsDir, "tray-icon.png"), resolvedDesktopRoot, iconRunner);
    generatedTrayIconPath = join(macosIconsDir, "tray-icon.png");

    const sourceInfoPlist = await readFile(resolve(srcTauriRoot, "Info.plist"), "utf8");
    const renderedInfoPlist = renderMacosInfoPlist(sourceInfoPlist, brand.title);
    await writeFile(join(brandOutputRoot, "Info.plist"), renderedInfoPlist, "utf8");

    overlay.bundle.icon = ["binaries/brand/icons/macos/icon.icns"];
    overlay.bundle.macOS = {
      infoPlist: "binaries/brand/Info.plist",
    };
  } else if (targetOs === "windows") {
    const windowsIconsDir = join(iconsRoot, "windows");
    await mkdir(windowsIconsDir, { recursive: true });
    const requiredFiles = ["icon.ico", "32x32.png", "128x128.png", "128x128@2x.png"];
    await generateIconsInto(brand.windowsIconPath, requiredFiles, windowsIconsDir, resolvedDesktopRoot, iconRunner);
    overlay.bundle.icon = requiredFiles.map((file) => `binaries/brand/icons/windows/${file}`);
  } else {
    const linuxIconsDir = join(iconsRoot, "linux");
    await mkdir(linuxIconsDir, { recursive: true });
    const requiredFiles = ["32x32.png", "64x64.png", "128x128.png", "128x128@2x.png", "icon.png"];
    await generateIconsInto(brand.logoPath, requiredFiles, linuxIconsDir, resolvedDesktopRoot, iconRunner);
    overlay.bundle.icon = requiredFiles.map((file) => `binaries/brand/icons/linux/${file}`);
    overlay.bundle.shortDescription = `${brand.title} Desktop`;
    overlay.bundle.longDescription = `${brand.title} desktop application with bundled local Runtime Host and smart device support.`;
  }

  const overlayConfigPath = join(brandOutputRoot, "tauri.brand.conf.json");
  await writeFile(overlayConfigPath, `${JSON.stringify(overlay, null, 2)}\n`, "utf8");

  return {
    productName,
    overlayConfigPath: "src-tauri/binaries/brand/tauri.brand.conf.json",
    env: {
      ...baseEnv,
      EZ_ASSISTANT_BRAND_TRAY_ICON: generatedTrayIconPath,
    },
  };
}

/** 替换 Info.plist 中的局域网权限应用名说明，保留其余键（如 Bonjour 服务声明）。 */
export function renderMacosInfoPlist(templateXml, title) {
  const escaped = escapeXml(title);
  const pattern = /(<key>NSLocalNetworkUsageDescription<\/key>\s*<string>)[^<]*(<\/string>)/;
  if (!pattern.test(templateXml)) {
    throw new Error("Info.plist template is missing NSLocalNetworkUsageDescription");
  }
  return templateXml.replace(
    pattern,
    `$1${escaped} 需要访问局域网以发现并连接附近的智能终端设备。$2`,
  );
}

function resolveBrandConfigPath({ spec, cwd, desktopRoot, workspaceRoot }) {
  const isExplicitPath = spec.includes("/") || spec.includes("\\") || spec.startsWith(".") || spec.toLowerCase().endsWith(".json");
  if (!isExplicitPath) {
    if (!BRAND_NAME_PATTERN.test(spec) || spec.includes("..")) {
      throw new Error(
        `Invalid brand name "${spec}". Use a subdirectory name (letters, digits, '.', '_', '-') or pass an explicit path.`,
      );
    }
    const localCandidate = resolve(workspaceRoot, ".local", "brands", spec, "brand.json");
    if (existsSync(localCandidate)) {
      return requireRegularFile(localCandidate, `brand "${spec}"`);
    }
    const repoCandidate = resolve(desktopRoot, "brands", spec, "brand.json");
    if (existsSync(repoCandidate)) {
      return requireRegularFile(repoCandidate, `brand "${spec}"`);
    }
    throw new Error(
      `Unknown brand "${spec}". Checked:\n  - ${localCandidate}\n  - ${repoCandidate}\nCreate one of those subdirectories or pass an explicit path to a brand directory / brand.json.`,
    );
  }

  const candidate = resolve(cwd, spec);
  if (!existsSync(candidate)) {
    throw new Error(`Brand path does not exist: ${candidate}`);
  }
  const metadata = statSync(candidate);
  if (metadata.isDirectory()) {
    const inside = join(candidate, "brand.json");
    return requireRegularFile(inside, `brand directory ${candidate}`);
  }
  return requireRegularFile(candidate, "brand config");
}

function requireRegularFile(filePath, label) {
  if (!existsSync(filePath)) {
    throw new Error(`Missing ${label} file: ${filePath}`);
  }
  const metadata = statSync(filePath);
  if (!metadata.isFile()) {
    throw new Error(`Expected regular file for ${label}: ${filePath}`);
  }
  return filePath;
}

function requireEnum(value, allowed, field, configPath) {
  if (typeof value !== "string" || !allowed.includes(value)) {
    throw new Error(`Invalid "${field}" in ${configPath}: expected one of ${allowed.join(", ")}`);
  }
  return value;
}

function requireBoolean(value, field, configPath) {
  if (typeof value !== "boolean") {
    throw new Error(`Invalid "${field}" in ${configPath}: expected boolean`);
  }
  return value;
}

function requireValidTitle(value, configPath) {
  if (typeof value !== "string") {
    throw new Error(`Missing required "title" in ${configPath}`);
  }
  const trimmed = value.trim();
  if (!trimmed || trimmed.length > 80) {
    throw new Error(`Invalid "title" in ${configPath}: must be 1..80 non-whitespace characters`);
  }
  if (TITLE_FORBIDDEN_PATTERN.test(trimmed)) {
    throw new Error(`Invalid "title" in ${configPath}: contains control or forbidden filename characters`);
  }
  return trimmed;
}

function optionalNonEmptyString(value, field, configPath) {
  if (value === undefined || value === null) return null;
  if (typeof value !== "string") {
    throw new Error(`Invalid "${field}" in ${configPath}: expected string`);
  }
  const trimmed = value.trim();
  if (!trimmed) {
    throw new Error(`Invalid "${field}" in ${configPath}: must not be empty`);
  }
  if (/[\x00-\x1f\x7f]/.test(trimmed)) {
    throw new Error(`Invalid "${field}" in ${configPath}: must not contain control characters`);
  }
  return trimmed;
}

function resolveArtifactName(rawValue, title, configPath) {
  if (rawValue !== undefined && rawValue !== null) {
    if (typeof rawValue !== "string" || !ARTIFACT_NAME_PATTERN.test(rawValue.trim())) {
      throw new Error(
        `Invalid "artifactName" in ${configPath}: must match ${ARTIFACT_NAME_PATTERN} (portable ASCII filename prefix)`,
      );
    }
    return rawValue.trim();
  }
  const derived = title.replace(/\s+/g, "-");
  return ARTIFACT_NAME_PATTERN.test(derived) ? derived : "ez-assistant";
}

function requireAssetFile(rawPath, field, brandDir, configPath, allowedExtensions) {
  const resolved = optionalAssetFile(rawPath, field, brandDir, configPath, allowedExtensions);
  if (!resolved) {
    throw new Error(`Missing required "${field}" in ${configPath}`);
  }
  return resolved;
}

function optionalAssetFile(rawPath, field, brandDir, configPath, allowedExtensions) {
  if (rawPath === undefined || rawPath === null) return null;
  if (typeof rawPath !== "string" || !rawPath.trim()) {
    throw new Error(`Invalid "${field}" in ${configPath}: expected non-empty path string`);
  }
  const resolved = resolve(brandDir, rawPath.trim());
  const extension = extname(resolved).toLowerCase();
  if (!allowedExtensions.has(extension)) {
    throw new Error(
      `Unsupported file extension "${extension || "(none)"}" for "${field}" in ${configPath}; expected ${[...allowedExtensions].join(", ")}`,
    );
  }
  if (!existsSync(resolved)) {
    throw new Error(`Brand asset "${field}" does not exist: ${resolved} (from ${configPath})`);
  }
  const metadata = statSync(resolved);
  if (!metadata.isFile() || metadata.size === 0) {
    throw new Error(`Brand asset "${field}" must be a non-empty regular file: ${resolved}`);
  }
  return resolved;
}

function computeBrandFingerprint(payload) {
  const hash = createHash("sha256");
  hash.update(JSON.stringify({
    preset: payload.preset,
    title: payload.title,
    displayName: payload.displayName,
    aboutDisplayName: payload.aboutDisplayName,
    artifactName: payload.artifactName,
    copyright: payload.copyright,
    macosTrayTemplate: payload.macosTrayTemplate,
  }));
  for (const [label, filePath] of payload.assets) {
    hash.update(`\0${label}:`);
    if (filePath) {
      hash.update(readFileSync(filePath));
    } else {
      hash.update("none");
    }
  }
  return hash.digest("hex").slice(0, 16);
}

async function generateIconsInto(sourceIcon, requiredFiles, destinationDir, desktopRoot, iconRunner) {
  const temporary = await mkdtemp(join(tmpdir(), "ez-brand-icons-"));
  try {
    await iconRunner({ sourceIcon, outputDir: temporary, desktopRoot });
    for (const file of requiredFiles) {
      const generated = join(temporary, file);
      const info = await stat(generated).catch(() => null);
      if (!info?.isFile() || info.size === 0) {
        throw new Error(`Tauri icon generation did not produce non-empty ${file} from ${sourceIcon}`);
      }
      await copyFile(generated, join(destinationDir, file));
    }
  } finally {
    await rm(temporary, { recursive: true, force: true });
  }
}

async function generateTrayIcon(sourceIcon, destinationFile, desktopRoot, iconRunner) {
  const temporary = await mkdtemp(join(tmpdir(), "ez-brand-tray-icon-"));
  try {
    await iconRunner({ sourceIcon, outputDir: temporary, desktopRoot });
    // 与 generate-macos-tray-icon.mjs 保持一致：128 px 源图在 18 pt 菜单栏缩放后保持清晰。
    const generated = join(temporary, "128x128.png");
    const info = await stat(generated).catch(() => null);
    if (!info?.isFile() || info.size === 0) {
      throw new Error(`Tauri icon generation did not produce non-empty 128x128.png from ${sourceIcon}`);
    }
    await copyFile(generated, destinationFile);
  } finally {
    await rm(temporary, { recursive: true, force: true });
  }
}

function defaultTauriIconRunner({ sourceIcon, outputDir, desktopRoot }) {
  const tauriScript = resolve(desktopRoot, "node_modules/@tauri-apps/cli/tauri.js");
  return new Promise((resolveRun, rejectRun) => {
    const child = spawn(process.execPath, [tauriScript, "icon", sourceIcon, "--output", outputDir], {
      cwd: desktopRoot,
      stdio: "inherit",
      shell: false,
    });
    child.once("error", rejectRun);
    child.once("exit", (code) => {
      if (code === 0) resolveRun();
      else rejectRun(new Error(`tauri icon exited with ${code ?? "unknown"}`));
    });
  });
}

function escapeXml(value) {
  return value.replace(/[&<>"']/g, (character) => ({
    "&": "&amp;",
    "<": "&lt;",
    ">": "&gt;",
    '"': "&quot;",
    "'": "&apos;",
  })[character]);
}
