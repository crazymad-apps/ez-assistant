import { createReadStream } from 'node:fs';
import { open } from 'node:fs/promises';
import { posix } from 'node:path';
import { createGunzip, crc32 } from 'node:zlib';
import { Parser } from 'tar';
import type { ReadEntry } from 'tar';
import { openPromise } from 'yauzl';
import type { Entry, ZipFile } from 'yauzl';
import { DiagnosticCollector, invalidAt, invalidPackage, oversizedPackage, PluginError } from './errors.js';
import { ICON_MAX_BYTES, iconExtension, validateIcon } from './icons.js';
import type { IconExt, IconMime } from './icons.js';
import { parseManifest, validateMcp, validateSkill } from './manifest.js';
import type { PluginManifest } from './manifest.js';

const totalLimit = 8 * 1024 * 1024 * 1024;
const fileLimit = 2 * 1024 * 1024 * 1024;
const entryLimit = 100000;
const descriptorLimit = 1024 * 1024;
const iconBufferLimit = 4 * 1024 * 1024;
const iconBufferMaxCount = 16;
const allowedRoot = new Set(['skills', 'mcp', 'runtimes', 'resources', 'licenses']);

export type ExtractedIcon = {
  path: string;
  ext: IconExt;
  mime: IconMime;
  sha256: string;
  size: number;
  bytes: Buffer;
};

export type ScannedArchive = {
  manifest: PluginManifest;
  icon?: ExtractedIcon;
};

type Item = { type: 'file' | 'directory' | 'link'; mode: number; link?: string; chunks?: Buffer[]; size: number; html_utf8?: boolean };

/** 除目录尾斜杠外，路径必须已是唯一的包内规范形式；不替上传者修正逃逸或冲突路径。 */
function cleanPath(path: string, directory = false): string {
  if (directory && path.endsWith('/')) path = path.slice(0, -1);
  if (!path || Buffer.byteLength(path) > 1024 || path !== path.normalize('NFC') ||
    path.startsWith('/') || path.startsWith('//') || /^[A-Za-z]:/.test(path) ||
    path.includes('\\') || path.includes('\0') || path.includes('\ufffd') ||
    path.split('/').some(part => !part || part === '.' || part === '..')) {
    throw invalidAt('ARCHIVE_ENTRY_PATH_INVALID', '归档包含非法路径、绝对路径或路径穿越。', path.slice(0, 200));
  }
  if (path !== 'plugin.json' && !allowedRoot.has(path.split('/')[0]!)) {
    throw invalidAt(
      'ARCHIVE_ENTRY_PATH_INVALID',
      `顶层仅允许 plugin.json 及 skills/mcp/runtimes/resources/licenses，检测到「${path.split('/')[0]}」。`,
      path,
    );
  }
  return path;
}

function descriptor(path: string): boolean {
  return path === 'plugin.json' || /^skills\/[^/]+\/SKILL\.md$/.test(path) ||
    /^mcp\/[^/]+\/server(?:\.(?:macos|windows|linux)-(?:x64|arm64))?\.json$/.test(path);
}

/** 选出 v2 包用于自动回退提取的图标路径（优先 app 入口，再取首个带 icon 的入口）。 */
function fallbackV2IconPath(manifest: PluginManifest): string | undefined {
  if (manifest.format_version !== 2 || !manifest.ui?.entries.length) return undefined;
  const appWithIcon = manifest.ui.entries.find(entry => entry.kind === 'app' && entry.icon);
  if (appWithIcon?.icon) return appWithIcon.icon;
  return manifest.ui.entries.find(entry => entry.icon)?.icon;
}

function captureDiagnostic(collector: DiagnosticCollector, error: unknown, fallbackCode: string, fallbackPath?: string): void {
  if (error instanceof PluginError && error.diagnostics?.length) {
    for (const item of error.diagnostics) collector.add(item.code, item.message, item.path);
    return;
  }
  collector.add(fallbackCode, error instanceof Error ? error.message : '校验失败。', fallbackPath);
}

/** 只缓存受限的清单/入口描述文件与少量候选图标；其他条目逐块计数校验，不把完整解压内容放进内存。 */
class Index {
  readonly entries = new Map<string, Item>();
  private total = 0;
  private bufferedIcons = 0;
  private bufferedIconBytes = 0;

