import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { useOutputFollow } from "../../src/features/conversation/ConversationView/useOutputFollow";
import type { ConversationReadingPosition } from "../../src/stores/NavigationStore";

let resize: () => void;
let height = 1000;
let top = 0;
let saved: ConversationReadingPosition | undefined;
function Fixture({ owner = "main", nested = false }: { owner?: string; nested?: boolean }) {
  const node = useRef<HTMLDivElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const follow = useOutputFollow({ scroll: node, content, identity: owner, active: true,
    restore: () => saved, save: (value) => { saved = value; } });
  return <div ref={(element) => {
    node.current = element;
    if (element) Object.defineProperties(element, {
      clientHeight: { configurable: true, get: () => 100 },
      scrollHeight: { configurable: true, get: () => height },
      scrollTop: { configurable: true, get: () => top, set: (value) => { top = Math.max(0, Math.min(value, height - 100)); } },
    });
  }} aria-label="scroll" tabIndex={0}>
    <div ref={content}>{nested && <div data-output-scroll="true" aria-label="inner" />}</div>
    <button onClick={follow.bottom}>bottom</button>
  </div>;
}
function setup() {
  height = 1000; top = 0; saved = undefined;
  vi.stubGlobal("ResizeObserver", class {
    constructor(callback: () => void) { resize = callback; }
    observe() {} disconnect() {}
  });
  return render(<Fixture />);
}
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

