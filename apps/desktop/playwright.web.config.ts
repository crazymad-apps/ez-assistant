import { defineConfig } from "@playwright/test";

/** 直接访问 Host 内嵌页面，不启动 Vite，也不模拟 Tauri bridge。 */
export default defineConfig({
  testDir: "./tests/e2e",
  testMatch: ["web-assistants.spec.ts", "web-assistant-debug.spec.ts", "web-assistant-groups.spec.ts", "web-schedules.spec.ts", "web-context-pages.spec.ts", "web-background-runs.spec.ts", "web-sidebar-order.spec.ts", "web-sidebar-pages.spec.ts", "web-intervention.spec.ts", "web-terminated-output.spec.ts", "web-history-edit.spec.ts", "web-builtin-resources.spec.ts", "web-appearance.spec.ts", "web-notifications.spec.ts", "web-server-history.spec.ts", "web-resource-paths.spec.ts", "web-artifacts.spec.ts", "web-model-retry.spec.ts", "web-observation.spec.ts", "web-host.spec.ts", "web-mcp-apps-csp.spec.ts", "web-files.spec.ts", "web-terminal.spec.ts", "web-model-settings.spec.ts", "web-manual-model.spec.ts", "web-shell-settings.spec.ts", "web-fork-history.spec.ts", "web-load-recovery.spec.ts"],
  globalSetup: "./tests/e2e/runtime-host.setup.ts",
  workers: 1,
});
