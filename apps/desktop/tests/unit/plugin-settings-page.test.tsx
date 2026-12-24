import { McpSettingsStore } from "../../src/features/settings/SettingsDialog/McpSettingsPage/store";
import type { RuntimeClient } from "../../src/runtime-client/RuntimeClient";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import type { McpServerSnapshot, InstalledPluginSnapshot, PluginMarketEntry, PluginOperationSnapshot } from "@ez-assistant/protocol";
import { AppMessageProvider } from "../../src/components/AppMessage";
import { PluginSettingsPage } from "../../src/features/settings/SettingsDialog/PluginSettingsPage";
import type { RootStore } from "../../src/stores/RootStore";
import { RootStoreProvider } from "../../src/stores/RootStoreContext";

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

const plugin = (sha256: string | null): InstalledPluginSnapshot => ({
  name: "warehouse-cad-guidance",
  display_name: "库房 CAD 绘图资料",
  description: "密集架库房布置规则",
  origin: { type: "center", center_id: "center-test" },
  version: sha256 ? "0.1.0" : null,
  sha256,
  enabled: Boolean(sha256),
  package_state: "available",
  settings_revision: "revision-1",
  configuration: [],
  external_software: [],
  skills: [],
  mcp: [],
});

const market: PluginMarketEntry = {
  name: "warehouse-cad-guidance",
  display_name: "库房 CAD 绘图资料",
  description: "密集架库房布置规则",
  versions: [{ version: "0.1.0", sha256: "a".repeat(64), size_bytes: 1024, archive_format: "zip", skills: [], mcp: [] }],
};

function renderPage(installed: InstalledPluginSnapshot | null, cleanup_blocked = false, operations: readonly PluginOperationSnapshot[] = [], mcp?: McpServerSnapshot) {
  const command = vi.fn(async (request: { type: string; payload?: { expected_active_sha256?: string | null } }) => {
    if (request.type === "get_mcp_configuration") return { payload: { snapshot: { revision: "root", needs_refresh: false, servers: mcp ? [mcp] : [], diagnostics: [] } } };
    if (request.type === "list_plugins") return { payload: { plugins: installed ? [installed] : [], operations, cleanup_blocked } };
    if (request.type === "list_plugin_market") return { payload: { plugins: [market] } };
    if (request.type === "mutate_plugin_settings") return { payload: { plugin: { ...installed, enabled: false, settings_revision: "revision-2" } } };
    if (request.type === "resolve_plugin_package") return { payload: {
      name: market.name, version: "0.1.0", sha256: "a".repeat(64), size_bytes: 1024,
      format: "zip", origin: { type: "center", center_id: "center-test" }, expected_active_sha256: request.payload?.expected_active_sha256 ?? null,
    } };
    if (request.type === "begin_plugin_install") return { payload: { key: "plugin-auto-update", kind: "update", phase: "accepted", committed_names: [], cancel_requested: false, error_code: null, cleanup_required: false, received_bytes: null, total_bytes: null } };
    if (request.type === "get_plugin_operation") return { payload: { key: "plugin-auto-update", kind: "update", phase: "succeeded", committed_names: [market.name], cancel_requested: false, error_code: null, cleanup_required: false, received_bytes: null, total_bytes: null } };
    throw new Error(`Unexpected command: ${request.type}`);
  });
  const runtime = { command, listPluginConfigFiles: vi.fn(async () => ({ files: [] })) } as unknown as RuntimeClient;
  const store = {
    settings: { mcp: new McpSettingsStore(() => runtime) },
    local_runtime_client: { command, listPluginConfigFiles: vi.fn(async () => ({ files: [] })) },
    local_connection: { capabilities: { mode: "enterprise" } },
    local_projection: { application: null, is_stale: true },
  } as unknown as RootStore;
  render(<AppMessageProvider><RootStoreProvider store={store}><PluginSettingsPage onDirtyChange={vi.fn()} /></RootStoreProvider></AppMessageProvider>);
  return command;
}

