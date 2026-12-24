import { WORDMARK_SLOT_METRICS, type SprintRunway, type WanderStop, type WordmarkDockTarget } from "./types";

function isVisibleInViewport(el: HTMLElement, vw: number, vh: number): DOMRect | null {
  const rect = el.getBoundingClientRect();
  if (rect.width < 36 || rect.height < 18) return null;
  if (rect.bottom < 16 || rect.top > vh - 16 || rect.right < 16 || rect.left > vw - 16) return null;
  const style = window.getComputedStyle(el);
  if (style.display === "none" || style.visibility === "hidden" || Number.parseFloat(style.opacity) < 0.1) {
    return null;
  }
  return rect;
}

/** 测量左上角 Moki Wordmark `<svg>` 中 `o` 槽位的精确脚底坐标与等比角色尺寸。 */
export function getWordmarkDockTarget(wordmarkHost: HTMLElement): WordmarkDockTarget | null {
  const svg = wordmarkHost.querySelector("svg") ?? wordmarkHost;
  const rect = svg.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) return null;
  const size = rect.width * WORDMARK_SLOT_METRICS.actorSizePerWordmarkWidth;
  return {
    x: rect.left + rect.width * WORDMARK_SLOT_METRICS.centerXRatio,
    y: rect.top + rect.height * WORDMARK_SLOT_METRICS.footBaselineYRatio,
    size,
  };
}

/** 测量整个左侧栏顶部品牌行可供 Moki 左右奔跑的完整跑道。 */
export function getSprintRunway(wordmarkHost: HTMLElement): SprintRunway | null {
  const home = getWordmarkDockTarget(wordmarkHost);
  if (!home) return null;
  const wordmarkRect = wordmarkHost.getBoundingClientRect();
  if (wordmarkRect.width <= 0 || wordmarkRect.height <= 0) return null;
  const sidebarEl =
    wordmarkHost.closest<HTMLElement>('[data-shell-sidebar="left"]')
    ?? wordmarkHost.closest<HTMLElement>('[data-moki-brand-row="true"]');
  const sidebarRect = sidebarEl ? sidebarEl.getBoundingClientRect() : null;

  const leftX = sidebarRect && sidebarRect.width > 0
    ? Math.max(18, sidebarRect.left + 20)
    : Math.max(18, wordmarkRect.left + 8);
  const rightX = sidebarRect && sidebarRect.width > 0
    ? Math.max(leftX + 80, sidebarRect.right - 22)
    : Math.max(leftX + 80, wordmarkRect.right + 120);
  const size = Math.max(home.size * 1.18, 34);
  return {
    leftX,
    rightX,
    y: home.y + 1.5,
    size,
  };
}

/**
 * 动态扫描当前工作台真实可见的 UI 卡片与输入框，规划一条「左上角 Moki → 侧栏卡片 → 中间卡片 → 输入框顶部打招呼」的生动路线。
 */
