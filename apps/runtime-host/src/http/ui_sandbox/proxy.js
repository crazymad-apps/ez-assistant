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
  const pending_acts = new Set();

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
    pending_acts.clear();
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
          const ALLOWED_KEYS = new Set(['Enter', 'Escape', 'Tab', 'ArrowDown', 'ArrowUp', 'ArrowLeft', 'ArrowRight', 'Space', ' ', 'Backspace']);
          let snapshotSeq = 0;
          let refMap = new Map();
          let highlightEl = null;
          let highlightTimer = null;
          let styleCache = null;
          let containerHiddenCache = null;
          function getStyle(el) {
            if (styleCache && styleCache.has(el)) return styleCache.get(el);
            const s = window.getComputedStyle(el);
            if (styleCache) styleCache.set(el, s);
            return s;
          }
          function clean(text, max) {
            if (typeof text !== 'string') return '';
            const normalized = text.replace(/\\s+/g, ' ').trim();
            if (!normalized) return '';
            const redacted = normalized.replace(JWT_RE, '[REDACTED_JWT]').replace(SECRET_RE, '[REDACTED_SECRET]');
            return redacted.length > max ? redacted.slice(0, max - 1) + '…' : redacted;
          }
          function isContainerHidden() {
            if (containerHiddenCache !== null) return containerHiddenCache;
            const w = window.innerWidth || document.documentElement?.clientWidth || 0;
            const h = window.innerHeight || document.documentElement?.clientHeight || 0;
            return w <= 0 && h <= 0;
          }
          const ITEM_CONTAINER_SELECTOR = 'article, figure, [role="listitem"], [role="row"], [class*="card" i], [class*="item" i], li';
          function isAncestryHidden(el) {
            if (!el || el.nodeType !== 1 || el === highlightEl) return true;
            if (el.hidden || el.getAttribute('aria-hidden') === 'true') return true;
            if (el.closest && el.closest('[hidden], [aria-hidden="true"]')) return true;
            const style = getStyle(el);
            if (!style || style.display === 'none' || style.visibility === 'hidden') return true;
            if (!isContainerHidden()) {
              const rect = el.getBoundingClientRect();
              return rect.width <= 0 && rect.height <= 0;
            }
            let cur = el.parentElement;
            for (let depth = 0; cur && depth < 12; depth++, cur = cur.parentElement) {
              const pStyle = getStyle(cur);
              if (pStyle && pStyle.display === 'none') return true;
            }
            return false;
          }
          function isHidden(el) {
            if (isAncestryHidden(el)) return true;
            const style = getStyle(el);
            return !style || style.opacity === '0';
          }
          function findItemContainer(el) {
            if (!el || !el.parentElement || !el.parentElement.closest) return null;
            let cur = el.parentElement.closest(ITEM_CONTAINER_SELECTOR);
            let best = null;
            for (let hops = 0; cur && hops < 4; hops++) {
              if (cur !== el && !isHidden(cur) && !isSensitiveEl(cur)) {
                const tag = cur.tagName.toLowerCase();
                if (tag === 'article' || tag === 'figure' || tag === 'li' || cur.getAttribute('role') === 'listitem' || cur.getAttribute('role') === 'row') {
                  return cur;
                }
                if (!best) best = cur;
              }
              cur = cur.parentElement && cur.parentElement.closest ? cur.parentElement.closest(ITEM_CONTAINER_SELECTOR) : null;
            }
            return best;
          }
          function extractItemTitle(container) {
            if (!container) return '';
            const titleEl = container.querySelector('h1, h2, h3, h4, figcaption, strong, [class*="title" i], [class*="name" i]');
            if (titleEl && !isSensitiveEl(titleEl)) {
              const t = clean(titleEl.innerText || titleEl.textContent, 64);
              if (t) return t;
            }
            const img = container.querySelector('img');
            if (img) {
              const alt = clean(img.alt || img.title || '', 64);
              if (alt) return alt;
            }
            const raw = clean(container.innerText || container.textContent, 120);
            if (raw) return clean(raw.split(/[\\n\\r]+/)[0] || raw, 64);
            return '';
          }
          function isHoverRevealControl(el) {
            if (!el || el.nodeType !== 1 || isAncestryHidden(el) || isSensitiveEl(el)) return false;
            const tag = el.tagName.toLowerCase();
            const role = (el.getAttribute('role') || '').toLowerCase();
            const isPrimary = tag === 'button' || (tag === 'a' && el.hasAttribute('href')) || role === 'button' || el.hasAttribute('data-action');
            if (!isPrimary) return false;
            const style = getStyle(el);
            if (!style || style.opacity !== '0') return false;
            if (!isContainerHidden()) {
              const rect = el.getBoundingClientRect();
              if (rect.width < 8 || rect.height < 8) return false;
            }
            return Boolean(findItemContainer(el));
          }
          function inViewport(el) {
            try {
              if (isContainerHidden()) return false;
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
              const esc = typeof CSS !== 'undefined' && typeof CSS.escape === 'function'
                ? CSS.escape(el.id)
                : String(el.id).replace(/["\\\\]/g, '\\\\$&');
              const lbl = document.querySelector('label[for="' + esc + '"]');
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
          function isSelectedEl(el) {
            const ariaSelected = el.getAttribute('aria-selected');
            if (ariaSelected === 'true') return true;
            if (ariaSelected === 'false') return false;
            const ariaPressed = el.getAttribute('aria-pressed');
            if (ariaPressed === 'true') return true;
            if (ariaPressed === 'false') return false;
            const ariaChecked = el.getAttribute('aria-checked');
            if (ariaChecked === 'true') return true;
            if (ariaChecked === 'false') return false;
            const ariaCurrent = el.getAttribute('aria-current');
            if (ariaCurrent && ariaCurrent !== 'false') return true;
            const tag = el.tagName.toLowerCase();
            const type = tag === 'input' ? (el.getAttribute('type') || '').toLowerCase() : '';
            if (type === 'checkbox' || type === 'radio') return Boolean(el.checked);
            if (el.getAttribute('data-active') === 'true' || el.getAttribute('data-state') === 'active') return true;
            if (el.classList && (el.classList.contains('active') || el.classList.contains('selected') || el.classList.contains('is-active'))) return true;
            return undefined;
          }
          function interactiveKind(el) {
            const tag = el.tagName.toLowerCase();
            const role = (el.getAttribute('role') || '').toLowerCase();
            if (tag === 'input') {
              const type = (el.getAttribute('type') || 'text').toLowerCase();
              return type === 'checkbox' || type === 'radio' ? type : 'input:' + type;
            }
            if (tag === 'textarea') return 'textarea';
            if (tag === 'select') return 'select';
            if (el.isContentEditable) return 'textbox';
            if (['tab', 'button', 'switch', 'checkbox', 'radio', 'combobox', 'option', 'menuitem', 'link'].includes(role)) return role;
            if (tag === 'a') return 'link';
            if (tag === 'button' || tag === 'summary') return 'button';
            return 'clickable';
          }
          function interactiveLabel(el) {
            const tag = el.tagName.toLowerCase();
            if (tag === 'input' || tag === 'textarea' || tag === 'select' || el.isContentEditable) {
              return fieldLabel(el) || tag;
            }
            const direct = clean(el.getAttribute('aria-label') || el.getAttribute('title') || el.innerText || el.textContent, 100);
            if (direct) return direct;
            const img = el.querySelector && el.querySelector('img');
            if (img) {
              const alt = clean(img.alt || img.title || '', 100);
              if (alt) return alt;
            }
            return '';
          }
          function interactiveValue(el) {
            const tag = el.tagName.toLowerCase();
            if (tag === 'input') {
              const type = (el.getAttribute('type') || 'text').toLowerCase();
              if (type === 'checkbox' || type === 'radio' || type === 'button' || type === 'submit' || type === 'reset') return undefined;
              return clean(el.value || '', 160);
            }
            if (tag === 'textarea') return clean(el.value || '', 160);
            if (tag === 'select') {
              const opt = el.options && el.options[el.selectedIndex];
              return clean(opt ? (opt.text || opt.value) : (el.value || ''), 120);
            }
            if (el.isContentEditable) return clean(el.innerText || el.textContent || '', 160);
            return undefined;
          }
          function collectInteractiveElements() {
            const primarySelector = 'button, input, textarea, select, a[href], summary, [contenteditable="true"], [role="button"], [role="tab"], [role="menuitem"], [role="option"], [role="checkbox"], [role="switch"], [role="radio"], [role="combobox"], [role="link"], [tabindex]:not([tabindex="-1"]), [data-action]';
            const cardSelector = 'article, figure, [class*="card" i], [class*="chip" i], [class*="tag" i], [class*="tab" i]';
            const seen = new Set();
            const raw = [];
            try {
              const nodes = document.querySelectorAll(primarySelector);
              const limit = Math.min(nodes.length, 240);
              for (let i = 0; i < limit; i++) {
                const el = nodes[i];
                if (seen.has(el) || isSensitiveEl(el)) continue;
                const hoverReveal = isHidden(el) ? isHoverRevealControl(el) : false;
                if (isHidden(el) && !hoverReveal) continue;
                const tag = el.tagName.toLowerCase();
                if (tag === 'input' && (el.getAttribute('type') || '').toLowerCase() === 'hidden') continue;
                const label = interactiveLabel(el);
                if (!label) continue;
                seen.add(el);
                const container = findItemContainer(el);
                const containerTitle = container ? extractItemTitle(container) : '';
                raw.push({
                  el,
                  kind: interactiveKind(el),
                  label,
                  containerTitle,
                  hoverReveal,
                  value: interactiveValue(el),
                  selected: isSelectedEl(el),
                  disabled: Boolean(el.disabled || el.getAttribute('aria-disabled') === 'true'),
                  in_viewport: inViewport(el),
                });
              }
              const labelCounts = new Map();
              for (let i = 0; i < raw.length; i++) {
                const key = raw[i].label;
                labelCounts.set(key, (labelCounts.get(key) || 0) + 1);
              }
              for (let i = 0; i < raw.length; i++) {
                const item = raw[i];
                if (!item.containerTitle) continue;
                const duplicateLabel = (labelCounts.get(item.label) || 0) > 1;
                if ((duplicateLabel || item.hoverReveal) && !item.label.includes(item.containerTitle)) {
                  item.label = clean(item.label + ' · ' + item.containerTitle, 100);
                }
              }
              const cardNodes = document.querySelectorAll(cardSelector);
              const cardLimit = Math.min(cardNodes.length, 160);
              for (let i = 0; i < cardLimit; i++) {
                const el = cardNodes[i];
                if (seen.has(el) || isHidden(el) || isSensitiveEl(el)) continue;
                const style = getStyle(el);
                if (!style || style.cursor !== 'pointer') continue;
                let hasCollectedChild = false;
                for (const s of seen) {
                  if (s !== el && el.contains(s)) { hasCollectedChild = true; break; }
                }
                if (hasCollectedChild) continue;
                const label = interactiveLabel(el);
                if (!label) continue;
                seen.add(el);
                raw.push({ el, kind: 'card', label, value: undefined, selected: isSelectedEl(el), disabled: false, in_viewport: inViewport(el) });
              }
            } catch {}
            raw.sort((a, b) => Number(b.in_viewport) - Number(a.in_viewport));
            const capped = raw.slice(0, 60);
            const nextMap = new Map();
            const out = [];
            for (let i = 0; i < capped.length; i++) {
              const item = capped[i];
              const ref = 'e' + (i + 1);
              nextMap.set(ref, item.el);
              out.push({
                ref,
                kind: item.kind,
                label: item.label,
                ...(item.value !== undefined ? { value: item.value } : {}),
                ...(item.selected !== undefined ? { selected: item.selected } : {}),
                ...(item.disabled ? { disabled: true } : {}),
                in_viewport: item.in_viewport,
              });
            }
            snapshotSeq += 1;
            refMap = nextMap;
            return { elements: out, truncated: raw.length > 60 };
          }
          function flashHighlight(el) {
            try {
              if (!el || !el.isConnected || isContainerHidden()) return;
              const rect = el.getBoundingClientRect();
              if (rect.width <= 0 || rect.height <= 0) return;
              if (highlightTimer) { window.clearTimeout(highlightTimer); highlightTimer = null; }
              if (highlightEl && highlightEl.parentNode) highlightEl.parentNode.removeChild(highlightEl);
              const box = document.createElement('div');
              box.setAttribute('aria-hidden', 'true');
              box.style.cssText = 'position:fixed;pointer-events:none;z-index:2147483647;border:2px solid #22b573;background:rgba(34,181,115,0.14);border-radius:8px;box-shadow:0 0 0 4px rgba(34,181,115,0.22);transition:opacity 240ms ease,transform 240ms ease;opacity:1;transform:scale(1.02);';
              const pad = 2;
              box.style.left = Math.max(0, rect.left - pad) + 'px';
              box.style.top = Math.max(0, rect.top - pad) + 'px';
              box.style.width = Math.max(8, rect.width + pad * 2) + 'px';
              box.style.height = Math.max(8, rect.height + pad * 2) + 'px';
              (document.documentElement || document.body).appendChild(box);
              highlightEl = box;
              window.requestAnimationFrame(() => {
                if (highlightEl === box) box.style.transform = 'scale(1)';
              });
              highlightTimer = window.setTimeout(() => {
                if (highlightEl === box) {
                  box.style.opacity = '0';
                  highlightTimer = window.setTimeout(() => {
                    if (box.parentNode) box.parentNode.removeChild(box);
                    if (highlightEl === box) highlightEl = null;
                    highlightTimer = null;
                  }, 250);
                }
              }, 500);
            } catch {}
          }
          function setNativeValue(el, nextValue) {
            const tag = el.tagName.toLowerCase();
            const proto = tag === 'textarea'
              ? window.HTMLTextAreaElement?.prototype
              : tag === 'select'
                ? window.HTMLSelectElement?.prototype
                : window.HTMLInputElement?.prototype;
            const setter = proto && Object.getOwnPropertyDescriptor(proto, 'value')?.set;
            if (setter) setter.call(el, nextValue);
            else el.value = nextValue;
            el.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
            el.dispatchEvent(new Event('change', { bubbles: true, composed: true }));
          }
          function resolveActionTarget(refId) {
            if (typeof refId !== 'string' || !refId) return { error: '缺少目标元素 ref', stale: false };
            const el = refMap.get(refId);
            if (!el || !el.isConnected) return { error: '目标元素已失效或已被重新渲染，请先重新读取工作台快照。', stale: true };
            if (isSensitiveEl(el)) return { error: '安全策略禁止操作敏感或鉴权输入字段。', stale: false };
            if (isHidden(el) && !isHoverRevealControl(el)) return { error: '目标元素当前已隐藏不可见。', stale: true };
            if (el.disabled || el.getAttribute('aria-disabled') === 'true') return { error: '目标控件当前处于禁用状态。', stale: false };
            return { el };
          }
          function findScrollTarget(el) {
            if (el && el.isConnected) {
              let cur = el;
              while (cur && cur !== document.body && cur !== document.documentElement) {
                const style = window.getComputedStyle(cur);
                if (style && /(auto|scroll)/.test(style.overflowY || '') && cur.scrollHeight > cur.clientHeight + 8) return cur;
                cur = cur.parentElement;
              }
            }
            const candidates = document.querySelectorAll('main, [role="main"], [class*="scroll" i], [class*="list" i], [class*="grid" i]');
            for (let i = 0; i < candidates.length; i++) {
              const node = candidates[i];
              const style = window.getComputedStyle(node);
              if (style && /(auto|scroll)/.test(style.overflowY || '') && node.scrollHeight > node.clientHeight + 24) return node;
            }
            return document.scrollingElement || document.documentElement || document.body;
          }
          async function waitForSettle() {
            await new Promise((r) => window.setTimeout(r, 180));
            let prevLen = (document.body?.innerText || '').length;
            const deadline = Date.now() + 900;
            while (Date.now() < deadline) {
              const busy = Boolean(document.querySelector('[aria-busy="true"], [role="progressbar"]'));
              const curLen = (document.body?.innerText || '').length;
              if (!busy && curLen === prevLen) break;
              prevLen = curLen;
              await new Promise((r) => window.setTimeout(r, 120));
            }
          }
          async function executeActSteps(params) {
            const steps = Array.isArray(params?.steps) ? params.steps : [];
            if (steps.length === 0 || steps.length > 5) {
              return { status: 'error', error: '动作步骤数量必须在 1 到 5 之间。', snapshot: collectDomSnapshot() };
            }
            const needsRef = steps.some((step) => step && typeof step.ref === 'string' && step.ref.length > 0);
            if (needsRef && typeof params.snapshot_seq === 'number' && params.snapshot_seq !== snapshotSeq) {
              return {
                status: 'stale_ref',
                error: '页面快照序号已变更，请基于最新快照中的 ref 重新操作。',
                snapshot: collectDomSnapshot(),
              };
            }
            const stepResults = [];
            let failedStatus = null;
            let failedError = null;
            for (let i = 0; i < steps.length; i++) {
              const step = steps[i] || {};
              const op = String(step.op || '');
              const refId = typeof step.ref === 'string' ? step.ref : undefined;
              try {
                if (op === 'click') {
                  const target = resolveActionTarget(refId);
                  if (!target.el) { failedStatus = target.stale ? 'stale_ref' : 'error'; failedError = target.error; stepResults.push({ index: i, op, ref: refId, ok: false, error: target.error }); break; }
                  const el = target.el;
                  try { el.scrollIntoView({ block: 'center', inline: 'nearest' }); } catch {}
                  if (isHoverRevealControl(el)) {
                    const container = findItemContainer(el);
                    if (container) {
                      try { container.dispatchEvent(new MouseEvent('mouseenter', { bubbles: false })); } catch {}
                      try { container.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })); } catch {}
                    }
                  }
                  flashHighlight(el);
                  try { el.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true })); } catch {}
                  el.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true }));
                  if (typeof el.focus === 'function') el.focus();
                  try { el.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, cancelable: true })); } catch {}
                  el.dispatchEvent(new MouseEvent('mouseup', { bubbles: true, cancelable: true }));
                  el.click();
                  stepResults.push({ index: i, op, ref: refId, ok: true, summary: 'clicked ' + (interactiveLabel(el) || refId) });
                } else if (op === 'fill' || op === 'clear') {
                  const target = resolveActionTarget(refId);
                  if (!target.el) { failedStatus = target.stale ? 'stale_ref' : 'error'; failedError = target.error; stepResults.push({ index: i, op, ref: refId, ok: false, error: target.error }); break; }
                  const el = target.el;
                  const tag = el.tagName.toLowerCase();
                  const nextVal = op === 'clear' ? '' : String(step.value ?? '');
                  if (tag !== 'input' && tag !== 'textarea' && !el.isContentEditable) {
                    failedStatus = 'error'; failedError = '目标元素不是可输入字段。';
                    stepResults.push({ index: i, op, ref: refId, ok: false, error: failedError });
                    break;
                  }
                  try { el.scrollIntoView({ block: 'center', inline: 'nearest' }); } catch {}
                  flashHighlight(el);
                  if (typeof el.focus === 'function') el.focus();
                  if (el.isContentEditable) {
                    el.textContent = nextVal;
                    try {
                      el.dispatchEvent(new InputEvent('input', { bubbles: true, composed: true, inputType: op === 'clear' ? 'deleteContentBackward' : 'insertText', data: nextVal }));
                    } catch {
                      el.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
                    }
                    el.dispatchEvent(new Event('change', { bubbles: true, composed: true }));
                  } else {
                    setNativeValue(el, nextVal);
                  }
                  stepResults.push({ index: i, op, ref: refId, ok: true, summary: (op === 'clear' ? 'cleared ' : 'filled ') + (interactiveLabel(el) || refId) });
                } else if (op === 'select') {
                  const target = resolveActionTarget(refId);
                  if (!target.el) { failedStatus = target.stale ? 'stale_ref' : 'error'; failedError = target.error; stepResults.push({ index: i, op, ref: refId, ok: false, error: target.error }); break; }
                  const el = target.el;
                  if (el.tagName.toLowerCase() !== 'select') {
                    failedStatus = 'error'; failedError = '目标元素不是下拉选择框。';
                    stepResults.push({ index: i, op, ref: refId, ok: false, error: failedError });
                    break;
                  }
                  const wanted = String(step.value ?? '').trim();
                  const wantedLower = wanted.toLowerCase();
                  const options = Array.from(el.options || []);
                  const matched = options.find((o) => o.value === wanted)
                    || options.find((o) => clean(o.text, 200) === wanted)
                    || options.find((o) => clean(o.text, 200).toLowerCase().includes(wantedLower) || o.value.toLowerCase().includes(wantedLower));
                  if (!matched) {
                    failedStatus = 'error'; failedError = '未找到匹配的下拉选项：' + wanted;
                    stepResults.push({ index: i, op, ref: refId, ok: false, error: failedError });
                    break;
                  }
                  try { el.scrollIntoView({ block: 'center', inline: 'nearest' }); } catch {}
                  flashHighlight(el);
                  if (typeof el.focus === 'function') el.focus();
                  setNativeValue(el, matched.value);
                  stepResults.push({ index: i, op, ref: refId, ok: true, summary: 'selected ' + clean(matched.text || matched.value, 80) });
                } else if (op === 'toggle') {
                  const target = resolveActionTarget(refId);
                  if (!target.el) { failedStatus = target.stale ? 'stale_ref' : 'error'; failedError = target.error; stepResults.push({ index: i, op, ref: refId, ok: false, error: target.error }); break; }
                  const el = target.el;
                  try { el.scrollIntoView({ block: 'center', inline: 'nearest' }); } catch {}
                  if (isHoverRevealControl(el)) {
                    const container = findItemContainer(el);
                    if (container) {
                      try { container.dispatchEvent(new MouseEvent('mouseenter', { bubbles: false })); } catch {}
                      try { container.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })); } catch {}
                    }
                  }
                  flashHighlight(el);
                  const current = Boolean(isSelectedEl(el));
                  const desired = typeof step.checked === 'boolean' ? step.checked : !current;
                  if (desired !== current) el.click();
                  stepResults.push({ index: i, op, ref: refId, ok: true, summary: 'toggled ' + (interactiveLabel(el) || refId) + ' -> ' + String(desired) });
                } else if (op === 'press_key') {
                  const key = String(step.key || '');
                  if (!ALLOWED_KEYS.has(key)) {
                    failedStatus = 'error'; failedError = '不支持的按键：' + key;
                    stepResults.push({ index: i, op, ref: refId, ok: false, error: failedError });
                    break;
                  }
                  let el = document.activeElement || document.body;
                  if (refId) {
                    const target = resolveActionTarget(refId);
                    if (!target.el) { failedStatus = target.stale ? 'stale_ref' : 'error'; failedError = target.error; stepResults.push({ index: i, op, ref: refId, ok: false, error: target.error }); break; }
                    el = target.el;
                    if (typeof el.focus === 'function') el.focus();
                    flashHighlight(el);
                  }
                  const normalizedKey = key === 'Space' ? ' ' : key;
                  const evInit = { key: normalizedKey, code: key === ' ' ? 'Space' : key, bubbles: true, cancelable: true };
                  el.dispatchEvent(new KeyboardEvent('keydown', evInit));
                  if (normalizedKey === 'Enter') el.dispatchEvent(new KeyboardEvent('keypress', evInit));
                  el.dispatchEvent(new KeyboardEvent('keyup', evInit));
                  stepResults.push({ index: i, op, ref: refId, ok: true, summary: 'pressed ' + key });
                } else if (op === 'scroll') {
                  if (refId) {
                    const target = resolveActionTarget(refId);
                    if (!target.el) { failedStatus = target.stale ? 'stale_ref' : 'error'; failedError = target.error; stepResults.push({ index: i, op, ref: refId, ok: false, error: target.error }); break; }
                    target.el.scrollIntoView({ block: 'center', inline: 'nearest' });
                    flashHighlight(target.el);
                    stepResults.push({ index: i, op, ref: refId, ok: true, summary: 'scrolled to ' + (interactiveLabel(target.el) || refId) });
                  } else {
                    const dir = String(step.direction || 'down').toLowerCase();
                    const scroller = findScrollTarget(null);
                    const delta = Math.max(120, Math.min(2000, Math.abs(Number(step.amount) || Math.round((window.innerHeight || 600) * 0.75))));
                    if (scroller === document.documentElement || scroller === document.body) {
                      if (dir === 'top') window.scrollTo(0, 0);
                      else if (dir === 'bottom') window.scrollTo(0, document.documentElement.scrollHeight);
                      else window.scrollBy(0, dir === 'up' ? -delta : delta);
                    } else if (scroller) {
                      if (dir === 'top') scroller.scrollTop = 0;
                      else if (dir === 'bottom') scroller.scrollTop = scroller.scrollHeight;
                      else scroller.scrollTop += dir === 'up' ? -delta : delta;
                    }
                    stepResults.push({ index: i, op, ok: true, summary: 'scrolled ' + dir });
                  }
                } else {
                  failedStatus = 'error'; failedError = '不支持的操作类型：' + op;
                  stepResults.push({ index: i, op, ref: refId, ok: false, error: failedError });
                  break;
                }
              } catch (err) {
                failedStatus = 'error';
                failedError = err && err.message ? String(err.message) : '动作执行异常';
                stepResults.push({ index: i, op, ref: refId, ok: false, error: failedError });
                break;
              }
              if (i < steps.length - 1) {
                await new Promise((r) => window.setTimeout(r, 60));
              }
            }
            await waitForSettle();
            const snapshot = collectDomSnapshot();
            return {
              status: failedStatus || 'ok',
              step_results: stepResults,
              snapshot,
              ...(failedError ? { error: failedError } : {}),
            };
          }
          function collectDomSnapshot() {
            styleCache = new Map();
            const w0 = window.innerWidth || document.documentElement?.clientWidth || 0;
            const h0 = window.innerHeight || document.documentElement?.clientHeight || 0;
            containerHiddenCache = w0 <= 0 && h0 <= 0;
            try {
            const activeTabs = [];
            const seenTabs = new Set();
            const headings = [];
            const seenHeadings = new Set();
            const forms = [];
            const items = [];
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
              const itemSelector = ITEM_CONTAINER_SELECTOR;
              const candidates = document.querySelectorAll(itemSelector);
              const acceptedEls = new Set();
              const itemsByTitle = new Map();
              const limit = Math.min(candidates.length, 300);
              for (let i = 0; i < limit; i++) {
                const el = candidates[i];
                if (isHidden(el) || isSensitiveEl(el)) continue;
                if (el.querySelectorAll(itemSelector).length > 6) continue;
                let insideAccepted = false;
                let anc = el.parentElement;
                for (let depth = 0; anc && depth < 6; depth++, anc = anc.parentElement) {
                  if (acceptedEls.has(anc)) { insideAccepted = true; break; }
                }
                if (insideAccepted) continue;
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
                const existing = itemsByTitle.get(title);
                if (existing) {
                  if (!existing.image_src && imageSrc) existing.image_src = imageSrc;
                  if (!existing.image_alt && imageAlt) existing.image_alt = imageAlt;
                  if (!existing.detail && detail) existing.detail = detail;
                  continue;
                }
                const entry = {
                  title,
                  ...(detail ? { detail } : {}),
                  ...(imageAlt ? { image_alt: imageAlt } : {}),
                  ...(imageSrc ? { image_src: imageSrc } : {}),
                  in_viewport: inViewport(el),
                };
                acceptedEls.add(el);
                itemsByTitle.set(title, entry);
                items.push(entry);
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
            const interactive = collectInteractiveElements();
            if (interactive.truncated) truncated = true;
            return {
              captured_at_ms: Date.now(),
              snapshot_seq: snapshotSeq,
              loading,
              active_tabs: activeTabs,
              headings,
              forms,
              visible_items: items,
              interactive_elements: interactive.elements,
              summary_text: summaryText,
              truncated,
            };
            } finally {
              styleCache = null;
              containerHiddenCache = null;
            }
          }
          window.addEventListener('message', event => {
            if (event.source !== window.parent) return;
            const msg = event.data;
            if (!msg || msg.jsonrpc !== '2.0' || !msg.params || msg.params.nonce !== inspectNonce) return;
            if (msg.method === 'ez-assistant/internal/inspect-page') {
              try {
                const snapshot = collectDomSnapshot();
                send({ jsonrpc: '2.0', method: 'ez-assistant/internal/inspect-page-result', params: { nonce: inspectNonce, id: msg.params.id, snapshot } }, '*');
              } catch {
                send({ jsonrpc: '2.0', method: 'ez-assistant/internal/inspect-page-result', params: { nonce: inspectNonce, id: msg.params.id, error: 'inspect_failed' } }, '*');
              }
              return;
            }
            if (msg.method === 'ez-assistant/internal/act-page') {
              void executeActSteps(msg.params).then((outcome) => {
                send({ jsonrpc: '2.0', method: 'ez-assistant/internal/act-page-result', params: { nonce: inspectNonce, id: msg.params.id, outcome } }, '*');
              }).catch(() => {
                send({ jsonrpc: '2.0', method: 'ez-assistant/internal/act-page-result', params: { nonce: inspectNonce, id: msg.params.id, error: 'act_failed' } }, '*');
              });
            }
          });
          if (nonce === null) return;
          const activation = navigator.userActivation;
          // WebKit 的跨源祖先在收到 postMessage 时可能没有激活态。在点击发生的 Window 取证，
          // 并在运行插件代码之前绑定浏览器原生 getter。
          const isActive = activation && Object.getOwnPropertyDescriptor(Object.getPrototypeOf(activation), 'isActive')?.get?.bind(activation);
          const defer = window.setTimeout.bind(window);
          let sequence = 0;
          const captureGesture = event => {
            if (!event.isTrusted || !isActive?.()) return;
            const id = ++sequence;
            const notify = active => send({jsonrpc:'2.0',method:'ez-assistant/notifications/sandbox-click',params:{nonce,id,active}}, '*');
            notify(true);
            defer(() => notify(false), 0);
          };
          window.addEventListener('click', captureGesture, true);
          window.addEventListener('keydown', event => {
            if (event.key === 'Enter' && !event.isComposing) captureGesture(event);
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
    if (message.method === "ez-assistant/act-page" && "id" in message) {
      if (!from_parent) return;
      if (!child || !child.contentWindow || inspect_nonce === null) {
        window.parent.postMessage({ jsonrpc: "2.0", id: message.id, error: { code: -32000, message: "page_not_ready" } }, "*");
        return;
      }
      pending_acts.add(message.id);
      child.contentWindow.postMessage({
        jsonrpc: "2.0",
        method: "ez-assistant/internal/act-page",
        params: {
          nonce: inspect_nonce,
          id: message.id,
          snapshot_seq: message.params?.snapshot_seq,
          steps: message.params?.steps,
        },
      }, "*");
      return;
    }
    if (message.method === "ez-assistant/internal/act-page-result") {
      if (from_parent || inspect_nonce === null || message.params?.nonce !== inspect_nonce) return;
      const id = message.params.id;
      if (!pending_acts.delete(id)) return;
      if (message.params.outcome) {
        window.parent.postMessage({ jsonrpc: "2.0", id, result: message.params.outcome }, "*");
      } else {
        window.parent.postMessage({ jsonrpc: "2.0", id, error: { code: -32000, message: message.params.error || "act_failed" } }, "*");
      }
      return;
    }
    if (!child || (typeof message.method === "string" && message.method.startsWith("ui/notifications/sandbox-"))) return;
    try { if (encoder.encode(JSON.stringify(message)).length > max_message_bytes) { retire(); return; } } catch { retire(); return; }
    if (from_parent) {
      child.contentWindow.postMessage(message, "*");
      return;
    }
    if (
      (message.method === "tools/call" ||
        message.method === "ez-assistant/send-message" ||
        message.method === "ui/message") &&
      "id" in message &&
      active_click
    ) {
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
