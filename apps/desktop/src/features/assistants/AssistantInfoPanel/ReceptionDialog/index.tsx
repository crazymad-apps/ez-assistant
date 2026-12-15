import { useEffect, useId, useState, type FormEvent } from 'react';
import { observer } from 'mobx-react-lite';
import type {
  AssistantCapabilities,
  AssistantChannelPlatform,
  AssistantChannelReception,
  AssistantReceptionMode,
  InstalledPluginSnapshot,
  McpServerOptionSnapshot,
  SkillSummarySnapshot,
} from '@ez-assistant/protocol';
import { Button } from '../../../../components/Button';
import { Checkbox } from '../../../../components/Checkbox';
import { Dialog } from '../../../../components/Dialog';
import { Icon } from '../../../../components/Icon';
import { useRootStore } from '../../../../stores/RootStoreContext';
import { AllowlistGroup, type AllowlistGroupProps } from '../../AssistantDialogs';
import { failureMessage } from '../../AssistantStore';
import dialogStyles from '../../assistant.module.scss';
import { platformName } from '../ChannelsSection/display';
import styles from './index.module.scss';

export const receptionModes: { mode: AssistantReceptionMode; label: string; detail: string }[] = [
  { mode: 'reply_only', label: '仅答复', detail: '只答复和澄清问题，不办理事务，也不动用助理能力。' },
  { mode: 'delegate', label: '委托办理', detail: '需要办事时，经你确认后由助理办理，结果经你确认后再答复对方。' },
  { mode: 'self_service', label: '自行办理', detail: '按接待权限直接办理，只使用独立私有目录，不访问主人的工作区。' },
];