export function planWanderRoute(
  wordmarkHost: HTMLElement,
  doc: Document = document,
): { outbound: WanderStop[]; returnHop: WanderStop | null } {
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const home = getWordmarkDockTarget(wordmarkHost);
  const homeY = home?.y ?? 76;

  // 1. 寻找最终落点：对话输入框卡片顶部边缘
  const composerCandidates = Array.from(
    doc.querySelectorAll<HTMLElement>('[data-moki-composer-perch="true"]'),
  );
  const composerEl = composerCandidates.find((el) => isVisibleInViewport(el, vw, vh) !== null) ?? null;

  // 2. 第一跳踏板：优先落在侧栏「本机 ▾」下方、「项目（+ ↻ ⇅ ▾）」上方的横向分割线右半段；
  //    助理模式无该分割线时回退到侧栏列表顶部留白或最接近的真实卡片。
  const sidebarEl = doc.querySelector<HTMLElement>('[data-shell-sidebar="left"]');
  let sidebarStone: HTMLElement | null = null;
  let sidebarAnchorX = 0.78;
  if (sidebarEl) {
    const preferredLedge = sidebarEl.querySelector<HTMLElement>('[data-moki-perch="sidebar-ledge"]');
    const preferredRect = preferredLedge ? isVisibleInViewport(preferredLedge, vw, vh) : null;
    if (preferredLedge && preferredRect && preferredRect.top >= homeY + 45 && preferredRect.top <= vh - 100) {
      sidebarStone = preferredLedge;
      sidebarAnchorX = 0.78;
    } else {
      const scrollTopLedge = sidebarEl.querySelector<HTMLElement>('[data-moki-perch="sidebar-scroll-top"]');
      const scrollTopRect = scrollTopLedge ? isVisibleInViewport(scrollTopLedge, vw, vh) : null;
      if (scrollTopLedge && scrollTopRect && scrollTopRect.top >= homeY + 45 && scrollTopRect.top <= vh - 100) {
        sidebarStone = scrollTopLedge;
        sidebarAnchorX = 0.78;
      } else {
        const sidebarCandidates = Array.from(
          sidebarEl.querySelectorAll<HTMLElement>(
            '[data-moki-perch="sidebar-step"], button[data-navigation-action], [data-selected="true"]',
          ),
        );
        let bestScore = Number.POSITIVE_INFINITY;
        const idealY = Math.min(vh * 0.36, homeY + 185);
        for (const candidate of sidebarCandidates) {
          const rect = isVisibleInViewport(candidate, vw, vh);
          if (!rect || rect.top < homeY + 55 || rect.top > vh - 120) continue;
          const dist = Math.abs(rect.top - idealY);
          if (dist < bestScore) {
            bestScore = dist;
            sidebarStone = candidate;
            sidebarAnchorX = 0.72;
          }
        }
      }
    }
  }

  // 3. 第二跳踏板：主内容区 / 卡片区真实落点（草稿工具栏、消息卡片、或右侧信息卡）
  const composerRect = composerEl ? isVisibleInViewport(composerEl, vw, vh) : null;
  let midStone: HTMLElement | null = null;
  let midAnchorX = 0.35;

  const midCandidates = Array.from(
    doc.querySelectorAll<HTMLElement>(
      '[data-moki-perch="draft-bar"], [data-moki-perch="mid-card"], [data-conversation-area] article, [data-conversation-area] pre',
    ),
  );
  let bestMidScore = Number.POSITIVE_INFINITY;
  const targetMidX = composerRect
    ? ((home?.x ?? 100) + composerRect.left + composerRect.width * 0.45) * 0.5
    : vw * 0.48;
  const targetMidY = composerRect
    ? Math.max(homeY + 130, composerRect.top - 90)
    : vh * 0.52;

  for (const candidate of midCandidates) {
    if (candidate === composerEl || (composerEl && candidate.contains(composerEl))) continue;
    const rect = isVisibleInViewport(candidate, vw, vh);
    if (!rect) continue;
    // 确保踏板高于输入框，且在视野安全区内（上方留够角色头顶空间）
    if (rect.top < 110) continue;
    if (composerRect && rect.top > composerRect.top - 26) continue;
    if (rect.left < (home?.x ?? 80) + 70) continue;
    const cx = rect.left + rect.width * 0.4;
    const dist = Math.hypot(cx - targetMidX, (rect.top - targetMidY) * 1.4);
    if (dist < bestMidScore) {
      bestMidScore = dist;
      midStone = candidate;
      midAnchorX = rect.width > 420 ? 0.32 : 0.48;
    }
  }

  const outbound: WanderStop[] = [];

  if (sidebarStone) {
    outbound.push({
      element: sidebarStone,
      anchorRatioX: sidebarAnchorX,
      action: "peek",
      dwellMs: 780,
      targetSize: 56,
      jumpStyle: 0,
      arcLiftPx: 58,
    });
  }

  if (midStone) {
    outbound.push({
      element: midStone,
      anchorRatioX: midAnchorX,
      action: "pause",
      dwellMs: 260,
      targetSize: 72,
      jumpStyle: 1,
      arcLiftPx: 92,
    });
  }

  if (composerEl && composerRect) {
    // 落在输入框上缘偏右一点（或窄屏居中），不遮挡左侧输入光标，且气泡留足顶部与右侧空间
    const anchorRatioX = composerRect.width > 480 ? 0.72 : 0.58;
    outbound.push({
      element: composerEl,
      anchorRatioX,
      action: "wave",
      dwellMs: 3200,
      targetSize: 84,
      jumpStyle: 2, // 最终一跳帅气 360° 空中翻滚！
      arcLiftPx: 112,
    });
  } else if (outbound.length > 0) {
    // 若当前页面没有输入框（如定时任务页），直接在最后一个可见卡片上招手打招呼
    const last = outbound[outbound.length - 1]!;
    last.action = "wave";
    last.dwellMs = 2800;
    last.targetSize = 76;
    last.jumpStyle = 1;
  } else {
    // 兜底：若连侧栏踏板都没找到，就直接在 Logo 自身下方区域跳一下招手
    outbound.push({
      element: wordmarkHost,
      anchorRatioX: 0.5,
      action: "wave",
      dwellMs: 2400,
      targetSize: 64,
      jumpStyle: 1,
      arcLiftPx: 48,
    });
  }

  // 回程中间跳：优先借力 midStone 或 sidebarStone 跳一阶再钻回 M _ k i
  const returnAnchor = midStone ?? sidebarStone;
  const returnHop: WanderStop | null =
    returnAnchor && returnAnchor !== wordmarkHost && outbound.length >= 2
      ? {
          element: returnAnchor,
          anchorRatioX: returnAnchor === sidebarStone ? sidebarAnchorX : midAnchorX,
          action: "pause",
          dwellMs: 140,
          targetSize: returnAnchor === sidebarStone ? 52 : 64,
          jumpStyle: 1,
          arcLiftPx: 88,
        }
      : null;

  return { outbound, returnHop };
}
