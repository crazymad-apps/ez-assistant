import { describe, expect, it } from "vitest";
import {
  extractHtmlPreviewTitle,
  isHtmlPreview,
  isModel3DFileName,
  isModel3DPreview,
  isSpreadsheetPreview,
} from "../../src/native-bridge/resourceObjectUrl";
import {
  isPreviewableResource,
  ResourceWorkspaceStore,
  resourceTabTitle,
} from "../../src/features/resource-workspace/ResourceWorkspaceStore";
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
    expect(isModel3DPreview("scene.gltf", '{"asset":{"version":"2.0"}}')).toBe(true);
    expect(isModel3DFileName("robot.glb")).toBe(true);
    expect(isPreviewableResource("robot.glb")).toBe(true);
    expect(isPreviewableResource("part.stl")).toBe(true);
    expect(isPreviewableResource("mesh.obj")).toBe(true);
    expect(isPreviewableResource("scene.gltf")).toBe(true);
    expect(isPreviewableResource("unknown.bin", "model/gltf-binary")).toBe(true);
  });

  it("extracts HTML titles and opens deduplicated ephemeral sidebar html_preview tabs", () => {
    expect(extractHtmlPreviewTitle("<html><head><title>Three.js 3D Cube</title></head></html>", "HTML 交互预览"))
      .toBe("Three.js 3D Cube");
    expect(extractHtmlPreviewTitle("<div>no title</div>", "HTML 交互预览"))
      .toBe("HTML 交互预览");

    const store = new ResourceWorkspaceStore();
    store.selectScope("session:s1");
    const html = "<!doctype html><html><head><title>旋转立方体 3D</title></head><body><canvas></canvas></body></html>";
    const key1 = store.openHtmlPreview("session:s1", html, "HTML 交互预览");
    const key2 = store.openHtmlPreview("session:s1", html, "HTML 交互预览");
    expect(key1).toBeTruthy();
    expect(key2).toBe(key1);
    expect(store.active_tab.type).toBe("html_preview");
    expect(resourceTabTitle(store.active_tab)).toBe("旋转立方体 3D");

    // 临时聊天片段预览不应写入持久化快照
    const snapshot = store.captureSnapshot();
    const s1_group = snapshot.groups.find((g) => g.scope_key === "session:s1");
    expect(s1_group?.tabs.every((t) => t.page.type === "context")).toBe(true);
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
