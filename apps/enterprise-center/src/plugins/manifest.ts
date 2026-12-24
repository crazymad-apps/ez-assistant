import { parseDocument } from 'yaml';
import { isIP } from 'node:net';
import { Ajv2020 } from 'ajv/dist/2020.js';
import { DiagnosticCollector, invalidAt, invalidPackage } from './errors.js';
import { iconExtension } from './icons.js';

export const PLUGIN_CATEGORIES = [
  'productivity',
  'development',
  'data',
  'design',
  'marketing',
  'operations',
  'communication',
  'other',
] as const;

export type PluginCategory = (typeof PLUGIN_CATEGORIES)[number];

export type Platform = { os: 'macos' | 'windows' | 'linux'; arch: 'x64' | 'arm64' };
export type PluginManifest = {
  format_version: 1 | 2 | 3;
  name: string;
  display_name: string;
  description: string;
  version: string;
  platforms: Platform[];
  min_host_version: string;
  skills: string[];
  mcp: string[];
  configuration: { name: string; label: string; required: boolean; secret: boolean }[];
  external_software: {
    name: string;
    display_name: string;
    instructions: string;
    download_url?: string;
    platforms?: Platform[];
  }[];
  ui?: { entries: PluginUiEntry[] };
  icon?: string;
  category?: PluginCategory;
  tags?: string[];
  release_notes?: string;
  author?: string;
  homepage?: string;
};

export type PluginUiEntry = {
  id: string;
  title: string;
  kind: 'card' | 'app';
  resource: { type: 'package'; path: string } | { type: 'mcp'; server: string; uri: string };
  icon?: string;
  input_schema: Record<string, unknown>;
  capabilities: string[];
  csp: Record<'connectDomains' | 'resourceDomains' | 'frameDomains' | 'baseUriDomains', string[]>;
  snapshot_schema?: string;
  readable_snapshot_schemas: string[];
};

export const pluginName = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;
const serverName = /^[a-z][a-z0-9._-]{0,63}$/;
const configName = serverName;
const stableVersion = /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/;

function hasDisallowedControl(value: string, includeC1 = false): boolean {
  for (const char of value) {
    const code = char.codePointAt(0)!;
    if (code <= 0x1f || code === 0x7f || (includeC1 && code >= 0x7f && code <= 0x9f)) return true;
  }
  return false;
}

function record(value: unknown, path = 'plugin.json'): Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw invalidAt('MANIFEST_FIELD_INVALID', '期望 JSON 对象。', path);
  }
  return value as Record<string, unknown>;
}

function fields(value: Record<string, unknown>, required: string[], optional: string[] = [], basePath = 'plugin.json'): void {
  const diagnostics = new DiagnosticCollector();
  for (const key of required) {
    if (!(key in value)) {
      diagnostics.add('MANIFEST_FIELD_MISSING', `缺少必填字段 ${key}。`, `${basePath}#/${key}`);
    }
  }
  for (const key of Object.keys(value)) {
    if (!required.includes(key) && !optional.includes(key)) {
      diagnostics.add('MANIFEST_FIELD_UNKNOWN', `存在未声明或当前格式版本不支持的字段 ${key}。`, `${basePath}#/${key}`);
    }
  }
  diagnostics.throwIfAny();
}

function text(value: unknown, max: number, allowEmpty = false, multiline = false, path = 'plugin.json'): string {
  if (typeof value !== 'string' || (!allowEmpty && !value.trim()) || [...value].length > max ||
      [...value].some(char => {
        const code = char.codePointAt(0)!;
        return code === 127 || code < 32 && !(multiline && (code === 10 || code === 13 || code === 9));
      })) {
    throw invalidAt('MANIFEST_FIELD_INVALID', `字段格式无效或超过长度上限（${max}）。`, path);
  }
  return value;
}

function names(value: unknown, max: number, pattern: RegExp, path: string): string[] {
  if (!Array.isArray(value) || value.length > max) {
    throw invalidAt('MANIFEST_FIELD_INVALID', `期望长度不超过 ${max} 的字符串数组。`, path);
  }
  const seen = new Set<string>();
  return value.map((item, idx) => {
    const itemPath = `${path}/${idx}`;
    const name = text(item, 128, false, false, itemPath);
    if (!pattern.test(name)) throw invalidAt('MANIFEST_FIELD_INVALID', `标识「${name}」不符合命名规则。`, itemPath);
    if (seen.has(name)) throw invalidAt('MANIFEST_FIELD_INVALID', `存在重复标识「${name}」。`, itemPath);
    seen.add(name);
    return name;
  });
}

