import { expect, it } from "vitest";
import type { ScheduleExecutionSummary, ScheduleSnapshot } from "@ez-assistant/protocol";
import { finishedOnce } from "../../src/features/assistants/AssistantInfoPanel/SchedulesSection";

function plan(rule: ScheduleSnapshot["settings"]["rule"], patch: Partial<ScheduleSnapshot> = {}, enabled = true): ScheduleSnapshot {
  return {
    deleting: false,
    once_triggered: false,
    schedule_id: "plan-1",
    owner: { kind: "assistant", assistant_id: "assistant-1" },
    settings: { name: "提醒", enabled, rule } as ScheduleSnapshot["settings"],
    next_run_at: null,
    ...patch,
  };
}

const once = { type: "once", date: "2026-12-02", time: "09:27" } as const;
const running = { status: "running" } as ScheduleExecutionSummary;
const done = { status: "succeeded" } as ScheduleExecutionSummary;

it("hides one-time plans that already ran or were missed, but keeps running, upcoming, paused and recurring plans", () => {
  expect(finishedOnce({ plan: plan(once, { once_triggered: true }), last: done })).toBe(true);
  expect(finishedOnce({ plan: plan(once), last: null })).toBe(true);
  expect(finishedOnce({ plan: plan(once, { once_triggered: true }), last: running })).toBe(false);
  expect(finishedOnce({ plan: plan(once, { next_run_at: "2026-12-03 09:00" }), last: null })).toBe(false);
  expect(finishedOnce({ plan: plan(once, {}, false), last: null })).toBe(false);
  expect(finishedOnce({ plan: plan({ type: "daily", time: "09:00" }), last: done })).toBe(false);
});
