#!/usr/bin/env node
/**
 * Moki 企业插件中心独立 CLI 工具（零第三方依赖，可单文件复制到任意插件仓库使用）
 *
 * 要求：Node.js >= 20（推荐使用 Node 22+）
 *
 * 用法：
 *   node moki-plugin.mjs validate <archive.zip|.tar.gz|.tgz> [--json]
 *   node moki-plugin.mjs publish  <archive.zip|.tar.gz|.tgz> --center <url> --scope <system|organization> [--publish] [--skip-validate] [--json]
 *   node moki-plugin.mjs status   --center <url> --scope <system|organization> --name <name> --version <x.y.z> [--json]
 *
 * 环境变量：
 *   MOKI_PLUGIN_TOKEN   受限发布凭据（mpt_...）；推荐通过环境变量传入，避免进入命令行历史。
 *   MOKI_CENTER_URL     默认企业中心地址（未传 --center 时生效）。
 */

import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { open, stat } from 'node:fs/promises';
import { resolve } from 'node:path';
import { createGunzip, inflateRawSync } from 'node:zlib';

const ICON_MAX_BYTES = 256 * 1024;
const MANIFEST_MAX_BYTES = 1024 * 1024;
const UI_HTML_MAX_BYTES = 2 * 1024 * 1024;
const ARCHIVE_MAX_BYTES = 2 * 1024 * 1024 * 1024;

const ALLOWED_ROOT_DIRS = new Set(['skills', 'mcp', 'runtimes', 'resources', 'licenses']);
const PLUGIN_CATEGORIES = new Set([
  'productivity',
  'development',
  'data',
  'design',
  'marketing',
  'operations',
  'communication',
  'other',
]);
const PLUGIN_NAME_RE = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;
const SERVER_NAME_RE = /^[a-z][a-z0-9._-]{0,63}$/;
const STABLE_VERSION_RE = /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/;
const PNG_MAGIC = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

const FORBIDDEN_SVG_DECLARATION = /<!\s*(?:doctype|entity|element|attlist)\b/i;
const FORBIDDEN_SVG_ELEMENT =
  /<\s*(?:[a-z0-9_-]+:)?(?:script|foreignobject|iframe|object|embed|applet|base|meta|link|audio|video|canvas|form|input|button|textarea|select|animate|animatetransform|animatemotion|set)\b/i;
const FORBIDDEN_EVENT_ATTR = /(?:^|[\s/])on[a-z0-9_-]*\s*=/i;
const FORBIDDEN_PROTOCOL = /\b(?:javascript|vbscript|data)\s*:/i;
const FORBIDDEN_CSS_IMPORT = /@import\b|expression\s*\(/i;
const REFERENCE_ATTR = /(?:^|[\s/])(?:[a-z0-9_-]+:)?(?:href|src)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))/gi;
const CSS_URL_CALL = /url\s*\(\s*(?:"([^"]*)"|'([^']*)'|([^)]*))\s*\)/gi;

class ValidationError extends Error {
  constructor(code, diagnostics) {
    super(diagnostics[0]?.message ?? '插件包校验失败。');
    this.code = code;
    this.diagnostics = diagnostics;
  }
}

function usage() {
  return `Moki Plugin CLI（零依赖独立版）— 插件包本地校验与企业中心发布工具

用法：
  moki-plugin validate <archive.zip|.tar.gz|.tgz> [--json]
  moki-plugin publish  <archive.zip|.tar.gz|.tgz> --center <url> --scope <system|organization> [选项]
  moki-plugin status   --center <url> --scope <system|organization> --name <name> --version <x.y.z> [选项]

选项：
  --center <url>                企业中心地址（也可用环境变量 MOKI_CENTER_URL）
  --scope <system|organization> 目标作用域：system（平台共享库）或 organization（组织插件）
  --token <mpt_...>             发布凭据（推荐通过环境变量 MOKI_PLUGIN_TOKEN 传入）
  --publish                     上传并校验通过后立即发布（默认进入 draft 草稿态）
  --skip-validate               上传前跳过本地预检，直接交由中心校验
  --name <plugin-name>          插件标识（status 命令必填）
  --version <x.y.z>             插件版本号（status 命令必填）
  --json                        以结构化 JSON 输出结果
  -h, --help                    显示此帮助信息
`;
}

function parseArgs(argv) {
  const positionals = [];
  const flags = {};
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '-h' || arg === '--help') {
      flags.help = true;
    } else if (arg === '--json' || arg === '--publish' || arg === '--skip-validate') {
      flags[arg.slice(2)] = true;
    } else if (arg.startsWith('--')) {
      const eq = arg.indexOf('=');
      if (eq > 0) {
        flags[arg.slice(2, eq)] = arg.slice(eq + 1);
      } else {
        const next = argv[i + 1];
        if (next === undefined || next.startsWith('--')) {
          throw new Error(`参数 ${arg} 缺少取值。`);
        }
        flags[arg.slice(2)] = next;
        i += 1;
      }
    } else {
      positionals.push(arg);
    }
  }
  return { command: positionals[0] ?? null, positionals: positionals.slice(1), flags };
}

function detectFormat(filePath) {
  const lower = filePath.toLowerCase();
  if (lower.endsWith('.zip')) return 'zip';
  if (lower.endsWith('.tar.gz') || lower.endsWith('.tgz')) return 'tar_gzip';
  throw new Error('不支持的插件包扩展名：仅支持 .zip、.tar.gz 或 .tgz。');
}

async function sha256File(filePath) {
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(filePath)) {
    hash.update(chunk);
  }
  return hash.digest('hex');
}

function formatDiagnostics(diagnostics) {
  if (!Array.isArray(diagnostics) || diagnostics.length === 0) return '';
  return diagnostics
    .map((item, idx) => {
      const loc = item.path ? ` (${item.path})` : '';
      const code = item.code ? `[${item.code}] ` : '';
      const hint = item.hint ? `\n     建议：${item.hint}` : '';
      return `  ${idx + 1}. ${code}${item.message ?? '校验失败'}${loc}${hint}`;
    })
    .join('\n');
}

function normalizeCenterOrigin(raw) {
  const input = (raw ?? process.env.MOKI_CENTER_URL ?? '').trim();
  if (!input) throw new Error('缺少 --center 参数（或环境变量 MOKI_CENTER_URL）。');
  let parsed;
  try {
    parsed = new URL(input);
  } catch {
    throw new Error(`无效的企业中心地址：${input}`);
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    throw new Error('企业中心地址必须使用 http:// 或 https://。');
  }
  return parsed.origin + parsed.pathname.replace(/\/+$/, '');
}

function parseScope(raw) {
  if (raw === 'system' || raw === 'organization') return raw;
  throw new Error('缺少或无效的 --scope 参数：仅允许 system 或 organization。');
}

function resolveToken(raw) {
  const token = (raw ?? process.env.MOKI_PLUGIN_TOKEN ?? '').trim();
  if (!token) throw new Error('缺少发布凭据：请通过 --token 或环境变量 MOKI_PLUGIN_TOKEN 提供。');
  return token;
}

// ==================== 图标安全校验（与 Enterprise Center / Runtime Host 同构） ====================

function iconExtension(path) {
  const lower = path.toLowerCase();
  if (lower.endsWith('.png')) return 'png';
  if (lower.endsWith('.webp')) return 'webp';
  if (lower.endsWith('.svg')) return 'svg';
  return null;
}

