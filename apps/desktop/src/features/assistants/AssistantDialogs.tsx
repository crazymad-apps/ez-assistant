import { Checkbox } from '../../components/Checkbox';
import { observer } from 'mobx-react-lite';
import { runInAction } from 'mobx';
import { useEffect, useId, useRef, useState } from 'react';
import type {
  AgentCapabilityReference,
  AssistantCapabilities,
  AssistantSnapshot,
  CustomAgentSelection,
  CustomAgentSnapshot,
  InstalledPluginSnapshot,
  McpServerOptionSnapshot,
  ModelSelection,
  PrepareDeleteAssistantResult,
  SkillSummarySnapshot,
} from '@ez-assistant/protocol';
import { Button } from '../../components/Button';
import { Dialog } from '../../components/Dialog';
import { Icon } from '../../components/Icon';
import { TextInput } from '../../components/TextInput';
import { useRootStore } from '../../stores/RootStoreContext';
import { AvatarEditor } from './AvatarEditor';
import { AssistantModel } from './AssistantList';
import { assistantPath, failureMessage } from './AssistantStore';
import { platformName } from './AssistantInfoPanel/ChannelsSection/display';
import styles from './assistant.module.scss';

export const AssistantDialogs = observer(function AssistantDialogs() {
  const { assistants } = useRootStore();
  const dialog = assistants.dialog;
  if (!dialog) return null;
  if (dialog.kind === 'create') return <Editor key="create" agent={dialog.agent} />;
  const item = assistants.items.find((i) => i.assistant_id === dialog.id);
  if (!item) return null;
  return dialog.kind === 'edit' ? (
    <Editor key={item.assistant_id} item={item} />
  ) : (
    <DeleteDialog key={item.assistant_id} item={item} />
  );
});

const refKey = (ref: AgentCapabilityReference) => JSON.stringify([ref.plugin ?? null, ref.name]);
const agentKey = (agent: CustomAgentSelection) =>
  JSON.stringify([agent.source.type, agent.source.type === 'center' ? agent.source.center_id : '', agent.name]);
const selection = (agent: CustomAgentSnapshot): CustomAgentSelection => ({
  name: agent.config.name,
  source: agent.source,
});

