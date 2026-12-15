import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { observable } from "mobx";
import { afterEach, expect, it, vi } from "vitest";
import type {
  AssistantChannelCommand,
  AssistantChannelSnapshot,
  AssistantListItem,
  DeviceGatewaySnapshot,
  DeviceSummarySnapshot,
} from "@ez-assistant/protocol";
import { ChannelsSection } from "../../src/features/assistants/AssistantInfoPanel/ChannelsSection";
import { connectionHistory } from "../../src/features/assistants/AssistantInfoPanel/ChannelsSection/display";
import type { RootStore } from "../../src/stores/RootStore";
import { RootStoreProvider } from "../../src/stores/RootStoreContext";

afterEach(cleanup);

const item = {
  assistant_id: "assistant-1",
  capabilities: { deny_shell: false, deny_file_access: false, mcp_allowlist: [], skill_allowlist: [], plugin_allowlist: [] },
} as unknown as AssistantListItem;

function snapshot(patch: Partial<AssistantChannelSnapshot> = {}): AssistantChannelSnapshot {
  return {
    channel_id: "channel-1",
    assistant_id: "assistant-1",
    platform: "dingtalk",
    client_id: "ding-app",
    status: "connected",
    owner: null,
    last_connected_at_ms: 1,
    last_disconnected_at_ms: null,
    reception: {
      enabled: false,
      mode: "delegate",
      confirm_delegation: true,
      confirm_delivery: true,
      permissions: { deny_shell: true, deny_file_access: true, mcp_allowlist: [], skill_allowlist: [], plugin_allowlist: [] },
    },
    ...patch,
  };
}

function openMenu() {
  fireEvent.click(screen.getByRole("button", { name: "更多操作 钉钉" }));
}

function device(patch: Partial<DeviceSummarySnapshot>): DeviceSummarySnapshot {
  return {
    device_id: "device-1",
    display_name: "客厅",
    lifecycle: "paired",
    paired_at_ms: 1,
    updated_at_ms: 1,
    revoked_at_ms: null,
    ...patch,
  };
}

function gatewaySnapshot(patch: Partial<DeviceGatewaySnapshot> = {}): DeviceGatewaySnapshot {
  return {
    enabled: true,
    available: true,
    installation_id: "installation-1",
    certificate_fingerprint: "fingerprint",
    pending_pairings: [],
    discovered_devices: [],
    devices: [],
    speech_services: { asr: "unavailable", tts: "unavailable" },
    ...patch,
  };
}

function mount(
  handler: (command: AssistantChannelCommand) => Promise<unknown>,
  devices: DeviceGatewaySnapshot | null = null,
) {
  const assistantChannelCommand = vi.fn(handler);
  const assistants = observable({ client: { assistantChannelCommand }, channel_revisions: {} as Record<string, number> });
  const device_gateway = observable({
    snapshot: devices,
    pending_action: null as string | null,
    error_message: null as string | null,
    stale: false,
    load: vi.fn(async () => {}),
    assignDevice: vi.fn(async () => true),
    renameDevice: vi.fn(async () => true),
    connectDiscoveredDevice: vi.fn(async () => true),
    confirmPairing: vi.fn(async () => true),
    setAccessEnabled: vi.fn(async () => true),
    openPairingWindow: vi.fn(async () => true),
    closePairingWindow: vi.fn(async () => true),
  }, {
    load: false,
    assignDevice: false,
    renameDevice: false,
    connectDiscoveredDevice: false,
    confirmPairing: false,
    setAccessEnabled: false,
    openPairingWindow: false,
    closePairingWindow: false,
  });
  const store = { assistants, device_gateway } as unknown as RootStore;
  render(<RootStoreProvider store={store}><ChannelsSection item={item} /></RootStoreProvider>);
  return { assistantChannelCommand, assistants, device_gateway };
}

it("connects DingTalk with trimmed credentials and shows the connection without the secret", async () => {
  let channels: AssistantChannelSnapshot[] = [];
  const { assistantChannelCommand } = mount(async (command) => {
    if (command.type === "connect") {
      channels = [snapshot({ status: "connecting" })];
      return { type: "connect", payload: { channels } };
    }
    return { type: "list", payload: { channels } };
  });
  fireEvent.click(await screen.findByRole("button", { name: "连接钉钉" }));
  fireEvent.change(screen.getByLabelText("Client ID"), { target: { value: " ding-app " } });
  fireEvent.change(screen.getByLabelText("Client Secret"), { target: { value: " s3cret " } });
  fireEvent.click(screen.getByRole("button", { name: "连接" }));
  expect(await screen.findByText("连接中")).toBeInTheDocument();
  expect(assistantChannelCommand).toHaveBeenCalledWith({
    type: "connect",
    payload: {
      assistant_id: "assistant-1",
      credentials: { platform: "dingtalk", client_id: "ding-app", client_secret: "s3cret" },
    },
  });
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  expect(document.body).not.toHaveTextContent("s3cret");
  expect(screen.getByText(/尚未配对主人 · ding-app/)).toBeInTheDocument();
});

