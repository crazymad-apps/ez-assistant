import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { UiAppSummary } from "@ez-assistant/protocol";
import { ApplicationPicker } from "../../src/features/mcp-apps/ApplicationPicker";
import type { ResourceTabGroup, ResourceWorkspaceStore } from "../../src/features/resource-workspace/ResourceWorkspaceStore";

const test_group = { id: "group-1" } as unknown as ResourceTabGroup;

afterEach(() => {
  cleanup();
  window.localStorage.clear();
  vi.restoreAllMocks();
});

const sample_apps: UiAppSummary[] = [
  {
    target: { type: "plugin", name: "chimo", entry_id: "quote" },
    entry: {
      id: "quote",
      title: "尺墨 · 非标识图核价工作台",
      kind: "app",
      resource: { type: "package", path: "ui/quote.html" },
      input_schema: {},
      capabilities: [],
      csp: { connectDomains: [], resourceDomains: [], frameDomains: [], baseUriDomains: [] },
      readable_snapshot_schemas: [],
    },
  },
  {
    target: { type: "plugin", name: "chimo", entry_id: "viewer-3d" },
    entry: {
      id: "viewer-3d",
      title: "尺墨 3D 装配体查看器",
      kind: "app",
      resource: { type: "package", path: "ui/viewer.html" },
      input_schema: {},
      capabilities: [],
      csp: { connectDomains: [], resourceDomains: [], frameDomains: [], baseUriDomains: [] },
      readable_snapshot_schemas: [],
    },
  },
  {
    target: { type: "plugin", name: "hibrush", entry_id: "studio" },
    entry: {
      id: "studio",
      title: "Hibrush 工作台",
      kind: "app",
      resource: { type: "package", path: "ui/studio.html" },
      input_schema: {},
      capabilities: [],
      csp: { connectDomains: [], resourceDomains: [], frameDomains: [], baseUriDomains: [] },
      readable_snapshot_schemas: [],
    },
  },
];

function createWorkspace(apps: readonly UiAppSummary[] = sample_apps) {
  const openApp = vi.fn();
  const command = vi.fn(async (request: { type: string }) => {
    if (request.type === "list_ui_apps") {
      return { payload: { apps, unavailable_sources: [] } };
    }
    throw new Error(`Unexpected command: ${request.type}`);
  });
  return {
    openApp,
    workspace: {
      client: { command },
      openApp,
    } as unknown as ResourceWorkspaceStore,
  };
}

describe("ApplicationPicker launchpad", () => {
  it("opens in flat icon grid view by default, supports toggling to list view, and auto-switches to list while searching", async () => {
    const { workspace, openApp } = createWorkspace();
    const on_close = vi.fn();
    render(<ApplicationPicker group={test_group} on_close={on_close} workspace={workspace} />);

    // 默认唤出为平铺图标视图
    expect(await screen.findByLabelText("平铺应用列表")).toBeVisible();
    expect(screen.getByRole("button", { name: "平铺图标视图" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: "尺墨 · 非标识图核价工作台" })).toBeVisible();

    // 输入搜索内容后自动切换为列表视图
    const search = screen.getByRole("searchbox", { name: "搜索应用" });
    fireEvent.change(search, { target: { value: "Hibrush" } });
    expect(screen.getByLabelText("应用列表")).toBeVisible();
    expect(screen.queryByLabelText("平铺应用列表")).not.toBeInTheDocument();
    expect(screen.getByText("hibrush")).toBeVisible();

    // 清空搜索后自动还原平铺网格视图
    fireEvent.click(screen.getByRole("button", { name: "清空应用搜索" }));
    expect(screen.getByLabelText("平铺应用列表")).toBeVisible();

    // 手动切换到列表视图并打开应用
    fireEvent.click(screen.getByRole("button", { name: "列表视图" }));
    expect(screen.getByLabelText("应用列表")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: /Hibrush 工作台/ }));
    expect(openApp).toHaveBeenCalledWith(sample_apps[2]!.target, {}, undefined, test_group);
    expect(on_close).toHaveBeenCalledTimes(1);
  });

  it("supports plugin group chips, quick URL search connect, and external URL form", async () => {
    const { workspace, openApp } = createWorkspace();
    const on_close = vi.fn();
    render(<ApplicationPicker group={test_group} on_close={on_close} workspace={workspace} />);

    await screen.findByLabelText("平铺应用列表");

    // 同一插件有多个入口时自动出现分组胶囊
    fireEvent.click(screen.getByRole("button", { name: "chimo" }));
    expect(screen.getByRole("button", { name: "尺墨 · 非标识图核价工作台" })).toBeVisible();
    expect(screen.queryByRole("button", { name: "Hibrush 工作台" })).not.toBeInTheDocument();

    // 底部外部应用连接表单保持原契约
    fireEvent.change(screen.getByRole("textbox", { name: "外部应用地址" }), {
      target: { value: "https://example.com/app" },
    });
    fireEvent.click(screen.getByRole("button", { name: "连接外部应用" }));
    expect(openApp).toHaveBeenCalledWith({ type: "external", url: "https://example.com/app" }, {}, undefined, test_group);
    expect(on_close).toHaveBeenCalledTimes(1);
  });
});
