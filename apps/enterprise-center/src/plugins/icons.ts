import { createHash } from 'node:crypto';

export type IconExt = 'png' | 'webp' | 'svg';
export type IconMime = 'image/png' | 'image/webp' | 'image/svg+xml';

export type ValidatedIcon = {
  path: string;
  ext: IconExt;
  mime: IconMime;
  sha256: string;
  size: number;
};

export type IconValidationCode = 'ICON_TOO_LARGE' | 'ICON_FORMAT_INVALID' | 'ICON_SVG_UNSAFE';

export type IconValidationResult =
  | { ok: true; icon: ValidatedIcon }
  | { ok: false; code: IconValidationCode; message: string };

export const ICON_MAX_BYTES = 256 * 1024;

const PNG_MAGIC = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

const FORBIDDEN_SVG_DECLARATION = /<!\s*(?:doctype|entity|element|attlist)\b/i;
const FORBIDDEN_SVG_ELEMENT =
  /<\s*(?:[a-z0-9_-]+:)?(?:script|foreignobject|iframe|object|embed|applet|base|meta|link|audio|video|canvas|form|input|button|textarea|select|animate|animatetransform|animatemotion|set)\b/i;
const FORBIDDEN_EVENT_ATTR = /(?:^|[\s/])on[a-z0-9_-]*\s*=/i;
const FORBIDDEN_PROTOCOL = /\b(?:javascript|vbscript|data)\s*:/i;
const FORBIDDEN_CSS_IMPORT = /@import\b|expression\s*\(/i;
const REFERENCE_ATTR = /(?:^|[\s/])(?:[a-z0-9_-]+:)?(?:href|src)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))/gi;
const CSS_URL_CALL = /url\s*\(\s*(?:"([^"]*)"|'([^']*)'|([^)]*))\s*\)/gi;

/** 提取受支持的图标扩展名；仅允许 png / webp / svg。 */
export function iconExtension(path: string): IconExt | null {
  const lower = path.toLowerCase();
  if (lower.endsWith('.png')) return 'png';
  if (lower.endsWith('.webp')) return 'webp';
  if (lower.endsWith('.svg')) return 'svg';
  return null;
}