function version(value: unknown, path: string): string {
  const result = text(value, 80, false, false, path);
  if (!stableVersion.test(result) || result.split('.').some(part => !Number.isSafeInteger(Number(part)))) {
    throw invalidAt('MANIFEST_VERSION_INVALID', `版本号「${result}」必须为三段数字 SemVer（x.y.z）。`, path);
  }
  return result;
}

function platform(value: unknown, path: string): Platform {
  const item = record(value, path);
  fields(item, ['os', 'arch'], [], path);
  if (!['macos', 'windows', 'linux'].includes(String(item.os)) || !['x64', 'arm64'].includes(String(item.arch))) {
    throw invalidAt('MANIFEST_FIELD_INVALID', '不支持的平台 os/arch 组合。', path);
  }
  return item as Platform;
}

function platforms(value: unknown, max: number, path: string): Platform[] {
  if (!Array.isArray(value) || !value.length || value.length > max) {
    throw invalidAt('MANIFEST_FIELD_INVALID', `platforms 必须为 1 到 ${max} 项的非空数组。`, path);
  }
  const result = value.map((item, idx) => platform(item, `${path}/${idx}`));
  if (new Set(result.map(item => `${item.os}-${item.arch}`)).size !== result.length) {
    throw invalidAt('MANIFEST_FIELD_INVALID', 'platforms 存在重复平台声明。', path);
  }
  return result;
}

const v3OptionalFields = ['ui', 'icon', 'category', 'tags', 'release_notes', 'author', 'homepage'];

function parseHomepage(value: unknown): string {
  const urlText = text(value, 2048, false, false, 'plugin.json#/homepage');
  let parsed: URL;
  try { parsed = new URL(urlText); } catch {
    throw invalidAt('MANIFEST_FIELD_INVALID', 'homepage 不是合法的 URL。', 'plugin.json#/homepage');
  }
  if (!['http:', 'https:'].includes(parsed.protocol) || parsed.username || parsed.password) {
    throw invalidAt('MANIFEST_FIELD_INVALID', 'homepage 仅允许无凭据的 http/https 链接。', 'plugin.json#/homepage');
  }
  return urlText;
}

function parseTags(value: unknown): string[] {
  if (!Array.isArray(value) || value.length > 6) {
    throw invalidAt('MANIFEST_FIELD_INVALID', 'tags 必须为最多 6 项的字符串数组。', 'plugin.json#/tags');
  }
  const seen = new Set<string>();
  return value.map((item, idx) => {
    const tagPath = `plugin.json#/tags/${idx}`;
    const tag = text(item, 32, false, false, tagPath);
    if (tag !== tag.trim()) {
      throw invalidAt('MANIFEST_FIELD_INVALID', '标签首尾不能包含空白字符。', tagPath);
    }
    const key = tag.toLowerCase();
    if (seen.has(key)) {
      throw invalidAt('MANIFEST_FIELD_INVALID', `标签「${tag}」重复（不区分大小写）。`, tagPath);
    }
    seen.add(key);
    return tag;
  });
}

function parseCategory(value: unknown): PluginCategory {
  if (typeof value !== 'string' || !(PLUGIN_CATEGORIES as readonly string[]).includes(value)) {
    throw invalidAt(
      'MANIFEST_FIELD_INVALID',
      `category 必须为以下枚举之一：${PLUGIN_CATEGORIES.join(' / ')}。`,
      'plugin.json#/category',
    );
  }
  return value as PluginCategory;
}

