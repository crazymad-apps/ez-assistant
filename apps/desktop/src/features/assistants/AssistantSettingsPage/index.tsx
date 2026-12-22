import { observer } from 'mobx-react-lite';
import { runInAction } from 'mobx';
import { useEffect, useId, useRef, useState, type ReactNode } from 'react';
import type {
  AgentCapabilityReference,
  AssistantCapabilities,
  CustomAgentSelection,
  CustomAgentSnapshot,
  InstalledPluginSnapshot,
  McpServerOptionSnapshot,
  ModelSelection,
  ReasoningEffortKey,
  SkillSummarySnapshot,
} from '@ez-assistant/protocol';
import { Button } from '../../../components/Button';
import { Checkbox } from '../../../components/Checkbox';
import { Icon } from '../../../components/Icon';
import { TextInput } from '../../../components/TextInput';
import { randomUuid } from '../../../platform/randomUuid';
import { MemorySettingsStore } from '../../../stores/MemorySettingsStore';
import { useRootStore } from '../../../stores/RootStoreContext';
import { SelectionPopover, type SelectionOption } from '../../../components/SelectionPopover';
import { PinnedMemoryList } from '../../memory';
import { SessionActionDialog } from '../../sessions/SessionActionDialog';
import { SessionNavigation } from '../../sessions/SessionNavigation';
import { AllowlistGroup, type AllowlistGroupProps } from '../AssistantDialogs';
import { AssistantModel } from '../AssistantList';
import { assistantPath, failureMessage, type AssistantSettingsTarget } from '../AssistantStore';
import { AvatarEditor } from '../AvatarEditor';
import styles from '../assistant.module.scss';
import page from './index.module.scss';

const refKey = (ref: AgentCapabilityReference) => JSON.stringify([ref.plugin ?? null, ref.name]);
const agentKey = (agent: CustomAgentSelection) =>
  JSON.stringify([agent.source.type, agent.source.type === 'center' ? agent.source.center_id : '', agent.name]);
// 与 Runtime 的可选汇总间隔一致；0 表示关闭。
const DIGEST_OPTIONS: readonly SelectionOption<string>[] = [
  { value: '30', label: '每 30 分钟' },
  { value: '60', label: '每小时' },
  { value: '120', label: '每 2 小时' },
  { value: '240', label: '每 4 小时' },
  { value: '0', label: '关闭' },
];
const DEFAULT_DIGEST = 60;
const selection = (agent: CustomAgentSnapshot): CustomAgentSelection => ({
  name: agent.config.name,
  source: agent.source,
});

type AssistantSettingsPageProps = Readonly<{
  target: AssistantSettingsTarget;
  sidebar_open: boolean;
  /** 左栏与中栏之间的宽度调整条，由 AppShell 提供。 */
  resize_handle: ReactNode;
}>;