it("shows one catalog entry and keeps the card detail separate from its actions menu", async () => {
  renderPage(plugin("a".repeat(64)));
  const action = await screen.findByRole("button", { name: "操作 库房 CAD 绘图资料" });
  expect(screen.getAllByText("库房 CAD 绘图资料")).toHaveLength(1);
  expect(screen.queryByRole("button", { name: "安装 库房 CAD 绘图资料" })).not.toBeInTheDocument();
  fireEvent.click(action);
  expect(screen.getByRole("menu", { name: "库房 CAD 绘图资料 操作" })).toBeVisible();
  expect(screen.getByRole("menuitem", { name: "停用插件" })).toBeVisible();
  expect(screen.getByRole("menuitem", { name: "检查更新" })).toBeVisible();
  expect(screen.getByRole("menuitem", { name: "卸载插件…" })).toBeVisible();
  expect(screen.queryByText("包内能力")).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "查看 库房 CAD 绘图资料 详情" }));
  expect(screen.getByText("包内能力")).toBeVisible();
});

it("searches the unified catalog and offers installation for a market package", async () => {
  const command = renderPage(null);
  await screen.findByRole("button", { name: "安装 库房 CAD 绘图资料" });
  fireEvent.change(screen.getByRole("searchbox", { name: "搜索插件" }), { target: { value: "不存在" } });
  expect(screen.getByText("没有匹配的插件。")).toBeVisible();
  fireEvent.change(screen.getByRole("searchbox", { name: "搜索插件" }), { target: { value: "CAD" } });
  fireEvent.click(screen.getByRole("button", { name: "安装 库房 CAD 绘图资料" }));
  await waitFor(() => expect(command).toHaveBeenCalledWith({ type: "resolve_plugin_package", payload: { name: market.name, expected_active_sha256: null } }));
  expect(screen.getByRole("dialog", { name: "安装插件" })).toBeVisible();
});

it("keeps retained plugin settings reachable while its install action is a plus button", async () => {
  renderPage(plugin(null));
  await screen.findByRole("button", { name: "安装 库房 CAD 绘图资料" });
  fireEvent.click(screen.getByRole("button", { name: "查看 库房 CAD 绘图资料 详情" }));
  expect(screen.getByText(/当前未安装插件包；原有配置与运行数据保留/)).toBeVisible();
});

it("shows a saved plugin setting in the app message layer instead of an inline banner", async () => {
  renderPage(plugin("a".repeat(64)));
  fireEvent.click(await screen.findByRole("button", { name: "操作 库房 CAD 绘图资料" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "停用插件" }));
  const message = await screen.findByText("插件设置已保存。");
  expect(message.closest('[role="status"]')).toBeInTheDocument();
  expect(screen.queryByText("插件设置已保存。", { selector: "p" })).not.toBeInTheDocument();
});

it("views a completed operation record without announcing completion again", async () => {
  const completed: PluginOperationSnapshot = {
    key: "plugin-completed", kind: "install", phase: "succeeded",
    committed_names: [market.name], cancel_requested: false, error_code: null,
    cleanup_required: false, received_bytes: null, total_bytes: null,
  };
  renderPage(plugin("a".repeat(64)), false, [completed]);
  fireEvent.click(await screen.findByRole("button", { name: "查看" }));
  expect(screen.getByRole("dialog", { name: "安装插件" })).toBeVisible();
  expect(screen.getByText("插件操作已完成")).toBeVisible();
  expect(screen.queryByText("插件操作已完成。")).not.toBeInTheDocument();
});

it("reports the current market package as up to date without starting another installation", async () => {
  const command = renderPage(plugin("a".repeat(64)));
  fireEvent.click(await screen.findByRole("button", { name: "操作 库房 CAD 绘图资料" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "检查更新" }));
  expect(await screen.findByText("插件已是最新版本。")).toBeVisible();
  expect(command).not.toHaveBeenCalledWith(expect.objectContaining({ type: "begin_plugin_install" }));
});

