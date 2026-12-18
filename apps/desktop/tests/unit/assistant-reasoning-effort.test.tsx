import { useState } from "react";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import type { ModelSelection, ReasoningEffortKey } from "@ez-assistant/protocol";
import { AssistantModel } from "../../src/features/assistants/AssistantList";
import type { RootStore } from "../../src/stores/RootStore";
import { RootStoreProvider } from "../../src/stores/RootStoreContext";

afterEach(cleanup);

const chat: ModelSelection = { source: "local", provider_instance_id: "provider", model_id: "chat" };

function mount(props: { value: ModelSelection | null; effort: ReasoningEffortKey | null; unset_label?: string }) {
  const command = vi.fn(async (_request: { type: string; payload: unknown }) => ({
    payload: {
      parameters: { reasoning: "supported", reasoning_mode: "optional", reasoning_efforts: { low: "low", high: "high" } },
    },
  }));
  const root = {
    assistants: { client: { command } },
    settings: {},
    local_connection: { state: "connected" },
    local_projection: { application: { providers: [], model_settings: { default_model: { ...chat, model_id: "base" } } } },
    showInteractionError: vi.fn(),
  } as unknown as RootStore;
  const select = vi.fn(async () => true);
  function Host() {
    const [open, setOpen] = useState(false);
    return <AssistantModel {...props} open={open} setOpen={setOpen} select={select} />;
  }
  render(<RootStoreProvider store={root}><Host /></RootStoreProvider>);
  return { command, select, trigger: screen.getByRole("button", { name: "聊天模型" }) };
}

it("选择思考强度时保留当前模型", async () => {
  const { select, trigger } = mount({ value: chat, effort: "low" });
  expect(trigger).toHaveTextContent("chat · low");
  fireEvent.click(trigger);
  fireEvent.click(await screen.findByRole("menuitem", { name: /推理强度/ }));
  await act(async () => fireEvent.click(screen.getByRole("menuitemradio", { name: "high" })));
  expect(select).toHaveBeenCalledWith(chat, "high");
  expect(screen.queryByRole("menu")).not.toBeInTheDocument();
});

it("跟随默认模型时按默认模型提供强度", async () => {
  const { command, trigger } = mount({ value: null, effort: null });
  fireEvent.click(trigger);
  expect(await screen.findByRole("menuitem", { name: /推理强度/ })).toBeInTheDocument();
  expect(command.mock.calls[0]?.[0]).toMatchObject({ payload: { model_id: "base" } });
});

it("工作模型与聊天模型相同时不单独提供强度", async () => {
  const { command, trigger } = mount({ value: null, effort: null, unset_label: "与聊天模型相同" });
  await act(async () => fireEvent.click(trigger));
  expect(screen.queryByRole("menuitem", { name: /推理强度/ })).not.toBeInTheDocument();
  expect(command).not.toHaveBeenCalled();
});