/** 助理设置页：左栏是分区目录，中栏是全部设置，底部一次保存。 */
export const AssistantSettingsPage = observer(function AssistantSettingsPage({
  target,
  sidebar_open,
  resize_handle,
}: AssistantSettingsPageProps) {
  const root = useRootStore();
  const { assistants } = root;
  const client = assistants.client;
  const agent = target.kind === 'create' ? target.agent : undefined;
  const editing_id = target.kind === 'edit' ? target.id : undefined;
  // 打开时的快照：保存时据此只提交改过的项，不覆盖别处的修改。
  const original = useRef(assistants.items.find((i) => i.assistant_id === editing_id)).current;
  // 私有记忆随增删立即保存，不计入页面的未保存修改；新建时助理还不存在，不提供。
  const [memory] = useState(() =>
    editing_id === undefined
      ? null
      : new MemorySettingsStore({ get_client: () => assistants.client, assistant_id: editing_id }),
  );
  useEffect(() => {
    void memory?.load();
  }, [memory]);
  const name_input = useRef<HTMLInputElement>(null);
  const form = useRef<HTMLFieldSetElement>(null);
  const field_id = useId();
  const [name, setName] = useState(original?.name ?? agent?.name ?? '');
  const [model, setModel] = useState<ModelSelection | null>(original?.model_selection ?? null);
  const [work_model, setWorkModel] = useState<ModelSelection | null>(original?.work_model_selection ?? null);
  const [effort, setEffort] = useState<ReasoningEffortKey | null>(original?.reasoning_effort ?? null);
  const [work_effort, setWorkEffort] = useState<ReasoningEffortKey | null>(original?.work_reasoning_effort ?? null);
  const [instructions, setInstructions] = useState(original?.work_instructions ?? '');
  const [instructions_limit, setInstructionsLimit] = useState(Infinity);
  const [digest, setDigest] = useState(original?.digest_interval_minutes ?? DEFAULT_DIGEST);
  const [picker, setPicker] = useState<'chat' | 'work' | 'digest' | null>(null);
  const [agents, setAgents] = useState<CustomAgentSnapshot[]>([]);
  const [mcps, setMcps] = useState<McpServerOptionSnapshot[]>([]);
  const [skills, setSkills] = useState<SkillSummarySnapshot[]>([]);
  const [plugins, setPlugins] = useState<InstalledPluginSnapshot[]>([]);
  const [search, setSearch] = useState('');
  const [initial] = useState(() => ({
    specialists: original?.specialist_agents ?? (agent ? [agent] : []),
    capabilities: original?.capabilities ?? {
      deny_shell: false,
      deny_file_access: false,
      mcp_allowlist: [],
      skill_allowlist: [],
      plugin_allowlist: [],
    },
  }));
  const [specialists, setSpecialists] = useState<CustomAgentSelection[]>(initial.specialists);
  const [capabilities, setCapabilities] = useState<AssistantCapabilities>(initial.capabilities);
  const [avatar, setAvatar] = useState<Blob | null>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [catalog_error, setCatalogError] = useState('');
  const [loading_catalog, setLoadingCatalog] = useState(Boolean(client));
  const [reload, setReload] = useState(0);
  const key = useRef(randomUuid());
  const current = useRef(true);
  useEffect(() => {
    current.current = true;
    return () => {
      current.current = false;
    };
  }, []);
  useEffect(() => name_input.current?.focus({ preventScroll: true }), []);
  const dirty =
    name !== (original?.name ?? agent?.name ?? '') ||
    model !== (original?.model_selection ?? null) ||
    work_model !== (original?.work_model_selection ?? null) ||
    effort !== (original?.reasoning_effort ?? null) ||
    work_effort !== (original?.work_reasoning_effort ?? null) ||
    instructions !== (original?.work_instructions ?? '') ||
    digest !== (original?.digest_interval_minutes ?? DEFAULT_DIGEST) ||
    specialists !== initial.specialists ||
    capabilities !== initial.capabilities ||
    avatar !== undefined;
  useEffect(() => assistants.setSettingsDirty(dirty), [assistants, dirty]);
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
    // 工作说明与全局身份使用同一字节上限；读取失败时由 Runtime 在保存时校验。
    void client.command({ type: 'get_persona', payload: {} }, options).then(
      (r) => {
        if (!ac.signal.aborted) setInstructionsLimit(r.payload.capabilities.max_persona_bytes);
      },
      () => {},
    );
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
  const instructions_bytes = new TextEncoder().encode(instructions).length;
  const instructions_too_long = instructions_bytes > instructions_limit;
  const can_save = Boolean(client) && !busy && Boolean(name.trim()) && !name_too_long && !instructions_too_long;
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
    if (!client || !can_save) return;
    setBusy(true);
    setError('');
    const payload = {
      name: name.trim(),
      model_selection: model,
      work_model_selection: work_model,
      reasoning_effort: effort,
      work_reasoning_effort: work_effort,
      work_instructions: instructions,
      digest_interval_minutes: digest,
      specialist_agents: specialists,
      capabilities,
    };
    try {
      const saved = original
        ? (
            await client.command({
              type: 'update_assistant',
              payload: {
                assistant_id: original.assistant_id,
                name: payload.name !== original.name ? payload.name : undefined,
                model_selection: model === original.model_selection ? undefined : model,
                work_model_selection: work_model === original.work_model_selection ? undefined : work_model,
                reasoning_effort: effort === original.reasoning_effort ? undefined : effort,
                work_reasoning_effort: work_effort === original.work_reasoning_effort ? undefined : work_effort,
                work_instructions: instructions === original.work_instructions ? undefined : instructions,
                digest_interval_minutes: digest === original.digest_interval_minutes ? undefined : digest,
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
          if (original) throw new Error('头像未能保存，请重试保存。');
          avatar_failed = true;
        }
      }
      await assistants.list();
      if (!current.current || assistants.client !== client) return;
      assistants.setSettingsDirty(false);
      assistants.select(saved.assistant_id);
      if (avatar_failed)
        runInAction(() => {
          assistants.notice = '头像未能保存，可在设置中重试';
        });
    } catch (cause) {
      if (current.current) setError(failureMessage(cause));
    } finally {
      if (current.current) setBusy(false);
    }
  }
  const title = original ? '助理设置' : '新建助理';
  const back_label = original ? '返回聊天' : '返回';
  const close = () => {
    if (!busy) assistants.leaveSettings();
  };
  const sections = [
    ['basic', '基本信息'],
    ['instructions', '工作说明'],
    ['specialists', '专业智能体'],
    ['capabilities', '能力设置'],
    ['memory', '记忆'],
    ...(original ? [['delete', '删除助理']] : []),
  ];
  function jump(id: string) {
    const section = form.current?.querySelector<HTMLElement>(`[data-section="${id}"]`);
    section?.scrollIntoView({ block: 'start' });
    section?.focus({ preventScroll: true });
  }
  return (
    <>
      <aside
        aria-label="设置目录"
        aria-hidden={!sidebar_open}
        className={page.directory}
        data-shell-open={sidebar_open}
        data-shell-sidebar="left"
        inert={!sidebar_open}
      >
        <div className={page.native_control_region} data-tauri-drag-region="deep">
          <SessionNavigation assistant_mode sidebar_open on_toggle={() => root.toggleLeftSidebar()} />
        </div>
        <nav aria-label={title + '分区'}>
          <button type="button" disabled={busy} onClick={close}>
            <Icon name="chevron-left" size={16} />
            {back_label}
          </button>
          {sections.map(([id, label]) => (
            <button type="button" key={id} onClick={() => jump(id)}>
              {label}
            </button>
          ))}
        </nav>
      </aside>
      {resize_handle}
      <section className={`${styles.view} ${page.page}`} aria-label={title}>
        <header className={styles.header} data-tauri-drag-region="deep">
          {!sidebar_open && (
            <>
              <SessionNavigation assistant_mode sidebar_open={false} on_toggle={() => root.toggleLeftSidebar()} />
              <Button variant="text" disabled={busy} onClick={close}>
                <Icon name="chevron-left" size={16} />
                返回
              </Button>
            </>
          )}
          <h1>{title}</h1>
        </header>
        <div className={page.scroller}>
          <fieldset ref={form} disabled={busy} className={`${styles.form} ${page.form}`}>
            <section data-section="basic" tabIndex={-1} aria-label="基本信息">
              <div className={page.identity}>
                <AvatarEditor name={name} item={original} value={avatar} on_change={setAvatar} />
                <label className={page.field}>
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
              </div>
              <div className={page.models}>
                <div className={page.field}>
                  聊天模型
                  <AssistantModel
                    trigger_variant="field"
                    value={model}
                    effort={effort}
                    open={picker === 'chat'}
                    setOpen={(open) => setPicker(open ? 'chat' : null)}
                    select={async (value, next_effort) => {
                      setModel(value);
                      setEffort(next_effort);
                      return true;
                    }}
                  />
                </div>
                <div className={page.field}>
                  工作模型
                  <AssistantModel
                    trigger_variant="field"
                    title="工作模型"
                    unset_label="与聊天模型相同"
                    value={work_model}
                    effort={work_effort}
                    open={picker === 'work'}
                    setOpen={(open) => setPicker(open ? 'work' : null)}
                    select={async (value, next_effort) => {
                      setWorkModel(value);
                      setWorkEffort(next_effort);
                      return true;
                    }}
                  />
                </div>
              </div>
              <div className={page.digest}>
                <span className={page.digest_copy}>
                  <span id={field_id + '-digest'}>汇总频率</span>
                  <small>定期整理同事和群里的事，必要时告诉你</small>
                </span>
                <SelectionPopover
                  aria_label="汇总频率"
                  trigger_variant="field"
                  options={DIGEST_OPTIONS}
                  selected={String(digest)}
                  open={picker === 'digest'}
                  on_open_change={(open) => setPicker(open ? 'digest' : null)}
                  on_select={(value) => {
                    setDigest(Number(value));
                    setPicker(null);
                  }}
                />
              </div>
            </section>
            <section data-section="instructions" tabIndex={-1} aria-labelledby={field_id + '-instructions'}>
              <h3 id={field_id + '-instructions'}>工作说明</h3>
              <p id={field_id + '-instructions-hint'}>
                告诉助理它负责什么、怎么做事、哪些事不要做。同事聊天时也会使用，请不要写私密内容。
              </p>
              <textarea
                className={page.instructions}
                aria-labelledby={field_id + '-instructions'}
                aria-describedby={field_id + '-instructions-hint'}
                aria-invalid={instructions_too_long || undefined}
                value={instructions}
                onChange={(e) => setInstructions(e.target.value)}
              />
              {instructions_too_long && (
                <small role="alert">
                  工作说明过长：{instructions_bytes} / {instructions_limit} 字节
                </small>
              )}
            </section>
            <section data-section="specialists" tabIndex={-1} aria-label="专业智能体">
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
            <section data-section="capabilities" tabIndex={-1} aria-label="能力设置">
              <h3>能力设置</h3>
              <p>未勾选的 MCP 服务、Skill 和插件，助理都不会使用。放行插件即可使用它自带的 MCP、Skill 与卡片。</p>
              <div className={page.card}>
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
              </div>
            </section>
            <section data-section="memory" tabIndex={-1} aria-label="记忆">
              <h3>记忆</h3>
              <p>这个助理与你聊天时可读写；接待联系人时只读，修改会提交申请给你。同事聊天和工作会话看不到。</p>
              {memory ? <PinnedMemoryList store={memory} /> : <p className={page.placeholder}>创建后可以添加记忆</p>}
            </section>
            {catalog_error && (
              <p role="alert">
                {catalog_error}
                <Button size="small" onClick={() => setReload((v) => v + 1)}>
                  重试
                </Button>
              </p>
            )}
            {original && (
              <section data-section="delete" tabIndex={-1} aria-label="删除助理" className={page.danger}>
                <span>删除后无法恢复</span>
                <Button
                  className={page.delete}
                  onClick={() => assistants.openDialog({ kind: 'delete', id: original.assistant_id })}
                >
                  删除助理
                </Button>
              </section>
            )}
          </fieldset>
        </div>
        <footer className={page.footer}>
          {error ? <p role="alert">{error}</p> : original && <small>修改只影响之后开始的工作</small>}
          <Button disabled={busy} onClick={close}>
            取消
          </Button>
          <Button disabled={!can_save} variant="primary" onClick={() => void save()}>
            {busy ? '正在保存…' : original ? '保存' : '创建'}
          </Button>
        </footer>
      </section>
      {assistants.pending_leave && (
        <SessionActionDialog
          title="放弃未保存的修改？"
          confirm_label="放弃修改"
          cancel_label="继续编辑"
          is_danger
          is_pending={false}
          on_cancel={() => assistants.resolveLeave(false)}
          on_confirm={() => assistants.resolveLeave(true)}
        >
          <p>离开后，这次修改不会保存。</p>
        </SessionActionDialog>
      )}
    </>
  );
});
