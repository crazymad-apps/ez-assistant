import { describe, expect, it } from "vitest";
import {
  isHtmlPreview,
  isModel3DPreview,
  isSpreadsheetPreview,
} from "../../src/native-bridge/resourceObjectUrl";
import {
  exportDestructiveAuditsJson,
  listDestructiveAudits,
  recordDestructiveAudit,
} from "../../src/features/mcp-apps/destructiveAudit";

describe("Moki native preview matchers & destructive audit", () => {
  it("detects HTML, spreadsheet, and 3D model files accurately", () => {
    expect(isHtmlPreview("SW-GP12_interactive.html", "<!doctype html><html></html>")).toBe(true);
    expect(isHtmlPreview("notes.txt", "<html></html>")).toBe(false);
    expect(isSpreadsheetPreview("quote.csv", "part,qty,price\nP1,50,10.5")).toBe(true);
    expect(isSpreadsheetPreview("bom.tsv", "part\tqty\nP1\t50")).toBe(true);
    expect(isModel3DPreview("housing.stl", "solid housing\nendsolid")).toBe(true);
    expect(isModel3DPreview("gear.obj", "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3")).toBe(true);
  });

  it("persists and exports destructive approval audit entries", () => {
    window.localStorage.clear();
    const rec = recordDestructiveAudit({
      app_title: "尺墨 · 非标识图核价工作台",
      scope: "session",
      decision: "allow_once",
      summary: '{"quote_id":"CM-001"}',
    });
    expect(rec.id).toBeTruthy();
    const list = listDestructiveAudits();
    expect(list.length).toBe(1);
    expect(list[0]?.app_title).toBe("尺墨 · 非标识图核价工作台");
    expect(exportDestructiveAuditsJson()).toContain("CM-001");
  });
});
