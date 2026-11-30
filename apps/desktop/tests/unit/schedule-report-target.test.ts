import type { ScheduleReportTarget } from "@ez-assistant/protocol";
import { describe, expect, it } from "vitest";
import { isKnownReportTarget, reportTargetLabel } from "../../src/features/schedules/SchedulesPage/display";

describe("计划汇报目标", () => {
  it("识别本版的三种目标类型", () => {
    const targets: ScheduleReportTarget[] = [
      { kind: "none" },
      { kind: "session", session_id: "session-1" },
      { kind: "assistant", assistant_id: "assistant-1" },
    ];
    expect(targets.map(isKnownReportTarget)).toEqual([true, true, true]);
    expect(targets.map(reportTargetLabel)).toEqual(["仅保存在执行记录", "汇报给协作会话", "汇报给助理"]);
  });

  it("更新版本新增的目标类型只读展示，不当作已知类型", () => {
    const future = { kind: "feishu", chat_id: "oc_1" } as unknown as ScheduleReportTarget;
    expect(isKnownReportTarget(future)).toBe(false);
    expect(reportTargetLabel(future)).toBe("此汇报目标需要更新客户端");
    expect(isKnownReportTarget(undefined)).toBe(false);
  });
});