const Editor = observer(function Editor({ item, agent }: { item?: AssistantSnapshot; agent?: CustomAgentSelection }) {
  const root = useRootStore();
  const { assistants } = root;
  const client = assistants.client;
  const original = useRef(item).current;
  const name_input = useRef<HTMLInputElement>(null);
  const field_id = useId();
  const [name, setName] = useState(item?.name ?? agent?.name ?? '');
  const [model, setModel] = useState<ModelSelection | null>(item?.model_selection ?? null);
  const [picker, setPicker] = useState(false);
  const [agents, setAgents] = useState<CustomAgentSnapshot[]>([]);
  const [mcps, setMcps] = useState<McpServerOptionSnapshot[]>([]);
  const [skills, setSkills] = useState<SkillSummarySnapshot[]>([]);
  const [plugins, setPlugins] = useState<InstalledPluginSnapshot[]>([]);
  const [search, setSearch] = useState('');
  const [specialists, setSpecialists] = useState<CustomAgentSelection[]>(
    item?.specialist_agents ?? (agent ? [agent] : []),
  );
  const [capabilities, setCapabilities] = useState<AssistantCapabilities>(
    item?.capabilities ?? {
      deny_shell: false,
      deny_file_access: false,
      mcp_allowlist: [],
      skill_allowlist: [],
      plugin_allowlist: [],
    },
  );
  const [avatar, setAvatar] = useState<Blob | null>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [catalog_error, setCatalogError] = useState('');
  const [loading_catalog, setLoadingCatalog] = useState(Boolean(client));
  const [reload, setReload] = useState(0);
  const key = useRef(crypto.randomUUID());
  const current = useRef(true);
  useEffect(() => {
    current.current = true;
    return () => {
      current.current = false;
    };
  }, []);
  useEffect(() => {
    if (!client) return;
    const ac = new AbortController();
    const options = { signal: ac.signal };
    setLoadingCatalog(true);
    setCatalogError('');
    const reads = [
      client.command({ type: 'list_custom_agents', payload: {} }, options).then((r) => {
        if (!ac.signal.aborted) setAgents(r.payload.agents);
      }),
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
  }, [client, reload]);
  const all_agents = new Map(agents.map((a) => [agentKey(selection(a)), selection(a)]));
  for (const a of specialists) all_agents.set(agentKey(a), a);
  const filtered_agents = [...all_agents.values()].filter((a) =>
    a.name.toLowerCase().includes(search.trim().toLowerCase()),
  );
  const name_too_long = Array.from(name.trim()).length > 40;
  const services = new Map(
    mcps.map((m) => {
      const ref: AgentCapabilityReference = { name: m.server_key, plugin: m.plugin_name };
      return [refKey(ref), { ref, label: m.display_name || ref.name, available: true }];
    }),
  );
  // 与协作模式一致：MCP 与 Skill 只列独立安装的；插件整体放行，其自带的 MCP、Skill 与卡片随之可用。
  const allowlists: AllowlistGroupProps[] = [
    {
      title: '可用的 MCP 服务',
      empty: loading_catalog ? '正在读取 MCP 服务…' : '暂无独立安装的 MCP 服务',
      selected: capabilities.mcp_allowlist,
      options: mcps
        .filter((m) => !m.plugin_name)
        .map((m) => ({ name: m.server_key, label: m.display_name || m.server_key })),
      onChange: (mcp_allowlist) => setCapabilities({ ...capabilities, mcp_allowlist }),
    },
    {
      title: '可用的 Skill',
      empty: loading_catalog ? '正在读取 Skill…' : '暂无独立安装的 Skill',
      selected: capabilities.skill_allowlist,
      options: skills
        .filter((s) => !s.plugin_name)
        .map((s) => ({ name: s.name, label: s.name, note: s.enabled ? '' : '已停用' })),
      onChange: (skill_allowlist) => setCapabilities({ ...capabilities, skill_allowlist }),
    },
    {
      title: '可用的插件',
      empty: loading_catalog ? '正在读取插件…' : '暂无已安装的插件',
      selected: capabilities.plugin_allowlist,
      options: plugins.map((p) => ({
        name: p.name,
        label: p.display_name || p.name,
        note: p.enabled ? '' : '已停用',
      })),
      onChange: (plugin_allowlist) => setCapabilities({ ...capabilities, plugin_allowlist }),
    },
  ];
  function dependencyLabel(a: CustomAgentSelection) {
    const known = agents.find((entry) => agentKey(selection(entry)) === agentKey(a));
    if (!known) return '当前不可用';
    if (catalog_error) return '依赖待核对';
    const missing =
      known.config.skills.some(
        (ref) => !skills.some((s) => s.name === ref.name && s.plugin_name === ref.plugin && s.health === 'ready'),
      ) || known.config.mcp.some((ref) => !services.get(refKey(ref))?.available);
    return missing ? '依赖缺失' : '依赖就绪';
  }
  async function save() {
    if (!client || busy || !name.trim() || name_too_long) return;
    setBusy(true);
    setError('');
    const payload = { name: name.trim(), model_selection: model, specialist_agents: specialists, capabilities };
    try {
      const saved = original
        ? (
            await client.command({
              type: 'update_assistant',
              payload: {
                assistant_id: original.assistant_id,
                name: payload.name !== original.name ? payload.name : undefined,
                model_selection: model === original.model_selection ? undefined : model,
                specialist_agents: specialists === original.specialist_agents ? undefined : specialists,
                capabilities: capabilities === original.capabilities ? undefined : capabilities,
                clear_avatar: avatar === null,
              },
            })
          ).payload
        : (await client.command({ type: 'create_assistant', payload: { ...payload, idempotency_key: key.current } }))
            .payload;
      let avatar_failed = false;
      if (avatar) {
        const form = new FormData();
        form.append('file', avatar, 'avatar.png');
        try {
          await client.resource(assistantPath(saved.assistant_id) + '/avatar', { method: 'POST', body: form }, (r) =>
            r.json(),
          );
        } catch {
          if (item) throw new Error('头像未能保存，请重试保存。');
          avatar_failed = true;
        }
      }
      await assistants.list();
      if (!current.current || assistants.client !== client) return;
      if (!item) {
        root.settings.close();
        assistants.select(saved.assistant_id);
      }
      if (avatar_failed)
        runInAction(() => {
          assistants.notice = '头像未能保存，可在设置中重试';
        });
      assistants.openDialog(null);
    } catch (cause) {
      if (current.current) setError(failureMessage(cause));
    } finally {
      if (current.current) setBusy(false);
    }
  }
  const title = item ? '助理设置' : '新建助理';
  const close = () => {
    if (!busy) assistants.openDialog(null);
  };
  return (
    <Dialog
      aria_label={title}
      on_close={close}
      dismissible={!busy}
      backdrop_class_name={styles.backdrop}
      dialog_class_name={`${styles.dialog} ${styles.editor}`}
      initial_focus_ref={name_input}
    >
      <h2 className={styles.editor_title}>{title}</h2>
      <div className={styles.form_scroll}>
        <fieldset disabled={busy} className={styles.form}>
          <div className={styles.identity}>
            <AvatarEditor name={name} item={item} value={avatar} on_change={setAvatar} />
            <label className={styles.identity_field}>
              <span id={field_id + '-name'}>名称</span>
              <TextInput
                ref={name_input}
                aria-labelledby={field_id + '-name'}
                value={name}
                onChange={(e) => setName(e.target.value)}
                aria-invalid={name_too_long || undefined}
                aria-describedby={name_too_long ? field_id + '-name-error' : undefined}
                placeholder="助理名称"
                required
              />
              {name_too_long && (
                <small role="alert" id={field_id + '-name-error'}>
                  名称最多 40 个字符
                </small>
              )}
            </label>
            <div className={styles.identity_field}>
              模型
              <AssistantModel
                trigger_variant="field"
                value={model}
                open={picker}
                setOpen={setPicker}
                select={async (value) => {
                  setModel(value);
                  return true;
                }}
              />
            </div>
          </div>
          <section>
            <div className={styles.section_heading}>
              <h3>专业智能体</h3>
              {specialists.length > 0 && <small>已选 {specialists.length} 项</small>}
            </div>
            <p>选择助理可在工作会话中使用的专业智能体。</p>
            <div className={styles.catalog}>
              {all_agents.size > 0 && (
                <div className={styles.search_field}>
                  <Icon name="search" size={15} />
                  <TextInput
                    aria-label="搜索专业智能体"
                    placeholder="搜索智能体"
                    value={search}
                    onChange={(e) => setSearch(e.target.value)}
                  />
                </div>
              )}
              <div className={styles.choices}>
                {filtered_agents.map((a) => {
                  const checked = specialists.some((s) => agentKey(s) === agentKey(a));
                  return (
                    <label key={agentKey(a)}>
                      <Checkbox
                        checked={checked}
                        onChange={() =>
                          setSpecialists(
                            checked ? specialists.filter((s) => agentKey(s) !== agentKey(a)) : [...specialists, a],
                          )
                        }
                      />
                      <span>{a.name}</span>
                      <small>
                        {a.source.type === 'personal' ? '个人' : '企业'} · {dependencyLabel(a)}
                      </small>
                    </label>
                  );
                })}
                {!filtered_agents.length && (
                  <small className={styles.empty_choice}>
                    {all_agents.size ? '没有匹配的智能体' : loading_catalog ? '正在读取智能体…' : '暂无专业智能体'}
                  </small>
                )}
              </div>
            </div>
          </section>
          <section>
            <h3>能力设置</h3>
            <label className={styles.capability}>
              <span className={styles.capability_copy}>
                <span id={field_id + '-shell'}>禁止使用 Shell</span>
                <small id={field_id + '-shell-hint'}>助理及其派生会话都无法运行命令，包括后台命令。</small>
              </span>
              <Checkbox
                variant="switch"
                role="switch"
                aria-labelledby={field_id + '-shell'}
                aria-describedby={field_id + '-shell-hint'}
                checked={capabilities.deny_shell}
                onChange={(e) => setCapabilities({ ...capabilities, deny_shell: e.target.checked })}
              />
            </label>
            <label className={styles.capability}>
              <span className={styles.capability_copy}>
                <span id={field_id + '-files'}>禁止读写本机文件</span>
                <small id={field_id + '-files-hint'}>禁止浏览、搜索和修改本机文件。你发来的附件仍可读取。</small>
              </span>
              <Checkbox
                variant="switch"
                role="switch"
                aria-labelledby={field_id + '-files'}
                aria-describedby={field_id + '-files-hint'}
                checked={capabilities.deny_file_access}
                onChange={(e) => setCapabilities({ ...capabilities, deny_file_access: e.target.checked })}
              />
            </label>
            {(capabilities.deny_file_access || capabilities.deny_shell) && (
              <p className={styles.restriction}>开启任一禁止项后，该助理只能答复其他助理发来的请求。</p>
            )}
            {allowlists.map((group) => (
              <AllowlistGroup key={group.title} {...group} />
            ))}
            <p>未勾选的 MCP 服务、Skill 和插件，助理都不会使用。放行插件即可使用它自带的 MCP、Skill 与卡片。</p>
          </section>
          {catalog_error && (
            <p role="alert">
              {catalog_error}
              <Button size="small" onClick={() => setReload((v) => v + 1)}>
                重试
              </Button>
            </p>
          )}
          {item && (
            <div className={styles.danger}>
              <small>删除后无法恢复</small>
              <Button variant="danger" onClick={() => assistants.openDialog({ kind: 'delete', id: item.assistant_id })}>
                删除助理
              </Button>
            </div>
          )}
        </fieldset>
      </div>
      {error && <p role="alert">{error}</p>}
      <footer>
        {item && <small className={styles.footer_hint}>修改只影响之后开始的工作</small>}
        <Button disabled={busy} onClick={close}>
          取消
        </Button>
        <Button
          disabled={!client || busy || !name.trim() || name_too_long}
          variant="primary"
          onClick={() => void save()}
        >
          {busy ? '正在保存…' : item ? '保存' : '创建'}
        </Button>
      </footer>
    </Dialog>
  );
});

const DeleteDialog = observer(function DeleteDialog({ item }: { item: AssistantSnapshot }) {
  const { assistants } = useRootStore();
  const client = assistants.client;
  const [impact, setImpact] = useState<PrepareDeleteAssistantResult | null>(null);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [reload, setReload] = useState(0);
  const id = item.assistant_id;
  useEffect(() => {
    setImpact(null);
    if (!client) return;
    const ac = new AbortController();
    void client
      .command({ type: 'prepare_delete_assistant', payload: { assistant_id: id } }, { signal: ac.signal })
      .then((r) => {
        if (!ac.signal.aborted) setImpact(r.payload);
      })
      .catch((cause) => {
        if (!ac.signal.aborted) setError(failureMessage(cause));
      });
    return () => ac.abort();
  }, [id, client, reload]);
  async function confirm() {
    if (!client || !impact || busy) return;
    const refresh = () => {
      setImpact(null);
      setError('信息已更新，请再次确认');
      setReload((n) => n + 1);
    };
    if (Date.now() >= impact.expires_at_ms) {
      refresh();
      return;
    }
    setBusy(true);
    setError('');
    try {
      await client.command({
        type: 'delete_assistant',
        payload: { assistant_id: id, confirmation_token: impact.confirmation_token },
      });
      if (assistants.client !== client) return;
      assistants.remove(id, false);
      runInAction(() => {
        assistants.notice = '已删除' + item.name;
      });
      assistants.openDialog(null);
      await assistants.list();
    } catch (cause) {
      if (
        Date.now() >= impact.expires_at_ms ||
        (cause instanceof Error && 'code' in cause && String(cause.code).includes('confirmation'))
      )
        refresh();
      else setError(failureMessage(cause));
    } finally {
      setBusy(false);
    }
  }
  const close = () => {
    if (!busy) assistants.openDialog(null);
  };
  return (
    <Dialog
      aria_label="删除助理"
      backdrop_class_name={styles.backdrop}
      dialog_class_name={styles.dialog}
      on_close={close}
      dismissible={!busy}
    >
      <h2>删除助理「{item.name}」？</h2>
      {impact ? (
        <div>
          {impact.impact.has_active_work && <p>正在进行的工作将被停止。</p>}
          <p>
            将删除 {impact.impact.message_count} 条私聊记录和 {impact.impact.file_count} 个文件。
          </p>
          <p>将删除该助理的工作会话和私有文件。</p>
          {impact.impact.schedule_count > 0 && <p>将取消并删除 {impact.impact.schedule_count} 个定时计划。</p>}
          {impact.impact.reporting_schedule_count > 0 && (
            <p>你在定时任务页建立的 {impact.impact.reporting_schedule_count} 个计划以该助理为汇报目标，将改为不汇报。</p>
          )}
          {impact.impact.channels.map((platform) => (
            <p key={platform}>
              将断开{platformName[platform]}连接；{platformName[platform]}里已有的聊天记录不受影响。
            </p>
          ))}
          {impact.impact.contact_count > 0 && (
            <p>将删除 {impact.impact.contact_count} 位联系人的接待记录与相关会话。</p>
          )}
          {impact.impact.confirmation_count > 0 && (
            <p>将清空 {impact.impact.confirmation_count} 项待确认事项。</p>
          )}
          <p>共享的项目目录和文件不会被删除。</p>
        </div>
      ) : (
        <p role="status">正在读取影响范围…</p>
      )}
      {error && (
        <p role="alert">
          {error}
          {!impact && <button onClick={() => setReload((n) => n + 1)}>重试</button>}
        </p>
      )}
      <footer>
        <Button disabled={busy} onClick={close}>
          取消
        </Button>
        <Button disabled={!impact || busy || !client} variant="danger" onClick={() => void confirm()}>
          {busy ? '正在删除…' : '确认删除'}
        </Button>
      </footer>
    </Dialog>
  );
});

export interface AllowlistGroupProps {
  title: string;
  empty: string;
  selected: string[];
  options: { name: string; label: string; note?: string; disabled?: boolean }[];
  onChange: (next: string[]) => void;
  /** 可选：限制允许开启的名称集合（如接待权限受助理白名单约束）；未在其中的项显示为不可开启。 */
  permitted?: string[];
  disallowed_note?: string;
}

/** 一组按名称勾选的白名单；已选但当前不存在的项保留显示为“当前不可用”，便于取消。 */
export function AllowlistGroup({
  title,
  empty,
  selected,
  options,
  onChange,
  permitted,
  disallowed_note = '助理未开启',
}: AllowlistGroupProps) {
  const rows: { name: string; label: string; note?: string; disabled?: boolean }[] = options.map((row) => {
    const disallowed = permitted !== undefined && !permitted.includes(row.name);
    const note = disallowed ? [row.note, disallowed_note].filter(Boolean).join(' · ') : row.note;
    return { ...row, note, disabled: row.disabled || disallowed };
  });
  for (const name of selected) {
    if (permitted !== undefined && !permitted.includes(name)) continue;
    if (!rows.some((row) => row.name === name)) rows.push({ name, label: name, note: '当前不可用' });
  }
  const effective_selected = permitted !== undefined ? selected.filter((name) => permitted.includes(name)) : selected;
  return (
    <details className={styles.mcp_options}>
      <summary>
        <span>{title}</span>
        <small>已选 {effective_selected.length} 项</small>
        <Icon name="chevron-down" size={15} />
      </summary>
      <div className={styles.choices}>
        {rows.map((row) => {
          const checked = !row.disabled && selected.includes(row.name);
          return (
            <label key={row.name} data-disabled={row.disabled ? 'true' : undefined}>
              <Checkbox
                checked={checked}
                disabled={row.disabled}
                onChange={() => {
                  if (row.disabled) return;
                  onChange(checked ? selected.filter((name) => name !== row.name) : [...selected, row.name]);
                }}
              />
              <span>{row.label}</span>
              <small>{row.note ?? ''}</small>
            </label>
          );
        })}
        {!rows.length && <small className={styles.empty_choice}>{empty}</small>}
      </div>
    </details>
  );
}