it("keeps plugin actions available while a cleanup warning is recorded", async () => {
  renderPage(plugin("a".repeat(64)), true);
  expect(await screen.findByText("插件目录存在待清理记录，应用会自动重试，不影响其他插件操作。")).toBeVisible();
  expect(screen.getByRole("button", { name: "上传插件" })).toBeEnabled();
  fireEvent.click(screen.getByRole("button", { name: "操作 库房 CAD 绘图资料" }));
  expect(screen.getByRole("menuitem", { name: "检查更新" })).toBeEnabled();
  expect(screen.getByRole("menuitem", { name: "卸载插件…" })).toBeEnabled();
});

it("automatically starts a center update when the catalog shows a newer package", async () => {
  const command = renderPage({ ...plugin("b".repeat(64)), version: "0.0.9" });
  await waitFor(() => expect(command).toHaveBeenCalledWith({ type: "resolve_plugin_package", payload: { name: market.name, expected_active_sha256: "b".repeat(64) } }));
  await waitFor(() => expect(command).toHaveBeenCalledWith(expect.objectContaining({ type: "begin_plugin_install" })));
  expect(screen.queryByRole("button", { name: "确认并开始更新" })).not.toBeInTheDocument();
});

it("opens plugin MCP in the shared managed detail even when disconnected", async () => {
  const installed = { ...plugin("a".repeat(64)), mcp: ["search"], configuration: [{ name: "token", label: "Plugin token", required: true, secret: true, is_set: false }] };
  renderPage(installed, false, [], {
    source: { type: "plugin", name: installed.name }, server_key: "search", display_name: "Search service", description: "", transport: "streamable_http", enabled: false, runtime_state: "unavailable", tool_count: 0, needs_refresh: false, target_summary: "Managed HTTP", startup_timeout_ms: null, tool_timeout_ms: null, environment_keys: [], header_keys: ["X-Key"],
    managed: { revision: "plugin-file", definition_digest: "digest", configured_enabled: false, source_enabled: true, source_available: true, configuration_ready: true, environment: {}, headers: { "X-Key": false }, parameters: [], parameter_bindings: {} },
  });
  fireEvent.click(await screen.findByRole("button", { name: "查看 库房 CAD 绘图资料 详情" }));
  fireEvent.change(screen.getByLabelText("Plugin token"), { target: { value: "unsaved" } });
  fireEvent.click(screen.getByRole("button", { name: "search" }));
  expect(screen.getByText("请先保存或清空当前参数和文件草稿。")).toBeVisible();
  fireEvent.change(screen.getByLabelText("Plugin token"), { target: { value: "" } });
  fireEvent.click(screen.getByRole("button", { name: "search" }));
  expect(await screen.findByRole("heading", { name: "Search service" })).toBeVisible();
  expect(screen.queryByLabelText("服务 URL")).not.toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "删除服务…" })).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: "返回插件详情" })).toBeVisible();
  expect(screen.getByLabelText("请求头值 1")).toHaveValue("");
  expect(screen.getByRole("button", { name: "刷新此服务" })).toBeEnabled();
});

it("displays auto-detected external software path, instructions, and download url", async () => {
  const installed: InstalledPluginSnapshot = {
    ...plugin("a".repeat(64)),
    external_software: [
      {
        name: "python3",
        display_name: "Python 3",
        is_set: true,
        instructions: "内置脚本依赖 Python 3，无需安装第三方包。",
        download_url: "https://www.python.org/downloads/",
        detected_path: "/usr/bin/python3",
      },
      {
        name: "custom-cad",
        display_name: "Custom CAD",
        is_set: false,
        instructions: "请先安装 Custom CAD 并指定可执行文件路径。",
      },
    ],
  };
  renderPage(installed);
  fireEvent.click(await screen.findByRole("button", { name: "查看 库房 CAD 绘图资料 详情" }));
  expect(screen.getByText("能力待处理：缺少 1 项外部软件路径")).toBeVisible();
  expect(screen.getByText("已自动探测：/usr/bin/python3")).toBeVisible();
  expect(screen.getByText("内置脚本依赖 Python 3，无需安装第三方包。")).toBeVisible();
  expect(screen.getByRole("link", { name: "下载地址：https://www.python.org/downloads/" })).toHaveAttribute("href", "https://www.python.org/downloads/");
  expect(screen.getByText("请先安装 Custom CAD 并指定可执行文件路径。")).toBeVisible();
  expect(screen.queryByRole("button", { name: "清除" })).not.toBeInTheDocument();
});