  add(path: string, type: Item['type'], mode: number, expected: number): { append: (chunk: Buffer) => void; end: () => void } {
    path = cleanPath(path, type === 'directory');
    if (this.entries.has(path)) {
      throw invalidAt('ARCHIVE_ENTRY_DUPLICATE', `归档存在重复条目：${path}。`, path);
    }
    if (this.entries.size >= entryLimit) {
      throw oversizedPackage([{ code: 'ARCHIVE_TOO_MANY_ENTRIES', message: `归档条目数超过上限（${entryLimit}）。` }]);
    }
    if (!Number.isSafeInteger(expected) || expected < 0 || expected > fileLimit ||
      (mode & 0o6000) !== 0 || (type === 'directory' && expected !== 0)) {
      throw invalidAt('ARCHIVE_ENTRY_INVALID', '归档条目大小、权限位或目录属性无效。', path);
    }
    const item: Item = { type, mode, size: 0 };
    // HTML 逐块校验 UTF-8，不缓存全部资源；只对 v2/v3 实际声明的入口要求校验通过。
    const html_decoder = type === 'file' && path.startsWith('resources/') && path.endsWith('.html')
      ? new TextDecoder('utf-8', { fatal: true }) : null;
    let html_valid = html_decoder !== null;
    this.entries.set(path, item);
    if (type === 'file' && descriptor(path)) item.chunks = [];
    else if (type === 'file' && path.startsWith('resources/') && iconExtension(path) &&
      expected > 0 && expected <= ICON_MAX_BYTES &&
      this.bufferedIcons < iconBufferMaxCount && this.bufferedIconBytes + expected <= iconBufferLimit) {
      item.chunks = [];
      this.bufferedIcons++;
      this.bufferedIconBytes += expected;
    }
    if (type === 'link') item.chunks = [];
    return {
      append: (chunk: Buffer) => {
        item.size += chunk.length;
        this.total += chunk.length;
        if (item.size > fileLimit || this.total > totalLimit ||
          (item.chunks && item.size > (type === 'link' ? 1024 : descriptorLimit))) {
          throw oversizedPackage([{ code: 'ARCHIVE_TOO_LARGE', path, message: '文件或解压后总大小超过限制。' }]);
        }
        if (item.chunks) item.chunks.push(Buffer.from(chunk));
        if (html_decoder && html_valid) {
          try { html_decoder.decode(chunk, { stream: true }); } catch { html_valid = false; }
        }
      },
      end: () => {
        if (item.size !== expected) {
          throw invalidAt('ARCHIVE_CORRUPT', '条目实际字节数与归档头声明不一致。', path);
        }
        if (html_decoder) {
          try { if (html_valid) html_decoder.decode(); } catch { html_valid = false; }
          item.html_utf8 = html_valid;
        }
        // TAR 的目标在 header.linkpath，ZIP 的目标才来自条目正文。
        if (type === 'link' && item.chunks) {
          try { item.link = new TextDecoder('utf-8', { fatal: true }).decode(Buffer.concat(item.chunks!)); }
          catch { throw invalidAt('ARCHIVE_SYMLINK_INVALID', '符号链接目标不是有效 UTF-8。', path); }
          item.chunks = undefined;
        }
      },
    };
  }

  setTarLink(path: string, link: string): void {
    const item = this.entries.get(path)!;
    item.link = link;
    item.chunks = undefined;
  }

  /** 符号链接只做包内词法解析与循环检查，中心不执行或解包到文件系统。 */
  private resolved(path: string, seen = new Set<string>()): Item | undefined {
    if (seen.has(path)) throw invalidAt('ARCHIVE_SYMLINK_INVALID', '检测到循环符号链接。', path);
    seen.add(path);
    const item = this.entries.get(path);
    if (!item || item.type !== 'link') return item;
    const target = item.link;
    if (!target || Buffer.byteLength(target) > 1024 || target.includes('\ufffd') ||
      target.startsWith('/') || /^[A-Za-z]:/.test(target) || target.includes('\\') || target.includes('\0')) {
      throw invalidAt('ARCHIVE_SYMLINK_INVALID', '符号链接目标不能为绝对路径或包含非法字符。', path);
    }
    const resolved = posix.normalize(posix.join(posix.dirname(path), target));
    if (resolved === '..' || resolved.startsWith('../') || resolved.startsWith('/')) {
      throw invalidAt('ARCHIVE_SYMLINK_INVALID', '符号链接越过归档根目录。', path);
    }
    return this.resolved(resolved, seen);
  }

