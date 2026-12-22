const FORBIDDEN_SVG_TAGS = new Set([
  "script",
  "foreignobject",
  "iframe",
  "object",
  "embed",
  "applet",
  "meta",
  "link",
]);

export function createResourceObjectUrl(base64: string, media_type: string): string {
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
  return URL.createObjectURL(new Blob([bytes], { type: media_type }));
}

export function isSvgPreview(name_or_path: string, text: string | null | undefined): text is string {
  if (typeof text !== "string") return false;
  const clean = name_or_path.split(/[?#]/, 1)[0] ?? name_or_path;
  if (!/\.svg$/i.test(clean)) return false;
  return /<svg[\s>]/i.test(text);
}

export function isHtmlPreview(name_or_path: string, text: string | null | undefined): text is string {
  if (typeof text !== "string" || !text.trim()) return false;
  const clean = name_or_path.split(/[?#]/, 1)[0] ?? name_or_path;
  return /\.(?:html|htm)$/i.test(clean);
}

export function isSpreadsheetPreview(name_or_path: string, text: string | null | undefined): text is string {
  if (typeof text !== "string" || !text.trim()) return false;
  const clean = name_or_path.split(/[?#]/, 1)[0] ?? name_or_path;
  return /\.(?:csv|tsv)$/i.test(clean);
}

export function extractHtmlPreviewTitle(html: string, fallback: string): string {
  const match = html.match(/<title[^>]*>([\s\S]*?)<\/title>/i);
  const raw = match?.[1]?.replace(/\s+/g, " ").trim();
  if (!raw) return fallback;
  return raw.length > 40 ? `${raw.slice(0, 40)}…` : raw;
}

export function isModel3DPreview(name_or_path: string, text: string | null | undefined): text is string {
  if (typeof text !== "string" || !text.trim()) return false;
  const clean = name_or_path.split(/[?#]/, 1)[0] ?? name_or_path;
  return /\.(?:stl|obj|gltf)$/i.test(clean);
}

export function isModel3DFileName(name_or_path: string): boolean {
  const clean = name_or_path.split(/[?#]/, 1)[0] ?? name_or_path;
  return /\.(?:stl|obj|glb|gltf)$/i.test(clean);
}

export function sanitizeSvgMarkup(raw: string): string {
  if (typeof DOMParser !== "undefined" && typeof XMLSerializer !== "undefined") {
    const parser = new DOMParser();
    const doc = parser.parseFromString(raw, "image/svg+xml");
    const root = doc.documentElement;
    if (root && root.localName.toLowerCase() === "svg" && !doc.querySelector("parsererror")) {
      if (!root.getAttribute("xmlns")) {
        root.setAttribute("xmlns", "http://www.w3.org/2000/svg");
      }
      ensureSvgDimensions(root);
      scrubSvgTree(root);
      return new XMLSerializer().serializeToString(root);
    }
  }
  return raw
    .replace(/<(script|foreignObject|iframe|object|embed|applet)\b[\s\S]*?<\/\1>/gi, "")
    .replace(/<(script|foreignObject|iframe|object|embed|applet|meta|link)\b[^>]*\/?>/gi, "")
    .replace(/\son[a-z]+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi, "")
    .replace(/\b(?:xlink:)?href\s*=\s*(?:"\s*(?:javascript|vbscript|data:text\/html)[^"]*"|'\s*(?:javascript|vbscript|data:text\/html)[^']*')/gi, "");
}

export function createSvgObjectUrl(raw: string): string {
  const sanitized = sanitizeSvgMarkup(raw);
  return URL.createObjectURL(new Blob([sanitized], { type: "image/svg+xml;charset=utf-8" }));
}

export function svgMarkupToBase64(raw: string): string {
  const sanitized = sanitizeSvgMarkup(raw);
  const bytes = new TextEncoder().encode(sanitized);
  let binary = "";
  for (let index = 0; index < bytes.length; index += 1) {
    binary += String.fromCharCode(bytes[index]!);
  }
  return btoa(binary);
}

function scrubSvgTree(root: Element): void {
  const elements = [root, ...Array.from(root.querySelectorAll("*"))];
  for (const element of elements) {
    if (FORBIDDEN_SVG_TAGS.has(element.localName.toLowerCase())) {
      element.remove();
      continue;
    }
    for (const attr of Array.from(element.attributes)) {
      const name = attr.name.toLowerCase();
      const value = attr.value.trim();
      if (name.startsWith("on")) {
        element.removeAttribute(attr.name);
        continue;
      }
      if (
        (name === "href" || name === "xlink:href" || name === "src" || name === "action" || name === "formaction")
        && /^(?:javascript|vbscript|data\s*:\s*text\/html)/i.test(value)
      ) {
        element.removeAttribute(attr.name);
        continue;
      }
      if (name === "style" && /(?:javascript:|expression\s*\(|@import|url\s*\(\s*['"]?\s*(?:https?:|\/\/|javascript:))/i.test(value)) {
        element.removeAttribute(attr.name);
      }
    }
  }
}

function ensureSvgDimensions(root: Element): void {
  const has_width = Boolean(root.getAttribute("width")?.trim());
  const has_height = Boolean(root.getAttribute("height")?.trim());
  if (has_width && has_height) return;
  const view_box = root.getAttribute("viewBox")?.trim().split(/[\s,]+/).map(Number);
  if (view_box && view_box.length === 4 && view_box.every(Number.isFinite) && view_box[2]! > 0 && view_box[3]! > 0) {
    if (!has_width) root.setAttribute("width", String(view_box[2]));
    if (!has_height) root.setAttribute("height", String(view_box[3]));
  } else {
    if (!has_width) root.setAttribute("width", "800");
    if (!has_height) root.setAttribute("height", "600");
  }
}
