import { render, screen } from "@testing-library/react";
import { runInAction } from "mobx";
import { afterEach, describe, expect, it, vi } from "vitest";
import { setAppBrandForTest } from "../../src/brand";
import { BrandEmblem, BrandWordmark } from "../../src/components/BrandMark";
import { formatBrandGreetingSlogan } from "../../src/components/MokiBrand/greetings";
import { ApplicationConnectionStore } from "../../src/features/runtime-access/ApplicationConnectionStore";
import { DesktopEntryPage } from "../../src/features/runtime-access/DesktopEntryPage";
import { WebLoginPage } from "../../src/features/runtime-access/WebLoginPage";
import { buildEnvironmentSummary } from "../../src/features/settings/SettingsDialog/AboutSettingsPage/aboutContent";
import { RootStore } from "../../src/stores/RootStore";

vi.mock("@tauri-apps/api/core", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@tauri-apps/api/core")>()),
  isTauri: () => true,
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => undefined }));
vi.mock("../../src/features/runtime-access/RuntimeEntryLayout/DotsBackground", () => ({
  DotsBackground: () => null,
}));
vi.mock("../../src/native-bridge/desktopLifecycle", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@tauri-apps/api/core")>()),
  getDesktopPlatform: async () => "macos",
  isDesktopWindowFullscreen: async () => false,
  listenDesktopWindowFullscreen: async () => () => undefined,
}));

describe("Build-time brand customization UI", () => {
  afterEach(() => {
    setAppBrandForTest(null);
  });

  it("replaces Moki visuals, wordmark, headings, and footer in custom brand mode", () => {
    setAppBrandForTest({
      mode: "custom",
      title: "Acme Assistant",
      display_name: "Acme Assistant",
      logo_url: "/assets/acme-logo.svg",
      wordmark_url: null,
      hero_image_url: null,
    });

    const connection = new ApplicationConnectionStore(new RootStore());
    runInAction(() => {
      connection.phase = "entry";
      connection.mode = "enterprise";
      connection.local_state = "ready";
    });

    const { container, unmount } = render(<DesktopEntryPage connection={connection} />);

    expect(screen.getByRole("heading", { name: "登录 Acme Assistant" })).toBeVisible();
    expect(screen.getByLabelText("Acme Assistant 品牌介绍")).toBeVisible();
    expect(container.querySelector('[data-custom-brand-stage="true"]')).not.toBeNull();
    expect(container.querySelector('[data-brand-hero="logo"] img')).toHaveAttribute("src", "/assets/acme-logo.svg");
    expect(container.querySelector('[data-brand-wordmark="lockup"]')).not.toBeNull();
    expect(screen.queryByRole("button", { name: /Moki/ })).toBeNull();
    expect(container.textContent).not.toContain("Moki");
    expect(container.textContent).not.toContain("莫器");

    unmount();
    connection.dispose();
  });

  it("renders optional custom wordmark and hero image when configured", () => {
    setAppBrandForTest({
      mode: "custom",
      title: "Nova Desk",
      logo_url: "/assets/nova-logo.png",
      wordmark_url: "/assets/nova-wordmark.svg",
      hero_image_url: "/assets/nova-hero.png",
    });

    const connection = new ApplicationConnectionStore(new RootStore());
    runInAction(() => {
      connection.phase = "login";
      connection.mode = "personal";
    });

    const { container, unmount } = render(<WebLoginPage connection={connection} />);

    expect(screen.getByRole("heading", { name: "登录 Nova Desk" })).toBeVisible();
    expect(container.querySelector('[data-brand-hero="image"]')).toHaveAttribute("src", "/assets/nova-hero.png");
    expect(container.querySelector('[data-brand-wordmark="image"] img')).toHaveAttribute("src", "/assets/nova-wordmark.svg");
    expect(container.textContent).not.toContain("Moki");

    unmount();
    connection.dispose();
  });

  it("inlines custom SVG wordmarks with scoped gradient/mask IDs for theme adaptation", () => {
    setAppBrandForTest({
      mode: "custom",
      title: "EZ Assistant",
      logo_url: "/assets/ez-logo.svg",
      wordmark_svg: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 32"><defs><linearGradient id="g"><stop stop-color="#436BF6"/></linearGradient></defs><rect width="24" height="24" fill="url(#g)"/><text x="32" y="20" fill="currentColor">EZ Assistant</text></svg>',
    });

    const { container } = render(
      <div>
        <BrandWordmark height={28} />
        <BrandWordmark height={42} />
      </div>,
    );

    const marks = container.querySelectorAll('[data-brand-wordmark="svg"] svg');
    expect(marks).toHaveLength(2);
    const id0 = marks[0]?.querySelector("linearGradient")?.getAttribute("id");
    const id1 = marks[1]?.querySelector("linearGradient")?.getAttribute("id");
    expect(id0).toBeTruthy();
    expect(id1).toBeTruthy();
    expect(id0).not.toBe(id1);
    expect(marks[0]?.querySelector("rect")?.getAttribute("fill")).toBe(`url(#${id0})`);
  });

  it("switches BrandWordmark, BrandEmblem, greeting slogans, and environment summary away from Moki", () => {
    setAppBrandForTest({
      mode: "custom",
      title: "星云助手",
      logo_url: "/assets/nebula.svg",
      wordmark_url: null,
    });

    const { container } = render(
      <div>
        <BrandWordmark height={24} />
        <BrandEmblem size={64} variant="wave" />
      </div>,
    );

    expect(container.querySelector('[data-moki-wordmark]')).toBeNull();
    expect(container.querySelector('[data-moki-character]')).toBeNull();
    expect(container.querySelector('[data-brand-emblem="custom"]')).toHaveAttribute("src", "/assets/nebula.svg");
    expect(screen.getByText("星云助手")).toBeVisible();

    expect(formatBrandGreetingSlogan("你说重点，Moki 接着办", "星云助手", false)).toBe("你说重点，星云助手 接着办");
    expect(formatBrandGreetingSlogan("你说重点，Moki 接着办", "Moki", true)).toBe("你说重点，Moki 接着办");

    const summary = buildEnvironmentSummary({
      app_version: "0.37.2",
      client_kind: "desktop",
      desktop_platform: "macos",
      connected: false,
      capabilities: null,
    });
    expect(summary).toContain("应用: 星云助手");
    expect(summary).not.toContain("Moki");
  });
});
