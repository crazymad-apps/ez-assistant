import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { buildHtmlPreviewProxyUrl, HtmlPreview } from "../../src/components/HtmlPreview";

afterEach(() => {
  cleanup();
});

describe("HtmlPreview sandbox proxy & sidebar open", () => {
  it("builds valid runtime html-preview-proxy URLs and rejects invalid addresses", () => {
    expect(buildHtmlPreviewProxyUrl("http://127.0.0.1:41234")).toBe("http://127.0.0.1:41234/ui/html-preview-proxy");
    expect(buildHtmlPreviewProxyUrl("https://runtime.example.com/subpath")).toBe("https://runtime.example.com/ui/html-preview-proxy");
    expect(buildHtmlPreviewProxyUrl("tauri://localhost")).toBeNull();
    expect(buildHtmlPreviewProxyUrl(null)).toBeNull();
  });

  it("uses isolated /ui/html-preview-proxy iframe, completes postMessage handshake, and exits fullscreen on proxy Escape", () => {
    const on_open_sidebar = vi.fn();
    const on_escape = vi.fn();
    const html = "<!doctype html><html><head><title>3D Demo</title></head><body><canvas id='gl'></canvas></body></html>";

    const { container } = render(
      <HtmlPreview
        compact
        html={html}
        on_escape={on_escape}
        on_open_in_sidebar={on_open_sidebar}
        proxy_url="http://127.0.0.1:45678/ui/html-preview-proxy"
        show_toolbar
        title="3D Demo"
      />,
    );

    const iframe = container.querySelector("iframe") as HTMLIFrameElement | null;
    expect(iframe).toBeTruthy();
    expect(iframe?.getAttribute("data-sandbox-mode")).toBe("proxy");
    expect(iframe?.getAttribute("src")).toBe("http://127.0.0.1:45678/ui/html-preview-proxy");
    expect(iframe?.getAttribute("srcdoc")).toBeNull();

    const post_spy = vi.fn();
    Object.defineProperty(iframe!, "contentWindow", {
      value: { postMessage: post_spy },
      configurable: true,
    });

    // 模拟沙箱代理发出 ready 握手消息
    window.dispatchEvent(
      new MessageEvent("message", {
        data: { type: "moki/html-preview-ready" },
        source: iframe!.contentWindow as MessageEventSource,
      }),
    );

    expect(post_spy).toHaveBeenCalledWith(
      { type: "moki/html-preview-render", html },
      "*",
    );

    // 点击「在侧边栏打开」
    fireEvent.click(screen.getByRole("button", { name: "在侧边栏打开" }));
    expect(on_open_sidebar).toHaveBeenCalledTimes(1);

    // 进入全屏并通过沙箱内部 Escape 消息退出
    fireEvent.click(screen.getByRole("button", { name: "全屏预览" }));
    expect(container.firstElementChild?.getAttribute("data-fullscreen")).toBe("true");
    act(() => {
      window.dispatchEvent(
        new MessageEvent("message", {
          data: { type: "moki/html-preview-escape" },
          source: iframe!.contentWindow as MessageEventSource,
        }),
      );
    });
    expect(on_escape).toHaveBeenCalledTimes(1);
    expect(container.firstElementChild?.getAttribute("data-fullscreen")).toBe("false");
  });

  it("falls back to srcDoc when no runtime proxy URL is available", () => {
    const { container } = render(
      <HtmlPreview
        html="<div>fallback</div>"
        proxy_url={null}
        show_toolbar
        title="Offline"
      />,
    );
    const iframe = container.querySelector("iframe");
    expect(iframe?.getAttribute("data-sandbox-mode")).toBe("srcdoc");
    expect(iframe?.getAttribute("srcdoc")).toBe("<div>fallback</div>");
  });
});