it("shows active background download banner and lets the user minimize the dialog without cancelling", async () => {
  const downloading: PluginOperationSnapshot = {
    key: "plugin-downloading", kind: "install", phase: "preparing",
    committed_names: [], cancel_requested: false, error_code: null,
    cleanup_required: false, received_bytes: 2 * 1024 * 1024, total_bytes: 10 * 1024 * 1024,
  };
  const command = renderPage(plugin("a".repeat(64)), false, [downloading]);
  expect(await screen.findByText("后台进行中（1）")).toBeVisible();
  expect(screen.getByText("2.0 MiB / 10.0 MiB · 20%")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "查看详情" }));
  expect(screen.getByRole("dialog", { name: "安装插件" })).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "后台运行" }));
  expect(screen.queryByRole("dialog", { name: "安装插件" })).not.toBeInTheDocument();
  expect(command).not.toHaveBeenCalledWith(expect.objectContaining({ type: "cancel_plugin_operation" }));
});

it("marks unsupported-platform market plugins clearly and disables installation", async () => {
  const market_entries: PluginMarketEntry[] = [
    {
      name: "kicad-eda",
      display_name: "KiCad EDA",
      description: "电路板设计插件",
      versions: [{
        version: "1.0.0",
        sha256: "b".repeat(64),
        size_bytes: 2048,
        archive_format: "zip",
        platforms: [{ os: "macos", arch: "arm64" }, { os: "windows", arch: "x64" }],
        min_host_version: "0.34.0",
        skills: [],
        mcp: [],
      }],
    },
    {
      name: "linux-helper",
      display_name: "Linux Helper",
      description: "支持 Linux 的工具插件",
      versions: [{
        version: "1.0.0",
        sha256: "c".repeat(64),
        size_bytes: 1024,
        archive_format: "zip",
        platforms: [{ os: "linux", arch: "x64" }],
        min_host_version: "0.34.0",
        skills: [],
        mcp: [],
      }],
    },
  ];
  const command = vi.fn(async (request: { type: string }) => {
    if (request.type === "list_plugins") return { payload: { plugins: [], operations: [], cleanup_blocked: false } };
    if (request.type === "list_plugin_market") return { payload: { plugins: market_entries } };
    throw new Error(`Unexpected command: ${request.type}`);
  });
  const runtime = { command, listPluginConfigFiles: vi.fn(async () => ({ files: [] })) } as unknown as RuntimeClient;
  const store = {
    settings: { mcp: new McpSettingsStore(() => runtime) },
    local_runtime_client: runtime,
    local_connection: { capabilities: { mode: "enterprise", platform: "linux", architecture: "x86_64", runtime_version: "0.37.1" } },
    local_projection: { application: null, is_stale: true },
  } as unknown as RootStore;
  render(<AppMessageProvider><RootStoreProvider store={store}><PluginSettingsPage onDirtyChange={vi.fn()} /></RootStoreProvider></AppMessageProvider>);

  const unsupported_btn = await screen.findByRole("button", { name: "安装 KiCad EDA" });
  expect(unsupported_btn).toBeDisabled();
  expect(screen.getByText(/当前平台暂不支持 · 电路板设计插件/)).toBeVisible();
  expect(screen.getByRole("button", { name: "安装 Linux Helper" })).toBeEnabled();

  fireEvent.click(screen.getByRole("button", { name: "查看 KiCad EDA 详情" }));
  expect(screen.getByText("支持平台：macOS (arm64)、Windows (x64)")).toBeVisible();
  expect(screen.getByRole("alert")).toHaveTextContent("当前平台（Linux (x64)）暂不支持该插件（仅支持：macOS (arm64)、Windows (x64)）。");
  expect(screen.getByRole("button", { name: "安装插件" })).toBeDisabled();
  expect(command).not.toHaveBeenCalledWith(expect.objectContaining({ type: "resolve_plugin_package" }));
});