/** 清单是包的平台与能力权威声明；严格拒绝未知字段，避免中心和安装端按不同版本解释。 */
export function parseManifest(input: Buffer): PluginManifest {
  if (input.length > 1024 * 1024) {
    throw invalidAt('MANIFEST_TOO_LARGE', 'plugin.json 不能超过 1 MiB。', 'plugin.json');
  }
  let raw: Record<string, unknown>;
  try { raw = record(JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(input))); }
  catch (error) {
    if (error instanceof Error && 'code' in error) throw error;
    throw invalidAt('MANIFEST_JSON_INVALID', 'plugin.json 不是有效的 UTF-8 JSON 对象。', 'plugin.json');
  }
  const formatVersion = raw.format_version;
  if (formatVersion !== 1 && formatVersion !== 2 && formatVersion !== 3) {
    throw invalidAt('MANIFEST_FORMAT_UNSUPPORTED', 'format_version 仅支持 1、2 或 3。', 'plugin.json#/format_version');
  }
  const required = ['format_version', 'name', 'display_name', 'description', 'version', 'platforms',
    'min_host_version', 'skills', 'mcp', 'configuration', 'external_software'];
  const optional = formatVersion === 1 ? [] : formatVersion === 2 ? ['ui'] : v3OptionalFields;
  fields(raw, required, optional, 'plugin.json');
  if (formatVersion === 2 && raw.ui === undefined) {
    throw invalidAt('MANIFEST_FIELD_MISSING', 'format_version=2 必须声明 ui 字段。', 'plugin.json#/ui');
  }
  const name = text(raw.name, 64, false, false, 'plugin.json#/name');
  if (!pluginName.test(name)) {
    throw invalidAt('MANIFEST_FIELD_INVALID', '插件编码仅允许小写字母、数字和单连字符。', 'plugin.json#/name');
  }
  const skillNames = names(raw.skills, 256, pluginName, 'plugin.json#/skills');
  if (skillNames.some(skill => Buffer.byteLength(skill) > 64)) {
    throw invalidAt('MANIFEST_FIELD_INVALID', '技能名称不能超过 64 字节。', 'plugin.json#/skills');
  }
  const mcpNames = names(raw.mcp, 256, serverName, 'plugin.json#/mcp');
  const ui = raw.ui === undefined ? undefined : parseUi(raw.ui, mcpNames);
  const minimum = version(raw.min_host_version, 'plugin.json#/min_host_version');
  const [major, minor] = minimum.split('.').map(Number);
  if (formatVersion === 2 && major === 0 && minor! < 33) {
    throw invalidAt('MANIFEST_MIN_HOST_TOO_LOW', 'format_version=2 要求 min_host_version >= 0.33.0。', 'plugin.json#/min_host_version');
  }
  if (formatVersion === 3 && major === 0 && minor! < 38) {
    throw invalidAt('MANIFEST_MIN_HOST_TOO_LOW', 'format_version=3 要求 min_host_version >= 0.38.0。', 'plugin.json#/min_host_version');
  }
  if (!skillNames.length && !mcpNames.length && !ui) {
    throw invalidAt('MANIFEST_EMPTY_CAPABILITIES', 'skills、mcp 与 ui 至少需要声明一项能力。', 'plugin.json');
  }
  const icon = raw.icon === undefined ? undefined : uiPath(raw.icon, 'plugin.json#/icon');
  if (icon !== undefined && !iconExtension(icon)) {
    throw invalidAt('ICON_FORMAT_INVALID', '顶层 icon 仅支持 .png、.webp 或 .svg 格式。', 'plugin.json#/icon');
  }
  const category = raw.category === undefined ? undefined : parseCategory(raw.category);
  const tags = raw.tags === undefined ? undefined : parseTags(raw.tags);
  const release_notes = raw.release_notes === undefined
    ? undefined
    : text(raw.release_notes, 4096, true, true, 'plugin.json#/release_notes');
  const author = raw.author === undefined
    ? undefined
    : text(raw.author, 128, false, false, 'plugin.json#/author');
  const homepage = raw.homepage === undefined ? undefined : parseHomepage(raw.homepage);
  if (!Array.isArray(raw.configuration) || raw.configuration.length > 128) {
    throw invalidAt('MANIFEST_FIELD_INVALID', 'configuration 必须为长度不超过 128 的数组。', 'plugin.json#/configuration');
  }
  if (!Array.isArray(raw.external_software) || raw.external_software.length > 128) {
    throw invalidAt('MANIFEST_FIELD_INVALID', 'external_software 必须为长度不超过 128 的数组。', 'plugin.json#/external_software');
  }
  const configuration = raw.configuration.map((item, idx) => {
    const itemPath = `plugin.json#/configuration/${idx}`;
    const value = record(item, itemPath);
    fields(value, ['name', 'label', 'required', 'secret'], [], itemPath);
    const key = text(value.name, 128, false, false, `${itemPath}/name`);
    if (!configName.test(key) || typeof value.required !== 'boolean' || typeof value.secret !== 'boolean') {
      throw invalidAt('MANIFEST_FIELD_INVALID', 'configuration 条目名称或布尔字段无效。', itemPath);
    }
    return {
      name: key,
      label: text(value.label, 128, false, false, `${itemPath}/label`),
      required: value.required,
      secret: value.secret,
    };
  });
  if (new Set(configuration.map(item => item.name)).size !== configuration.length) {
    throw invalidAt('MANIFEST_FIELD_INVALID', 'configuration 存在重复的参数名。', 'plugin.json#/configuration');
  }
  const declaredPlatforms = platforms(raw.platforms, 6, 'plugin.json#/platforms');
  const externalSoftware = raw.external_software.map((item, idx) => {
    const itemPath = `plugin.json#/external_software/${idx}`;
    const value = record(item, itemPath);
    fields(value, ['name', 'display_name', 'instructions'], ['download_url', 'platforms'], itemPath);
    const key = text(value.name, 64, false, false, `${itemPath}/name`);
    if (!pluginName.test(key)) {
      throw invalidAt('MANIFEST_FIELD_INVALID', 'external_software 名称格式无效。', `${itemPath}/name`);
    }
    let download_url: string | undefined;
    if (value.download_url !== undefined) {
      download_url = text(value.download_url, 2048, false, false, `${itemPath}/download_url`);
      try {
        if (!['http:', 'https:'].includes(new URL(download_url).protocol)) {
          throw invalidAt('MANIFEST_FIELD_INVALID', 'download_url 必须使用 http 或 https。', `${itemPath}/download_url`);
        }
      } catch (error) {
        if (error instanceof Error && 'code' in error) throw error;
        throw invalidAt('MANIFEST_FIELD_INVALID', 'download_url 不是合法 URL。', `${itemPath}/download_url`);
      }
    }
    const scope = value.platforms === undefined ? undefined : platforms(value.platforms, 6, `${itemPath}/platforms`);
    if (scope?.some(p => !declaredPlatforms.some(q => q.os === p.os && q.arch === p.arch))) {
      throw invalidAt('MANIFEST_FIELD_INVALID', 'external_software 声明的平台必须是顶层 platforms 的子集。', `${itemPath}/platforms`);
    }
    return {
      name: key,
      display_name: text(value.display_name, 128, false, false, `${itemPath}/display_name`),
      instructions: text(value.instructions, 4096, true, true, `${itemPath}/instructions`),
      download_url,
      platforms: scope,
    };
  });
  if (new Set(externalSoftware.map(item => item.name)).size !== externalSoftware.length) {
    throw invalidAt('MANIFEST_FIELD_INVALID', 'external_software 存在重复名称。', 'plugin.json#/external_software');
  }
  return {
    format_version: formatVersion,
    name,
    display_name: text(raw.display_name, 128, false, false, 'plugin.json#/display_name'),
    description: text(raw.description, 4096, true, true, 'plugin.json#/description'),
    version: version(raw.version, 'plugin.json#/version'),
    platforms: declaredPlatforms,
    min_host_version: minimum,
    skills: skillNames,
    mcp: mcpNames,
    configuration,
    external_software: externalSoftware,
    ...(ui ? { ui } : {}),
    ...(icon === undefined ? {} : { icon }),
    ...(category === undefined ? {} : { category }),
    ...(tags === undefined ? {} : { tags }),
    ...(release_notes === undefined ? {} : { release_notes }),
    ...(author === undefined ? {} : { author }),
    ...(homepage === undefined ? {} : { homepage }),
  };
}

