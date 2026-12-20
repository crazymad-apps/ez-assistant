import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MokiWordmark } from "../../src/components/MokiBrand";
import { MokiWanderProvider, useMokiWander } from "../../src/components/MokiWander";
import { getWordmarkDockTarget, planWanderRoute } from "../../src/components/MokiWander/routePlanner";
import { WORDMARK_SLOT_METRICS } from "../../src/components/MokiWander/types";

function mockRect(el: Element, rect: Partial<DOMRect>) {
  const full: DOMRect = {
    x: rect.left ?? 0,
    y: rect.top ?? 0,
    left: rect.left ?? 0,
    top: rect.top ?? 0,
    width: rect.width ?? 0,
    height: rect.height ?? 0,
    right: (rect.left ?? 0) + (rect.width ?? 0),
    bottom: (rect.top ?? 0) + (rect.height ?? 0),
    toJSON: () => ({}),
  };
  vi.spyOn(el, "getBoundingClientRect").mockReturnValue(full);
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("MokiWander Easter egg", () => {
  it("renders empty-slot wordmark with currentColor adaptation when wandering", () => {
    const { container } = render(<MokiWordmark empty height={28} variant="wave" />);
    const host = container.querySelector('[data-moki-wordmark="wave"]');
    expect(host?.getAttribute("data-moki-wordmark-empty")).toBe("true");
    const html = host?.innerHTML ?? "";
    expect(html).toContain("currentColor");
    expect(html).not.toContain("#303331");
  });

  it("computes exact wordmark o-slot dock coordinates from inner svg rect", () => {
    const { container } = render(
      <div data-moki-wordmark-home="true">
        <MokiWordmark height={28} variant="wave" />
      </div>,
    );
    const host = container.querySelector<HTMLElement>('[data-moki-wordmark-home="true"]')!;
    const svg = host.querySelector("svg")!;
    mockRect(svg, { left: 14, top: 52, width: 62.5, height: 28 });

    const dock = getWordmarkDockTarget(host);
    expect(dock).not.toBeNull();
    expect(dock!.x).toBeCloseTo(14 + 62.5 * WORDMARK_SLOT_METRICS.centerXRatio, 3);
    expect(dock!.y).toBeCloseTo(52 + 28 * WORDMARK_SLOT_METRICS.footBaselineYRatio, 3);
    expect(dock!.size).toBeCloseTo(62.5 * WORDMARK_SLOT_METRICS.actorSizePerWordmarkWidth, 3);
  });

  it("plans a multi-hop route prioritizing the sidebar project-header ledge, mid card, and composer perch", () => {
    vi.spyOn(window, "innerWidth", "get").mockReturnValue(1280);
    vi.spyOn(window, "innerHeight", "get").mockReturnValue(800);

    const { container } = render(
      <div>
        <aside data-shell-sidebar="left">
          <div data-moki-wordmark-home="true">
            <MokiWordmark height={28} variant="wave" />
          </div>
          <button data-navigation-action type="button">插件管理</button>
          <div data-moki-perch="sidebar-ledge">项目</div>
        </aside>
        <section data-conversation-area="true">
          <div data-moki-perch="draft-bar">选项栏</div>
          <section data-moki-composer-perch="true">输入框</section>
        </section>
      </div>,
    );

    const wordmarkHost = container.querySelector<HTMLElement>('[data-moki-wordmark-home="true"]')!;
    const svg = wordmarkHost.querySelector("svg")!;
    const sidebarBtn = container.querySelector<HTMLElement>("button[data-navigation-action]")!;
    const sidebarLedge = container.querySelector<HTMLElement>('[data-moki-perch="sidebar-ledge"]')!;
    const draftBar = container.querySelector<HTMLElement>('[data-moki-perch="draft-bar"]')!;
    const composer = container.querySelector<HTMLElement>('[data-moki-composer-perch="true"]')!;

    mockRect(svg, { left: 16, top: 50, width: 62, height: 28 });
    mockRect(sidebarBtn, { left: 14, top: 200, width: 200, height: 34 });
    mockRect(sidebarLedge, { left: 14, top: 300, width: 224, height: 34 });
    mockRect(draftBar, { left: 380, top: 530, width: 420, height: 40 });
    mockRect(composer, { left: 340, top: 610, width: 620, height: 120 });

    const { outbound, returnHop } = planWanderRoute(wordmarkHost, document);
    expect(outbound).toHaveLength(3);
    expect(outbound[0]!.element).toBe(sidebarLedge);
    expect(outbound[0]!.anchorRatioX).toBe(0.78);
    expect(outbound[0]!.action).toBe("peek");
    expect(outbound[1]!.element).toBe(draftBar);
    expect(outbound[2]!.element).toBe(composer);
    expect(outbound[2]!.action).toBe("wave");
    expect(outbound[2]!.jumpStyle).toBe(2);
    expect(returnHop?.element).toBe(draftBar);
  });

  it("triggers wandering and cancels safely when canWander turns false", () => {
    function Harness() {
      const { wandering, triggerWander } = useMokiWander();
      return (
        <button data-moki-wordmark-home="true" onClick={triggerWander} type="button">
          <MokiWordmark empty={wandering} height={28} variant="wave" />
        </button>
      );
    }

    const { container, rerender } = render(
      <MokiWanderProvider canWander>
        <Harness />
      </MokiWanderProvider>,
    );
    const btn = container.querySelector<HTMLElement>('[data-moki-wordmark-home="true"]')!;
    const svg = btn.querySelector("svg")!;
    mockRect(svg, { left: 16, top: 50, width: 62, height: 28 });

    fireEvent.click(btn);
    expect(container.querySelector('[data-moki-wander-stage="active"]')).not.toBeNull();
    expect(container.querySelector('[data-moki-wordmark-empty="true"]')).not.toBeNull();

    // 模拟打开设置弹窗或收起侧栏：Moki 立即安全归位
    rerender(
      <MokiWanderProvider canWander={false}>
        <Harness />
      </MokiWanderProvider>,
    );
    expect(container.querySelector('[data-moki-wander-stage="idle"]')).not.toBeNull();
    expect(container.querySelector('[role="status"]')?.getAttribute("data-visible")).toBe("false");
    expect(screen.queryByRole("status")).toBeNull();
  });
});