it("keeps the dialog open with the Host reason when credentials are rejected", async () => {
  mount(async (command) => {
    if (command.type === "connect") throw new Error("钉钉拒绝了这组凭据");
    return { type: "list", payload: { channels: [] } };
  });
  fireEvent.click(await screen.findByRole("button", { name: "连接钉钉" }));
  fireEvent.change(screen.getByLabelText("Client ID"), { target: { value: "ding-app" } });
  fireEvent.change(screen.getByLabelText("Client Secret"), { target: { value: "wrong" } });
  fireEvent.click(screen.getByRole("button", { name: "连接" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("钉钉拒绝了这组凭据");
  expect(screen.getByRole("dialog")).toBeInTheDocument();
});

it("re-reads on channel events and disconnects into a kept, stopped connection", async () => {
  let channels = [snapshot()];
  const { assistantChannelCommand, assistants } = mount(async (command) => {
    if (command.type === "disconnect") {
      channels = [snapshot({ status: "stopped" })];
      return { type: "disconnect", payload: { channels } };
    }
    return { type: "list", payload: { channels } };
  });
  expect(await screen.findByText("已连接")).toBeInTheDocument();
  channels = [snapshot({ status: "credentials_invalid" })];
  act(() => {
    assistants.channel_revisions["assistant-1"] = 1;
  });
  expect(await screen.findByText("凭据失效，请断开后更新凭据")).toBeInTheDocument();
  openMenu();
  fireEvent.click(screen.getByRole("menuitem", { name: "断开" }));
  const dialog = screen.getByRole("dialog");
  expect(dialog).toHaveTextContent("联系人和聊天记录都保留");
  fireEvent.click(dialog.querySelector("footer button:last-child") as HTMLButtonElement);
  expect(await screen.findByText("已断开")).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "连接钉钉" })).not.toBeInTheDocument();
  expect(assistantChannelCommand).toHaveBeenCalledWith({ type: "disconnect", payload: { channel_id: "channel-1" } });
});

