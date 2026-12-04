import { expect, it } from "vitest";
import type { AssistantChatMessage } from "@ez-assistant/protocol";
import { deliveryIssues, deliveryLabel } from "../../src/features/assistants/deliveryText";

function message(patch: Partial<AssistantChatMessage>): AssistantChatMessage {
  return {
    message_id: "im-1",
    sequence: 1,
    sender: "assistant",
    parts: [{ type: "text", text: "好的" }],
    reply_to_message_id: null,
    created_at_ms: 1,
    owner_status: null,
    ...patch,
  };
}

it("labels external deliveries by state and stays empty for built-in messages", () => {
  expect(deliveryLabel(message({}))).toBe("");
  expect(deliveryLabel(message({ channel: "dingtalk" }))).toBe("正在发往钉钉");
  expect(deliveryLabel(message({ channel: "dingtalk", delivery: { state: "accepted", issues: [] } }))).toBe("已发往钉钉");
  expect(deliveryLabel(message({ channel: "dingtalk", delivery: { state: "partial", issues: [] } }))).toBe("钉钉部分未送达");
  expect(deliveryLabel(message({ channel: "dingtalk", delivery: { state: "unknown", issues: [] } }))).toBe("钉钉结果未知");
  expect(deliveryLabel(message({ channel: "dingtalk", delivery: { state: "failed", issues: [] } }))).toBe("未能发往钉钉");
});

it("explains each undelivered part with a readable reason", () => {
  expect(deliveryIssues({ state: "partial", issues: [
    { part_index: 2, code: "file_too_large" },
    { part_index: 0, code: "staffId.notExisted" },
  ] })).toEqual(["第 3 项：文件超过平台大小限制", "第 1 项：发送失败（staffId.notExisted）"]);
  expect(deliveryIssues(undefined)).toEqual([]);
});
