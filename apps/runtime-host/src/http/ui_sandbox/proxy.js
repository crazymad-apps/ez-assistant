// 受信任静态中转：只转发绑定的父/子 Window，并为单次页面工具调用标记真实点击。
(() => {
  "use strict";
  const max_html_bytes = 2 * 1024 * 1024;
  const max_message_bytes = 256 * 1024;
  const encoder = new TextEncoder();
  let child = null;
  let retired = false;
  let loaded = false;
  let gesture_channel = null;
  let click_nonce = null;
  let active_click = null;
  let inspect_nonce = null;
  const pending_inspects = new Set();

  function domains(values, websocket = false) {
    if (values === undefined) return [];
    if (!Array.isArray(values) || values.length > 32) throw new Error("invalid CSP domains");
    return values.map((value) => {
      if (typeof value !== "string" || value.length > 2048 || /[\s'"<>;&\\]/.test(value)) throw new Error("invalid origin");
      const url = new URL(value);
      if ((url.protocol !== "https:" && !(websocket && url.protocol === "wss:")) || url.username || url.password || url.search || url.hash || (url.pathname !== "/" && url.pathname !== "")) throw new Error("invalid origin");
      return url.origin;
    });
  }

  function policy(csp = {}) {
    if (!csp || typeof csp !== "object" || Array.isArray(csp)) throw new Error("invalid CSP");
    const resources = domains(csp.resourceDomains).join(" ");
    const connections = domains(csp.connectDomains, true).join(" ") || "'none'";
    const frames = domains(csp.frameDomains).join(" ") || "'none'";
    const base = domains(csp.baseUriDomains).join(" ") || "'none'";
    return `default-src 'none'; script-src 'unsafe-inline' ${resources}; style-src 'unsafe-inline' ${resources}; img-src data: blob: ${resources}; media-src data: blob: ${resources}; font-src data: ${resources}; connect-src ${connections}; frame-src ${frames}; object-src 'none'; base-uri ${base}; form-action 'none'`;
  }

  function retire() {
    if (retired) return;
    retired = true;
    pending_inspects.clear();
    window.parent.postMessage({ jsonrpc: "2.0", method: "ez-assistant/notifications/retired", params: {} }, "*");
    child?.remove();
    window.removeEventListener("message", receive);
  }

  function receive(event) {
    if (retired || (event.source !== window.parent && event.source !== child?.contentWindow)) return;
    const message = event.data;
    if (!message || message.jsonrpc !== "2.0") return;
    const from_parent = event.source === window.parent;
    if (message.method === "ui/notifications/sandbox-resource-ready") {
      if (!from_parent || child) return;
      try {
        const html = message.params?.html;
        if (typeof html !== "string" || encoder.encode(html).length > max_html_bytes) throw new Error("HTML limit");
        const csp = policy(message.params.csp);
        child = document.createElement("iframe");
        child.title = "应用内容";
        child.sandbox = "allow-scripts";
        child.referrerPolicy = "no-referrer";
        child.allow = "camera 'none'; microphone 'none'; geolocation 'none'; clipboard-write 'none'";
        // 第一加载后任何导航都撤销实例；不把新文档接到原 AppBridge。
        child.addEventListener("load", () => { if (loaded) retire(); else loaded = true; });
        const channel = message.params.ez_assistant_gesture_channel;
        if (typeof channel === "string" && /^\d+(?:-\d+){3}$/.test(channel) && channel.length <= 43) {
          gesture_channel = channel;
          click_nonce = crypto.getRandomValues(new Uint32Array(4)).join("-");
        }
        inspect_nonce = crypto.getRandomValues(new Uint32Array(4)).join("-");
        // 先安装监听再移除脚本，nonce 留在闭包中，业务脚本无法伪造点击证明或伪造页面采集响应。
        const lifecycle = `<script>(() => {
          const send = window.parent.postMessage.bind(window.parent);
          const nonce = ${JSON.stringify(click_nonce)};
          const inspectNonce = ${JSON.stringify(inspect_nonce)};
          document.currentScript.remove();
          window.addEventListener('pagehide', () => send({jsonrpc:'2.0',method:'ez-assistant/notifications/retired',params:{}}, '*'), {capture:true,once:true});
          const SENSITIVE_FIELD = /password|passwd|secret|api[_-]?key|access[_-]?token|private[_-]?key|bearer|authorization|credential/i;
          const JWT_RE = /eyJ[A-Za-z0-9_-]{6,}\\.[A-Za-z0-9_-]{4,}(?:\\.[A-Za-z0-9_-]*)?/g;
          const SECRET_RE = /\\b(?:sk-[A-Za-z0-9_-]{12,}|ghp_[A-Za-z0-9]{16,}|gho_[A-Za-z0-9]{16,}|AKIA[0-9A-Z]{16}|Bearer\\s+[A-Za-z0-9._-]{12,})/gi;
          function clean(text, max) {
            if (typeof text !== 'string') return '';
            const normalized = text.replace(/\\s+/g, ' ').trim();
            if (!normalized) return '';
            const redacted = normalized.replace(JWT_RE, '[REDACTED_JWT]').replace(SECRET_RE, '[REDACTED_SECRET]');
            return redacted.length > max ? redacted.slice(0, max - 1) + '…' : redacted;
          }
          function isHidden(el) {
            if (!el || el.nodeType !== 1) return true;
            if (el.hidden || el.getAttribute('aria-hidden') === 'true') return true;
            const style = window.getComputedStyle(el);
            if (!style || style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') return true;
            const rect = el.getBoundingClientRect();
            return rect.width <= 0 && rect.height <= 0;
          }
          function inViewport(el) {
            try {
              const rect = el.getBoundingClientRect();
              const vh = window.innerHeight || document.documentElement.clientHeight || 800;
              const vw = window.innerWidth || document.documentElement.clientWidth || 1200;
              return rect.bottom > 0 && rect.top < vh && rect.right > 0 && rect.left < vw;
            } catch { return false; }
          }
          function isSensitiveEl(el) {
            if (!el || el.nodeType !== 1) return false;
            if (el.closest && el.closest('[data-sensitive]')) return true;
            const type = (el.getAttribute('type') || '').toLowerCase();
            if (type === 'password') return true;
            const ac = (el.getAttribute('autocomplete') || '').toLowerCase();
            if (ac.includes('password') || ac.includes('cc-') || ac === 'one-time-code') return true;
            const hint = [el.getAttribute('name'), el.id, el.getAttribute('aria-label'), el.getAttribute('placeholder')].filter(Boolean).join(' ');
            return SENSITIVE_FIELD.test(hint);
          }
          function fieldLabel(el) {
            if (el.id) {
              const lbl = document.querySelector('label[for="' + CSS.escape(el.id) + '"]');
              if (lbl) { const t = clean(lbl.textContent, 80); if (t) return t; }
            }
            const parentLbl = el.closest && el.closest('label');
            if (parentLbl) { const t = clean(parentLbl.textContent, 80); if (t) return t; }
            return clean(el.getAttribute('aria-label') || el.getAttribute('placeholder') || el.getAttribute('name') || el.id || el.tagName.toLowerCase(), 80);
          }
          function safeImgSrc(img) {
            const raw = img.currentSrc || img.getAttribute('src') || '';
            if (!raw || raw.startsWith('data:') || raw.startsWith('blob:')) return undefined;
            if (/^https?:\\/\\//i.test(raw)) return raw.length > 300 ? raw.slice(0, 300) : raw;
            return undefined;
          }
          function collectDomSnapshot() {
            const activeTabs = [];
            const seenTabs = new Set();
            const headings = [];
            const seenHeadings = new Set();
            const forms = [];
            const items = [];
            const seenItems = new Set();
            let truncated = false;
            const loading = Boolean(document.querySelector('[aria-busy="true"], [role="progressbar"]'));
            try {
              const tabNodes = document.querySelectorAll('[role="tab"][aria-selected="true"], [aria-current="page"], [aria-current="true"], button.active, a.active, .tab.active, .chip.active, .tag.active, [data-active="true"], [data-state="active"]');
              for (let i = 0; i < tabNodes.length && activeTabs.length < 12; i++) {
                const el = tabNodes[i];
                if (isHidden(el) || isSensitiveEl(el)) continue;
                const t = clean(el.innerText || el.textContent, 80);
                if (t && !seenTabs.has(t)) { seenTabs.add(t); activeTabs.push(t); }
              }
            } catch {}
            try {
              const headingNodes = document.querySelectorAll('h1, h2, h3, [role="heading"]');
              for (let i = 0; i < headingNodes.length && headings.length < 15; i++) {
                const el = headingNodes[i];
                if (isHidden(el) || isSensitiveEl(el)) continue;
                const t = clean(el.innerText || el.textContent, 120);
                if (t && !seenHeadings.has(t)) { seenHeadings.add(t); headings.push(t); }
              }
            } catch {}
            try {
              const formNodes = document.querySelectorAll('input, textarea, select');
              for (let i = 0; i < formNodes.length && forms.length < 25; i++) {
                const el = formNodes[i];
                const tag = el.tagName.toLowerCase();
                const type = tag === 'input' ? (el.getAttribute('type') || 'text').toLowerCase() : tag;
                if (type === 'hidden' || type === 'submit' || type === 'button' || type === 'reset' || isHidden(el)) continue;
                const sensitive = isSensitiveEl(el);
                let val = '';
                if (sensitive) {
                  val = el.value ? '[REDACTED]' : '';
                } else if (type === 'checkbox' || type === 'radio') {
                  val = el.checked ? 'checked' : 'unchecked';
                } else if (tag === 'select') {
                  const opt = el.options && el.options[el.selectedIndex];
                  val = clean(opt ? (opt.text || opt.value) : el.value, 200);
                } else {
                  val = clean(el.value || '', 400);
                }
                const placeholder = clean(el.getAttribute('placeholder') || '', 100) || undefined;
                forms.push({ label: fieldLabel(el) || type, field_type: type, value: val, ...(placeholder ? { placeholder } : {}) });
              }
            } catch {}
            try {
              const itemSelector = 'article, figure, [role="listitem"], [role="row"], [class*="card" i], [class*="item" i], li';
              const candidates = document.querySelectorAll(itemSelector);
              const limit = Math.min(candidates.length, 300);
              for (let i = 0; i < limit; i++) {
                const el = candidates[i];
                if (isHidden(el) || isSensitiveEl(el)) continue;
                if (el.querySelectorAll(itemSelector).length > 6) continue;
                const img = el.querySelector('img');
                const titleEl = el.querySelector('h1, h2, h3, h4, figcaption, strong, [class*="title" i], [class*="name" i]');
                const rawText = clean(el.innerText || el.textContent, 360);
                let title = titleEl ? clean(titleEl.innerText || titleEl.textContent, 140) : '';
                if (!title && rawText) title = clean(rawText.split(/[\\n\\r]+/)[0] || rawText, 140);
                if (!title && img) title = clean(img.alt || img.title || '', 140);
                if (!title) continue;
                let detail = '';
                if (rawText && rawText !== title) {
                  const rest = rawText.startsWith(title) ? rawText.slice(title.length).trim() : rawText;
                  detail = clean(rest, 220);
                }
                const imageAlt = img ? clean(img.alt || '', 120) || undefined : undefined;
                const imageSrc = img ? safeImgSrc(img) : undefined;
                const dedupKey = title + '|' + (imageSrc || '');
                if (seenItems.has(dedupKey)) continue;
                seenItems.add(dedupKey);
                items.push({
                  title,
                  ...(detail ? { detail } : {}),
                  ...(imageAlt ? { image_alt: imageAlt } : {}),
                  ...(imageSrc ? { image_src: imageSrc } : {}),
                  in_viewport: inViewport(el),
                });
              }
              if (items.length === 0) {
                const imgs = document.querySelectorAll('img');
                for (let i = 0; i < imgs.length && items.length < 30; i++) {
                  const img = imgs[i];
                  if (isHidden(img)) continue;
                  const alt = clean(img.alt || img.title || '', 140);
                  const src = safeImgSrc(img);
                  if (!alt && !src) continue;
                  items.push({
                    title: alt || 'image',
                    ...(alt ? { image_alt: alt } : {}),
                    ...(src ? { image_src: src } : {}),
                    in_viewport: inViewport(img),
                  });
                }
              }
              items.sort((a, b) => Number(b.in_viewport) - Number(a.in_viewport));
              if (items.length > 30) { items.length = 30; truncated = true; }
            } catch {}
            let summaryText = '';
            try {
              const viewportParts = [];
              const otherParts = [];
              let visited = 0;
              const walker = document.createTreeWalker(document.body || document.documentElement, NodeFilter.SHOW_TEXT);
              let node;
              while ((node = walker.nextNode()) && visited < 500) {
                const parent = node.parentElement;
                if (!parent) continue;
                const tag = parent.tagName;
                if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'NOSCRIPT' || tag === 'TEMPLATE') continue;
                if (isHidden(parent) || isSensitiveEl(parent)) continue;
                const t = clean(node.nodeValue || '', 300);
                if (!t) continue;
                visited++;
                if (inViewport(parent)) viewportParts.push(t);
                else otherParts.push(t);
              }
              if (visited >= 500) truncated = true;
              const combined = viewportParts.concat(otherParts).join(' | ');
              if (combined.length > 4000) {
                summaryText = combined.slice(0, 3999) + '…';
                truncated = true;
              } else {
                summaryText = combined;
              }
            } catch {}
            return {
              captured_at_ms: Date.now(),
              loading,
              active_tabs: activeTabs,
              headings,
              forms,
              visible_items: items,
              summary_text: summaryText,
              truncated,
            };
          }
          window.addEventListener('message', event => {
            if (event.source !== window.parent) return;
            const msg = event.data;
            if (!msg || msg.jsonrpc !== '2.0' || msg.method !== 'ez-assistant/internal/inspect-page') return;
            if (!msg.params || msg.params.nonce !== inspectNonce) return;
            try {
              const snapshot = collectDomSnapshot();
              send({ jsonrpc: '2.0', method: 'ez-assistant/internal/inspect-page-result', params: { nonce: inspectNonce, id: msg.params.id, snapshot } }, '*');
            } catch {
              send({ jsonrpc: '2.0', method: 'ez-assistant/internal/inspect-page-result', params: { nonce: inspectNonce, id: msg.params.id, error: 'inspect_failed' } }, '*');
            }
          });
          if (nonce === null) return;
          const activation = navigator.userActivation;
          // WebKit 的跨源祖先在收到 postMessage 时可能没有激活态。在点击发生的 Window 取证，
          // 并在运行插件代码之前绑定浏览器原生 getter。
          const isActive = activation && Object.getOwnPropertyDescriptor(Object.getPrototypeOf(activation), 'isActive')?.get?.bind(activation);
          const defer = window.setTimeout.bind(window);
          let sequence = 0;
          window.addEventListener('click', event => {
            if (!event.isTrusted || !isActive?.()) return;
            const id = ++sequence;
            const notify = active => send({jsonrpc:'2.0',method:'ez-assistant/notifications/sandbox-click',params:{nonce,id,active}}, '*');
            notify(true);
            defer(() => notify(false), 0);
          }, true);
        })()<` + "/script>";
        // 自动高度由应用上报。预留滚动条宽度，避免临界高度下滚动条显隐改变排版，
        // 又触发 ResizeObserver 上报新高度；超出宿主高度上限时仍正常滚动。
        const layout = "<style>html{scrollbar-gutter:stable}</style>";
        child.srcdoc = `<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${csp.replaceAll('"', '&quot;')}">${layout}${lifecycle}${html}`;
        document.body.append(child);
      } catch { retire(); }
      return;
    }
    if (message.method === "ez-assistant/notifications/sandbox-click") {
      if (from_parent || click_nonce === null || message.params?.nonce !== click_nonce) return;
      const { id, active } = message.params;
      if (active === true) {
        active_click = { id, expires: performance.now() + 1000 };
      } else if (active_click?.id === id) {
        active_click = null;
      }
      return;
    }
    if (message.method === "ez-assistant/inspect-page" && "id" in message) {
      if (!from_parent) return;
      if (!child || !child.contentWindow || inspect_nonce === null) {
        window.parent.postMessage({ jsonrpc: "2.0", id: message.id, error: { code: -32000, message: "page_not_ready" } }, "*");
        return;
      }
      pending_inspects.add(message.id);
      child.contentWindow.postMessage({
        jsonrpc: "2.0",
        method: "ez-assistant/internal/inspect-page",
        params: { nonce: inspect_nonce, id: message.id },
      }, "*");
      return;
    }
    if (message.method === "ez-assistant/internal/inspect-page-result") {
      if (from_parent || inspect_nonce === null || message.params?.nonce !== inspect_nonce) return;
      const id = message.params.id;
      if (!pending_inspects.delete(id)) return;
      if (message.params.snapshot) {
        window.parent.postMessage({ jsonrpc: "2.0", id, result: { snapshot: message.params.snapshot } }, "*");
      } else {
        window.parent.postMessage({ jsonrpc: "2.0", id, error: { code: -32000, message: message.params.error || "inspect_failed" } }, "*");
      }
      return;
    }
    if (!child || (typeof message.method === "string" && message.method.startsWith("ui/notifications/sandbox-"))) return;
    try { if (encoder.encode(JSON.stringify(message)).length > max_message_bytes) { retire(); return; } } catch { retire(); return; }
    if (from_parent) {
      child.contentWindow.postMessage(message, "*");
      return;
    }
    if (message.method === "tools/call" && "id" in message && active_click) {
      if (performance.now() <= active_click.expires) {
        message.ez_assistant_gesture = gesture_channel;
      }
      active_click = null;
    }
    window.parent.postMessage(message, "*");
  }

  window.addEventListener("message", receive);
  window.addEventListener("pagehide", retire, { once: true });
  // 解析阶段 document.body 尚不存在；模块先安装监听，再在 DOM 可用时公布 ready。
  window.addEventListener("DOMContentLoaded", () => window.parent.postMessage({ jsonrpc: "2.0", method: "ui/notifications/sandbox-proxy-ready", params: {} }, "*"), { once: true });
})();