function decodeXmlEntities(input) {
  return input.replace(
    /&(?:#x([0-9a-fA-F]+)|#([0-9]+)|(amp|lt|gt|quot|apos|colon|tab|newline));/gi,
    (match, hex, dec, named) => {
      if (hex !== undefined) {
        const code = Number.parseInt(hex, 16);
        return Number.isFinite(code) && code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : match;
      }
      if (dec !== undefined) {
        const code = Number.parseInt(dec, 10);
        return Number.isFinite(code) && code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : match;
      }
      switch (named?.toLowerCase()) {
        case 'amp':
          return '&';
        case 'lt':
          return '<';
        case 'gt':
          return '>';
        case 'quot':
          return '"';
        case 'apos':
          return "'";
        case 'colon':
          return ':';
        case 'tab':
          return '\t';
        case 'newline':
          return '\n';
        default:
          return match;
      }
    },
  );
}

function isSafeSvgFragmentRef(raw) {
  const decoded = decodeXmlEntities(raw).trim();
  const compact = Array.from(decoded)
    .filter(ch => (ch.codePointAt(0) ?? 0) > 0x20)
    .join('');
  return compact.startsWith('#') && compact.length > 1 && !compact.includes(':');
}

function validateSvgText(bytes) {
  let text;
  try {
    text = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  } catch {
    return { ok: false, code: 'ICON_FORMAT_INVALID', message: 'SVG 图标不是有效的 UTF-8 文本。' };
  }
  const stripped = text.replace(/^\uFEFF/, '').trim();
  if (stripped.includes('\0') || FORBIDDEN_SVG_DECLARATION.test(stripped)) {
    return { ok: false, code: 'ICON_SVG_UNSAFE', message: 'SVG 图标禁止包含 DOCTYPE 或实体声明。' };
  }
  const withoutHeader = stripped
    .replace(/^(?:<\?xml[\s\S]*?\?>|<!--[\s\S]*?-->|\s)+/i, '')
    .trim();
  if (!/^<\s*(?:[a-z0-9_-]+:)?svg\b/i.test(withoutHeader)) {
    return { ok: false, code: 'ICON_FORMAT_INVALID', message: 'SVG 图标根元素必须为 <svg>。' };
  }
  const decoded = decodeXmlEntities(stripped);
  for (const sample of [stripped, decoded]) {
    if (FORBIDDEN_SVG_ELEMENT.test(sample)) {
      return { ok: false, code: 'ICON_SVG_UNSAFE', message: 'SVG 图标包含脚本、外嵌对象或动画等禁止元素。' };
    }
    if (FORBIDDEN_EVENT_ATTR.test(sample)) {
      return { ok: false, code: 'ICON_SVG_UNSAFE', message: 'SVG 图标禁止包含 on* 事件属性。' };
    }
    if (FORBIDDEN_PROTOCOL.test(sample)) {
      return { ok: false, code: 'ICON_SVG_UNSAFE', message: 'SVG 图标禁止包含 javascript:/vbscript:/data: 协议。' };
    }
    if (FORBIDDEN_CSS_IMPORT.test(sample)) {
      return { ok: false, code: 'ICON_SVG_UNSAFE', message: 'SVG 图标禁止包含 @import 或 expression()。' };
    }
    for (const match of sample.matchAll(REFERENCE_ATTR)) {
      const target = match[1] ?? match[2] ?? match[3] ?? '';
      if (!isSafeSvgFragmentRef(target)) {
        return { ok: false, code: 'ICON_SVG_UNSAFE', message: 'SVG 图标仅允许页内 #id 引用，禁止外部链接。' };
      }
    }
    for (const match of sample.matchAll(CSS_URL_CALL)) {
      const target = match[1] ?? match[2] ?? match[3] ?? '';
      if (!isSafeSvgFragmentRef(target)) {
        return { ok: false, code: 'ICON_SVG_UNSAFE', message: 'SVG 样式 url() 仅允许页内 #id 引用。' };
      }
    }
  }
  return { ok: true };
}

function validateIcon(path, bytes) {
  const ext = iconExtension(path);
  if (!ext) return { ok: false, code: 'ICON_FORMAT_INVALID', message: '图标仅支持 .png、.webp 或 .svg 格式。' };
  if (bytes.length === 0) return { ok: false, code: 'ICON_FORMAT_INVALID', message: '图标文件不能为空。' };
  if (bytes.length > ICON_MAX_BYTES) {
    return { ok: false, code: 'ICON_TOO_LARGE', message: '图标文件大小不能超过 256 KiB。' };
  }
  let mime;
  if (ext === 'png') {
    if (bytes.length < 8 || !bytes.subarray(0, 8).equals(PNG_MAGIC)) {
      return { ok: false, code: 'ICON_FORMAT_INVALID', message: 'PNG 图标文件头魔数无效。' };
    }
    mime = 'image/png';
  } else if (ext === 'webp') {
    if (
      bytes.length < 12 ||
      bytes.subarray(0, 4).toString('ascii') !== 'RIFF' ||
      bytes.subarray(8, 12).toString('ascii') !== 'WEBP'
    ) {
      return { ok: false, code: 'ICON_FORMAT_INVALID', message: 'WebP 图标文件头魔数无效。' };
    }
    mime = 'image/webp';
  } else {
    const svgCheck = validateSvgText(bytes);
    if (!svgCheck.ok) return svgCheck;
    mime = 'image/svg+xml';
  }
  return {
    ok: true,
    icon: {
      path,
      ext,
      mime,
      sha256: createHash('sha256').update(bytes).digest('hex'),
      size: bytes.length,
    },
  };
}

// ==================== 清单 v1/v2/v3 校验 ====================

function hasControl(value, allowNewline = false) {
  for (const ch of value) {
    const code = ch.codePointAt(0);
    if (code === 0x7f) return true;
    if (code < 0x20 && !(allowNewline && (code === 0x09 || code === 0x0a || code === 0x0d))) return true;
  }
  return false;
}

function checkText(diagnostics, value, maxLen, allowEmpty, allowNewline, path) {
  if (typeof value !== 'string') {
    diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path, message: '必须为字符串。' });
    return '';
  }
  if (!allowEmpty && !value.trim()) {
    diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path, message: '不能为空。' });
    return '';
  }
  if ([...value].length > maxLen) {
    diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path, message: `长度不能超过 ${maxLen} 字符。` });
    return '';
  }
  if (hasControl(value, allowNewline)) {
    diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path, message: '包含不允许的控制字符。' });
    return '';
  }
  return value;
}

function checkResourcePath(diagnostics, value, path) {
  const str = checkText(diagnostics, value, 1024, false, false, path);
  if (!str) return undefined;
  const parts = str.split('/');
  if (
    !str.startsWith('resources/') ||
    str.includes('\\') ||
    parts.some(p => !p || p === '.' || p === '..')
  ) {
    diagnostics.push({
      code: 'MANIFEST_FIELD_INVALID',
      path,
      message: '资源路径必须位于 resources/ 下且不含路径穿越。',
    });
    return undefined;
  }
  return str;
}