  private bytes(path: string, missingCode = 'MANIFEST_MISSING', missingMsg = `缺少必需文件：${path}。`): Buffer {
    const item = this.entries.get(path);
    if (item?.type !== 'file' || !item.chunks) throw invalidAt(missingCode, missingMsg, path);
    return Buffer.concat(item.chunks);
  }

  /** 全部条目读完后再按清单核对所有声明平台，聚合多处结构/入口问题后统一报错。 */
  finish(): PluginManifest {
    const collector = new DiagnosticCollector();
    for (const [path, item] of this.entries) {
      for (const parent of parents(path)) {
        const found = this.entries.get(parent);
        if (found && found.type !== 'directory') {
          collector.add('ARCHIVE_ENTRY_PATH_INVALID', `父路径「${parent}」不是目录。`, path);
        }
      }
      if (item.type === 'link') {
        try {
          if (!this.resolved(path)) collector.add('ARCHIVE_SYMLINK_INVALID', '符号链接目标不存在。', path);
        } catch (error) {
          captureDiagnostic(collector, error, 'ARCHIVE_SYMLINK_INVALID', path);
        }
      }
    }
    if (!this.entries.has('plugin.json')) {
      collector.add('MANIFEST_MISSING', '归档根目录缺少 plugin.json（请勿多套一层外层目录）。', 'plugin.json');
      collector.throwIfAny();
    }
    let manifest: PluginManifest;
    try {
      manifest = parseManifest(this.bytes('plugin.json', 'MANIFEST_MISSING', '归档根目录缺少 plugin.json。'));
    } catch (error) {
      captureDiagnostic(collector, error, 'MANIFEST_JSON_INVALID', 'plugin.json');
      collector.throwIfAny();
      throw error;
    }

    const platformNames = new Set(manifest.platforms.map(item => `${item.os}-${item.arch}`));
    const windows = manifest.platforms.some(item => item.os === 'windows');
    for (const [path, item] of this.entries) {
      if (windows) {
        if (item.type === 'link') {
          collector.add('ARCHIVE_WINDOWS_NAME_INVALID', '声明支持 Windows 时禁止包含符号链接。', path);
        } else if (path.split('/').some(part =>
          /[<>:"|?*]/.test(part) || /[. ]$/.test(part) ||
          /^(con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)/i.test(part))) {
          collector.add('ARCHIVE_WINDOWS_NAME_INVALID', '文件名包含 Windows 非法字符或保留设备名。', path);
        }
      }
      const root = path.split('/');
      if (root[0] === 'skills' && root.length > 1 && !manifest.skills.includes(root[1]!)) {
        collector.add('ARCHIVE_UNDECLARED_ENTRY', `skills/${root[1]} 未在 plugin.json#/skills 中声明。`, path);
      }
      if (root[0] === 'mcp' && root.length > 1 && !manifest.mcp.includes(root[1]!)) {
        collector.add('ARCHIVE_UNDECLARED_ENTRY', `mcp/${root[1]} 未在 plugin.json#/mcp 中声明。`, path);
      }
      if (root[0] === 'runtimes' && root.length > 1 && !platformNames.has(root[1]!)) {
        collector.add('ARCHIVE_UNDECLARED_ENTRY', `runtimes/${root[1]} 未在 plugin.json#/platforms 中声明。`, path);
      }
    }
    // 大小写折叠统一拒绝冲突，避免同一个包在大小写敏感与不敏感平台安装出不同结果。
    const folded = new Set<string>();
    for (const path of this.entries.keys()) {
      const key = path.normalize('NFC').toLowerCase();
      if (folded.has(key)) {
        collector.add('ARCHIVE_CASE_CONFLICT', `归档内存在仅大小写不同的冲突路径：${path}。`, path);
      }
      folded.add(key);
    }
    for (const name of manifest.skills) {
      const skillPath = `skills/${name}/SKILL.md`;
      try {
        validateSkill(this.bytes(skillPath, 'SKILL_FILE_MISSING', `缺少声明技能文件：${skillPath}。`), name);
      } catch (error) {
        captureDiagnostic(collector, error, 'SKILL_FRONTMATTER_INVALID', skillPath);
      }
    }
    if (manifest.icon) {
      const item = this.entries.get(manifest.icon);
      if (item?.type !== 'file') {
        collector.add('ICON_FILE_MISSING', `声明的顶层图标文件不存在：${manifest.icon}。`, manifest.icon);
      } else if (item.size === 0) {
        collector.add('ICON_FORMAT_INVALID', '插件图标文件不能为空。', manifest.icon);
      } else if (item.size > ICON_MAX_BYTES) {
        collector.add('ICON_TOO_LARGE', '插件图标不能超过 256 KiB。', manifest.icon);
      }
    }
    for (const entry of manifest.ui?.entries ?? []) {
      if (entry.resource.type === 'package') {
        const item = this.entries.get(entry.resource.path);
        if (item?.type !== 'file') {
          collector.add('UI_RESOURCE_MISSING', `UI 入口 HTML 文件不存在：${entry.resource.path}。`, entry.resource.path);
        } else if (item.size > 2 * 1024 * 1024 || item.html_utf8 !== true) {
          collector.add('UI_RESOURCE_INVALID', `UI 入口 HTML 必须为 UTF-8 且不超过 2 MiB。`, entry.resource.path);
        }
      }
      if (entry.icon) {
        const item = this.entries.get(entry.icon);
        if (item?.type !== 'file') {
          collector.add('ICON_FILE_MISSING', `UI 入口图标文件不存在：${entry.icon}。`, entry.icon);
        } else if (item.size > 256 * 1024) {
          collector.add('ICON_TOO_LARGE', 'UI 入口图标不能超过 256 KiB。', entry.icon);
        }
      }
    }
    for (const name of manifest.mcp) {
      const common = `mcp/${name}/server.json`;
      const resolveMode = (target: string) => {
        try { const item = this.resolved(target); return item?.type === 'file' ? item.mode : undefined; }
        catch { return undefined; }
      };
      const resolveDir = (target: string) => {
        try {
          return target === '' || this.resolved(target)?.type === 'directory' ||
            [...this.entries.keys()].some(entry => entry.startsWith(`${target}/`));
        } catch { return false; }
      };
      if (this.entries.has(common)) {
        try {
          validateMcp(this.bytes(common, 'MCP_CONFIG_MISSING', `缺少 ${common}。`), name, manifest.platforms[0]!, manifest,
            resolveMode, resolveDir, common);
        } catch (error) {
          captureDiagnostic(collector, error, 'MCP_CONFIG_INVALID', common);
        }
      }
      for (const path of this.entries.keys()) {
        const prefix = `mcp/${name}/server.`;
        if (path.startsWith(prefix) && path.endsWith('.json')) {
          const variant = path.slice(prefix.length, -5);
          if (/^(?:macos|windows|linux)-(?:x64|arm64)$/.test(variant) && !platformNames.has(variant)) {
            collector.add('ARCHIVE_UNDECLARED_ENTRY', `MCP 平台配置 ${path} 对应的平台未在 platforms 中声明。`, path);
          }
        }
      }
      for (const platform of manifest.platforms) {
        const scoped = `mcp/${name}/server.${platform.os}-${platform.arch}.json`;
        const selected = this.entries.has(scoped) ? scoped : common;
        try {
          validateMcp(
            this.bytes(selected, 'MCP_CONFIG_MISSING', `平台 ${platform.os}-${platform.arch} 缺少 MCP 入口配置（${scoped} 或 ${common}）。`),
            name, platform, manifest, resolveMode, resolveDir, selected,
          );
        } catch (error) {
          captureDiagnostic(collector, error, 'MCP_CONFIG_INVALID', selected);
        }
      }
    }
    collector.throwIfAny();
    return manifest;
  }
}

function parents(path: string): string[] {
  const result: string[] = [];
  let cursor = posix.dirname(path);
  while (cursor !== '.') { result.push(cursor); cursor = posix.dirname(cursor); }
  return result;
}

async function scanTar(path: string, index: Index, signal: AbortSignal): Promise<void> {
  const parser = new Parser({ strict: true, maxMetaEntrySize: descriptorLimit, maxDecompressionRatio: 100000 });
  let ended = false;
  let failure: unknown;
  parser.on('end', () => { ended = true; });
  parser.on('error', error => { failure = error; });
  parser.on('entry', (entry: ReadEntry) => {
    if (failure) return;
    try {
      const type = entry.type === 'File' || entry.type === 'OldFile' ? 'file' :
        entry.type === 'Directory' ? 'directory' : entry.type === 'SymbolicLink' ? 'link' : undefined;
      if (!type || entry.invalid || entry.unsupported) {
        throw invalidAt('ARCHIVE_CORRUPT', 'TAR 包含不受支持的条目类型或损坏头。', entry.path?.slice(0, 200));
      }
      // PAX 只接受归档定位所需元数据，不让额外键改变安装端对条目的解释。
      for (const pax of [entry.extended, entry.globalExtended]) {
        if (pax && Object.keys(pax).some(key =>
          !['global', 'path', 'linkpath', 'mtime', 'atime', 'ctime', 'size'].includes(key))) {
          throw invalidAt('ARCHIVE_CORRUPT', 'TAR PAX 包含不受支持的扩展元数据键。', entry.path?.slice(0, 200));
        }
      }
      const name = cleanPath(entry.path, type === 'directory');
      const collector = index.add(name, type, entry.mode ?? 0o644, entry.size);
      if (type === 'link') {
        index.setTarLink(name, entry.linkpath ?? '');
      }
      // Parser 的 entry 回调异步交付正文；将校验错误传回外层扫描循环统一终止。
      entry.on('data', (chunk: Buffer) => { try { collector.append(chunk); } catch (error) { failure = error; } });
      entry.on('end', () => { try { collector.end(); } catch (error) { failure = error; } });
      entry.resume();
    } catch (error) { failure = error; entry.resume(); }
  });
  const stream = createReadStream(path).pipe(createGunzip());
  let total = 0;
  try {
    for await (const chunk of stream) {
      if (signal.aborted) throw signal.reason;
      total += chunk.length;
      if (total > totalLimit + entryLimit * 512) {
        throw oversizedPackage([{ code: 'ARCHIVE_TOO_LARGE', message: 'TAR 解压总大小超过限制。' }]);
      }
      parser.write(chunk);
      if (failure) throw failure;
    }
    parser.end();
    if (failure || !ended) throw failure ?? invalidAt('ARCHIVE_CORRUPT', 'TAR.GZ 归档流不完整或损坏。');
  } finally { stream.destroy(); }
}

function nextEntry(zip: ZipFile): Promise<Entry | null> {
  return new Promise((resolve, reject) => {
    const cleanup = () => { zip.off('entry', onEntry); zip.off('end', onEnd); zip.off('error', onError); };
    const onEntry = (entry: Entry) => { cleanup(); resolve(entry); };
    const onEnd = () => { cleanup(); resolve(null); };
    const onError = (error: Error) => { cleanup(); reject(error); };
    zip.once('entry', onEntry);
    zip.once('end', onEnd);
    zip.once('error', onError);
    zip.readEntry();
  });
}

function entryStream(zip: ZipFile, entry: Entry): Promise<NodeJS.ReadableStream> {
  return new Promise((resolve, reject) => zip.openReadStream(entry, (error, stream) =>
    error ? reject(error) : resolve(stream)));
}

async function scanZip(path: string, index: Index, signal: AbortSignal): Promise<void> {
  const zip = await openPromise(path, { lazyEntries: true, validateEntrySizes: true, strictFileNames: true });
  try {
    if (zip.entryCount > entryLimit) {
      throw oversizedPackage([{ code: 'ARCHIVE_TOO_MANY_ENTRIES', message: `ZIP 条目数超过上限（${entryLimit}）。` }]);
    }
    let count = 0;
    while (true) {
      if (signal.aborted) throw signal.reason;
      const entry = await nextEntry(zip);
      if (!entry) break;
      count++;
      // 非 ASCII 文件名必须有 UTF-8 标志或 CRC 匹配的 Unicode 路径字段，拒绝依赖本机编码猜测。
      const unicodeName = entry.extraFields.some(field => field.id === 0x7075 && field.data.length >= 5 &&
        field.data[0] === 1 && field.data.readUInt32LE(1) === crc32(entry.fileNameRaw));
      if (entry.isEncrypted() || ![0, 8].includes(entry.compressionMethod) ||
        (entry.generalPurposeBitFlag & 0x40) !== 0 ||
        (!(entry.generalPurposeBitFlag & 0x800) && !unicodeName &&
          entry.fileNameRaw.some(byte => byte > 0x7f))) {
        throw invalidAt('ARCHIVE_CORRUPT', 'ZIP 条目加密、压缩方式不支持或文件名编码非 UTF-8。', entry.fileName.slice(0, 200));
      }
      const mode = entry.externalFileAttributes >>> 16;
      const fileType = mode & 0o170000;
      const directory = entry.fileName.endsWith('/');
      const type = fileType === 0o120000 ? 'link' : directory || fileType === 0o040000 ? 'directory' :
        fileType === 0 || fileType === 0o100000 ? 'file' : undefined;
      if (!type || (type === 'directory') !== directory) {
        throw invalidAt('ARCHIVE_CORRUPT', 'ZIP 条目类型与目录尾斜杠不一致。', entry.fileName.slice(0, 200));
      }
      const collector = index.add(entry.fileName, type, mode, entry.uncompressedSize);
      if (type !== 'directory') {
        let crc = 0;
        for await (const chunk of await entryStream(zip, entry)) {
          if (signal.aborted) throw signal.reason;
          const bytes = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
          collector.append(bytes);
          crc = crc32(bytes, crc);
        }
        // central directory 声明不足以证明文件完整，按实际解压字节再核对 CRC。
        if (crc !== entry.crc32) {
          throw invalidAt('ARCHIVE_CORRUPT', 'ZIP 条目解压 CRC-32 校验失败。', entry.fileName.slice(0, 200));
        }
      }
      collector.end();
    }
    if (count !== zip.entryCount) throw invalidAt('ARCHIVE_CORRUPT', 'ZIP 条目数与目录声明不一致。');
  } finally { zip.close(); }
}

/** 读取单个已核实路径的受限图标字节；用于候选图标缓存超预算时的精确兜底重读。 */
async function readSingleArchiveFile(path: string, declared: 'zip' | 'tar_gzip', target: string, signal: AbortSignal): Promise<Buffer | null> {
  if (declared === 'zip') {
    const zip = await openPromise(path, { lazyEntries: true, validateEntrySizes: true, strictFileNames: true });
    try {
      while (true) {
        if (signal.aborted) throw signal.reason;
        const entry = await nextEntry(zip);
        if (!entry) return null;
        if (entry.fileName !== target) continue;
        if (entry.uncompressedSize > ICON_MAX_BYTES) {
          throw invalidAt('ICON_TOO_LARGE', '插件图标不能超过 256 KiB。', target);
        }
        const chunks: Buffer[] = [];
        let total = 0;
        for await (const chunk of await entryStream(zip, entry)) {
          if (signal.aborted) throw signal.reason;
          const bytes = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
          total += bytes.length;
          if (total > ICON_MAX_BYTES) throw invalidAt('ICON_TOO_LARGE', '插件图标不能超过 256 KiB。', target);
          chunks.push(bytes);
        }
        return Buffer.concat(chunks);
      }
    } finally { zip.close(); }
  }
  const parser = new Parser({ strict: true, maxMetaEntrySize: descriptorLimit, maxDecompressionRatio: 100000 });
  let found: Buffer[] | null = null;
  let failure: unknown;
  parser.on('error', error => { failure = error; });
  parser.on('entry', (entry: ReadEntry) => {
    if (failure) { entry.resume(); return; }
    const name = entry.path.endsWith('/') ? entry.path.slice(0, -1) : entry.path;
    if (name !== target) { entry.resume(); return; }
    if (entry.size > ICON_MAX_BYTES) {
      failure = invalidAt('ICON_TOO_LARGE', '插件图标不能超过 256 KiB。', target);
      entry.resume();
      return;
    }
    const chunks: Buffer[] = [];
    let total = 0;
    entry.on('data', (chunk: Buffer) => {
      total += chunk.length;
      if (total > ICON_MAX_BYTES) {
        failure = invalidAt('ICON_TOO_LARGE', '插件图标不能超过 256 KiB。', target);
        return;
      }
      chunks.push(Buffer.from(chunk));
    });
    entry.on('end', () => { found = chunks; });
    entry.resume();
  });
  const stream = createReadStream(path).pipe(createGunzip());
  try {
    for await (const chunk of stream) {
      if (signal.aborted) throw signal.reason;
      parser.write(chunk);
      if (failure) throw failure;
    }
    parser.end();
    if (failure) throw failure;
    return found ? Buffer.concat(found) : null;
  } finally { stream.destroy(); }
}

/** 扫描归档并提取通过安全校验的插件图标（v3 强制校验，v2 安全回退提取）。 */
export async function scanArchiveAssets(path: string, declared: 'zip' | 'tar_gzip', signal: AbortSignal): Promise<ScannedArchive> {
  const file = await open(path, 'r');
  let header: Buffer;
  try {
    header = Buffer.alloc(4);
    await file.read(header, 0, 4, 0);
  } finally { await file.close(); }
  if (declared === 'zip' ? !header.equals(Buffer.from([0x50, 0x4b, 0x03, 0x04])) :
    header[0] !== 0x1f || header[1] !== 0x8b) {
    throw invalidAt('ARCHIVE_MAGIC_INVALID', `归档文件头与声明格式（${declared}）不匹配。`);
  }
  const index = new Index();
  try {
    if (declared === 'zip') await scanZip(path, index, signal);
    else await scanTar(path, index, signal);
    const manifest = index.finish();

    let extractedIcon: ExtractedIcon | undefined;
    if (manifest.icon) {
      const entry = index.entries.get(manifest.icon);
      const bytes = entry?.chunks ? Buffer.concat(entry.chunks) : await readSingleArchiveFile(path, declared, manifest.icon, signal);
      if (!bytes) throw invalidAt('ICON_FILE_MISSING', `声明的顶层图标文件不存在：${manifest.icon}。`, manifest.icon);
      const iconCheck = validateIcon(manifest.icon, bytes);
      if (!iconCheck.ok) throw invalidAt(iconCheck.code, iconCheck.message, manifest.icon);
      extractedIcon = { ...iconCheck.icon, bytes };
    } else {
      // 兼容存量 v2 包：若 UI 入口图标属于受支持安全格式则顺带提取；不支持的老格式静默跳过，不阻断旧包上传。
      const fallbackPath = fallbackV2IconPath(manifest);
      if (fallbackPath && iconExtension(fallbackPath)) {
        const entry = index.entries.get(fallbackPath);
        if (entry?.type === 'file' && entry.size > 0 && entry.size <= ICON_MAX_BYTES) {
          const bytes = entry.chunks ? Buffer.concat(entry.chunks) : await readSingleArchiveFile(path, declared, fallbackPath, signal);
          if (bytes) {
            const iconCheck = validateIcon(fallbackPath, bytes);
            if (iconCheck.ok) extractedIcon = { ...iconCheck.icon, bytes };
          }
        }
      }
    }
    return { manifest, ...(extractedIcon ? { icon: extractedIcon } : {}) };
  } catch (error) {
    if (error instanceof PluginError) throw error;
    if (signal.aborted) throw signal.reason;
    if (error instanceof Error && 'code' in error &&
        ['EIO', 'ENOSPC', 'EACCES', 'EPERM', 'ENOENT', 'EMFILE'].includes(String(error.code))) {
      throw new PluginError(503, 'PACKAGE_STORAGE_UNAVAILABLE');
    }
    throw invalidPackage();
  }
}

/** 先核对声明格式与魔数，再流式扫描；保留仅返回清单的轻量入口供现有调用方使用。 */
export async function scanArchive(path: string, declared: 'zip' | 'tar_gzip', signal: AbortSignal): Promise<PluginManifest> {
  return (await scanArchiveAssets(path, declared, signal)).manifest;
}
