// 受信任静态 HTML / 3D 场景预览沙箱代理：仅渲染父窗口传入的只读 HTML，不授予任何宿主工具或同源能力。
(() => {
  "use strict";
  const max_html_bytes = 4 * 1024 * 1024;
  const encoder = new TextEncoder();
  const script_close = "<" + "/script>";
  const inner_csp = [
    "default-src 'none'",
    "script-src 'unsafe-inline' 'unsafe-eval' https: blob: data:",
    "style-src 'unsafe-inline' https: data: blob:",
    "img-src data: blob: https:",
    "media-src data: blob: https:",
    "font-src data: https: blob:",
    "connect-src https: wss: data: blob:",
    "worker-src blob: data:",
    "child-src blob: data:",
    "frame-src blob: data: https:",
    "object-src 'none'",
    "base-uri 'none'",
    "form-action 'none'",
  ].join("; ");

  let child = null;

  function buildSrcdoc(raw) {
    const trimmed = raw.trim();
    const csp_meta = `<meta http-equiv="Content-Security-Policy" content="${inner_csp.replaceAll('"', "&quot;")}">`;
    const esc_script = `<script>(function(){addEventListener("keydown",function(e){if(e.key==="Escape"){try{parent.postMessage({type:"moki/html-preview-escape"},"*");}catch(_){}}});})();${script_close}`;
    // 裸 SVG 代码块包装成居中自适应画布，保证矢量图形完整呈现。
    if (/^<svg[\s>]/i.test(trimmed)) {
      return `<!doctype html><html lang="zh-CN"><head><meta charset="utf-8">${csp_meta}<style>html,body{margin:0;width:100%;height:100%;display:flex;align-items:center;justify-content:center;background:#ffffff;overflow:auto;}svg{max-width:100%;max-height:100%;height:auto;}</style>${esc_script}</head><body>${raw}</body></html>`;
    }
    const doctype_match = raw.match(/^\s*(<!doctype\s+[^>]*>)/i);
    if (/<head[\s>]/i.test(raw)) {
      // 将 CSP meta 置于 <head> 最前生效，同时保留用户脚本（含 importmap）顺序，再将 Escape 监听追加至 </head> 前。
      let out = raw.replace(/<head([^>]*)>/i, `<head$1><meta charset="utf-8">${csp_meta}`);
      if (/<\/head>/i.test(out)) {
        out = out.replace(/<\/head>/i, `${esc_script}</head>`);
      } else {
        out += esc_script;
      }
      return out;
    }
    if (/<html[\s>]/i.test(raw)) {
      return raw.replace(/<html([^>]*)>/i, `<html$1><head><meta charset="utf-8">${csp_meta}${esc_script}</head>`);
    }
    if (doctype_match) {
      const prefix = doctype_match[0];
      const rest = raw.slice(prefix.length);
      return `${prefix}<head><meta charset="utf-8">${csp_meta}${esc_script}</head>${rest}`;
    }
    return `<!doctype html><html><head><meta charset="utf-8">${csp_meta}${esc_script}</head><body>${raw}</body></html>`;
  }

  function mountHtml(html) {
    if (typeof html !== "string" || encoder.encode(html).length > max_html_bytes) return;
    if (child) {
      child.remove();
      child = null;
    }
    const frame = document.createElement("iframe");
    frame.title = "HTML 沙箱预览";
    frame.sandbox = "allow-scripts";
    frame.referrerPolicy = "no-referrer";
    frame.allow = "camera 'none'; microphone 'none'; geolocation 'none'; clipboard-write 'none'; payment 'none'; usb 'none'";
    frame.srcdoc = buildSrcdoc(html);
    child = frame;
    document.body.append(frame);
  }

  function receive(event) {
    const data = event.data;
    if (!data || typeof data !== "object") return;
    if (event.source === window.parent && data.type === "moki/html-preview-render") {
      mountHtml(data.html);
      return;
    }
    if (child && event.source === child.contentWindow && data.type === "moki/html-preview-escape") {
      window.parent.postMessage({ type: "moki/html-preview-escape" }, "*");
    }
  }

  function notifyReady() {
    window.parent.postMessage({ type: "moki/html-preview-ready" }, "*");
  }

  window.addEventListener("message", receive);
  window.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      window.parent.postMessage({ type: "moki/html-preview-escape" }, "*");
    }
  });
  if (document.readyState === "loading") {
    window.addEventListener("DOMContentLoaded", notifyReady, { once: true });
  } else {
    notifyReady();
  }
})();