/** 接待设置，渠道连接与群共用；保存后从下一轮执行起生效，已在等待确认的事项不受影响。 */
export const ReceptionDialog = observer(function ReceptionDialog({
  initial,
  platform: platform_id,
  group_name,
  capabilities: effective_caps,
  on_close,
  save,
}: {
  initial: AssistantChannelReception;
  platform: AssistantChannelPlatform;
  /** 设置单个群时的群名；缺省为设置整条渠道。 */
  group_name?: string;
  capabilities: AssistantCapabilities;
  on_close(): void;
  /** 保存并由调用方关闭弹窗；失败时抛出，原因显示在弹窗内。 */
  save(reception: AssistantChannelReception): Promise<void>;
}) {
  const { assistants: store } = useRootStore();
  const client = store.client;
  const field_id = useId();
  const [reception, setReception] = useState(initial);
  const [mcps, setMcps] = useState<McpServerOptionSnapshot[]>([]);
  const [skills, setSkills] = useState<SkillSummarySnapshot[]>([]);
  const [plugins, setPlugins] = useState<InstalledPluginSnapshot[]>([]);
  const [loading_catalog, setLoadingCatalog] = useState(false);
  const [catalog_error, setCatalogError] = useState('');
  const [reload_catalog, setReloadCatalog] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const changed = JSON.stringify(reception) !== JSON.stringify(initial);
  const delegate_active = reception.enabled && reception.mode === 'delegate';
  const self_service_active = reception.enabled && reception.mode === 'self_service';
  const unguarded_controller =
    delegate_active &&
    !reception.confirm_delegation &&
    !effective_caps.deny_shell &&
    !effective_caps.deny_file_access;
  const assistant_deny_shell = Boolean(effective_caps.deny_shell);
  const assistant_deny_file = Boolean(effective_caps.deny_file_access);
  const effective_deny_shell = assistant_deny_shell || reception.permissions.deny_shell;
  const effective_deny_file = assistant_deny_file || reception.permissions.deny_file_access;
  const direct_local_risk = self_service_active && (!effective_deny_shell || !effective_deny_file);

  useEffect(() => {
    if (!self_service_active || !client || typeof client.command !== 'function') return;
    const ac = new AbortController();
    const options = { signal: ac.signal };
    setLoadingCatalog(true);
    setCatalogError('');
    const reads = [
      client
        .command(
          {
            type: 'list_mcp_server_options',
            payload: { context: { type: 'new_session', payload: {} }, variant: 'build' },
          },
          options,
        )
        .then((r) => {
          if (!ac.signal.aborted) setMcps(r.payload.servers);
        }),
      client.command({ type: 'list_skills', payload: { include_plugins: true } }, options).then((r) => {
        if (!ac.signal.aborted) setSkills(r.payload.snapshot.skills);
      }),
      client.command({ type: 'list_plugins', payload: {} }, options).then((r) => {
        if (!ac.signal.aborted) setPlugins(r.payload.plugins);
      }),
    ];
    void Promise.allSettled(reads).then((results) => {
      if (ac.signal.aborted) return;
      setLoadingCatalog(false);
      if (results.some((r) => r.status === 'rejected')) setCatalogError('部分能力目录未能读取。');
    });
    return () => ac.abort();
  }, [client, self_service_active, reload_catalog]);

  function updatePermissions(patch: Partial<AssistantCapabilities>) {
    setReception((current) => ({
      ...current,
      permissions: { ...current.permissions, ...patch },
    }));
  }

  // 接待权限受助理自身能力约束（Runtime 仍按交集兜底）；助理未放行的项在此直接显示为不可开启。
  const allowlists: AllowlistGroupProps[] = [
    {
      title: '可用的 MCP 服务',
      empty: loading_catalog ? '正在读取 MCP 服务…' : '暂无独立安装的 MCP 服务',
      selected: reception.permissions.mcp_allowlist,
      permitted: effective_caps.mcp_allowlist,
      options: mcps
        .filter((m) => !m.plugin_name)
        .map((m) => ({ name: m.server_key, label: m.display_name || m.server_key })),
      onChange: (mcp_allowlist) => updatePermissions({ mcp_allowlist }),
    },
    {
      title: '可用的 Skill',
      empty: loading_catalog ? '正在读取 Skill…' : '暂无独立安装的 Skill',
      selected: reception.permissions.skill_allowlist,
      permitted: effective_caps.skill_allowlist,
      options: skills
        .filter((s) => !s.plugin_name)
        .map((s) => ({ name: s.name, label: s.name, note: s.enabled ? '' : '已停用' })),
      onChange: (skill_allowlist) => updatePermissions({ skill_allowlist }),
    },
    {
      title: '可用的插件',
      empty: loading_catalog ? '正在读取插件…' : '暂无已安装的插件',
      selected: reception.permissions.plugin_allowlist,
      permitted: effective_caps.plugin_allowlist,
      options: plugins.map((p) => ({
        name: p.name,
        label: p.display_name || p.name,
        note: p.enabled ? '' : '已停用',
      })),
      onChange: (plugin_allowlist) => updatePermissions({ plugin_allowlist }),
    },
  ];

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (!client || busy || !changed) return;
    setBusy(true);
    setError('');
    try {
      await save(reception);
    } catch (cause) {
      setError(failureMessage(cause));
    } finally {
      setBusy(false);
    }
  }
  const platform = platformName[platform_id];
  const is_group = group_name !== undefined;
  const group_risk = '群内任何本组织成员都可以使用这些能力';
  return (
    <Dialog
      aria_label="接待设置"
      backdrop_class_name={dialogStyles.backdrop}
      dialog_class_name={dialogStyles.dialog}
      on_close={() => !busy && on_close()}
      dismissible={!busy}
    >
      <h2>接待设置 · {group_name ?? platform}</h2>
      <form className={styles.form} onSubmit={(event) => void submit(event)}>
        <label className={styles.switch_row} htmlFor={field_id}>
          <span className={styles.copy}>
            <span>{is_group ? '启用这个群' : '接待其他联系人'}</span>
            <small>
              {is_group
                ? '启用后，本组织成员在群里 @ 助理会得到回复；主人可以只读查看记录。'
                : `开启后，本组织成员私聊这个${platform}机器人时，助理会为每人单独接待；主人可以只读查看记录。`}
            </small>
            {!is_group && platform_id === 'feishu' && (
              <small>同事要先在飞书后台被加入应用的可用范围，才能找到机器人。</small>
            )}
          </span>
          <Checkbox
            id={field_id}
            variant="switch"
            role="switch"
            checked={reception.enabled}
            disabled={busy}
            onChange={(event) => setReception({ ...reception, enabled: event.target.checked })}
          />
        </label>
        <fieldset className={styles.modes} disabled={busy || !reception.enabled}>
          <legend>接待方式</legend>
          {receptionModes.map((option) => (
            <label key={option.mode} className={styles.mode}>
              <input
                type="radio"
                name={field_id + '-mode'}
                value={option.mode}
                checked={reception.mode === option.mode}
                onChange={() => setReception({ ...reception, mode: option.mode })}
              />
              <span className={styles.copy}>
                <span>{option.label}</span>
                <small>{option.detail}</small>
              </span>
            </label>
          ))}
        </fieldset>
        {delegate_active && (
          <fieldset className={styles.gates} disabled={busy}>
            <legend>人工确认</legend>
            <label className={styles.switch_row} htmlFor={field_id + '-confirm-delegation'}>
              <span className={styles.copy}>
                <span>委托前确认</span>
                <small>开启时，联系人的办事委托先进入待确认，经主人同意后助理才开始处理；关闭后直接受理。</small>
              </span>
              <Checkbox
                id={field_id + '-confirm-delegation'}
                variant="switch"
                role="switch"
                checked={reception.confirm_delegation}
                disabled={busy}
                onChange={(event) => setReception({ ...reception, confirm_delegation: event.target.checked })}
              />
            </label>
            <label className={styles.switch_row} htmlFor={field_id + '-confirm-delivery'}>
              <span className={styles.copy}>
                <span>交付前确认</span>
                <small>开启时，助理向联系人交付结果或通知前先经主人审核；关闭后直接发送。</small>
              </span>
              <Checkbox
                id={field_id + '-confirm-delivery'}
                variant="switch"
                role="switch"
                checked={reception.confirm_delivery}
                disabled={busy}
                onChange={(event) => setReception({ ...reception, confirm_delivery: event.target.checked })}
              />
            </label>
            {unguarded_controller && (
              <p role="status" className={styles.risk_warning}>
                <Icon name="shield" size={15} />
                <span>{is_group ? group_risk : '联系人可以间接使用本助理的本机能力'}</span>
              </p>
            )}
          </fieldset>
        )}
        {self_service_active && (
          <fieldset className={styles.gates} disabled={busy}>
            <legend>接待权限</legend>
            <p className={styles.permissions_note}>
              只从本助理已开启的能力中挑选；接待联系人时只使用独立私有目录，不能访问主人的工作区。
            </p>
            <label
              className={styles.switch_row}
              htmlFor={field_id + '-deny-shell'}
              data-disabled={assistant_deny_shell ? 'true' : undefined}
            >
              <span className={styles.copy}>
                <span>禁止使用 Shell</span>
                <small>
                  {assistant_deny_shell
                    ? '助理已禁止使用 Shell，无法为联系人开启。'
                    : '对外接待及其派生会话都无法运行命令。'}
                </small>
              </span>
              <Checkbox
                id={field_id + '-deny-shell'}
                variant="switch"
                role="switch"
                checked={effective_deny_shell}
                disabled={busy || assistant_deny_shell}
                onChange={(event) => updatePermissions({ deny_shell: event.target.checked })}
              />
            </label>
            <label
              className={styles.switch_row}
              htmlFor={field_id + '-deny-files'}
              data-disabled={assistant_deny_file ? 'true' : undefined}
            >
              <span className={styles.copy}>
                <span>禁止读写本机文件</span>
                <small>
                  {assistant_deny_file
                    ? '助理已禁止读写本机文件，无法为联系人开启。'
                    : '禁止浏览、搜索和修改本机文件；联系人发来的附件仍可读取。'}
                </small>
              </span>
              <Checkbox
                id={field_id + '-deny-files'}
                variant="switch"
                role="switch"
                checked={effective_deny_file}
                disabled={busy || assistant_deny_file}
                onChange={(event) => updatePermissions({ deny_file_access: event.target.checked })}
              />
            </label>
            <div className={styles.allowlist_stack}>
              {allowlists.map((group) => (
                <AllowlistGroup key={group.title} {...group} />
              ))}
            </div>
            {catalog_error && (
              <p role="alert" className={styles.catalog_error}>
                <span>{catalog_error}</span>
                <Button type="button" size="small" onClick={() => setReloadCatalog((v) => v + 1)}>
                  重试
                </Button>
              </p>
            )}
            {direct_local_risk && (
              <p role="status" className={styles.risk_warning}>
                <Icon name="shield" size={15} />
                <span>{is_group ? group_risk : '联系人可以直接使用这些本机能力'}</span>
              </p>
            )}
          </fieldset>
        )}
        {error && (
          <p role="alert" className={styles.form_error}>
            {error}
          </p>
        )}
        <footer>
          <Button type="button" disabled={busy} onClick={on_close}>
            取消
          </Button>
          <Button type="submit" variant="primary" disabled={!client || busy || !changed}>
            {busy ? '正在保存…' : '保存'}
          </Button>
        </footer>
      </form>
    </Dialog>
  );
});
