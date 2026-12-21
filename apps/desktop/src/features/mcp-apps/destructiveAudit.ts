export type DestructiveAuditEntry = Readonly<{
  id: string;
  timestamp: string;
  app_title: string;
  scope: string;
  decision: string;
  summary: string;
}>;

const STORAGE_KEY = "ez_assistant_destructive_audit_v1";
const MAX_ENTRIES = 500;

export function listDestructiveAudits(): DestructiveAuditEntry[] {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? (parsed as DestructiveAuditEntry[]) : [];
  } catch {
    return [];
  }
}

export function recordDestructiveAudit(entry: Omit<DestructiveAuditEntry, "id" | "timestamp">): DestructiveAuditEntry {
  const full: DestructiveAuditEntry = {
    id: typeof crypto !== "undefined" && "randomUUID" in crypto ? crypto.randomUUID() : `${Date.now()}`,
    timestamp: new Date().toISOString(),
    ...entry,
  };
  try {
    const prev = listDestructiveAudits();
    const next = [full, ...prev].slice(0, MAX_ENTRIES);
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
  } catch {
    // Ignore storage quota errors cleanly
  }
  return full;
}

export function exportDestructiveAuditsJson(): string {
  return JSON.stringify(listDestructiveAudits(), null, 2);
}