it("renders Antigravity-style featured hero, segmented tabs, embedded filter chips, and rich skill detail in workspace mode", async () => {
  const workbench_plugin: InstalledPluginSnapshot = {
    name: "hibrush-studio",
    display_name: "Hibrush 灵感画廊",
    description: "AI 灵感瀑布流与提示词工作台",
    origin: { type: "upload" },
    version: "1.2.0",
    sha256: "d".repeat(64),
    enabled: true,
    package_state: "available",
    settings_revision: "rev-hb",
    configuration: [],
    external_software: [],
    skills: ["hibrush-prompt", "hibrush-gallery"],
    mcp: ["hibrush"],
    ui: {
      entries: [{
        id: "studio",
        title: "Hibrush 工作台",
        kind: "app",
        resource: { type: "package", path: "ui/studio.html" },
        input_schema: {},
        capabilities: ["set-composer-draft"],
        csp: { connectDomains: [], resourceDomains: [], frameDomains: [], baseUriDomains: [] },
        readable_snapshot_schemas: [],
      }],
    },
  };
  const market_only: PluginMarketEntry = {
    name: "weather-radar",
    display_name: "天气查询",
    description: "按地名查询实时天气与分时预报",
    versions: [{
      version: "0.4.0",
      sha256: "e".repeat(64),
      size_bytes: 5120,
      archive_format: "zip",
      skills: ["weather-lookup"],
      mcp: [],
    }],
  };

  const command = vi.fn(async (request: { type: string }) => {
    if (request.type === "list_plugins") return { payload: { plugins: [workbench_plugin], operations: [], cleanup_blocked: false } };
    if (request.type === "list_plugin_market") return { payload: { plugins: [market_only] } };
    if (request.type === "list_skills") {
      return {
        payload: {
          snapshot: {
            available: true,
            diagnostics: [],
            skills: [
              {
                name: "hibrush-prompt",
                plugin_name: "hibrush-studio",
                description: "根据主题生成结构化生图提示词并预填到工作台",
                source: "plugin",
                model_invocable: true,
                user_invocable: true,
                enabled: true,
                health: "ready",
              },
              {
                name: "hibrush-gallery",
                plugin_name: "hibrush-studio",
                description: "按风格筛选线上灵感画廊素材",
                source: "plugin",
                model_invocable: true,
                user_invocable: true,
                enabled: true,
                health: "ready",
              },
            ],
          },
        },
      };
    }
    throw new Error(`Unexpected command: ${request.type}`);
  });

  const runtime = { command, listPluginConfigFiles: vi.fn(async () => ({ files: [] })) } as unknown as RuntimeClient;
  const store = {
    settings: { mcp: new McpSettingsStore(() => runtime) },
    local_runtime_client: runtime,
    local_connection: { capabilities: { mode: "enterprise" } },
    local_projection: { application: null, is_stale: true },
  } as unknown as RootStore;

  render(
    <AppMessageProvider>
      <RootStoreProvider store={store}>
        <PluginSettingsPage mode="workspace" onDirtyChange={vi.fn()} sidebar_open />
      </RootStoreProvider>
    </AppMessageProvider>,
  );

  // Featured Hero Banner 展示多个可切换图标卡片
  expect(await screen.findByRole("region", { name: "精选推荐插件" })).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "预览精选插件 Hibrush 灵感画廊" }));
  expect(screen.getByRole("heading", { level: 2, name: "Hibrush 灵感画廊" })).toBeVisible();

  // 使用筛选器添加内嵌 Chip，Hero 自动收起并展示扁平结果流
  fireEvent.click(screen.getByRole("button", { name: "筛选插件" }));
  fireEvent.click(screen.getByRole("menuitem", { name: /含工作台/ }));
  expect(screen.getByRole("button", { name: "移除筛选 含工作台" })).toBeVisible();
  expect(screen.queryByRole("region", { name: "精选推荐插件" })).not.toBeInTheDocument();
  expect(screen.getByText("共找到 1 个匹配插件")).toBeVisible();
  expect(screen.queryByRole("button", { name: "查看 天气查询 详情" })).not.toBeInTheDocument();

  // 清空筛选并切换到「已安装」Tab
  fireEvent.click(screen.getByRole("button", { name: "清空搜索和筛选" }));
  fireEvent.click(screen.getByRole("tab", { name: /已安装/ }));
  expect(screen.queryByRole("button", { name: "查看 天气查询 详情" })).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: "查看 Hibrush 灵感画廊 详情" })).toBeVisible();

  // 进入详情页，验证面包屑、实时技能描述、就绪度明细与分区切换
  fireEvent.click(screen.getByRole("button", { name: "查看 Hibrush 灵感画廊 详情" }));
  expect(screen.getByRole("navigation", { name: "插件导航" })).toHaveTextContent("插件/hibrush-studio");
  expect(await screen.findByText("根据主题生成结构化生图提示词并预填到工作台")).toBeVisible();
  expect(screen.getByText("/hibrush-prompt")).toBeVisible();
  expect(screen.getByText("右侧工作台 · Hibrush 工作台")).toBeVisible();

  fireEvent.click(screen.getByRole("button", { name: /查看 .* 项明细/ }));
  expect(screen.getByText("MCP · hibrush")).toBeVisible();

  fireEvent.click(screen.getByRole("tab", { name: "配置与文件" }));
  expect(screen.getByText(/配置项已收敛至插件右侧工作台/)).toBeVisible();
  expect(screen.getByRole("button", { name: "卸载插件" })).toBeVisible();

  // 点击面包屑返回插件列表
  fireEvent.click(screen.getByRole("navigation", { name: "插件导航" }).querySelector("button")!);
  expect(screen.getByRole("heading", { level: 1, name: "插件" })).toBeVisible();
});

