import { action, makeObservable, observable } from "mobx";
import type { MessageId, SessionId, WorkspaceId } from "@ez-assistant/protocol";

export type SideChatInit = Readonly<{
  parent_session_id?: SessionId | null;
  parent_title?: string | null;
  fork_point_message_id?: MessageId | null;
  fork_generation?: number | null;
  inherited_count?: number;
  session_id?: SessionId | null;
  workspace_id?: WorkspaceId | null;
  title?: string | null;
  ephemeral?: boolean;
}>;

/** 右侧栏独立副对话控制器；与主会话解耦，支持下属临时 fork 并在关闭时自动释放。 */
export class SideChatController {
  session_id: SessionId | null;
  workspace_id: WorkspaceId | null;
  parent_session_id: SessionId | null;
  parent_title: string | null;
  fork_point_message_id: MessageId | null;
  fork_generation: number | null;
  inherited_count: number;
  ephemeral: boolean;
  title: string;
  initializing = false;
  error: string | null = null;
  disposed = false;

  constructor(readonly id: string, init: SideChatInit = {}) {
    this.session_id = init.session_id ?? null;
    this.workspace_id = init.workspace_id ?? null;
    this.parent_session_id = init.parent_session_id ?? null;
    this.parent_title = init.parent_title ?? null;
    this.fork_point_message_id = init.fork_point_message_id ?? null;
    this.fork_generation = init.fork_generation ?? null;
    this.inherited_count = init.inherited_count ?? 0;
    this.ephemeral = init.ephemeral ?? !init.session_id;
    this.title = init.title?.trim() || (this.ephemeral ? "Side chat" : "侧边对话");
    makeObservable(this, {
      session_id: observable,
      workspace_id: observable,
      parent_session_id: observable,
      parent_title: observable,
      fork_point_message_id: observable,
      fork_generation: observable,
      inherited_count: observable,
      ephemeral: observable,
      title: observable,
      initializing: observable,
      error: observable,
      disposed: observable,
      setInitializing: action,
      setError: action,
      bindSession: action,
      promote: action,
      dispose: action,
    });
  }

  setInitializing(initializing: boolean): void {
    this.initializing = initializing;
  }

  setError(error: string | null): void {
    this.error = error;
  }

  bindSession(session_id: SessionId, title?: string): void {
    this.session_id = session_id;
    if (title?.trim()) this.title = title.trim();
  }

  promote(): void {
    this.ephemeral = false;
  }

  dispose(): void {
    this.disposed = true;
  }
}