const uiIdentifier = /^[A-Za-z0-9._-]{1,64}$/;
const uiCapabilities = ['save-snapshot', 'open-app', 'post-message', 'set-composer-draft', 'send-message', 'call-tool'];
const cspFields = ['connectDomains', 'resourceDomains', 'frameDomains', 'baseUriDomains'] as const;

function uiPath(value: unknown, fieldPath: string): string {
  const path = text(value, 1024, false, false, fieldPath);
  if (Buffer.byteLength(path) > 1024 || !path.startsWith('resources/') || path.includes('\\') ||
      hasDisallowedControl(path, true) ||
      path.split('/').some(part => !part || part === '.' || part === '..')) {
    throw invalidAt('UI_RESOURCE_INVALID', `资源路径「${path}」必须位于 resources/ 下且不含路径穿越。`, fieldPath);
  }
  return path;
}

/** UI 只接受离线 2020-12 Schema；编译不读取远端引用，预算与 Host 的现有编译器一致。 */
function uiSchema(input: unknown, fieldPath: string): Record<string, unknown> {
  const schema = record(input, fieldPath);
  if (Buffer.byteLength(JSON.stringify(schema)) > 128 * 1024 || schema.$schema !== undefined &&
      schema.$schema !== 'https://json-schema.org/draft/2020-12/schema') {
    throw invalidAt('UI_SCHEMA_INVALID', 'input_schema 超过 128 KiB 或 $schema 版本不受支持。', fieldPath);
  }
  let nodes = 0;
  const visit = (value: unknown, depth: number): void => {
    if (++nodes > 4096 || depth > 64) {
      throw invalidAt('UI_SCHEMA_INVALID', 'input_schema 节点数或嵌套深度超出限制。', fieldPath);
    }
    if (Array.isArray(value)) { value.forEach(item => visit(item, depth + 1)); return; }
    if (!value || typeof value !== 'object') return;
    for (const [key, item] of Object.entries(value)) {
      if (['$ref', '$dynamicRef', '$recursiveRef'].includes(key) &&
          (typeof item !== 'string' || !item.startsWith('#'))) {
        throw invalidAt('UI_SCHEMA_INVALID', 'input_schema 禁止外部 $ref 引用。', fieldPath);
      }
      if (key === 'pattern' && typeof item === 'string' && Buffer.byteLength(item) > 4096 ||
          key === 'patternProperties' && item && typeof item === 'object' &&
          Object.keys(item).some(pattern => Buffer.byteLength(pattern) > 4096)) {
        throw invalidAt('UI_SCHEMA_INVALID', 'input_schema 正则表达式过长。', fieldPath);
      }
      visit(item, depth + 1);
    }
  };
  visit(schema, 1);
  try { new Ajv2020({ strict: false, validateFormats: false, logger: false }).compile(schema); }
  catch { throw invalidAt('UI_SCHEMA_INVALID', 'input_schema 无法通过 Draft 2020-12 编译。', fieldPath); }
  return schema;
}

