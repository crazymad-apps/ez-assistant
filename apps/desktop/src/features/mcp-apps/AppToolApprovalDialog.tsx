import { useState } from 'react';
import { Button } from '../../components/Button';
import { Dialog } from '../../components/Dialog';
import { ApprovalInput } from '../composer/ComposerDock/ApprovalWorkspace';
import type { AppToolDecision, AppToolPrompt } from './appTools';
import { recordDestructiveAudit } from './destructiveAudit';
import styles from './appDialogs.module.scss';

export function AppToolApprovalDialog({ prompt }: { prompt: AppToolPrompt }) {
  const [pending, setPending] = useState(false);
  const [error, setError] = useState(false);
  const is_session = prompt.approval.scope.type === 'session';
  const allow_all_label = is_session ? '本会话允许全部' : '当前草稿允许全部';

  async function decide(decision: AppToolDecision) {
    if (pending) return;
    setPending(true);
    setError(false);
    try {
      await prompt.decide(decision);
      recordDestructiveAudit({
        app_title: prompt.approval.app_title,
        scope: prompt.approval.scope.type,
        decision,
        summary: JSON.stringify(prompt.approval.input ?? {}).slice(0, 240),
      });
    } catch {
      setPending(false);
      setError(true);
    }
  }

  return (
    <Dialog
      aria_label="应用工具授权"
      backdrop_class_name={styles.backdrop}
      dialog_class_name={styles.dialog}
      dismissible={!pending}
      on_close={() => void decide('deny')}
    >
      <h2>允许应用调用工具？</h2>
      <p>来自应用：{prompt.approval.app_title}</p>
      <p>
        {is_session ? '当前会话' : '当前草稿'} · 可仅本次、{is_session ? '本会话' : '当前草稿'}或始终允许该服务（同时适用于应用与对话中 Agent 调用；可随时在「设置 → 权限 → 应用工具」撤销）
      </p>
      <ApprovalInput input={prompt.approval.input} />
      {error && <p role="alert">授权请求已失效或暂不可用。</p>}
      <div className={styles.actions}>
        <Button variant="text" disabled={pending} onClick={() => void decide('deny')}>拒绝</Button>
        <Button variant="outlined" disabled={pending} onClick={() => void decide('allow_once')}>允许本次</Button>
        <Button variant="outlined" disabled={pending} onClick={() => void decide('allow_session')}>
          {allow_all_label}
        </Button>
        <Button variant="primary" disabled={pending} onClick={() => void decide('allow_always')}>
          始终允许
        </Button>
      </div>
    </Dialog>
  );
}