function validateManifestJson(buffer) {
  const diagnostics = [];
  if (buffer.length > MANIFEST_MAX_BYTES) {
    throw new ValidationError('MANIFEST_TOO_LARGE', [
      { code: 'MANIFEST_TOO_LARGE', path: 'plugin.json', message: 'plugin.json 不能超过 1 MiB。' },
    ]);
  }
  let raw;
  try {
    raw = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(buffer));
  } catch {
    throw new ValidationError('MANIFEST_JSON_INVALID', [
      { code: 'MANIFEST_JSON_INVALID', path: 'plugin.json', message: 'plugin.json 不是有效的 UTF-8 JSON 对象。' },
    ]);
  }
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new ValidationError('MANIFEST_FIELD_INVALID', [
      { code: 'MANIFEST_FIELD_INVALID', path: 'plugin.json', message: 'plugin.json 根节点必须为 JSON 对象。' },
    ]);
  }

  const fv = raw.format_version;
  if (fv !== 1 && fv !== 2 && fv !== 3) {
    diagnostics.push({
      code: 'MANIFEST_FORMAT_UNSUPPORTED',
      path: 'plugin.json#/format_version',
      message: 'format_version 仅支持 1、2 或 3。',
    });
    throw new ValidationError('PACKAGE_INVALID', diagnostics);
  }

  const required = [
    'format_version',
    'name',
    'display_name',
    'description',
    'version',
    'platforms',
    'min_host_version',
    'skills',
    'mcp',
    'configuration',
    'external_software',
  ];
  const optional =
    fv === 1
      ? []
      : fv === 2
        ? ['ui']
        : ['ui', 'icon', 'category', 'tags', 'release_notes', 'author', 'homepage'];

  for (const key of required) {
    if (!(key in raw)) {
      diagnostics.push({
        code: 'MANIFEST_FIELD_MISSING',
        path: `plugin.json#/${key}`,
        message: `缺少必填字段 ${key}。`,
      });
    }
  }
  for (const key of Object.keys(raw)) {
    if (!required.includes(key) && !optional.includes(key)) {
      diagnostics.push({
        code: 'MANIFEST_FIELD_UNKNOWN',
        path: `plugin.json#/${key}`,
        message: `存在未声明或当前 format_version=${fv} 不支持的字段 ${key}。`,
      });
    }
  }
  if (fv === 2 && raw.ui === undefined) {
    diagnostics.push({
      code: 'MANIFEST_FIELD_MISSING',
      path: 'plugin.json#/ui',
      message: 'format_version=2 必须声明 ui 字段。',
    });
  }

  const name = checkText(diagnostics, raw.name, 64, false, false, 'plugin.json#/name');
  if (name && !PLUGIN_NAME_RE.test(name)) {
    diagnostics.push({
      code: 'MANIFEST_FIELD_INVALID',
      path: 'plugin.json#/name',
      message: '插件编码仅允许小写字母、数字和单连字符。',
    });
  }
  const display_name = checkText(diagnostics, raw.display_name, 128, false, false, 'plugin.json#/display_name');
  const description = checkText(diagnostics, raw.description, 4096, true, true, 'plugin.json#/description');

  const version = checkText(diagnostics, raw.version, 64, false, false, 'plugin.json#/version');
  if (version && !STABLE_VERSION_RE.test(version)) {
    diagnostics.push({
      code: 'MANIFEST_FIELD_INVALID',
      path: 'plugin.json#/version',
      message: 'version 必须为三段稳定版本号（x.y.z）。',
    });
  }
  const min_host_version = checkText(diagnostics, raw.min_host_version, 64, false, false, 'plugin.json#/min_host_version');
  if (min_host_version && !STABLE_VERSION_RE.test(min_host_version)) {
    diagnostics.push({
      code: 'MANIFEST_FIELD_INVALID',
      path: 'plugin.json#/min_host_version',
      message: 'min_host_version 必须为三段稳定版本号（x.y.z）。',
    });
  } else if (min_host_version) {
    const [major, minor] = min_host_version.split('.').map(Number);
    if (fv === 2 && major === 0 && minor < 33) {
      diagnostics.push({
        code: 'MANIFEST_MIN_HOST_TOO_LOW',
        path: 'plugin.json#/min_host_version',
        message: 'format_version=2 要求 min_host_version >= 0.33.0。',
      });
    }
    if (fv === 3 && major === 0 && minor < 38) {
      diagnostics.push({
        code: 'MANIFEST_MIN_HOST_TOO_LOW',
        path: 'plugin.json#/min_host_version',
        message: 'format_version=3 要求 min_host_version >= 0.38.0。',
      });
    }
  }

  const platforms = [];
  if (!Array.isArray(raw.platforms) || raw.platforms.length === 0 || raw.platforms.length > 6) {
    diagnostics.push({
      code: 'MANIFEST_FIELD_INVALID',
      path: 'plugin.json#/platforms',
      message: 'platforms 必须为 1 到 6 项的非空数组。',
    });
  } else {
    const seen = new Set();
    raw.platforms.forEach((item, idx) => {
      const pPath = `plugin.json#/platforms/${idx}`;
      if (
        !item ||
        typeof item !== 'object' ||
        !['macos', 'windows', 'linux'].includes(item.os) ||
        !['x64', 'arm64'].includes(item.arch)
      ) {
        diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path: pPath, message: '不支持的 os/arch 组合。' });
      } else {
        const key = `${item.os}-${item.arch}`;
        if (seen.has(key)) {
          diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path: pPath, message: '存在重复平台声明。' });
        } else {
          seen.add(key);
          platforms.push({ os: item.os, arch: item.arch });
        }
      }
    });
  }

  const skills = Array.isArray(raw.skills) ? raw.skills : null;
  if (!skills || skills.length > 256 || skills.some(s => typeof s !== 'string' || !PLUGIN_NAME_RE.test(s) || Buffer.byteLength(s) > 64)) {
    diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path: 'plugin.json#/skills', message: 'skills 必须为合法技能编码数组。' });
  }
  const mcp = Array.isArray(raw.mcp) ? raw.mcp : null;
  if (!mcp || mcp.length > 256 || mcp.some(s => typeof s !== 'string' || !SERVER_NAME_RE.test(s))) {
    diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path: 'plugin.json#/mcp', message: 'mcp 必须为合法服务名数组。' });
  }
  if (!Array.isArray(raw.configuration) || raw.configuration.length > 128) {
    diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path: 'plugin.json#/configuration', message: 'configuration 必须为数组。' });
  }
  if (!Array.isArray(raw.external_software) || raw.external_software.length > 128) {
    diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path: 'plugin.json#/external_software', message: 'external_software 必须为数组。' });
  }

  let ui;
  if (raw.ui !== undefined) {
    if (!raw.ui || typeof raw.ui !== 'object' || !Array.isArray(raw.ui.entries) || raw.ui.entries.length === 0) {
      diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path: 'plugin.json#/ui/entries', message: 'ui.entries 必须为非空数组。' });
    } else {
      ui = { entries: [] };
      const seenUiIds = new Set();
      raw.ui.entries.forEach((entry, idx) => {
        const ePath = `plugin.json#/ui/entries/${idx}`;
        if (!entry || typeof entry !== 'object') {
          diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path: ePath, message: 'UI 入口必须为对象。' });
          return;
        }
        const id = checkText(diagnostics, entry.id, 64, false, false, `${ePath}/id`);
        if (id) {
          if (seenUiIds.has(id)) {
            diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path: `${ePath}/id`, message: `UI 入口 id「${id}」重复。` });
          } else {
            seenUiIds.add(id);
          }
        }
        const title = checkText(diagnostics, entry.title, 128, false, false, `${ePath}/title`);
        const kind = entry.kind === 'app' || entry.kind === 'card' ? entry.kind : null;
        if (!kind) {
          diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path: `${ePath}/kind`, message: 'kind 仅支持 app 或 card。' });
        }
        const icon = entry.icon !== undefined ? checkResourcePath(diagnostics, entry.icon, `${ePath}/icon`) : undefined;
        let resource;
        if (entry.resource?.type === 'package') {
          const rPath = checkResourcePath(diagnostics, entry.resource.path, `${ePath}/resource/path`);
          resource = { type: 'package', path: rPath };
        } else if (entry.resource?.type === 'mcp') {
          if (typeof entry.resource.server !== 'string' || !mcp?.includes(entry.resource.server)) {
            diagnostics.push({
              code: 'MANIFEST_FIELD_INVALID',
              path: `${ePath}/resource/server`,
              message: `UI 引用的 MCP 服务「${String(entry.resource.server ?? '')}」未在顶层 mcp 中声明。`,
            });
          }
          resource = { type: 'mcp', server: entry.resource.server, uri: entry.resource.uri };
        } else {
          diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path: `${ePath}/resource`, message: 'resource.type 仅支持 package 或 mcp。' });
        }
        ui.entries.push({ id, title, kind, icon, resource });
      });
    }
  }

  if ((!skills || skills.length === 0) && (!mcp || mcp.length === 0) && !ui) {
    diagnostics.push({
      code: 'MANIFEST_EMPTY_CAPABILITIES',
      path: 'plugin.json',
      message: 'skills、mcp 与 ui 至少需要声明一项能力。',
    });
  }

  let icon;
  if (raw.icon !== undefined) {
    icon = checkResourcePath(diagnostics, raw.icon, 'plugin.json#/icon');
    if (icon && !iconExtension(icon)) {
      diagnostics.push({
        code: 'ICON_FORMAT_INVALID',
        path: 'plugin.json#/icon',
        message: '顶层 icon 仅支持 .png、.webp 或 .svg 格式。',
      });
    }
  }

  let category;
  if (raw.category !== undefined) {
    if (typeof raw.category !== 'string' || !PLUGIN_CATEGORIES.has(raw.category)) {
      diagnostics.push({
        code: 'MANIFEST_FIELD_INVALID',
        path: 'plugin.json#/category',
        message: `category 必须为枚举值之一：${[...PLUGIN_CATEGORIES].join(' / ')}。`,
      });
    } else {
      category = raw.category;
    }
  }

  let tags;
  if (raw.tags !== undefined) {
    if (!Array.isArray(raw.tags) || raw.tags.length > 6) {
      diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path: 'plugin.json#/tags', message: 'tags 最多包含 6 个标签。' });
    } else {
      tags = [];
      const seen = new Set();
      raw.tags.forEach((item, idx) => {
        const tPath = `plugin.json#/tags/${idx}`;
        const tag = checkText(diagnostics, item, 32, false, false, tPath);
        if (!tag) return;
        if (tag !== tag.trim()) {
          diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path: tPath, message: '标签首尾不能含空白字符。' });
          return;
        }
        const key = tag.toLowerCase();
        if (seen.has(key)) {
          diagnostics.push({ code: 'MANIFEST_FIELD_INVALID', path: tPath, message: `标签「${tag}」重复。` });
          return;
        }
        seen.add(key);
        tags.push(tag);
      });
    }
  }

  const release_notes =
    raw.release_notes !== undefined
      ? checkText(diagnostics, raw.release_notes, 4096, true, true, 'plugin.json#/release_notes')
      : undefined;
  const author =
    raw.author !== undefined
      ? checkText(diagnostics, raw.author, 128, false, false, 'plugin.json#/author')
      : undefined;
  let homepage;
  if (raw.homepage !== undefined) {
    const urlStr = checkText(diagnostics, raw.homepage, 2048, false, false, 'plugin.json#/homepage');
    if (urlStr) {
      try {
        const parsed = new URL(urlStr);
        if (!['http:', 'https:'].includes(parsed.protocol) || parsed.username || parsed.password) {
          diagnostics.push({
            code: 'MANIFEST_FIELD_INVALID',
            path: 'plugin.json#/homepage',
            message: 'homepage 仅允许无凭据的 http/https 链接。',
          });
        } else {
          homepage = urlStr;
        }
      } catch {
        diagnostics.push({
          code: 'MANIFEST_FIELD_INVALID',
          path: 'plugin.json#/homepage',
          message: 'homepage 不是合法 URL。',
        });
      }
    }
  }

  if (diagnostics.length > 0) {
    throw new ValidationError('PACKAGE_INVALID', diagnostics);
  }
  return {
    format_version: fv,
    name,
    display_name,
    description,
    version,
    platforms,
    min_host_version,
    skills: skills ?? [],
    mcp: mcp ?? [],
    ui,
    icon,
    category,
    tags,
    release_notes,
    author,
    homepage,
  };
}