function parseUi(input: unknown, servers: string[]): { entries: PluginUiEntry[] } {
  const ui = record(input, 'plugin.json#/ui');
  fields(ui, ['entries'], [], 'plugin.json#/ui');
  if (!Array.isArray(ui.entries) || !ui.entries.length || ui.entries.length > 128) {
    throw invalidAt('MANIFEST_FIELD_INVALID', 'ui.entries 必须为 1 到 128 项的非空数组。', 'plugin.json#/ui/entries');
  }
  const ids = new Set<string>();
  const entries = ui.entries.map((raw, idx): PluginUiEntry => {
    const base = `plugin.json#/ui/entries/${idx}`;
    const item = record(raw, base);
    fields(item, ['id', 'title', 'kind', 'resource', 'input_schema'],
      ['icon', 'capabilities', 'csp', 'snapshot_schema', 'readable_snapshot_schemas'], base);
    const id = text(item.id, 64, false, false, `${base}/id`);
    if (!uiIdentifier.test(id) || ids.has(id) || item.kind !== 'card' && item.kind !== 'app') {
      throw invalidAt('MANIFEST_FIELD_INVALID', 'UI 入口 id 重复/无效或 kind 不是 card/app。', base);
    }
    ids.add(id);
    const resource = record(item.resource, `${base}/resource`);
    let target: PluginUiEntry['resource'];
    if (resource.type === 'package') {
      fields(resource, ['type', 'path'], [], `${base}/resource`);
      const path = uiPath(resource.path, `${base}/resource/path`);
      if (!path.endsWith('.html')) {
        throw invalidAt('UI_RESOURCE_INVALID', 'package UI 资源必须为 .html 文件。', `${base}/resource/path`);
      }
      target = { type: 'package', path };
    } else {
      fields(resource, ['type', 'server', 'uri'], [], `${base}/resource`);
      if (resource.type !== 'mcp' || typeof resource.server !== 'string' || !servers.includes(resource.server)) {
        throw invalidAt('UI_RESOURCE_INVALID', 'mcp UI 资源引用的 server 未在顶层 mcp 中声明。', `${base}/resource/server`);
      }
      const uri = text(resource.uri, 1024, false, false, `${base}/resource/uri`);
      if (!uri.startsWith('ui://') || Buffer.byteLength(uri) > 1024 || hasDisallowedControl(uri, true)) {
        throw invalidAt('UI_RESOURCE_INVALID', 'mcp UI 资源 uri 必须以 ui:// 开头。', `${base}/resource/uri`);
      }
      target = { type: 'mcp', server: resource.server, uri };
    }
    const capabilities = names(
      item.capabilities === undefined ? [] : item.capabilities,
      6,
      /^(save-snapshot|open-app|post-message|set-composer-draft|send-message|call-tool)$/,
      `${base}/capabilities`,
    );
    if (capabilities.some(capability => !uiCapabilities.includes(capability))) {
      throw invalidAt('UI_CAPABILITY_INVALID', '声明了不支持的 UI capability。', `${base}/capabilities`);
    }
    const snapshot_schema = item.snapshot_schema == null ? undefined : text(item.snapshot_schema, 64, false, false, `${base}/snapshot_schema`);
    const readable = names(item.readable_snapshot_schemas === undefined ? [] : item.readable_snapshot_schemas, 32, uiIdentifier, `${base}/readable_snapshot_schemas`);
    if (item.kind === 'card' && (!snapshot_schema || !uiIdentifier.test(snapshot_schema)) ||
        item.kind === 'app' && (snapshot_schema !== undefined || readable.length > 0)) {
      throw invalidAt('MANIFEST_FIELD_INVALID', 'card 必须声明 snapshot_schema；app 不得声明 snapshot 字段。', base);
    }
    const csp = record(item.csp === undefined ? {} : item.csp, `${base}/csp`);
    // 与标准 MCP CSP 一样，未知扩展不赋予任何网络能力。
    const projected = {} as PluginUiEntry['csp'];
    for (const key of cspFields) {
      if (csp[key] !== undefined && (!Array.isArray(csp[key]) || csp[key].length > 32)) {
        throw invalidAt('UI_CSP_INVALID', `csp.${key} 必须为长度不超过 32 的数组。`, `${base}/csp/${key}`);
      }
      projected[key] = (csp[key] ?? [] as unknown[]) as string[];
      for (const value of projected[key]) {
        if (typeof value !== 'string' || value.length > 2048 || /[^\x20-\x7e]|['";*]/.test(value)) {
          throw invalidAt('UI_CSP_INVALID', `csp.${key} 包含非法域名字符。`, `${base}/csp/${key}`);
        }
        let origin: URL;
        try { origin = new URL(value); } catch {
          throw invalidAt('UI_CSP_INVALID', `csp.${key} 包含非法 Origin。`, `${base}/csp/${key}`);
        }
        if (origin.protocol !== 'https:' && !(key === 'connectDomains' && origin.protocol === 'wss:') ||
            origin.username || origin.password || origin.pathname !== '/' || origin.search || origin.hash || origin.origin !== value) {
          throw invalidAt('UI_CSP_INVALID', `csp.${key} 仅允许纯 https（connectDomains 允许 wss）Origin。`, `${base}/csp/${key}`);
        }
      }
    }
    const title = text(item.title, 128, false, false, `${base}/title`);
    if (hasDisallowedControl(title, true)) {
      throw invalidAt('MANIFEST_FIELD_INVALID', 'UI 标题包含非法控制字符。', `${base}/title`);
    }
    return {
      id,
      title,
      kind: item.kind,
      resource: target,
      ...(item.icon == null ? {} : { icon: uiPath(item.icon, `${base}/icon`) }),
      input_schema: uiSchema(item.input_schema, `${base}/input_schema`),
      capabilities,
      csp: projected,
      ...(snapshot_schema === undefined ? {} : { snapshot_schema }),
      readable_snapshot_schemas: readable,
    };
  });
  return { entries };
}

/** Skill 仅检查受限 frontmatter 与声明名称，正文留在原包中，中心不执行其指令。 */
export function validateSkill(input: Buffer, expected: string): void {
  const path = `skills/${expected}/SKILL.md`;
  if (input.length > 256 * 1024) {
    throw invalidAt('SKILL_FRONTMATTER_INVALID', 'SKILL.md 不能超过 256 KiB。', path);
  }
  let content: string;
  try { content = new TextDecoder('utf-8', { fatal: true }).decode(input); }
  catch { throw invalidAt('SKILL_FRONTMATTER_INVALID', 'SKILL.md 不是有效的 UTF-8 文本。', path); }
  const match = /^---\r?\n([\s\S]*?)\r?\n---(?:\r?\n|$)/.exec(content);
  if (!match || Buffer.byteLength(match[1]!) > 32 * 1024) {
    throw invalidAt('SKILL_FRONTMATTER_INVALID', 'SKILL.md 缺少合法 YAML frontmatter 或超过 32 KiB。', path);
  }
  const document = parseDocument(match[1]!, { uniqueKeys: true, customTags: [] });
  if (document.errors.length) {
    throw invalidAt('SKILL_FRONTMATTER_INVALID', 'SKILL.md frontmatter YAML 语法无效。', path);
  }
  let data: Record<string, unknown>;
  try { data = record(document.toJS({ maxAliasCount: 0 }), path); }
  catch { throw invalidAt('SKILL_FRONTMATTER_INVALID', 'SKILL.md frontmatter 必须为键值对象。', path); }
  if (data.name !== expected || typeof data.description !== 'string' ||
      !data.description.trim() || [...data.description].length > 1024) {
    throw invalidAt('SKILL_FRONTMATTER_INVALID', `SKILL.md 的 name 必须等于「${expected}」且包含非空 description。`, path);
  }
}

/** 逐平台核对入口、占位符和运行时文件；本地命令与远程 URL 互斥，配置引用必须已声明。 */
export function validateMcp(input: Buffer, expected: string, platform: Platform, manifest: PluginManifest,
  fileMode: (path: string) => number | undefined, hasDirectory: (path: string) => boolean,
  sourcePath = `mcp/${expected}/server.json`): void {
  if (input.length > 256 * 1024) {
    throw invalidAt('MCP_CONFIG_INVALID', 'MCP 配置文件不能超过 256 KiB。', sourcePath);
  }
  let wrapper: Record<string, unknown>;
  try { wrapper = record(JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(input)), sourcePath); }
  catch { throw invalidAt('MCP_CONFIG_INVALID', 'MCP 配置文件不是有效的 UTF-8 JSON。', sourcePath); }
  fields(wrapper, ['mcpServers'], [], sourcePath);
  const servers = record(wrapper.mcpServers, `${sourcePath}#/mcpServers`);
  if (Object.keys(servers).length !== 1 || !(expected in servers)) {
    throw invalidAt('MCP_CONFIG_INVALID', `mcpServers 必须仅包含声明的唯一键「${expected}」。`, sourcePath);
  }
  const server = record(servers[expected], `${sourcePath}#/mcpServers/${expected}`);
  fields(server, [], ['command', 'args', 'cwd', 'env', 'url', 'headers', 'transport',
    'type', 'startupTimeoutMs', 'toolTimeoutMs', 'displayName', 'description'], `${sourcePath}#/mcpServers/${expected}`);
  if (server.displayName !== undefined) text(server.displayName, 128, false, false, `${sourcePath}#/displayName`);
  if (server.description !== undefined) text(server.description, 4096, true, true, `${sourcePath}#/description`);
  for (const [key, max] of [['startupTimeoutMs', 60000], ['toolTimeoutMs', 3600000]] as const) {
    const value = server[key];
    if (value !== undefined && (!Number.isSafeInteger(value) || (value as number) < 1 || (value as number) > max)) {
      throw invalidAt('MCP_CONFIG_INVALID', `${key} 必须为 1 到 ${max} 之间的整数。`, `${sourcePath}#/${key}`);
    }
  }
  if ((typeof server.command === 'string') === (typeof server.url === 'string')) {
    throw invalidAt('MCP_CONFIG_INVALID', 'MCP 服务必须且只能声明 command 或 url 之一。', sourcePath);
  }
  for (const hint of [server.transport, server.type]) {
    if (hint !== undefined && !((typeof server.command === 'string' ? ['local', 'stdio'] :
      ['remote', 'http', 'streamable-http', 'streamable_http']).includes(String(hint)))) {
      throw invalidAt('MCP_CONFIG_INVALID', 'transport/type 与 command/url 形态不匹配。', sourcePath);
    }
  }
  // 占位符按使用位置限权，不能把配置秘密拼进命令、URL 或工作目录。
  const references = (value: string, usage: 'command' | 'args' | 'cwd' | 'env' | 'headers' | 'url') => {
    for (const match of value.matchAll(/\$\{([^}]+)\}/g)) {
      const key = match[1]!;
      if (key === 'plugin_root' && !['command', 'args', 'cwd', 'env'].includes(usage)) {
        throw invalidAt('MCP_PLACEHOLDER_INVALID', `不允许在 ${usage} 中使用 \${plugin_root}。`, sourcePath);
      } else if (key.startsWith('config.') && (!['env', 'headers'].includes(usage) ||
        !manifest.configuration.some(item => item.name === key.slice(7)))) {
        throw invalidAt('MCP_PLACEHOLDER_INVALID', `配置占位符 \${${key}} 未声明或位置不允许。`, sourcePath);
      } else if (key.startsWith('software.') && (!['command', 'args', 'env'].includes(usage) ||
        !manifest.external_software.some(item => item.name === key.slice(9)))) {
        throw invalidAt('MCP_PLACEHOLDER_INVALID', `外部软件占位符 \${${key}} 未声明或位置不允许。`, sourcePath);
      } else if (key !== 'plugin_root' && !key.startsWith('config.') && !key.startsWith('software.')) {
        throw invalidAt('MCP_PLACEHOLDER_INVALID', `不支持的占位符 \${${key}}。`, sourcePath);
      }
    }
    if (value.replace(/\$\{[^}]+\}/g, '').includes('${')) {
      throw invalidAt('MCP_PLACEHOLDER_INVALID', '存在未闭合的占位符语法。', sourcePath);
    }
  };
  if (typeof server.command === 'string') {
    const command = text(server.command, 4096, false, false, `${sourcePath}#/command`);
    if (Buffer.byteLength(command) > 4096) {
      throw invalidAt('MCP_CONFIG_INVALID', 'command 字节长度超过 4096。', `${sourcePath}#/command`);
    }
    references(command, 'command');
    // 包内命令必须确实存在；非 Windows 平台还要具有执行位，不能借用其他平台的运行时。
    if (command.startsWith('${plugin_root}/')) {
      const target = command.slice('${plugin_root}/'.length);
      const mode = fileMode(target);
      if (mode === undefined) {
        throw invalidAt('MCP_BINARY_MISSING', `包内可执行文件缺失：${target}。`, target);
      }
      if (platform.os !== 'windows' && (mode & 0o111) === 0) {
        throw invalidAt('MCP_BINARY_NOT_EXECUTABLE', `非 Windows 平台可执行文件缺少执行权限位（chmod +x）：${target}。`, target);
      }
      if (target.startsWith('runtimes/') && !target.startsWith(`runtimes/${platform.os}-${platform.arch}/`)) {
        throw invalidAt('MCP_CONFIG_INVALID', `平台 ${platform.os}-${platform.arch} 不能引用其他平台运行时：${target}。`, sourcePath);
      }
    } else if (!/^\$\{software\.[a-z0-9-]+\}$/.test(command)) {
      throw invalidAt('MCP_CONFIG_INVALID', 'command 必须以 ${plugin_root}/ 或 ${software.<name>} 指定。', `${sourcePath}#/command`);
    }
    if (server.url !== undefined || server.headers !== undefined) {
      throw invalidAt('MCP_CONFIG_INVALID', '本地 command 模式禁止同时声明 url/headers。', sourcePath);
    }
    if (server.cwd !== undefined) {
      const cwd = text(server.cwd, 2048, false, false, `${sourcePath}#/cwd`);
      references(cwd, 'cwd');
      if (!cwd.startsWith('${plugin_root}/') || !hasDirectory(cwd.slice('${plugin_root}/'.length))) {
        throw invalidAt('MCP_CONFIG_INVALID', `cwd 目录不存在或不在包内：${cwd}。`, `${sourcePath}#/cwd`);
      }
    }
  } else {
    const url = text(server.url, 2048, false, false, `${sourcePath}#/url`);
    references(url, 'url');
    try {
      const parsed = new URL(url);
      const host = parsed.hostname.replace(/^\[|\]$/g, '');
      // 远程服务默认必须 HTTPS；仅显式本机 loopback 可使用 HTTP。
      const loopback = host === 'localhost' || isIP(host) === 4 && host.startsWith('127.') ||
        isIP(host) === 6 && host === '::1';
      if (parsed.username || parsed.password || parsed.hash ||
        !(parsed.protocol === 'https:' || (parsed.protocol === 'http:' && loopback))) {
        throw invalidAt('MCP_CONFIG_INVALID', '远程 MCP url 仅允许 HTTPS（本机 loopback 允许 HTTP），且不得含凭据。', `${sourcePath}#/url`);
      }
    } catch (error) {
      if (error instanceof Error && 'code' in error) throw error;
      throw invalidAt('MCP_CONFIG_INVALID', '远程 MCP url 格式无效。', `${sourcePath}#/url`);
    }
    if (server.args !== undefined || server.cwd !== undefined || server.env !== undefined) {
      throw invalidAt('MCP_CONFIG_INVALID', '远程 url 模式禁止声明 args/cwd/env。', sourcePath);
    }
  }
  if (server.args !== undefined) {
    if (!Array.isArray(server.args) || server.args.length > 64) {
      throw invalidAt('MCP_CONFIG_INVALID', 'args 必须为长度不超过 64 的数组。', `${sourcePath}#/args`);
    }
    for (const item of server.args) {
      const value = text(item, 4096, true, false, `${sourcePath}#/args`);
      references(value, 'args');
      if (value.startsWith('${plugin_root}/') && fileMode(value.slice('${plugin_root}/'.length)) === undefined) {
        const target = value.slice('${plugin_root}/'.length);
        throw invalidAt('MCP_BINARY_MISSING', `args 引用的包内文件缺失：${target}。`, target);
      }
    }
  }
  for (const [key, usage] of [['env', 'env'], ['headers', 'headers']] as const) {
    if (server[key] === undefined) continue;
    const values = record(server[key], `${sourcePath}#/${key}`);
    if (Object.keys(values).length > 64) {
      throw invalidAt('MCP_CONFIG_INVALID', `${key} 键值数量不能超过 64。`, `${sourcePath}#/${key}`);
    }
    for (const [name, value] of Object.entries(values)) {
      if (usage === 'env' ? !/^[A-Za-z_][A-Za-z0-9_]*$/.test(name) :
        !/^[A-Za-z0-9!#$%&'*+.^_`|~-]+$/.test(name) ||
        ['host', 'content-length', 'accept', 'content-type'].includes(name.toLowerCase()) ||
        name.toLowerCase().startsWith('mcp-')) {
        throw invalidAt('MCP_CONFIG_INVALID', `${key} 中包含非法键名「${name}」。`, `${sourcePath}#/${key}/${name}`);
      }
      references(text(value, 4096, true, false, `${sourcePath}#/${key}/${name}`), usage);
    }
  }
}

export { invalidPackage };