it("offers reconnect and credential update for a stopped connection", async () => {
  let channels = [snapshot({ status: "stopped" })];
  const { assistantChannelCommand } = mount(async (command) => {
    if (command.type === "reconnect") {
      channels = [snapshot({ status: "connecting" })];
      return { type: "reconnect", payload: { channels } };
    }
    if (command.type === "connect") {
      channels = [snapshot({ status: "connecting" })];
      return { type: "connect", payload: { channels } };
    }
    return { type: "list", payload: { channels } };
  });
  await screen.findByText("已断开");
  openMenu();
  expect(screen.queryByRole("menuitem", { name: "配对主人" })).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("menuitem", { name: "重新连接" }));
  expect(await screen.findByText("连接中")).toBeInTheDocument();
  expect(assistantChannelCommand).toHaveBeenCalledWith({ type: "reconnect", payload: { channel_id: "channel-1" } });

  channels = [snapshot({ status: "stopped" })];
  cleanup();
  mount(async (command) =>
    command.type === "connect"
      ? { type: "connect", payload: { channels: [snapshot()] } }
      : { type: "list", payload: { channels } },
  );
  await screen.findByText("已断开");
  openMenu();
  fireEvent.click(screen.getByRole("menuitem", { name: "更新凭据" }));
  const id = screen.getByLabelText("Client ID") as HTMLInputElement;
  expect(id.value).toBe("ding-app");
  expect(screen.queryByText(/重新配对主人/)).not.toBeInTheDocument();
  fireEvent.change(id, { target: { value: "ding-new" } });
  expect(screen.getByText(/重新配对主人/)).toBeInTheDocument();
  fireEvent.change(screen.getByLabelText("Client Secret"), { target: { value: "new-secret" } });
  fireEvent.click(screen.getByRole("button", { name: "连接" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
});

it("describes the last disconnect and recovery only after a disconnect happened", () => {
  expect(connectionHistory(snapshot())).toBe("");
  const lost = new Date(2026, 0, 2, 9, 5).getTime();
  const back = new Date(2026, 0, 2, 9, 7).getTime();
  expect(connectionHistory(snapshot({ last_disconnected_at_ms: lost, last_connected_at_ms: back })))
    .toBe("最近断开 1月2日 09:05，1月2日 09:07 恢复");
  expect(connectionHistory(snapshot({ last_disconnected_at_ms: back, last_connected_at_ms: lost })))
    .toBe("最近断开 1月2日 09:07");
});

it("shows the pairing code and closes once the Host reports the new owner", async () => {
  let channels = [snapshot()];
  const { assistantChannelCommand, assistants } = mount(async (command) => {
    if (command.type === "start_pairing") {
      return { type: "start_pairing", payload: { code: "123456", expires_at_ms: Date.now() + 600_000 } };
    }
    if (command.type === "clear_owner") {
      channels = [snapshot()];
      return { type: "clear_owner", payload: { channels } };
    }
    return { type: "list", payload: { channels } };
  });
  await screen.findByText("已连接");
  openMenu();
  fireEvent.click(screen.getByRole("menuitem", { name: "配对主人" }));
  expect(await screen.findByLabelText("配对码")).toHaveTextContent("123456");
  expect(screen.getByText(/剩余 \d+:\d{2}/)).toBeInTheDocument();
  channels = [snapshot({ owner: { display_name: "陈主人", bound_at_ms: 42 } })];
  act(() => {
    assistants.channel_revisions["assistant-1"] = 1;
  });
  await waitFor(() => expect(screen.queryByLabelText("配对码")).not.toBeInTheDocument());
  expect(screen.getByText(/主人：陈主人/)).toBeInTheDocument();

  openMenu();
  fireEvent.click(screen.getByRole("menuitem", { name: "解除主人" }));
  const dialog = screen.getByRole("dialog");
  expect(dialog).toHaveTextContent("原账号将不能再以主人身份");
  fireEvent.click(dialog.querySelector("footer button:last-child") as HTMLButtonElement);
  await waitFor(() => expect(screen.getByText(/尚未配对主人/)).toBeInTheDocument());
  expect(assistantChannelCommand).toHaveBeenCalledWith({ type: "clear_owner", payload: { channel_id: "channel-1" } });
});

it("edits reception settings from the channel menu and shows the reception summary", async () => {
  let channels = [snapshot()];
  const { assistantChannelCommand } = mount(async (command) => {
    if (command.type === "update_reception") {
      channels = [snapshot({ reception: command.payload.reception })];
      return { type: "update_reception", payload: { channels } };
    }
    return { type: "list", payload: { channels } };
  });
  expect(await screen.findByText("只与主人私聊")).toBeInTheDocument();
  openMenu();
  fireEvent.click(screen.getByRole("menuitem", { name: "接待设置" }));
  const dialog = screen.getByRole("dialog", { name: "接待设置" });
  const save = screen.getByRole("button", { name: "保存" });
  expect(save).toBeDisabled();
  expect(screen.getByRole("radio", { name: /仅答复/ })).toBeDisabled();
  fireEvent.click(screen.getByRole("switch"));
  fireEvent.click(screen.getByRole("radio", { name: /仅答复/ }));
  fireEvent.click(save);
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  expect(dialog).not.toBeInTheDocument();
  expect(screen.getByText("接待联系人 · 仅答复")).toBeInTheDocument();
  const call = assistantChannelCommand.mock.calls.find(([command]) => command.type === "update_reception")?.[0];
  expect(call).toMatchObject({
    type: "update_reception",
    payload: { channel_id: "channel-1", reception: { enabled: true, mode: "reply_only", confirm_delegation: true } },
  });
});

it("connects and pairs Feishu next to an existing DingTalk connection", async () => {
  const feishu = snapshot({ channel_id: "channel-2", platform: "feishu", client_id: "cli_app" });
  let channels = [snapshot()];
  const { assistantChannelCommand } = mount(async (command) => {
    if (command.type === "connect") channels = [snapshot(), feishu];
    if (command.type === "start_pairing")
      return { type: "start_pairing", payload: { code: "654321", expires_at_ms: Date.now() + 600_000 } };
    return { type: command.type, payload: { channels } };
  });
  fireEvent.click(await screen.findByRole("button", { name: "连接飞书" }));
  expect(screen.queryByRole("button", { name: "连接钉钉" })).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "手动填写" }));
  fireEvent.change(screen.getByLabelText("App ID"), { target: { value: "cli_app" } });
  fireEvent.change(screen.getByLabelText("App Secret"), { target: { value: "s3cret" } });
  fireEvent.click(screen.getByRole("button", { name: "连接" }));
  fireEvent.click(await screen.findByRole("button", { name: "更多操作 飞书" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "配对主人" }));
  expect(await screen.findByText(/用你本人的飞书私聊/)).toBeInTheDocument();
  expect(assistantChannelCommand).toHaveBeenCalledWith({
    type: "connect",
    payload: { assistant_id: "assistant-1", credentials: { platform: "feishu", client_id: "cli_app", client_secret: "s3cret" } },
  });
  expect(assistantChannelCommand).toHaveBeenCalledWith({ type: "start_pairing", payload: { channel_id: "channel-2" } });
});