// ==================== 独立归档扫描（支持 ZIP 与 TAR.GZ / TGZ，零第三方依赖） ====================

function cleanEntryPath(rawPath, isDir, diagnostics) {
  let path = rawPath;
  if (isDir && path.endsWith('/')) path = path.slice(0, -1);
  if (
    !path ||
    Buffer.byteLength(path) > 1024 ||
    path !== path.normalize('NFC') ||
    path.startsWith('/') ||
    path.startsWith('//') ||
    /^[A-Za-z]:/.test(path) ||
    path.includes('\\') ||
    path.includes('\0') ||
    path.includes('\ufffd') ||
    path.split('/').some(part => !part || part === '.' || part === '..')
  ) {
    diagnostics.push({
      code: 'ARCHIVE_ENTRY_PATH_INVALID',
      path: rawPath.slice(0, 200),
      message: '归档包含非法路径、绝对路径或路径穿越。',
    });
    return null;
  }
  const top = path.split('/')[0];
  if (path !== 'plugin.json' && !ALLOWED_ROOT_DIRS.has(top)) {
    diagnostics.push({
      code: 'ARCHIVE_ENTRY_PATH_INVALID',
      path,
      message: `顶层仅允许 plugin.json 及 skills/mcp/runtimes/resources/licenses，检测到「${top}」。`,
    });
    return null;
  }
  return path;
}

function shouldCacheBuffer(path, size) {
  if (path === 'plugin.json' && size <= MANIFEST_MAX_BYTES) return true;
  if (/^skills\/[^/]+\/SKILL\.md$/.test(path) && size <= MANIFEST_MAX_BYTES) return true;
  if (/^mcp\/[^/]+\/server(?:\.(?:macos|windows|linux)-(?:x64|arm64))?\.json$/.test(path) && size <= MANIFEST_MAX_BYTES) {
    return true;
  }
  if (path.startsWith('resources/') && iconExtension(path) && size > 0 && size <= ICON_MAX_BYTES) return true;
  if (path.startsWith('resources/') && path.toLowerCase().endsWith('.html') && size <= UI_HTML_MAX_BYTES) return true;
  return false;
}