/** 解码常见 XML 数字/命名实体，防止通过实体编码绕过事件或协议检查。 */
function decodeXmlEntities(input: string): string {
  return input.replace(/&(?:#x([0-9a-fA-F]+)|#([0-9]+)|(amp|lt|gt|quot|apos|colon|tab|newline));/gi,
    (match, hex: string | undefined, dec: string | undefined, named: string | undefined) => {
      if (hex !== undefined) {
        const code = Number.parseInt(hex, 16);
        return Number.isFinite(code) && code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : match;
      }
      if (dec !== undefined) {
        const code = Number.parseInt(dec, 10);
        return Number.isFinite(code) && code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : match;
      }
      switch (named?.toLowerCase()) {
        case 'amp': return '&';
        case 'lt': return '<';
        case 'gt': return '>';
        case 'quot': return '"';
        case 'apos': return "'";
        case 'colon': return ':';
        case 'tab': return '\t';
        case 'newline': return '\n';
        default: return match;
      }
    });
}

/** 剥离可选 UTF-8 BOM、XML 声明与注释后检查是否存在合法 <svg> 根与闭合标签。 */
function hasSvgRoot(text: string): boolean {
  let cursor = text.startsWith('\uFEFF') ? text.slice(1) : text;
  while (true) {
    cursor = cursor.trimStart();
    if (cursor.startsWith('<?xml')) {
      const end = cursor.indexOf('?>');
      if (end < 0) return false;
      cursor = cursor.slice(end + 2);
      continue;
    }
    if (cursor.startsWith('<!--')) {
      const end = cursor.indexOf('-->');
      if (end < 0) return false;
      cursor = cursor.slice(end + 3);
      continue;
    }
    break;
  }
  return /^<svg(?=[\s/>])/i.test(cursor) && /<\/svg\s*>/i.test(cursor);
}

/** 静态检查 SVG 内容安全边界；与 Runtime Host 侧 `icon.rs` 保持同等拒绝规则。 */
function validateSvg(bytes: Buffer): { ok: true } | { ok: false; code: IconValidationCode; message: string } {
  if (bytes.includes(0)) return { ok: false, code: 'ICON_FORMAT_INVALID', message: 'SVG 图标包含非法空字节。' };
  let raw: string;
  try {
    raw = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  } catch {
    return { ok: false, code: 'ICON_FORMAT_INVALID', message: 'SVG 图标不是有效的 UTF-8 文本。' };
  }
  if (FORBIDDEN_SVG_DECLARATION.test(raw)) {
    return { ok: false, code: 'ICON_SVG_UNSAFE', message: 'SVG 图标禁止包含 DOCTYPE 或实体声明。' };
  }
  if (!hasSvgRoot(raw)) {
    return { ok: false, code: 'ICON_FORMAT_INVALID', message: 'SVG 图标缺少有效的 <svg> 根元素。' };
  }
  if (FORBIDDEN_SVG_ELEMENT.test(raw)) {
    return { ok: false, code: 'ICON_SVG_UNSAFE', message: 'SVG 图标包含不安全的脚本、外部嵌入或动画元素。' };
  }
  const decoded = decodeXmlEntities(raw);
  if (FORBIDDEN_SVG_ELEMENT.test(decoded)) {
    return { ok: false, code: 'ICON_SVG_UNSAFE', message: 'SVG 图标包含编码后的不安全元素。' };
  }
  if (FORBIDDEN_EVENT_ATTR.test(raw) || FORBIDDEN_EVENT_ATTR.test(decoded)) {
    return { ok: false, code: 'ICON_SVG_UNSAFE', message: 'SVG 图标禁止包含内联事件属性（on*）。' };
  }
  const collapsed = Array.from(decoded).filter(ch => (ch.codePointAt(0) ?? 0) > 0x20).join('');
  if (FORBIDDEN_PROTOCOL.test(decoded) || FORBIDDEN_PROTOCOL.test(collapsed)) {
    return { ok: false, code: 'ICON_SVG_UNSAFE', message: 'SVG 图标禁止包含 javascript/vbscript/data 协议引用。' };
  }
  if (FORBIDDEN_CSS_IMPORT.test(decoded)) {
    return { ok: false, code: 'ICON_SVG_UNSAFE', message: 'SVG 图标禁止包含 @import 或 CSS expression。' };
  }
  for (const source of [raw, decoded]) {
    REFERENCE_ATTR.lastIndex = 0;
    let match: RegExpExecArray | null;
    while ((match = REFERENCE_ATTR.exec(source)) !== null) {
      const value = (match[1] ?? match[2] ?? match[3] ?? '').trim();
      if (!value.startsWith('#')) {
        return { ok: false, code: 'ICON_SVG_UNSAFE', message: 'SVG 图标的 href/src 属性仅允许引用内部锚点（#id）。' };
      }
    }
    CSS_URL_CALL.lastIndex = 0;
    while ((match = CSS_URL_CALL.exec(source)) !== null) {
      const value = (match[1] ?? match[2] ?? match[3] ?? '').trim();
      if (!value.startsWith('#')) {
        return { ok: false, code: 'ICON_SVG_UNSAFE', message: 'SVG 图标的 url(...) 仅允许引用内部锚点（#id）。' };
      }
    }
  }
  return { ok: true };
}

/** 校验插件图标扩展名、体积、魔数或 SVG 静态安全；通过后返回规范 MIME 与内容摘要。 */
export function validateIcon(path: string, bytes: Buffer): IconValidationResult {
  const ext = iconExtension(path);
  if (!ext) {
    return { ok: false, code: 'ICON_FORMAT_INVALID', message: '插件图标仅支持 .png、.webp 或 .svg 格式。' };
  }
  if (bytes.length === 0) {
    return { ok: false, code: 'ICON_FORMAT_INVALID', message: '插件图标文件不能为空。' };
  }
  if (bytes.length > ICON_MAX_BYTES) {
    return { ok: false, code: 'ICON_TOO_LARGE', message: '插件图标不能超过 256 KiB。' };
  }

  let mime: IconMime;
  if (ext === 'png') {
    if (bytes.length < PNG_MAGIC.length || !bytes.subarray(0, PNG_MAGIC.length).equals(PNG_MAGIC)) {
      return { ok: false, code: 'ICON_FORMAT_INVALID', message: 'PNG 图标文件头校验失败。' };
    }
    mime = 'image/png';
  } else if (ext === 'webp') {
    if (bytes.length < 12 || bytes.subarray(0, 4).toString('ascii') !== 'RIFF' ||
        bytes.subarray(8, 12).toString('ascii') !== 'WEBP') {
      return { ok: false, code: 'ICON_FORMAT_INVALID', message: 'WebP 图标文件头校验失败。' };
    }
    mime = 'image/webp';
  } else {
    const svgCheck = validateSvg(bytes);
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