describe("output follow intent", () => {
  it("keeps following large layout growth and stops only for user reading", () => {
    setup();
    const node = screen.getByLabelText("scroll");
    expect(top).toBe(900);
    height = 1800;
    act(() => resize());
    expect(top).toBe(1700);
    fireEvent.wheel(node, { deltaY: -500 }); top = 600; fireEvent.scroll(node);
    height = 2500; act(() => resize());
    expect(top).toBe(600);
    fireEvent.click(screen.getByText("bottom"));
    expect(top).toBe(2400);
    height = 3000; act(() => resize());
    expect(top).toBe(2900);
  });
  it("resumes after deliberate keyboard return to the bottom", () => {
    setup(); const node = screen.getByLabelText("scroll");
    fireEvent.keyDown(node, { key: "PageUp" }); top = 500; fireEvent.scroll(node);
    height = 2000; act(() => resize()); expect(top).toBe(500);
    fireEvent.keyDown(node, { key: "End" }); top = 1900; fireEvent.scroll(node);
    height = 2200; act(() => resize()); expect(top).toBe(2100);
  });
  it("handles scrollbar dragging and touch reading", () => {
    setup(); const node = screen.getByLabelText("scroll");
    fireEvent.pointerDown(node); top = 200; fireEvent.scroll(node);
    height = 1200; act(() => resize()); expect(top).toBe(200);
    fireEvent.click(screen.getByText("bottom"));
    fireEvent.touchStart(node, { touches: [{ clientY: 100 }] });
    fireEvent.touchMove(node, { touches: [{ clientY: 250 }] });
    top = 400; fireEvent.scroll(node);
    height = 1500; act(() => resize()); expect(top).toBe(400);
  });
  it("does not let an inner reasoning scroll pause the outer list", () => {
    const view = setup(); view.rerender(<Fixture nested />);
    const inner = screen.getByLabelText("inner");
    Object.defineProperties(inner, { scrollTop: { value: 200, configurable: true },
      clientHeight: { value: 100 }, scrollHeight: { value: 500 } });
    fireEvent.wheel(inner, { deltaY: -100 });
    height = 1400; act(() => resize()); expect(top).toBe(1300);
    Object.defineProperty(inner, "scrollTop", { value: 0 });
    fireEvent.wheel(inner, { deltaY: -100 }); top = 1000;
    fireEvent.scroll(screen.getByLabelText("scroll"));
    height = 1800; act(() => resize()); expect(top).toBe(1000);
  });
  it("restores paused position after remount without inheriting another owner", () => {
    const view = setup(); const node = screen.getByLabelText("scroll");
    fireEvent.wheel(node, { deltaY: -400 }); top = 300; fireEvent.scroll(node);
    const main = saved;
    view.unmount(); height = 1800;
    render(<Fixture />); expect(top).toBe(300);
    cleanup(); saved = undefined; render(<Fixture owner="child" />); expect(top).toBe(1700);
    cleanup(); saved = main; render(<Fixture />); expect(top).toBe(300);
  });
  it("preserves the visible message across prepending plus simultaneous tail growth", () => {
    setup(); const node = screen.getByLabelText("scroll");
    const anchor = document.createElement("div"); anchor.dataset.messageId = "m"; node.firstElementChild!.append(anchor);
    let offset = 0;
    vi.spyOn(anchor, "getBoundingClientRect").mockImplementation(() => ({ top: offset - top, bottom: offset - top + 1000 } as DOMRect));
    fireEvent.wheel(node, { deltaY: -400 }); top = 300; fireEvent.scroll(node);
    offset = 700; height = 2100; act(() => resize());
    expect(top).toBe(1000); // Only prepend height, not total +1100 growth.
  });
  it("pauses follow without jitter when upward scroll chains from an embedded iframe without outer wheel events", () => {
    setup(); const node = screen.getByLabelText("scroll");
    expect(top).toBe(900);
    // 模拟鼠标在沙箱 iframe 内向上微滚（< 24px）：外层不会收到 wheel，仅触发 scroll。
    top = 888; fireEvent.scroll(node);
    expect(top).toBe(888);
    expect(saved?.following).toBe(false);
    height = 1800; act(() => resize());
    expect(top).toBe(888);
    // 暂停态下继续通过 iframe 向上滚动，也不得被拉回旧位置。
    top = 500; fireEvent.scroll(node);
    expect(top).toBe(500);
    height = 2000; act(() => resize());
    expect(top).toBe(500);
    // 滚回底部后恢复自动跟随。
    top = 1900; fireEvent.scroll(node);
    expect(saved?.following).toBe(true);
    height = 2300; act(() => resize());
    expect(top).toBe(2200);
  });
  it("does not snap back when ResizeObserver races ahead of scroll during iframe scroll-chaining", () => {
    setup();
    expect(top).toBe(900);
    top = 820;
    height = 1200; act(() => resize());
    expect(top).toBe(820);
    expect(saved?.following).toBe(false);
  });
  it("keeps following when layout shrinks and the browser clamps scrollTop to the new bottom", () => {
    setup(); const node = screen.getByLabelText("scroll");
    expect(top).toBe(900);
    height = 700; top = 600; fireEvent.scroll(node);
    expect(saved?.following).toBe(true);
    height = 1200; act(() => resize());
    expect(top).toBe(1100);
  });
  it("keeps macOS bottom elastic overscroll spring-back pinned to follow", () => {
    setup(); const node = screen.getByLabelText("scroll");
    expect(top).toBe(900);
    // 模拟触控板在底部弹性过滚后回弹。
    Object.defineProperty(node, "scrollTop", {
      configurable: true,
      get: () => top,
      set: (value: number) => { top = value; },
    });
    top = 916; fireEvent.scroll(node);
    top = 900; fireEvent.scroll(node);
    expect(saved?.following).toBe(true);
    height = 1300; act(() => resize());
    expect(top).toBe(1200);
  });
  it("does not jump when multiple turn segments share the same data-message-id", () => {
    setup(); const node = screen.getByLabelText("scroll");
    const seg1 = document.createElement("div"); seg1.dataset.messageId = "m-multi";
    const seg2 = document.createElement("div"); seg2.dataset.messageId = "m-multi";
    node.firstElementChild!.append(seg1, seg2);
    let prepend = 0;
    vi.spyOn(node, "getBoundingClientRect").mockImplementation(() => ({ top: 0, bottom: 100 } as DOMRect));
    vi.spyOn(seg1, "getBoundingClientRect").mockImplementation(() => ({ top: 200 + prepend - top, bottom: 350 + prepend - top } as DOMRect));
    vi.spyOn(seg2, "getBoundingClientRect").mockImplementation(() => ({ top: 360 + prepend - top, bottom: 560 + prepend - top } as DOMRect));
    fireEvent.wheel(node, { deltaY: -500 }); top = 400; fireEvent.scroll(node);
    // 零布局变化触发对齐时，必须保持在 400，而不是误用 seg1 跳到 240。
    act(() => resize());
    expect(top).toBe(400);
    // 上方插入 120px 内容后，精准平移 +120px 保住 seg2 视觉位置。
    prepend = 120; height = 1120; act(() => resize());
    expect(top).toBe(520);
  });
  it("anchors on visible data-scroll-anchor cards so cards expanding below never jump scrollTop forward", () => {
    setup(); const node = screen.getByLabelText("scroll");
    const card1 = document.createElement("div"); card1.dataset.scrollAnchor = "true";
    const card2 = document.createElement("div"); card2.dataset.scrollAnchor = "true";
    const reply = document.createElement("div"); reply.dataset.messageId = "m-reply";
    node.firstElementChild!.append(card1, card2, reply);
    let card2_growth = 0;
    vi.spyOn(node, "getBoundingClientRect").mockImplementation(() => ({ top: 0, bottom: 100, height: 100 } as DOMRect));
    vi.spyOn(card1, "getBoundingClientRect").mockImplementation(() => ({ top: 200 - top, bottom: 600 - top, height: 400 } as DOMRect));
    vi.spyOn(card2, "getBoundingClientRect").mockImplementation(() => ({ top: 600 - top, bottom: 636 + card2_growth - top, height: 36 + card2_growth } as DOMRect));
    vi.spyOn(reply, "getBoundingClientRect").mockImplementation(() => ({ top: 636 + card2_growth - top, bottom: 900 + card2_growth - top, height: 264 } as DOMRect));
    // 用户停在 card1 中部，reply 位于下方；card2 从 36px 暴涨到 600px 不得把 scrollTop 猛推到下一屏。
    fireEvent.wheel(node, { deltaY: -500 }); top = 300; fireEvent.scroll(node);
    card2_growth = 564; height = 1564; act(() => resize());
    expect(top).toBe(300);
  });
  it("preserves user downward and upward scroll deltas when ResizeObserver races with above-anchor layout growth", () => {
    setup(); const node = screen.getByLabelText("scroll");
    const msg = document.createElement("div"); msg.dataset.messageId = "m-read";
    node.firstElementChild!.append(msg);
    let above_growth = 0;
    vi.spyOn(node, "getBoundingClientRect").mockImplementation(() => ({ top: 0, bottom: 100, height: 100 } as DOMRect));
    vi.spyOn(msg, "getBoundingClientRect").mockImplementation(() => ({ top: 360 + above_growth - top, bottom: 560 + above_growth - top, height: 200 } as DOMRect));
    fireEvent.wheel(node, { deltaY: -500 }); top = 400; fireEvent.scroll(node);

    // 向下滚动 +80px 抢在 scroll 事件前触发 ResizeObserver，无上方高度变化时不得被拉回 400。
    top = 480; height = 1200; act(() => resize());
    expect(top).toBe(480);

    // 向下滚动 +60px 且上方同时展开 +300px：叠加保留用户位移与上方补偿 (480 + 60 + 300 = 840)。
    top = 540; above_growth = 300; height = 1500; act(() => resize());
    expect(top).toBe(840);

    // 向上滚动 -50px 且上方再展开 +200px：保留向上位移同时抵消上方展开 (840 - 50 + 200 = 990)。
    top = 790; above_growth = 500; height = 1700; act(() => resize());
    expect(top).toBe(990);
  });
  it("compensates above-anchor layout shifts inside scroll events before ResizeObserver fires", () => {
    setup(); const node = screen.getByLabelText("scroll");
    const msg = document.createElement("div"); msg.dataset.messageId = "m-scroll-race";
    node.firstElementChild!.append(msg);
    let above_shift = 0;
    vi.spyOn(node, "getBoundingClientRect").mockImplementation(() => ({ top: 0, bottom: 100, height: 100 } as DOMRect));
    vi.spyOn(msg, "getBoundingClientRect").mockImplementation(() => ({ top: 420 + above_shift - top, bottom: 620 + above_shift - top, height: 200 } as DOMRect));
    fireEvent.wheel(node, { deltaY: -500 }); top = 400; fireEvent.scroll(node);

    // 模拟真实渲染帧顺序：用户向上滚动 -40px 且上方卡片同时撑高 +460px，scroll 先于 ResizeObserver 派发。
    fireEvent.wheel(node, { deltaY: -40 });
    top = 360; above_shift = 460; height = 1460;
    fireEvent.scroll(node);
    // 必须立刻抵消 +460px 并保留 -40px 用户上滑 (400 - 40 + 460 = 820)，避免画面猛跳。
    expect(top).toBe(820);
    // 紧随其后的 ResizeObserver 不得重复补偿。
    act(() => resize());
    expect(top).toBe(820);

    // 模拟上方卡片收缩 -300px 与用户下滑 +30px 同帧发生：必须抵消 -300px 并保留 +30px (820 + 30 - 300 = 550)，
    // 且不得因为容器变矮误触底部吸附。
    fireEvent.wheel(node, { deltaY: 30 });
    top = 850; above_shift = 160; height = 1160;
    fireEvent.scroll(node);
    expect(top).toBe(550);
    expect(saved?.following).toBe(false);
    act(() => resize());
    expect(top).toBe(550);
  });
  it("ignores subpixel layout rounding jitter during smooth scrolling without container size change", () => {
    setup(); const node = screen.getByLabelText("scroll");
    const msg = document.createElement("div"); msg.dataset.messageId = "m-subpixel";
    node.firstElementChild!.append(msg);
    let subpixel = 0;
    const set_spy = vi.fn();
    Object.defineProperty(node, "scrollTop", {
      configurable: true,
      get: () => top,
      set: (value: number) => {
        set_spy(value);
        top = Math.max(0, Math.min(value, height - 100));
      },
    });
    vi.spyOn(node, "getBoundingClientRect").mockImplementation(() => ({ top: 0, bottom: 100, height: 100 } as DOMRect));
    vi.spyOn(msg, "getBoundingClientRect").mockImplementation(() => ({ top: 420 + subpixel - top, bottom: 620 + subpixel - top, height: 200 } as DOMRect));
    fireEvent.wheel(node, { deltaY: -500 }); top = 400; fireEvent.scroll(node);
    set_spy.mockClear();

    // 容器尺寸未变时出现 1px 小数取整抖动，不得在 scroll 中改写 scrollTop 打断原生惯性。
    subpixel = 1;
    fireEvent.wheel(node, { deltaY: -20 }); top = 380; fireEvent.scroll(node);
    expect(set_spy).not.toHaveBeenCalled();
    expect(top).toBe(380);
  });
});