it("connects Feishu by scanning and offers a new code after it expires", async () => {
  let polls = 0;
  const { assistantChannelCommand } = mount(async (command) => {
    if (command.type === "start_registration")
      return { type: "start_registration", payload: { url: "https://example.com/scan", expires_at_ms: Date.now() + 600_000, interval_ms: 1 } };
    if (command.type === "poll_registration") {
      polls += 1;
      if (polls === 1) return { type: "poll_registration", payload: { state: "pending", payload: { interval_ms: 1 } } };
      if (polls === 2) throw new Error("二维码已失效");
      const channels = [snapshot({ platform: "feishu", owner: { display_name: "陈主人", bound_at_ms: 1 } })];
      return { type: "poll_registration", payload: { state: "connected", payload: { channels } } };
    }
    return { type: "list", payload: { channels: [] } };
  });
  fireEvent.click(await screen.findByRole("button", { name: "连接飞书" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("二维码已失效");
  expect(screen.queryByTitle("飞书授权二维码")).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "重新获取" }));
  expect(await screen.findByText(/主人：陈主人/)).toBeInTheDocument();
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  expect(assistantChannelCommand).toHaveBeenCalledWith({ type: "start_registration", payload: { assistant_id: "assistant-1" } });
});

it("lists only this assistant's terminals and removes one back to unassigned", async () => {
  const { device_gateway } = mount(
    async () => ({ type: "list", payload: { channels: [] } }),
    gatewaySnapshot({
      devices: [
        device({ device_id: "mine", display_name: "客厅", assistant_id: "assistant-1", connection: {} as never }),
        device({ device_id: "other", display_name: "书房", assistant_id: "assistant-2" }),
        device({ device_id: "free", display_name: "卧室" }),
      ],
    }),
  );
  const terminals = await screen.findByRole("list", { name: "语音终端" });
  expect(terminals).toHaveTextContent("客厅");
  expect(terminals).toHaveTextContent("在线");
  expect(terminals).not.toHaveTextContent("书房");
  expect(terminals).not.toHaveTextContent("卧室");
  fireEvent.click(screen.getByRole("button", { name: "更多操作 客厅" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "移出" }));
  fireEvent.click(screen.getByRole("button", { name: "移出" }));
  await waitFor(() => expect(device_gateway.assignDevice).toHaveBeenCalledWith("mine", null));
});

it("adds unassigned, nearby and requesting terminals to this assistant", async () => {
  const { device_gateway } = mount(
    async () => ({ type: "list", payload: { channels: [] } }),
    gatewaySnapshot({
      devices: [device({ device_id: "free", display_name: "卧室" })],
      discovered_devices: [
        {
          discovery_id: "Mosaico-5BF0",
          display_name: "Mosaico-5BF0",
          model: "esp32s31-mosaico",
          peer_address: "192.168.110.88",
          control_port: 8765,
          key_fingerprint: "1A2B",
        },
      ],
      pending_pairings: [
        {
          pairing_request_id: "pairing-direct",
          display_name: "ESP-Pika Gateway",
          mode: "direct_confirm",
          peer_address: "192.168.101.25",
          key_fingerprint: "9F9F",
          expires_at_ms: 10_000,
          remaining_attempts: 1,
        } as never,
        {
          pairing_request_id: "pairing-code",
          display_name: "模拟终端",
          mode: "spake2",
          expires_at_ms: 10_000,
          remaining_attempts: 5,
        } as never,
      ],
    }),
  );
  fireEvent.click(await screen.findByRole("button", { name: "添加终端" }));
  await waitFor(() => expect(device_gateway.load).toHaveBeenCalled());
  const dialog = screen.getByRole("dialog", { name: "添加语音终端" });
  expect(dialog).toHaveTextContent("卧室");
  fireEvent.click(screen.getByRole("button", { name: "加入" }));
  fireEvent.click(screen.getByRole("button", { name: "连接" }));
  fireEvent.click(screen.getByRole("button", { name: "确认" }));
  expect(screen.getByRole("button", { name: "配对" })).toBeDisabled();
  fireEvent.change(screen.getByLabelText("配对码 模拟终端"), { target: { value: "12a3456" } });
  fireEvent.click(screen.getByRole("button", { name: "配对" }));
  await waitFor(() => expect(device_gateway.openPairingWindow).toHaveBeenCalled());
  await waitFor(() => {
    expect(device_gateway.confirmPairing).toHaveBeenCalledWith("pairing-code", "123456", null, "assistant-1");
    expect(device_gateway.assignDevice).toHaveBeenCalledWith("free", "assistant-1");
    expect(device_gateway.connectDiscoveredDevice).toHaveBeenCalledWith("Mosaico-5BF0", null, "assistant-1");
    expect(device_gateway.confirmPairing).toHaveBeenCalledWith("pairing-direct", null, null, "assistant-1");
  });
});