it("loads plugin icons, filters by category and market ui_summary, and shows v3 metadata in detail", async () => {
  const create_object_url = vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:plugin-icon-test");
  const fetchPluginIconBlob = vi.fn(async () => new Blob(["<svg/>"], { type: "image/svg+xml" }));

  const shared_market: PluginMarketEntry = {
    name: "design-studio",
    display_name: "灵感画板",
    description: "可视化设计工作台",
    source: "shared",
    category: "design",
    tags: ["ui", "canvas"],
    icon_sha256: "f".repeat(64),
    icon_mime: "image/svg+xml",
    featured: true,
    sort_order: 20,
    versions: [{
      version: "2.1.0",
      sha256: "1".repeat(64),
      size_bytes: 4096,
      archive_format: "zip",
      skills: ["sketch-brief"],
      mcp: ["design-mcp"],
      ui_summary: {
        app_count: 1,
        card_count: 1,
        entries: [
          { id: "canvas", title: "画板工作台", kind: "app" },
          { id: "preview", title: "设计预览卡", kind: "card" },
        ],
      },
      release_notes: "新增 SVG 导出与深色模式适配。",
      author: "Moki Design",
      homepage: "https://example.com/design-studio",
      icon_sha256: "f".repeat(64),
      icon_mime: "image/svg+xml",
    }],
  };
  const dev_market: PluginMarketEntry = {
    name: "repo-helper",
    display_name: "仓库助手",
    description: "研发代码检索工具",
    source: "organization",
    category: "development",
    tags: ["git"],
    versions: [{
      version: "1.0.0",
      sha256: "2".repeat(64),
      size_bytes: 2048,
      archive_format: "zip",
      skills: ["repo-search"],
      mcp: [],
    }],
  };

  const command = vi.fn(async (request: { type: string }) => {
    if (request.type === "list_plugins") return { payload: { plugins: [], operations: [], cleanup_blocked: false } };
    if (request.type === "list_plugin_market") return { payload: { plugins: [dev_market, shared_market] } };
    throw new Error(`Unexpected command: ${request.type}`);
  });

  const runtime = {
    instance_id: "inst-v3",
    command,
    listPluginConfigFiles: vi.fn(async () => ({ files: [] })),
    fetchPluginIconBlob,
  } as unknown as RuntimeClient;
  const store = {
    settings: { mcp: new McpSettingsStore(() => runtime) },
    local_runtime_client: runtime,
    local_connection: { capabilities: { mode: "enterprise" } },
    local_projection: { application: null, is_stale: true },
  } as unknown as RootStore;

  render(
    <AppMessageProvider>
      <RootStoreProvider store={store}>
        <PluginSettingsPage onDirtyChange={vi.fn()} />
      </RootStoreProvider>
    </AppMessageProvider>,
  );

  // Featured=true 插件自动成为默认 Hero 标题，并拉取真实图标；市场列表按 Antigravity 分类货架分组展示
  expect(await screen.findByRole("heading", { level: 2, name: "灵感画板" })).toBeVisible();
  expect(screen.getByRole("heading", { level: 2, name: "设计创意" })).toBeVisible();
  expect(screen.getByRole("heading", { level: 2, name: "研发工程" })).toBeVisible();
  await waitFor(() => expect(fetchPluginIconBlob).toHaveBeenCalledWith("design-studio", { sha: "f".repeat(64) }));
  expect(create_object_url).toHaveBeenCalled();

  // 通过圆形筛选器按分类筛选（在搜索栏插入内嵌 Chip）
  fireEvent.click(screen.getByRole("button", { name: "筛选插件" }));
  fireEvent.click(screen.getByRole("menuitem", { name: /设计创意/ }));
  expect(screen.getByRole("button", { name: "移除筛选 设计创意" })).toBeVisible();
  expect(screen.getByText("共找到 1 个匹配插件")).toBeVisible();

  // 清空后用「含工作台」筛选未安装的市场插件（依赖 ui_summary）
  fireEvent.click(screen.getByRole("menuitem", { name: "清除全部筛选" }));
  fireEvent.click(screen.getByRole("button", { name: "筛选插件" }));
  fireEvent.click(screen.getByRole("menuitem", { name: /含工作台/ }));
  expect(screen.getByText("共找到 1 个匹配插件")).toBeVisible();
  expect(screen.getByRole("button", { name: "查看 灵感画板 详情" })).toBeVisible();
  expect(screen.queryByRole("button", { name: "查看 仓库助手 详情" })).not.toBeInTheDocument();

  // 打开未安装的市场详情，验证来源、分类、标签、作者、主页、ui_summary 与版本说明
  fireEvent.click(screen.getByRole("button", { name: "查看 灵感画板 详情" }));
  expect(screen.getByText("设计创意")).toBeVisible();
  expect(screen.getAllByText("平台共享").length).toBeGreaterThanOrEqual(1);
  expect(screen.getByText("#canvas")).toBeVisible();
  expect(screen.getByText("作者：Moki Design")).toBeVisible();
  expect(screen.getByRole("link", { name: "主页 ↗" })).toHaveAttribute("href", "https://example.com/design-studio");
  expect(screen.getByText("右侧工作台 · 画板工作台")).toBeVisible();
  expect(screen.getByText("消息卡片 · 设计预览卡")).toBeVisible();
  expect(screen.getByText("新增 SVG 导出与深色模式适配。")).toBeVisible();
});