function validateSkillDocument(skillName, data, path, diagnostics) {
  let text;
  try {
    text = new TextDecoder('utf-8', { fatal: true }).decode(data);
  } catch {
    diagnostics.push({ code: 'SKILL_FILE_INVALID', path, message: 'SKILL.md 不是有效的 UTF-8 文本。' });
    return;
  }
  const normalized = text.replace(/^\uFEFF/, '').replace(/\r\n/g, '\n');
  const match = /^---\n([\s\S]*?)\n---(?:\n|$)/.exec(normalized);
  if (!match) {
    diagnostics.push({ code: 'SKILL_FILE_INVALID', path, message: 'SKILL.md 缺少 YAML frontmatter（--- ... ---）。' });
    return;
  }
  const fm = match[1];
  const nameMatch = /^name\s*:\s*(.+)$/m.exec(fm);
  const parsedName = nameMatch ? nameMatch[1].trim().replace(/^['"]|['"]$/g, '') : '';
  if (parsedName !== skillName) {
    diagnostics.push({
      code: 'SKILL_FILE_INVALID',
      path,
      message: `SKILL.md 的 frontmatter name（${parsedName || '空'}）必须与目录名「${skillName}」一致。`,
    });
  }
  const descInline = /^description\s*:\s*(.*)$/m.exec(fm);
  let hasDescription = false;
  if (descInline) {
    const rest = descInline[1].trim();
    if (rest && !/^[>|][+-]?$/.test(rest)) {
      hasDescription = rest.replace(/^['"]|['"]$/g, '').trim().length > 0;
    } else {
      // 兼容 YAML 多行 block scalar（description: > / | 或换行缩进正文）
      const afterKey = fm.slice(descInline.index + descInline[0].length);
      const indented = /^\n((?:[ \t]+.*\n?)+)/.exec(afterKey);
      hasDescription = Boolean(indented && indented[1].trim().length > 0);
    }
  }
  if (!hasDescription) {
    diagnostics.push({ code: 'SKILL_FILE_INVALID', path, message: 'SKILL.md 的 frontmatter 缺少非空 description。' });
  }
}

function validateMcpDocument(serverName, data, path, entries, diagnostics) {
  let parsed;
  try {
    parsed = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(data));
  } catch {
    diagnostics.push({ code: 'MCP_CONFIG_INVALID', path, message: 'MCP 服务配置不是合法的 UTF-8 JSON。' });
    return;
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    diagnostics.push({ code: 'MCP_CONFIG_INVALID', path, message: 'MCP 服务配置根节点必须为 JSON 对象。' });
    return;
  }
  const rootKeys = Object.keys(parsed);
  if (rootKeys.length !== 1 || rootKeys[0] !== 'mcpServers' || !parsed.mcpServers || typeof parsed.mcpServers !== 'object' || Array.isArray(parsed.mcpServers)) {
    diagnostics.push({
      code: 'MCP_CONFIG_INVALID',
      path,
      message: 'MCP 服务配置必须仅包含顶层 mcpServers 对象。',
    });
    return;
  }
  const serverKeys = Object.keys(parsed.mcpServers);
  if (serverKeys.length !== 1 || !(serverName in parsed.mcpServers)) {
    diagnostics.push({
      code: 'MCP_CONFIG_INVALID',
      path: `${path}#/mcpServers`,
      message: `mcpServers 必须仅包含声明的唯一键「${serverName}」。`,
    });
    return;
  }
  const server = parsed.mcpServers[serverName];
  if (!server || typeof server !== 'object' || Array.isArray(server)) {
    diagnostics.push({ code: 'MCP_CONFIG_INVALID', path: `${path}#/mcpServers/${serverName}`, message: 'MCP 服务定义必须为对象。' });
    return;
  }
  const hasCommand = typeof server.command === 'string' && server.command.trim().length > 0;
  const hasUrl = typeof server.url === 'string' && server.url.trim().length > 0;
  if (hasCommand === hasUrl) {
    diagnostics.push({
      code: 'MCP_CONFIG_INVALID',
      path: `${path}#/mcpServers/${serverName}`,
      message: 'MCP 服务必须且只能声明 command（stdio）或 url（streamable_http）之一。',
    });
    return;
  }
  if (hasCommand && server.command.startsWith('${plugin_root}/')) {
    const target = server.command.slice('${plugin_root}/'.length);
    const targetEntry = entries.get(target);
    if (!targetEntry || targetEntry.isDir) {
      diagnostics.push({
        code: 'MCP_BINARY_MISSING',
        path: target,
        message: `MCP command 引用的包内可执行文件不存在：${target}。`,
      });
    }
  }
}

async function scanZipStandalone(filePath) {
  const fh = await open(filePath, 'r');
  try {
    const info = await fh.stat();
    if (info.size < 22) {
      throw new ValidationError('ARCHIVE_CORRUPT', [{ code: 'ARCHIVE_CORRUPT', message: 'ZIP 归档不完整。' }]);
    }
    const head = Buffer.alloc(4);
    await fh.read(head, 0, 4, 0);
    if (!head.equals(Buffer.from([0x50, 0x4b, 0x03, 0x04]))) {
      throw new ValidationError('ARCHIVE_MAGIC_INVALID', [
        { code: 'ARCHIVE_MAGIC_INVALID', message: '归档文件头与 ZIP 格式不匹配。' },
      ]);
    }
    const tailLen = Math.min(info.size, 65557);
    const tail = Buffer.alloc(tailLen);
    await fh.read(tail, 0, tailLen, info.size - tailLen);
    let eocdOffset = -1;
    for (let i = tailLen - 22; i >= 0; i -= 1) {
      if (tail.readUInt32LE(i) === 0x06054b50) {
        const zipCommentLen = tail.readUInt16LE(i + 20);
        if (i + 22 + zipCommentLen === tailLen) {
          eocdOffset = i;
          break;
        }
      }
    }
    if (eocdOffset < 0) {
      throw new ValidationError('ARCHIVE_CORRUPT', [{ code: 'ARCHIVE_CORRUPT', message: '未找到 ZIP 中央目录结束记录。' }]);
    }
    const totalEntries = tail.readUInt16LE(eocdOffset + 10);
    const cdSize = tail.readUInt32LE(eocdOffset + 12);
    const cdOffset = tail.readUInt32LE(eocdOffset + 16);
    if (cdOffset + cdSize > info.size) {
      throw new ValidationError('ARCHIVE_CORRUPT', [{ code: 'ARCHIVE_CORRUPT', message: 'ZIP 中央目录越界。' }]);
    }
    const cd = Buffer.alloc(cdSize);
    await fh.read(cd, 0, cdSize, cdOffset);

    const diagnostics = [];
    const entries = new Map();
    let cursor = 0;
    for (let idx = 0; idx < totalEntries && cursor + 46 <= cd.length; idx += 1) {
      if (cd.readUInt32LE(cursor) !== 0x02014b50) {
        throw new ValidationError('ARCHIVE_CORRUPT', [{ code: 'ARCHIVE_CORRUPT', message: 'ZIP 中央目录签名损坏。' }]);
      }
      const method = cd.readUInt16LE(cursor + 10);
      const compSize = cd.readUInt32LE(cursor + 20);
      const uncompSize = cd.readUInt32LE(cursor + 24);
      const nameLen = cd.readUInt16LE(cursor + 28);
      const extraLen = cd.readUInt16LE(cursor + 30);
      const commentLen = cd.readUInt16LE(cursor + 32);
      const extAttr = cd.readUInt32LE(cursor + 38);
      const localOffset = cd.readUInt32LE(cursor + 42);
      const rawName = cd.subarray(cursor + 46, cursor + 46 + nameLen).toString('utf8');
      cursor += 46 + nameLen + extraLen + commentLen;

      const unixMode = (extAttr >>> 16) & 0o170000;
      if (unixMode === 0o120000) {
        diagnostics.push({ code: 'ARCHIVE_SYMLINK_FORBIDDEN', path: rawName, message: '归档禁止包含符号链接。' });
        continue;
      }
      const isDir = rawName.endsWith('/') || unixMode === 0o040000;
      const clean = cleanEntryPath(rawName, isDir, diagnostics);
      if (!clean) continue;
      if (entries.has(clean)) {
        diagnostics.push({ code: 'ARCHIVE_DUPLICATE_ENTRY', path: clean, message: '归档包含重复路径。' });
        continue;
      }
      let data = null;
      if (!isDir && shouldCacheBuffer(clean, uncompSize)) {
        const lfh = Buffer.alloc(30);
        await fh.read(lfh, 0, 30, localOffset);
        if (lfh.readUInt32LE(0) !== 0x04034b50) {
          throw new ValidationError('ARCHIVE_CORRUPT', [{ code: 'ARCHIVE_CORRUPT', path: clean, message: 'ZIP 本地文件头损坏。' }]);
        }
        const lNameLen = lfh.readUInt16LE(26);
        const lExtraLen = lfh.readUInt16LE(28);
        const dataOffset = localOffset + 30 + lNameLen + lExtraLen;
        if (compSize > UI_HTML_MAX_BYTES * 2 || dataOffset + compSize > info.size) {
          throw new ValidationError('ARCHIVE_CORRUPT', [
            { code: 'ARCHIVE_CORRUPT', path: clean, message: 'ZIP 条目压缩长度异常或越界。' },
          ]);
        }
        const compBuf = Buffer.alloc(compSize);
        await fh.read(compBuf, 0, compSize, dataOffset);
        if (method === 0) data = compBuf;
        else if (method === 8) data = inflateRawSync(compBuf);
        else {
          diagnostics.push({ code: 'ARCHIVE_CORRUPT', path: clean, message: `不支持的 ZIP 压缩方式 (${method})。` });
        }
        if (data && data.length !== uncompSize) {
          diagnostics.push({ code: 'ARCHIVE_CORRUPT', path: clean, message: 'ZIP 条目解压长度与中央目录声明不一致。' });
        }
      }
      entries.set(clean, { isDir, size: uncompSize, data });
    }
    return { entries, diagnostics };
  } finally {
    await fh.close();
  }
}

async function scanTarGzStandalone(filePath) {
  const fh = await open(filePath, 'r');
  try {
    const head = Buffer.alloc(2);
    await fh.read(head, 0, 2, 0);
    if (head[0] !== 0x1f || head[1] !== 0x8b) {
      throw new ValidationError('ARCHIVE_MAGIC_INVALID', [
        { code: 'ARCHIVE_MAGIC_INVALID', message: '归档文件头与 GZIP 格式不匹配。' },
      ]);
    }
  } finally {
    await fh.close();
  }

  const diagnostics = [];
  const entries = new Map();
  let buf = Buffer.alloc(0);
  let state = 'header';
  let current = null;
  let paxPath = null;
  let gnuLongName = null;

  const gunzip = createGunzip();
  const stream = createReadStream(filePath).pipe(gunzip);

  const readOctal = (slice) => {
    const str = slice.toString('ascii').replace(/\0.*$/, '').trim();
    return str ? Number.parseInt(str, 8) : 0;
  };

  for await (const chunk of stream) {
    buf = buf.length === 0 ? chunk : Buffer.concat([buf, chunk]);
    while (true) {
      if (state === 'header') {
        if (buf.length < 512) break;
        const header = buf.subarray(0, 512);
        buf = buf.subarray(512);
        if (header.every(b => b === 0)) continue;

        const namePart = header.subarray(0, 100).toString('utf8').replace(/\0.*$/, '');
        const prefixPart = header.subarray(345, 500).toString('utf8').replace(/\0.*$/, '');
        const typeFlag = String.fromCharCode(header[156] || 0x30);
        const size = readOctal(header.subarray(124, 136));
        const paddedSize = Math.ceil(size / 512) * 512;

        if (typeFlag === 'x' || typeFlag === 'g' || typeFlag === 'L') {
          current = { special: typeFlag, size, paddedSize, remaining: paddedSize, chunks: [] };
          state = 'data';
          continue;
        }
        const rawName = paxPath ?? gnuLongName ?? (prefixPart ? `${prefixPart}/${namePart}` : namePart);
        paxPath = null;
        gnuLongName = null;

        if (typeFlag === '1' || typeFlag === '2') {
          diagnostics.push({ code: 'ARCHIVE_SYMLINK_FORBIDDEN', path: rawName, message: '归档禁止包含符号链接或硬链接。' });
          current = { special: 'skip', size, paddedSize, remaining: paddedSize, chunks: [] };
          state = paddedSize > 0 ? 'data' : 'header';
          continue;
        }
        const isDir = typeFlag === '5' || rawName.endsWith('/');
        const clean = cleanEntryPath(rawName, isDir, diagnostics);
        const cache = Boolean(clean && !isDir && shouldCacheBuffer(clean, size));
        if (clean) {
          if (entries.has(clean)) {
            diagnostics.push({ code: 'ARCHIVE_DUPLICATE_ENTRY', path: clean, message: '归档包含重复路径。' });
          } else {
            entries.set(clean, { isDir, size, data: cache ? Buffer.alloc(0) : null });
          }
        }
        if (paddedSize > 0) {
          current = { special: null, path: clean, cache, size, remaining: paddedSize, dataLeft: size, chunks: [] };
          state = 'data';
        }
      } else {
        if (buf.length === 0) break;
        const take = Math.min(buf.length, current.remaining);
        const slice = buf.subarray(0, take);
        buf = buf.subarray(take);
        if (current.special === 'x' || current.special === 'L' || current.cache) {
          const want = Math.max(0, Math.min(slice.length, (current.dataLeft ?? current.size) - current.chunks.reduce((a, b) => a + b.length, 0)));
          if (want > 0) current.chunks.push(Buffer.from(slice.subarray(0, want)));
        }
        current.remaining -= take;
        if (current.remaining === 0) {
          if (current.special === 'L') {
            gnuLongName = Buffer.concat(current.chunks).toString('utf8').replace(/\0.*$/, '');
          } else if (current.special === 'x') {
            const paxText = Buffer.concat(current.chunks).toString('utf8');
            const match = /\d+ path=([^\n]+)\n/.exec(paxText);
            if (match) paxPath = match[1];
          } else if (current.cache && current.path) {
            const entry = entries.get(current.path);
            if (entry) entry.data = Buffer.concat(current.chunks);
          }
          current = null;
          state = 'header';
        }
      }
    }
  }
  return { entries, diagnostics };
}

async function scanArchiveStandalone(filePath, format) {
  const { entries, diagnostics } =
    format === 'zip' ? await scanZipStandalone(filePath) : await scanTarGzStandalone(filePath);

  const manifestEntry = entries.get('plugin.json');
  if (!manifestEntry || manifestEntry.isDir || !manifestEntry.data) {
    diagnostics.push({ code: 'MANIFEST_MISSING', path: 'plugin.json', message: '归档根目录缺少 plugin.json。' });
    throw new ValidationError('PACKAGE_INVALID', diagnostics);
  }

  let manifest;
  try {
    manifest = validateManifestJson(manifestEntry.data);
  } catch (err) {
    if (err instanceof ValidationError) {
      diagnostics.push(...err.diagnostics);
      throw new ValidationError('PACKAGE_INVALID', diagnostics);
    }
    throw err;
  }

  // 核对声明的 skills、mcp、ui 文件是否存在以及是否有未声明条目
  const declaredSkills = new Set(manifest.skills);
  const declaredMcp = new Set(manifest.mcp);
  for (const path of entries.keys()) {
    const parts = path.split('/');
    if (parts[0] === 'skills' && parts[1] && !declaredSkills.has(parts[1])) {
      diagnostics.push({
        code: 'ARCHIVE_UNDECLARED_ENTRY',
        path: `skills/${parts[1]}`,
        message: `归档包含未在 plugin.json#/skills 中声明的技能「${parts[1]}」。`,
      });
    }
    if (parts[0] === 'mcp' && parts[1] && !declaredMcp.has(parts[1])) {
      diagnostics.push({
        code: 'ARCHIVE_UNDECLARED_ENTRY',
        path: `mcp/${parts[1]}`,
        message: `归档包含未在 plugin.json#/mcp 中声明的 MCP 服务「${parts[1]}」。`,
      });
    }
  }

  for (const skill of manifest.skills) {
    const skillPath = `skills/${skill}/SKILL.md`;
    const entry = entries.get(skillPath);
    if (!entry || entry.isDir) {
      diagnostics.push({ code: 'SKILL_FILE_MISSING', path: skillPath, message: `声明的技能文件不存在：${skillPath}。` });
    } else if (entry.data) {
      validateSkillDocument(skill, entry.data, skillPath, diagnostics);
    }
  }

  for (const server of manifest.mcp) {
    const genericPath = `mcp/${server}/server.json`;
    const platformPaths = manifest.platforms.map(p => `mcp/${server}/server.${p.os}-${p.arch}.json`);
    const hasGeneric = entries.has(genericPath);
    const hasAllPlatforms = platformPaths.every(p => entries.has(p));
    if (!hasGeneric && !hasAllPlatforms) {
      diagnostics.push({
        code: 'MCP_CONFIG_MISSING',
        path: `mcp/${server}`,
        message: `声明的 MCP 服务缺少 server.json 或各平台匹配的 server.<os>-<arch>.json。`,
      });
    } else {
      for (const cfgPath of [genericPath, ...platformPaths]) {
        const cfg = entries.get(cfgPath);
        if (cfg && !cfg.isDir && cfg.data) {
          validateMcpDocument(server, cfg.data, cfgPath, entries, diagnostics);
        }
      }
    }
  }

  for (const uiEntry of manifest.ui?.entries ?? []) {
    if (uiEntry.resource?.type === 'package' && uiEntry.resource.path) {
      const target = entries.get(uiEntry.resource.path);
      if (!target || target.isDir) {
        diagnostics.push({
          code: 'UI_RESOURCE_MISSING',
          path: uiEntry.resource.path,
          message: `声明的 UI 资源不存在：${uiEntry.resource.path}。`,
        });
      } else if (target.size > UI_HTML_MAX_BYTES) {
        diagnostics.push({
          code: 'UI_RESOURCE_TOO_LARGE',
          path: uiEntry.resource.path,
          message: '单页 UI HTML 资源不能超过 2 MiB。',
        });
      } else if (target.data) {
        try {
          new TextDecoder('utf-8', { fatal: true }).decode(target.data);
        } catch {
          diagnostics.push({
            code: 'UI_RESOURCE_INVALID',
            path: uiEntry.resource.path,
            message: 'UI HTML 文件不是有效的 UTF-8 编码。',
          });
        }
      }
    }
  }

  // 图标核验（v3 顶层 icon 严格必填文件；v2 UI icon 自动回退提取）
  let extractedIcon = null;
  if (manifest.icon) {
    const iconEntry = entries.get(manifest.icon);
    if (!iconEntry || iconEntry.isDir) {
      diagnostics.push({
        code: 'ICON_FILE_MISSING',
        path: manifest.icon,
        message: `声明的顶层图标文件不存在：${manifest.icon}。`,
      });
    } else if (iconEntry.size > ICON_MAX_BYTES) {
      diagnostics.push({
        code: 'ICON_TOO_LARGE',
        path: manifest.icon,
        message: '图标文件大小不能超过 256 KiB。',
      });
    } else if (!iconEntry.data) {
      diagnostics.push({
        code: 'ICON_FORMAT_INVALID',
        path: manifest.icon,
        message: '图标文件内容为空或无法读取。',
      });
    } else {
      const check = validateIcon(manifest.icon, iconEntry.data);
      if (!check.ok) {
        diagnostics.push({ code: check.code, path: manifest.icon, message: check.message });
      } else {
        extractedIcon = check.icon;
      }
    }
  } else if (manifest.format_version === 2 && manifest.ui?.entries?.length) {
    const candidate =
      manifest.ui.entries.find(e => e.kind === 'app' && e.icon)?.icon ??
      manifest.ui.entries.find(e => e.icon)?.icon;
    if (candidate && iconExtension(candidate)) {
      const iconEntry = entries.get(candidate);
      if (iconEntry && !iconEntry.isDir && iconEntry.data) {
        const check = validateIcon(candidate, iconEntry.data);
        if (check.ok) extractedIcon = check.icon;
      }
    }
  }

  if (diagnostics.length > 0) {
    throw new ValidationError('PACKAGE_INVALID', diagnostics);
  }
  return { manifest, icon: extractedIcon };
}

// ==================== CLI 子命令 ====================

async function runValidate(filePath, flags) {
  if (!filePath) throw new Error('请指定待校验的插件包路径。');
  const absPath = resolve(filePath);
  const info = await stat(absPath);
  if (!info.isFile()) throw new Error(`路径不是普通文件：${absPath}`);
  if (info.size === 0 || info.size > ARCHIVE_MAX_BYTES) {
    throw new Error('插件包不能为空且不能超过 2 GiB。');
  }
  const format = detectFormat(absPath);
  const sha256 = await sha256File(absPath);

  try {
    const result = await scanArchiveStandalone(absPath, format);
    const manifest = result.manifest;
    const summary = {
      ok: true,
      file: absPath,
      format,
      size_bytes: info.size,
      sha256,
      manifest: {
        format_version: manifest.format_version,
        name: manifest.name,
        version: manifest.version,
        display_name: manifest.display_name,
        description: manifest.description,
        category: manifest.category ?? null,
        tags: manifest.tags ?? [],
        min_host_version: manifest.min_host_version ?? null,
        platforms: manifest.platforms ?? [],
        skills: manifest.skills ?? [],
        mcp: manifest.mcp ?? [],
        ui_entries: manifest.ui?.entries?.map(item => ({ id: item.id, kind: item.kind, title: item.title })) ?? [],
        author: manifest.author ?? null,
        homepage: manifest.homepage ?? null,
      },
      icon: result.icon
        ? { path: result.icon.path, mime: result.icon.mime, sha256: result.icon.sha256, size_bytes: result.icon.size }
        : null,
    };
    if (flags.json) {
      process.stdout.write(`${JSON.stringify(summary, null, 2)}\n`);
    } else {
      const uiCount = summary.manifest.ui_entries.length;
      const platformText = summary.manifest.platforms.length
        ? summary.manifest.platforms.map(p => `${p.os}-${p.arch}`).join(', ')
        : '全平台';
      process.stdout.write(
        [
          `✓ 校验通过：${manifest.display_name} (${manifest.name}@${manifest.version})`,
          `  清单版本：v${manifest.format_version} | 分类：${manifest.category ?? '未指定'} | 平台：${platformText}`,
          `  能力组成：${summary.manifest.skills.length} 技能 / ${summary.manifest.mcp.length} MCP / ${uiCount} UI 入口`,
          `  图标资产：${summary.icon ? `${summary.icon.path} (${summary.icon.mime}, ${summary.icon.size_bytes} B)` : '无（将使用字母占位图标）'}`,
          `  归档摘要：sha256:${sha256} (${info.size} B)`,
        ].join('\n') + '\n',
      );
    }
    return summary;
  } catch (error) {
    const diagnostics = Array.isArray(error?.diagnostics) ? error.diagnostics : [];
    const code = typeof error?.code === 'string' ? error.code : 'INVALID_PACKAGE';
    if (flags.json) {
      process.stdout.write(`${JSON.stringify({ ok: false, code, diagnostics }, null, 2)}\n`);
    } else {
      process.stderr.write(`✗ 插件包校验失败 (${code})：\n`);
      if (diagnostics.length > 0) {
        process.stderr.write(`${formatDiagnostics(diagnostics)}\n`);
      } else {
        process.stderr.write(`  ${error instanceof Error ? error.message : String(error)}\n`);
      }
    }
    process.exitCode = 1;
    return null;
  }
}

async function runPublish(filePath, flags) {
  if (!filePath) throw new Error('请指定待发布的插件包路径。');
  const absPath = resolve(filePath);
  const info = await stat(absPath);
  if (!info.isFile()) throw new Error(`路径不是普通文件：${absPath}`);
  const format = detectFormat(absPath);
  const origin = normalizeCenterOrigin(flags.center);
  const scope = parseScope(flags.scope);
  const token = resolveToken(flags.token);

  if (!flags['skip-validate']) {
    if (flags.json) {
      try {
        await scanArchiveStandalone(absPath, format);
      } catch (error) {
        const diagnostics = Array.isArray(error?.diagnostics) ? error.diagnostics : [];
        const code = typeof error?.code === 'string' ? error.code : 'INVALID_PACKAGE';
        process.stdout.write(`${JSON.stringify({ ok: false, code, diagnostics }, null, 2)}\n`);
        process.exitCode = 1;
        return;
      }
    } else {
      const checked = await runValidate(absPath, { json: false });
      if (!checked) return;
    }
  }

  const endpoint = `${origin}${scope === 'system' ? '/api/system/plugin-packages' : '/api/plugin-packages'}${flags.publish ? '?publish=true' : ''}`;
  const contentType = format === 'zip' ? 'application/zip' : 'application/gzip';
  const response = await fetch(endpoint, {
    method: 'POST',
    headers: {
      Authorization: `Bearer ${token}`,
      'Content-Type': contentType,
      'Content-Length': String(info.size),
    },
    body: createReadStream(absPath),
    duplex: 'half',
  });

  const text = await response.text();
  let parsed = null;
  try {
    parsed = text ? JSON.parse(text) : null;
  } catch {
    parsed = null;
  }

  if (!response.ok) {
    const err = parsed?.error ?? {};
    const code = err.code ?? `HTTP_${response.status}`;
    const msg = err.message ?? response.statusText ?? '上传失败';
    const diagnostics = Array.isArray(err.diagnostics) ? err.diagnostics : [];
    if (flags.json) {
      process.stdout.write(`${JSON.stringify({ ok: false, status: response.status, code, message: msg, diagnostics }, null, 2)}\n`);
    } else {
      process.stderr.write(`✗ 上传失败 (${response.status} ${code})：${msg}\n`);
      if (diagnostics.length > 0) {
        process.stderr.write(`${formatDiagnostics(diagnostics)}\n`);
      }
    }
    process.exitCode = 1;
    return;
  }

  if (flags.json) {
    process.stdout.write(`${JSON.stringify({ ok: true, status: response.status, data: parsed }, null, 2)}\n`);
  } else {
    const pkg = parsed?.package ?? {};
    const action = parsed?.result === 'created' ? '新版本已创建' : '版本已存在（相同内容）';
    process.stdout.write(
      [
        `✓ ${action}：${pkg.name ?? 'unknown'}@${pkg.version ?? '?'}`,
        `  作用域：${scope} | 状态：${pkg.status ?? (flags.publish ? 'published' : 'draft')}`,
        `  SHA-256：${pkg.sha256 ?? '-'} (${pkg.size_bytes ?? info.size} B)`,
      ].join('\n') + '\n',
    );
  }
}

async function runStatus(flags) {
  const origin = normalizeCenterOrigin(flags.center);
  const scope = parseScope(flags.scope);
  const token = resolveToken(flags.token);
  const name = (flags.name ?? '').trim();
  const version = (flags.version ?? '').trim();
  if (!name || !version) throw new Error('status 命令必须指定 --name 和 --version。');

  const base = scope === 'system' ? '/api/system/plugin-packages' : '/api/plugin-packages';
  const endpoint = `${origin}${base}/${encodeURIComponent(name)}/versions/${encodeURIComponent(version)}`;
  const response = await fetch(endpoint, {
    method: 'GET',
    headers: { Authorization: `Bearer ${token}` },
  });
  const text = await response.text();
  let parsed = null;
  try {
    parsed = text ? JSON.parse(text) : null;
  } catch {
    parsed = null;
  }
  if (!response.ok) {
    const err = parsed?.error ?? {};
    const code = err.code ?? `HTTP_${response.status}`;
    if (flags.json) {
      process.stdout.write(`${JSON.stringify({ ok: false, status: response.status, code, message: err.message ?? response.statusText }, null, 2)}\n`);
    } else {
      process.stderr.write(`✗ 查询失败 (${response.status} ${code})：${err.message ?? response.statusText}\n`);
    }
    process.exitCode = 1;
    return;
  }
  if (flags.json) {
    process.stdout.write(`${JSON.stringify({ ok: true, data: parsed }, null, 2)}\n`);
  } else {
    const pkg = parsed?.package ?? {};
    process.stdout.write(
      `${pkg.name ?? name}@${pkg.version ?? version} | status=${pkg.status ?? '-'} | sha256=${pkg.sha256 ?? '-'} | size=${pkg.size_bytes ?? '-'}\n`,
    );
  }
}

async function main() {
  try {
    const { command, positionals, flags } = parseArgs(process.argv.slice(2));
    if (flags.help || !command) {
      process.stdout.write(usage());
      return;
    }
    if (command === 'validate') {
      await runValidate(positionals[0], flags);
      return;
    }
    if (command === 'publish') {
      await runPublish(positionals[0], flags);
      return;
    }
    if (command === 'status') {
      await runStatus(flags);
      return;
    }
    throw new Error(`未知命令：${command}。请运行 --help 查看用法。`);
  } catch (error) {
    process.stderr.write(`错误：${error instanceof Error ? error.message : String(error)}\n`);
    process.exitCode = 1;
  }
}

await main();
