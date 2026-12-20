import { act, fireEvent, render, screen } from "@testing-library/react";
import { runInAction } from "mobx";
import { describe, expect, it, vi } from "vitest";
import { ApplicationConnectionStore } from "../../src/features/runtime-access/ApplicationConnectionStore";
import { DesktopEntryPage } from "../../src/features/runtime-access/DesktopEntryPage";
import { RuntimeConnectionForm } from "../../src/features/runtime-access/RuntimeConnectionForm";
import { WebLoginPage } from "../../src/features/runtime-access/WebLoginPage";
import { AppearanceProvider } from "../../src/stores/AppearanceContext";
import { AppearanceStore } from "../../src/stores/AppearanceStore";
import { RootStore } from "../../src/stores/RootStore";

vi.mock("@tauri-apps/api/core", async (importOriginal) => ({
  ...await importOriginal<typeof import("@tauri-apps/api/core")>(), isTauri: () => true,
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => undefined }));
vi.mock("../../src/features/runtime-access/RuntimeEntryLayout/DotsBackground", () => ({ DotsBackground: () => null }));

vi.mock("../../src/native-bridge/desktopLifecycle", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../src/native-bridge/desktopLifecycle")>(),
  getDesktopPlatform: async () => "macos",
}));

describe("Runtime switch form", () => {
  it("renders changing initialization phases and real work counts in the Desktop entry", async () => {
    const root = new RootStore();
    const connection = new ApplicationConnectionStore(root);
    runInAction(() => {
      connection.current = root; connection.pending = true; connection.phase = "entry"; connection.local_state = "ready";
      root.connection.markStartup({ status: "starting", stage: "history_backup", progress: { completed: 2, total: 7 }, database_version: null, target_version: "0.32.1", error: null });
    });
    const view = render(<RuntimeConnectionForm connection={connection} />);
    expect(screen.getByRole("button", { name: /正在备份会话历史（2 \/ 7 个文件）/ })).toBeDisabled();
    runInAction(() => root.connection.markStartup({ status: "starting", stage: "history_migration", progress: { completed: 1, total: 4 }, database_version: null, target_version: "0.32.1", error: null }));
    expect(await screen.findByRole("button", { name: /正在迁移会话历史（1 \/ 4 个会话／子任务）/ })).toBeDisabled();
    view.unmount(); connection.dispose();
  });

  it.each(["desktop", "web"] as const)("keeps the %s entry free of account menus after authenticated initialization fails", (entry) => {
    const connection = new ApplicationConnectionStore(new RootStore());
    runInAction(() => {
      connection.phase = entry === "desktop" ? "entry" : "loading";
      connection.mode = "enterprise";
      connection.local_state = "ready";
      connection.error = "初始化失败，请重试。";
      connection.session = {
        token: null, expires_at_ms: 0, instance_id: "fixture", mode: "enterprise", kind: "user",
        identity: { center_id: "fixture", organization_id: "org-fixture", organization_name: "测试组织", user_id: 1, username: "tester", display_name: "超级管理员" },
        login_context: "fixture",
      };
    });
    vi.spyOn(connection, "can_retry", "get").mockReturnValue(true);
    const retry = vi.spyOn(connection, "retryInitialization").mockResolvedValue();
    const view = render(entry === "desktop" ? <RuntimeConnectionForm connection={connection} /> : <WebLoginPage connection={connection} />);
    expect(screen.queryByRole("button", { name: "账号与 Runtime" })).not.toBeInTheDocument();
    expect(screen.queryByText("超级管理员")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "重试初始化" }));
    expect(retry).toHaveBeenCalledOnce();
    view.unmount();
    connection.dispose();
  });

  it("offers a clear update action without connecting or upgrading on render", () => {
    const connection = new ApplicationConnectionStore(new RootStore());
    runInAction(() => {
      connection.local_state = "upgrade_required";
      connection.mode = "enterprise";
      connection.local_error = "更新将重启 Runtime 并中断其正在执行的任务，随后自动备份和升级数据。";
    });
    const upgrade = vi.spyOn(connection, "upgradeLocal").mockReturnValue(new Promise(() => undefined));
    const connect = vi.spyOn(connection, "connectDesktop").mockResolvedValue();
    const view = render(<RuntimeConnectionForm connection={connection} />);
    expect(screen.getByText("本机 Runtime 待更新")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("中断其正在执行的任务");
    expect(screen.queryByRole("button", { name: "重试启动" })).not.toBeInTheDocument();
    expect(screen.queryByLabelText("企业账号")).not.toBeInTheDocument();
    expect(upgrade).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "更新并重启" }));
    expect(upgrade).toHaveBeenCalledOnce();
    expect(connect).not.toHaveBeenCalled();
    view.unmount();
    connection.dispose();
  });

  it.each(["local", "remote"] as const)("allows an enterprise account switch on the current %s Host without showing personal information", async (target) => {
    const root = new RootStore();
    const connection = new ApplicationConnectionStore(root);
    runInAction(() => {
      root.connection.state = "connected";
      root.connection.address = "http://localhost:17241";
      connection.current = root;
      connection.local_state = "ready";
      connection.mode = "enterprise";
      connection.target = target;
      connection.connected_target = target;
      connection.address = root.connection.address;
      connection.phase = "workspace";
      connection.session = { token: null, expires_at_ms: 0, instance_id: "fixture", mode: "enterprise", kind: "user", identity: null, login_context: "fixture" };
    });
    vi.spyOn(connection, "account_label", "get").mockReturnValue("不应显示的姓名");
    const connect = vi.spyOn(connection, "connectDesktop").mockResolvedValue();
    const view = render(<RuntimeConnectionForm connection={connection} settings />);
    const button = screen.getByRole("button", { name: "确认切换" });
    expect(button).toBeDisabled();
    expect(screen.queryByText("不应显示的姓名")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "当前连接" })).not.toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("企业账号"), { target: { value: "another-user" } });
    fireEvent.change(screen.getByLabelText("账号密码"), { target: { value: "fixture-password" } });
    expect(button).toBeEnabled();
    fireEvent.click(button);
    expect(connect).toHaveBeenCalledWith(target === "local" ? null : "http://localhost:17241", "fixture-password", false, "another-user");
    view.unmount();
    connection.dispose();
  });
  it.each([false, true])("keeps the update gate simple and shows an action only with an available update (%s)", (available) => {
    const connection = new ApplicationConnectionStore(new RootStore());
    runInAction(() => { connection.mode = "enterprise"; connection.local_state = "ready"; connection.host_update_required = true; });
    connection.updates.receive({ ...connection.updates.snapshot, revision: 1, available, required: true, phase: available ? "available" : "idle" });
    const connect = vi.spyOn(connection, "connectDesktop").mockResolvedValue();
    const view = render(<RuntimeConnectionForm connection={connection} />);
    expect(screen.queryByText("需要更新后继续使用")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("企业账号")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("账号密码")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /进入项目/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "检查更新" })).not.toBeInTheDocument();
    if (available) {
      fireEvent.click(screen.getByRole("button", { name: "更新并重启" }));
      expect(connection.updates.open).toBe(true);
      connection.updates.hide();
      expect(connection.update_required).toBe(true);
    } else {
      expect(screen.queryByRole("button", { name: "更新并重启" })).not.toBeInTheDocument();
      expect(screen.getByText("暂时无法更新，请稍后重试。")).toBeInTheDocument();
    }
    fireEvent.submit(view.container.querySelector("form")!);
    expect(connect).not.toHaveBeenCalled();
    view.unmount(); connection.dispose();
  });

  it("renders Moki 55/45 split-screen entry with interactive IP pose, theme switcher, and password visibility toggle", () => {
    const connection = new ApplicationConnectionStore(new RootStore());
    const appearance = new AppearanceStore();
    runInAction(() => {
      connection.phase = "entry";
      connection.mode = "enterprise";
      connection.local_state = "ready";
    });
    const view = render(
      <AppearanceProvider store={appearance}>
        <DesktopEntryPage connection={connection} />
      </AppearanceProvider>,
    );

    expect(screen.getByRole("heading", { name: "懂你，也办得到。" })).toBeVisible();
    expect(screen.getByRole("heading", { name: "登录 Moki" })).toBeVisible();
    expect(view.container.querySelector('[data-moki-character="wave"]')).toBeInTheDocument();

    // Password reveal toggle works cleanly without breaking form labels.
    const pwd = screen.getByLabelText("账号密码");
    expect(pwd).toHaveAttribute("type", "password");
    fireEvent.click(screen.getByRole("button", { name: "显示密码" }));
    expect(pwd).toHaveAttribute("type", "text");
    fireEvent.click(screen.getByRole("button", { name: "隐藏密码" }));
    expect(pwd).toHaveAttribute("type", "password");

    // Clicking Moki cycles its interactive pose.
    const mascotBtn = screen.getByRole("button", { name: "切换 Moki 展示动作与标语" });
    fireEvent.click(mascotBtn);
    expect(view.container.querySelector('[data-moki-character]')).not.toHaveAttribute("data-moki-character", "wave");

    // Theme switch toggles between light and dark directly from the login page.
    fireEvent.click(screen.getByRole("button", { name: "切换到深色外观" }));
    expect(appearance.preset.color_mode).toBe("dark");
    fireEvent.click(screen.getByRole("button", { name: "切换到浅色外观" }));
    expect(appearance.preset.color_mode).toBe("light");

    // Real connection states drive Moki's pose (e.g. organization selection -> present).
    act(() => {
      runInAction(() => {
        connection.organization_selection = {
          selection_token: "fixture-token",
          organizations: [{ id: "org-1", name: "莫器实验室" }],
        };
      });
    });
    expect(screen.getByRole("heading", { name: "选择工作组织" })).toBeVisible();
    expect(view.container.querySelector('[data-moki-character="present"]')).toBeInTheDocument();

    view.unmount();
    appearance.dispose();
    connection.dispose();
  });

  it("reacts to password focus, password reveal peek, typing, and capability card clicks on the login stage", async () => {
    const connection = new ApplicationConnectionStore(new RootStore());
    const appearance = new AppearanceStore();
    runInAction(() => {
      connection.phase = "entry";
      connection.mode = "enterprise";
      connection.local_state = "ready";
    });
    const view = render(
      <AppearanceProvider store={appearance}>
        <DesktopEntryPage connection={connection} />
      </AppearanceProvider>,
    );

    const stage = view.container.querySelector("[data-moki-mood]")!;
    expect(stage).toHaveAttribute("data-moki-mood", "idle");

    // 聚焦账号输入框 -> Moki 进入倾听注视态
    const username = screen.getByLabelText("企业账号");
    fireEvent.focus(username);
    fireEvent.change(username, { target: { value: "luke" } });
    expect(stage).toHaveAttribute("data-moki-mood", "typing");
    expect(screen.getByText("认真听着呢，慢慢输不急～")).toBeInTheDocument();

    // 聚焦密码输入框 -> Moki 害羞闭眼捂脸
    const pwd = screen.getByLabelText("账号密码");
    fireEvent.focus(pwd);
    expect(stage).toHaveAttribute("data-moki-mood", "password-hidden");
    expect(screen.getByText("捂住眼睛啦，绝对不偷看！")).toBeInTheDocument();

    // 点击“显示密码” -> Moki 悄悄放下一只手偷瞄一眼
    fireEvent.click(screen.getByRole("button", { name: "显示密码" }));
    await act(async () => {
      await new Promise((resolve) => requestAnimationFrame(() => resolve(undefined)));
    });
    expect(stage).toHaveAttribute("data-moki-mood", "password-peek");
    expect(screen.getByText("咦，自己打开的哦？那我只瞄半眼～")).toBeInTheDocument();

    // 切回隐藏密码 -> 重新乖乖闭眼
    fireEvent.click(screen.getByRole("button", { name: "隐藏密码" }));
    await act(async () => {
      await new Promise((resolve) => requestAnimationFrame(() => resolve(undefined)));
    });
    expect(stage).toHaveAttribute("data-moki-mood", "password-hidden");

    // 失焦后点击左侧能力卡片 -> 卡片高亮并触发 Moki 萌物悄悄话
    fireEvent.blur(pwd);
    expect(stage).toHaveAttribute("data-moki-mood", "idle");
    const pillarBtn = screen.getByRole("button", { name: /本地隐私执行/ });
    fireEvent.click(pillarBtn);
    expect(pillarBtn).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByText("你的小秘密和文件都锁在本地，我嘴超严的！")).toBeInTheDocument();

    view.unmount();
    appearance.dispose();
    connection.dispose();
  });

  it("autonomously switches Moki idle mood and thought at randomized intervals when untouched", () => {
    vi.useFakeTimers();
    const connection = new ApplicationConnectionStore(new RootStore());
    const appearance = new AppearanceStore();
    runInAction(() => {
      connection.phase = "entry";
      connection.mode = "enterprise";
      connection.local_state = "ready";
    });
    const view = render(
      <AppearanceProvider store={appearance}>
        <DesktopEntryPage connection={connection} />
      </AppearanceProvider>,
    );

    const stage = view.container.querySelector("[data-moki-idle-mood]")!;
    const initialMood = stage.getAttribute("data-moki-idle-mood");
    const initialText = screen.getByRole("status").textContent;

    // 推进 4.5s（覆盖首轮随机区间 2.2s~4.2s），无需点击 Moki 应自主切换动作与内心独白
    act(() => {
      vi.advanceTimersByTime(4500);
    });
    const nextMood = stage.getAttribute("data-moki-idle-mood");
    const nextText = screen.getByRole("status").textContent;
    expect(nextText).not.toBe(initialText);
    expect(nextMood).not.toBe(initialMood);

    view.unmount();
    appearance.dispose();
    connection.dispose();
    vi.useRealTimers();
  });

});
