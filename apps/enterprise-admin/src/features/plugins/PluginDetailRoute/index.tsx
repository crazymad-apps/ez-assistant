import { useCallback, useEffect, useRef, useState } from 'react';
import { useNavigate, useSearchParams } from 'react-router';
import {
  Alert,
  App,
  Button,
  Card,
  Collapse,
  Descriptions,
  Form,
  Input,
  InputNumber,
  Modal,
  Radio,
  Result,
  Select,
  Space,
  Switch,
  Tag,
  Typography,
} from 'antd';
import { observer } from 'mobx-react-lite';
import type {
  PluginDescriptionInput,
  PluginDistributionInput,
  PluginSubscriptionInput,
  PluginVersionDetail,
} from '../../../request/openapi';
import { failure } from '../../../request/api';
import type { DiagnosticItem } from '../../../request/api';
import { pluginApi } from '../../../request/plugins';
import type { PluginAdminScope } from '../../../request/plugins';
import { useResourceQuery } from '../../../request/useResourceQuery';
import adminStore from '../../../stores/AdminStore';
import { useLeaveConfirmation } from '../../../app/NavigationGuard/context';
import { PluginIcon } from '../PluginIcon';
import { PluginUploadDialog } from '../PluginUploadDialog';
import { downloadPackage } from '../download';
import {
  categoryLabel,
  distributionLabel,
  formatBytes,
  platformLabel,
  PLUGIN_CATEGORY_OPTIONS,
  pluginListPath,
  publicationLabel,
  versionCompare,
  versionStatusColor,
  versionStatusLabel,
} from '../model';
import styles from './index.module.scss';

type Props = Readonly<{ scope?: PluginAdminScope }>;

type OverrideFormValues = {
  display_name?: string;
  description?: string;
  category?: string;
  tags_text?: string;
  featured: boolean;
  sort_order: number;
};

export const PluginDetailRoute = observer(function PluginDetailRoute(props: Props) {
  const scope: PluginAdminScope = props.scope ?? 'organization';
  const isSystem = scope === 'system';
  const [params] = useSearchParams();
  const name = params.get('name') ?? '';
  const sourceParam = params.get('source');
  const requestedSource = sourceParam === 'shared' || sourceParam === 'organization' ? sourceParam : undefined;
  const navigate = useNavigate();
  const { message, modal } = App.useApp();

  const [form] = Form.useForm<OverrideFormValues>();
  const [editOpen, setEditOpen] = useState(false);
  const [descriptionDirty, setDescriptionDirty] = useState(false);
  const [editEtag, setEditEtag] = useState<string>();
  const [uploadOpen, setUploadOpen] = useState(false);
  const [actionError, setActionError] = useState('');
  const [actionDiagnostics, setActionDiagnostics] = useState<readonly DiagnosticItem[]>([]);
  const [conflict, setConflict] = useState(false);
  const [downloadState, setDownloadState] = useState<{ version: string; loaded: number; total: number }>();
  const downloadController = useRef<AbortController | undefined>(undefined);
  const iconInputRef = useRef<HTMLInputElement>(null);

  // 系统分发策略本地表单态
  const [distMode, setDistMode] = useState<'disabled' | 'all' | 'selected'>('disabled');
  const [distOrgIds, setDistOrgIds] = useState<string[]>([]);

  // 组织订阅平台共享插件表单态
  const [subEnabled, setSubEnabled] = useState(true);
  const [subPinned, setSubPinned] = useState<string | null>(null);
  const [subFeatured, setSubFeatured] = useState<'inherit' | 'true' | 'false'>('inherit');
  const [subSortOrder, setSubSortOrder] = useState<number | null>(null);
  const [subDisplayName, setSubDisplayName] = useState('');
  const [subDescription, setSubDescription] = useState('');
  const [subCategory, setSubCategory] = useState<string | undefined>(undefined);
  const [subTagsText, setSubTagsText] = useState('');
  const [subDirty, setSubDirty] = useState(false);
  const subIconInputRef = useRef<HTMLInputElement>(null);

  const read = useCallback(
    (token: string, signal: AbortSignal) =>
      name ? pluginApi.get(token, name, signal, scope, requestedSource) : Promise.resolve(null),
    [name, scope, requestedSource],
  );
  const query = useResourceQuery(read);
  useLeaveConfirmation(descriptionDirty || subDirty, () => {
    setDescriptionDirty(false);
    setSubDirty(false);
  });
  useEffect(() => () => downloadController.current?.abort(), []);

  const detail = query.value?.detail;
  const etag = query.value?.etag;
  const canEditPackage = isSystem || detail?.source === 'organization';

  useEffect(() => {
    if (!detail) return;
    if (isSystem) {
      setDistMode(detail.distribution_mode ?? 'disabled');
      setDistOrgIds(
        (detail.organizations ?? [])
          .filter((o) => o.authorized && !o.has_private_conflict)
          .map((o) => o.organization_id),
      );
    } else if (detail.source === 'shared' && detail.subscription) {
      setSubEnabled(detail.subscription.enabled);
      setSubPinned(detail.subscription.pinned_version ?? null);
      setSubFeatured(
        detail.subscription.featured === null || detail.subscription.featured === undefined
          ? 'inherit'
          : detail.subscription.featured
            ? 'true'
            : 'false',
      );
      setSubSortOrder(detail.subscription.sort_order ?? null);
      setSubDisplayName(detail.subscription.override_display_name ?? '');
      setSubDescription(detail.subscription.override_description ?? '');
      setSubCategory(detail.subscription.override_category ?? undefined);
      setSubTagsText(detail.subscription.override_tags ? detail.subscription.override_tags.join(', ') : '');
      setSubDirty(false);
    }
  }, [detail, isSystem]);

  function openEdit() {
    if (!detail) return;
    form.setFieldsValue({
      display_name: detail.overrides.display_name ?? '',
      description: detail.overrides.description ?? '',
      category: detail.overrides.category ?? undefined,
      tags_text: detail.overrides.tags ? detail.overrides.tags.join(', ') : '',
      featured: detail.featured,
      sort_order: detail.sort_order,
    });
    setEditEtag(etag);
    setConflict(false);
    setDescriptionDirty(false);
    setEditOpen(true);
  }

  function closeEdit() {
    if (descriptionDirty) {
      modal.confirm({
        title: '放弃尚未保存的修改？',
        okText: '放弃修改',
        cancelText: '继续编辑',
        onOk: () => {
          setDescriptionDirty(false);
          setEditOpen(false);
        },
      });
    } else setEditOpen(false);
  }

  async function saveOverrides(values: OverrideFormValues) {
    if (!editEtag) {
      setActionError('缺少当前 ETag，请重新读取。');
      return;
    }
    if (conflict) return;
    setActionError('');
    setActionDiagnostics([]);
    const trimmedTags = (values.tags_text ?? '')
      .split(/[,，]+/)
      .map((t) => t.trim())
      .filter(Boolean);
    const body: PluginDescriptionInput = {
      display_name: values.display_name?.trim() ? values.display_name.trim() : null,
      description: values.description?.trim() ? values.description.trim() : null,
      category: (values.category || null) as PluginDescriptionInput['category'],
      tags: trimmedTags.length > 0 ? trimmedTags : null,
      featured: values.featured,
      sort_order: values.sort_order ?? 0,
    };
    const problem = await adminStore.manage(
      (token) => pluginApi.edit(token, name, body, editEtag, scope),
      () => {
        setDescriptionDirty(false);
        setEditOpen(false);
        query.reload();
        void message.success('运营覆写已保存');
      },
      (code) => {
        if (code === 'CONFIG_CHANGED') setConflict(true);
      },
    );
    if (problem) setActionError(problem);
  }

  async function handleIconUpload(file?: File) {
    if (!file || !etag) return;
    setActionError('');
    setActionDiagnostics([]);
    let captured: DiagnosticItem[] = [];
    const problem = await adminStore.manage(
      async (token) => {
        try {
          return await pluginApi.uploadIcon(token, name, file, etag, scope);
        } catch (err) {
          captured = failure(err, true).diagnostics;
          throw err;
        }
      },
      () => {
        query.reload();
        void message.success('覆写图标已更新');
      },
    );
    if (problem) {
      setActionError(problem);
      setActionDiagnostics(captured);
    }
  }

  async function clearIconOverride() {
    if (!etag) return;
    setActionError('');
    const problem = await adminStore.manage(
      (token) => pluginApi.edit(token, name, { clear_icon_override: true }, etag, scope),
      () => {
        query.reload();
        void message.success('已恢复跟随源码图标');
      },
    );
    if (problem) setActionError(problem);
  }

  async function saveDistribution() {
    if (!etag) return;
    setActionError('');
    setActionDiagnostics([]);
    let captured: DiagnosticItem[] = [];
    const body: PluginDistributionInput = {
      mode: distMode,
      ...(distMode === 'selected' ? { organization_ids: distOrgIds } : {}),
    };
    const problem = await adminStore.manage(
      async (token) => {
        try {
          return await pluginApi.setDistribution(token, name, body, etag);
        } catch (err) {
          captured = failure(err, true).diagnostics;
          throw err;
        }
      },
      () => {
        query.reload();
        void message.success('多组织分发策略已更新');
      },
    );
    if (problem) {
      setActionError(problem);
      setActionDiagnostics(captured);
    }
  }

  async function saveSubscription() {
    if (!etag) return;
    setActionError('');
    setActionDiagnostics([]);
    const trimmedTags = subTagsText
      .split(/[,，]+/)
      .map((t) => t.trim())
      .filter(Boolean);
    const body: PluginSubscriptionInput = {
      enabled: subEnabled,
      pinned_version: subPinned,
      featured: subFeatured === 'inherit' ? null : subFeatured === 'true',
      sort_order: subSortOrder,
      override_display_name: subDisplayName.trim() || null,
      override_description: subDescription.trim() || null,
      override_category: (subCategory || null) as PluginSubscriptionInput['override_category'],
      override_tags: trimmedTags.length > 0 ? trimmedTags : null,
    };
    const problem = await adminStore.manage(
      (token) => pluginApi.updateSubscription(token, name, body, etag),
      () => {
        setSubDirty(false);
        query.reload();
        void message.success('组织插件消费配置已保存');
      },
    );
    if (problem) setActionError(problem);
  }

  /** 仅基于服务端已保存订阅快照清除图标覆写，不连带提交尚未保存的表单草稿。 */
  async function clearSubscriptionIconOverride() {
    if (!etag || !detail?.subscription) return;
    setActionError('');
    setActionDiagnostics([]);
    const saved = detail.subscription;
    const body: PluginSubscriptionInput = {
      enabled: saved.enabled,
      pinned_version: saved.pinned_version ?? null,
      featured: saved.featured ?? null,
      sort_order: saved.sort_order ?? null,
      override_display_name: saved.override_display_name ?? null,
      override_description: saved.override_description ?? null,
      override_category: (saved.override_category ?? null) as PluginSubscriptionInput['override_category'],
      override_tags: saved.override_tags ?? null,
      clear_icon_override: true,
    };
    const problem = await adminStore.manage(
      (token) => pluginApi.updateSubscription(token, name, body, etag),
      () => {
        query.reload();
        void message.success('已恢复平台/源码图标');
      },
    );
    if (problem) setActionError(problem);
  }

  async function handleSubscriptionIconUpload(file?: File) {
    if (!file || !etag) return;
    setActionError('');
    setActionDiagnostics([]);
    let captured: DiagnosticItem[] = [];
    const problem = await adminStore.manage(
      async (token) => {
        try {
          return await pluginApi.uploadSubscriptionIcon(token, name, file, etag);
        } catch (err) {
          captured = failure(err, true).diagnostics;
          throw err;
        }
      },
      () => {
        query.reload();
        void message.success('本组织覆写图标已更新');
      },
    );
    if (problem) {
      setActionError(problem);
      setActionDiagnostics(captured);
    }
  }

  async function changeVersionStatus(version: PluginVersionDetail, nextStatus: 'published' | 'yanked') {
    setActionError('');
    let preflightNode: React.ReactNode = null;
    if (nextStatus === 'published') {
      try {
        const report = await pluginApi.preflightVersion(adminStore.token, name, version.version, scope);
        if (report.has_warnings) {
          preflightNode = (
            <Alert
              type="warning"
              title="发布前体检发现潜在影响"
              description={
                <Space orientation="vertical" size={4}>
                  {report.dropped_platforms.length > 0 && (
                    <span>
                      较上一正式版（{report.previous_published_version}）缺少平台：
                      {report.dropped_platforms.map((p) => `${p.os}-${p.arch}`).join('、')}
                    </span>
                  )}
                  {report.impacted_agents.map((agent, idx) => (
                    <span key={`${agent.agent_name}-${idx}`}>
                      智能体「{agent.organization_name ? `${agent.organization_name} / ` : ''}
                      {agent.agent_name}」缺少能力：
                      {[
                        ...agent.missing_skills.map((s) => `Skill:${s}`),
                        ...agent.missing_mcp.map((m) => `MCP:${m}`),
                      ].join('、')}
                    </span>
                  ))}
                </Space>
              }
            />
          );
        }
      } catch {
        setActionError('发布前体检读取失败，请重试。');
        return;
      }
    }

    modal.confirm({
      title: nextStatus === 'published' ? `发布版本 ${version.version}？` : `撤回版本 ${version.version}？`,
      width: 560,
      content: (
        <Space orientation="vertical" className={styles.full}>
          {nextStatus === 'published' ? (
            <span>发布后该版本将进入成员市场与自动更新解析，且禁止再同版本号覆盖。</span>
          ) : (
            <span>撤回后成员将不再解析到该版本，自动回退至上一已发布版本；不会卸载已安装客户端。</span>
          )}
          {preflightNode}
        </Space>
      ),
      okText: nextStatus === 'published' ? '确认发布' : '确认撤回',
      okButtonProps: { danger: nextStatus === 'yanked' },
      onOk: async () => {
        const problem = await adminStore.manage(
          (token) => pluginApi.setVersionStatus(token, name, version.version, nextStatus, scope),
          () => {
            query.reload();
            void message.success(
              nextStatus === 'published' ? `版本 ${version.version} 已发布` : `版本 ${version.version} 已撤回`,
            );
          },
        );
        if (problem) {
          setActionError(problem);
          throw new Error(problem);
        }
      },
    });
  }

  function removeVersion(version: PluginVersionDetail) {
    modal.confirm({
      title: `删除版本 ${version.version}？`,
      content: '仅删除数据库版本记录；物理文件将在 24 小时宽限期后由存储清理回收。',
      okText: '删除版本',
      okButtonProps: { danger: true },
      onOk: async () => {
        const problem = await adminStore.manage(
          (token) => pluginApi.deleteVersion(token, name, version.version, scope),
          () => {
            query.reload();
            void message.success(`版本 ${version.version} 已删除`);
          },
        );
        if (problem) {
          setActionError(problem);
          throw new Error(problem);
        }
      },
    });
  }

  function removePlugin() {
    if (!etag || !detail) return;
    const hasDependents = detail.dependent_agents.length > 0;
    modal.confirm({
      title: `永久删除插件「${detail.display_name}」？`,
      content: hasDependents
        ? `当前仍有智能体引用该插件：${detail.dependent_agents.join('、')}。请先在智能体配置中移除引用后再删除。`
        : detail.conflict_with_shared
          ? '删除本组织私有副本后，本组织将立即自动接入同名平台共享插件。'
          : '此操作将删除该插件记录及全部版本元数据，不可撤销。',
      okText: '确认删除',
      okButtonProps: { danger: true, disabled: hasDependents },
      onOk: async () => {
        const problem = await adminStore.manage(
          (token) => pluginApi.deletePlugin(token, name, etag, scope),
          () => {
            void message.success('插件已删除');
            void navigate(pluginListPath(scope));
          },
        );
        if (problem) {
          setActionError(problem);
          throw new Error(problem);
        }
      },
    });
  }

  function togglePublication() {
    if (!etag || !detail) return;
    const listed = detail.publication !== 'listed';
    const publishedCount = detail.versions.filter((v) => v.status === 'published').length;
    modal.confirm({
      title: `${listed ? '上架' : '下架'}插件「${detail.display_name}」？`,
      content: listed
        ? publishedCount > 0
          ? `上架后成员将可发现并下载已发布版本（共 ${publishedCount} 个）。`
          : '请先将至少一个草稿版本发布为正式版，再执行上架。'
        : `下架后停止发现和下载。受影响智能体：${detail.dependent_agents.join('、') || '无'}`,
      okText: listed ? '上架' : '下架插件',
      okButtonProps: { danger: !listed, disabled: listed && publishedCount === 0 },
      onOk: async () => {
        const problem = await adminStore.manage(
          (token) => pluginApi.publication(token, name, listed, etag, scope),
          () => {
            query.reload();
            void message.success(listed ? '插件已上架' : '插件已下架');
          },
          (code) => {
            if (code === 'CONFIG_CHANGED') setConflict(true);
          },
        );
        if (problem) {
          setActionError(problem);
          throw new Error(problem);
        }
      },
    });
  }

  async function download(version: PluginVersionDetail) {
    if (downloadController.current || !detail) return;
    setActionError('');
    const controller = new AbortController();
    downloadController.current = controller;
    setDownloadState({ version: version.version, loaded: 0, total: version.size_bytes });
    try {
      const outcome = await downloadPackage(
        adminStore.token,
        name,
        version,
        controller.signal,
        (loaded, total) => setDownloadState({ version: version.version, loaded, total }),
        scope,
        detail.source,
      );
      void message.success(
        outcome === 'saved' ? '包已完整保存；运行环境仍需在目标 Host 验证。' : '下载已交给浏览器，请核对本地文件。',
      );
    } catch (error) {
      if (!controller.signal.aborted && !(error instanceof DOMException && error.name === 'AbortError'))
        setActionError(error instanceof Error && !('response' in error) ? error.message : failure(error).text);
    } finally {
      downloadController.current = undefined;
      setDownloadState(undefined);
    }
  }

  if (!name)
    return (
      <Result
        status="404"
        title="缺少插件名称"
        extra={<Button onClick={() => navigate(pluginListPath(scope))}>返回列表</Button>}
      />
    );
  if (query.error && !query.value)
    return (
      <Result
        status="error"
        title={query.error}
        extra={
          <Space>
            <Button onClick={query.reload}>重试</Button>
            <Button onClick={() => navigate(pluginListPath(scope))}>返回列表</Button>
          </Space>
        }
      />
    );

  const versions = detail?.versions.slice().sort((a, b) => versionCompare(a.version, b.version)) ?? [];
  const publishedVersions = versions.filter((v) => v.status === 'published');

  return (
    <section className={styles.page}>
      <Card loading={!detail && query.loading}>
        <Space wrap>
          <Button onClick={() => navigate(pluginListPath(scope))}>
            {isSystem ? '返回共享插件库' : '返回插件管理'}
          </Button>
          {canEditPackage && (
            <>
              <Button type="primary" disabled={!detail || adminStore.busy} onClick={() => setUploadOpen(true)}>
                上传新版本
              </Button>
              <Button disabled={!detail || adminStore.busy} onClick={openEdit}>
                轻运营覆写
              </Button>
              <Button disabled={!detail || adminStore.busy} onClick={() => iconInputRef.current?.click()}>
                上传覆写图标
              </Button>
              {detail?.overrides.icon_sha256 && (
                <Button disabled={adminStore.busy} onClick={() => void clearIconOverride()}>
                  恢复源码图标
                </Button>
              )}
              <Button
                disabled={!detail || adminStore.busy}
                danger={detail?.publication === 'listed'}
                onClick={togglePublication}
              >
                {detail?.publication === 'listed' ? '下架' : '上架'}
              </Button>
              <Button danger disabled={!detail || adminStore.busy} onClick={removePlugin}>
                删除插件
              </Button>
            </>
          )}
          <input
            ref={iconInputRef}
            type="file"
            accept=".png,.webp,.svg,image/png,image/webp,image/svg+xml"
            hidden
            onChange={(event) => {
              void handleIconUpload(event.target.files?.[0]);
              event.target.value = '';
            }}
          />
        </Space>
      </Card>

      {(query.error || actionError) && (
        <Alert
          type="error"
          title={query.error || actionError}
          description={
            actionDiagnostics.length > 0 ? (
              <Space orientation="vertical" size={4}>
                {actionDiagnostics.map((item, idx) => (
                  <div key={`${item.code}-${idx}`}>
                    <Tag color="error">{item.code}</Tag> {item.message}
                  </div>
                ))}
              </Space>
            ) : undefined
          }
          action={
            <Button
              onClick={() => {
                setConflict(false);
                setActionError('');
                setActionDiagnostics([]);
                query.reload();
              }}
            >
              重新读取
            </Button>
          }
        />
      )}

      {detail?.conflict_with_shared && !isSystem && (
        <Alert
          type="warning"
          title={detail.source === 'organization' ? '存在同名平台共享插件' : '该共享插件当前被本组织同名私有插件遮蔽'}
          description="为防止静默覆盖历史数据，当前成员实际看到的是本组织私有版本。删除本组织私有副本后即可自动切换为跟随平台共享。"
        />
      )}

      {detail?.subscription?.pinned_version_unavailable && (
        <Alert
          type="error"
          title={`当前锁定的版本 ${detail.subscription.pinned_version} 已被平台撤回或不存在`}
          description="请将下方版本策略切换为「跟随平台最新稳定版」或重新选择其他已发布版本。"
        />
      )}

      {downloadState && (
        <Alert
          type="info"
          title={`正在下载 ${downloadState.version}：${formatBytes(downloadState.loaded)} / ${formatBytes(downloadState.total)}`}
          action={<Button onClick={() => downloadController.current?.abort()}>取消下载</Button>}
        />
      )}

      {detail && (
        <>
          <Card>
            <div className={styles.hero}>
              <PluginIcon
                name={detail.name}
                displayName={detail.display_name}
                scope={scope}
                source={detail.source}
                iconSha={detail.icon_sha256}
                size="lg"
              />
              <div className={styles.heroInfo}>
                <Space size={8} wrap align="center">
                  <Typography.Title level={4} className={styles.heroTitle}>
                    {detail.display_name}
                  </Typography.Title>
                  <Tag color={detail.source === 'shared' ? 'blue' : 'default'}>
                    {detail.source === 'shared' ? '平台共享' : '本组织私有'}
                  </Tag>
                  <Tag
                    color={
                      detail.publication === 'listed'
                        ? 'success'
                        : detail.publication === 'deprecated'
                          ? 'warning'
                          : 'default'
                    }
                  >
                    {publicationLabel(detail.publication)}
                  </Tag>
                  {detail.featured && <Tag color="gold">精选 · 权重 {detail.sort_order}</Tag>}
                  <Tag>{categoryLabel(detail.category)}</Tag>
                </Space>
                <Typography.Text type="secondary">{detail.description || '暂无说明'}</Typography.Text>
                <Space size={6} wrap>
                  <Typography.Text type="secondary">编码：{detail.name}</Typography.Text>
                  {detail.author && <Typography.Text type="secondary">· 维护者：{detail.author}</Typography.Text>}
                  {detail.homepage && (
                    <Typography.Link href={detail.homepage} target="_blank" rel="noreferrer">
                      · 文档/主页
                    </Typography.Link>
                  )}
                  {detail.tags.map((tag) => (
                    <Tag key={tag}>#{tag}</Tag>
                  ))}
                </Space>
              </div>
            </div>
            <Descriptions
              size="small"
              className={styles.metaDesc}
              column={{ xs: 1, sm: 2 }}
              items={[
                {
                  key: 'source_meta',
                  label: '源码基准名称 / 分类',
                  children: `${detail.source_metadata.display_name} / ${categoryLabel(detail.source_metadata.category)}`,
                },
                {
                  key: 'icon_origin',
                  label: '图标来源',
                  children: detail.subscription?.override_icon_sha256
                    ? '本组织覆写图标'
                    : detail.overrides.icon_sha256
                      ? '平台/后台覆写图标'
                      : detail.source_metadata.icon_sha256
                        ? '插件包源码自动提取'
                        : '未提供（使用默认首字母徽标）',
                },
                {
                  key: 'agents',
                  label: '引用的智能体',
                  span: 2,
                  children: detail.dependent_agents.length ? detail.dependent_agents.join('、') : '未发现智能体引用',
                },
              ]}
            />
          </Card>

          {isSystem && (
            <Card
              title="多组织分发策略"
              extra={<Tag>{distributionLabel(detail.distribution_mode, detail.authorized_organization_count)}</Tag>}
            >
              <Space orientation="vertical" className={styles.full} size="middle">
                <Radio.Group value={distMode} onChange={(e) => setDistMode(e.target.value as typeof distMode)}>
                  <Space orientation="vertical">
                    <Radio value="disabled">未对外共享（仅系统管理员可见与测试）</Radio>
                    <Radio value="all">
                      全组织默认开放（所有新建与既有组织自动可用；存在同名私有插件的组织保持私有不覆盖）
                    </Radio>
                    <Radio value="selected">仅指定组织可用（白名单授权）</Radio>
                  </Space>
                </Radio.Group>
                {distMode === 'selected' && (
                  <Select
                    mode="multiple"
                    className={styles.full}
                    placeholder="选择允许使用该共享插件的组织"
                    value={distOrgIds}
                    onChange={setDistOrgIds}
                    options={(detail.organizations ?? []).map((org) => ({
                      value: org.organization_id,
                      label: org.has_private_conflict
                        ? `${org.organization_name}（存在同名私有插件冲突）`
                        : org.organization_name,
                      disabled: org.has_private_conflict,
                    }))}
                  />
                )}
                <Button type="primary" loading={adminStore.busy} onClick={() => void saveDistribution()}>
                  保存分发策略
                </Button>
              </Space>
            </Card>
          )}

          {!isSystem && detail.source === 'shared' && (
            <Card title="本组织消费配置（平台共享插件）">
              <Space orientation="vertical" className={styles.full} size="middle">
                <Space align="center">
                  <Typography.Text>本组织启用状态：</Typography.Text>
                  <Switch
                    checked={subEnabled}
                    onChange={(value) => {
                      setSubEnabled(value);
                      setSubDirty(true);
                    }}
                    checkedChildren="已启用"
                    unCheckedChildren="已停用"
                  />
                </Space>
                <div className={styles.inlineRow}>
                  <Space orientation="vertical" size={4} className={styles.grow}>
                    <Typography.Text>版本策略</Typography.Text>
                    <Select
                      className={styles.full}
                      value={subPinned ?? '__latest__'}
                      onChange={(value) => {
                        setSubPinned(value === '__latest__' ? null : value);
                        setSubDirty(true);
                      }}
                      options={[
                        { value: '__latest__', label: '跟随平台最新正式版（推荐）' },
                        ...publishedVersions.map((v) => ({
                          value: v.version,
                          label: `锁定版本 ${v.version}（${platformLabel(v)}）`,
                        })),
                      ]}
                    />
                  </Space>
                  <Space orientation="vertical" size={4}>
                    <Typography.Text>本组织精选推荐</Typography.Text>
                    <Select
                      style={{ width: 180 }}
                      value={subFeatured}
                      onChange={(v) => {
                        setSubFeatured(v as typeof subFeatured);
                        setSubDirty(true);
                      }}
                      options={[
                        {
                          value: 'inherit',
                          label: `跟随平台（${detail.subscription?.platform_featured ? '是' : '否'}）`,
                        },
                        { value: 'true', label: '设为本组织精选' },
                        { value: 'false', label: '取消本组织精选' },
                      ]}
                    />
                  </Space>
                  <Space orientation="vertical" size={4}>
                    <Typography.Text>排序权重（留空跟随平台）</Typography.Text>
                    <InputNumber
                      min={-10000}
                      max={10000}
                      value={subSortOrder}
                      onChange={(value) => {
                        setSubSortOrder(typeof value === 'number' ? value : null);
                        setSubDirty(true);
                      }}
                      placeholder={`平台：${detail.subscription?.platform_sort_order ?? 0}`}
                    />
                  </Space>
                </div>
                <div className={styles.inlineRow}>
                  <Input
                    allowClear
                    value={subDisplayName}
                    onChange={(e) => {
                      setSubDisplayName(e.target.value);
                      setSubDirty(true);
                    }}
                    placeholder={`自定义显示名（留空跟随：${detail.overrides.display_name ?? detail.source_metadata.display_name}）`}
                  />
                  <Input
                    allowClear
                    value={subDescription}
                    onChange={(e) => {
                      setSubDescription(e.target.value);
                      setSubDirty(true);
                    }}
                    placeholder="自定义本组织简介（留空跟随平台/源码）"
                  />
                </div>
                <div className={styles.inlineRow}>
                  <Space orientation="vertical" size={4} style={{ width: 220 }}>
                    <Typography.Text>分类覆写（留空跟随平台/源码）</Typography.Text>
                    <Select
                      allowClear
                      className={styles.full}
                      value={subCategory}
                      onChange={(value) => {
                        setSubCategory(value);
                        setSubDirty(true);
                      }}
                      placeholder={`默认：${categoryLabel(detail.overrides.category ?? detail.source_metadata.category)}`}
                      options={[...PLUGIN_CATEGORY_OPTIONS]}
                    />
                  </Space>
                  <Space orientation="vertical" size={4} className={styles.grow}>
                    <Typography.Text>标签覆写（逗号分隔，最多 6 个，留空跟随平台/源码）</Typography.Text>
                    <Input
                      allowClear
                      value={subTagsText}
                      onChange={(e) => {
                        setSubTagsText(e.target.value);
                        setSubDirty(true);
                      }}
                      placeholder={`默认：${(detail.overrides.tags ?? detail.source_metadata.tags).join(', ') || '无'}`}
                    />
                  </Space>
                </div>
                <Space wrap>
                  <Button type="primary" loading={adminStore.busy} onClick={() => void saveSubscription()}>
                    保存组织配置
                  </Button>
                  <Button disabled={adminStore.busy} onClick={() => subIconInputRef.current?.click()}>
                    上传本组织覆写图标
                  </Button>
                  {detail.subscription?.override_icon_sha256 && (
                    <Button disabled={adminStore.busy} onClick={() => void clearSubscriptionIconOverride()}>
                      恢复平台/源码图标
                    </Button>
                  )}
                  <input
                    ref={subIconInputRef}
                    type="file"
                    accept=".png,.webp,.svg,image/png,image/webp,image/svg+xml"
                    hidden
                    onChange={(event) => {
                      void handleSubscriptionIconUpload(event.target.files?.[0]);
                      event.target.value = '';
                    }}
                  />
                </Space>
              </Space>
            </Card>
          )}

          <Card title={`版本时间线（共 ${versions.length} 个版本）`}>
            {versions.length === 0 ? (
              <Typography.Text type="secondary">暂无完整包</Typography.Text>
            ) : (
              <Collapse
                defaultActiveKey={[versions[0]!.version]}
                items={versions.map((version) => ({
                  key: version.version,
                  label: (
                    <Space wrap>
                      <Typography.Text strong>v{version.version}</Typography.Text>
                      <Tag color={versionStatusColor(version.status)}>{versionStatusLabel(version.status)}</Tag>
                      <Typography.Text type="secondary">{platformLabel(version)}</Typography.Text>
                      <Typography.Text type="secondary">· {formatBytes(version.size_bytes)}</Typography.Text>
                    </Space>
                  ),
                  children: (
                    <Space orientation="vertical" className={styles.full} size="middle">
                      {version.release_notes && (
                        <Alert
                          type="info"
                          title="版本更新说明"
                          description={<pre className={styles.notes}>{version.release_notes}</pre>}
                        />
                      )}
                      <Descriptions
                        size="small"
                        column={{ xs: 1, sm: 2 }}
                        items={[
                          { key: 'platforms', label: '支持平台', children: platformLabel(version) },
                          { key: 'host', label: '最低 Host 版本', children: version.min_host_version },
                          {
                            key: 'format',
                            label: '格式 / 大小',
                            children: `${version.archive_format === 'zip' ? 'ZIP' : 'TAR.GZ'} · ${formatBytes(version.size_bytes)}`,
                          },
                          {
                            key: 'updated',
                            label: '上传时间',
                            children: new Date(version.updated_at).toLocaleString(),
                          },
                          {
                            key: 'sha',
                            label: 'SHA-256',
                            span: 2,
                            children: <Typography.Text copyable>{version.sha256}</Typography.Text>,
                          },
                          {
                            key: 'ui',
                            label: 'UI 入口（工作台 / 卡片）',
                            span: 2,
                            children:
                              version.ui_entries.length > 0
                                ? version.ui_entries
                                    .map(
                                      (e) =>
                                        `${e.kind === 'app' ? '工作台' : '卡片'}·${e.title} (${e.id}${e.capabilities.length ? ` · ${e.capabilities.join('/')}` : ''})`,
                                    )
                                    .join('；')
                                : '无',
                          },
                          { key: 'skills', label: 'Skill', span: 2, children: version.skills.join('、') || '无' },
                          { key: 'mcp', label: 'MCP', span: 2, children: version.mcp.join('、') || '无' },
                          {
                            key: 'config',
                            label: '配置需求',
                            span: 2,
                            children:
                              version.configuration
                                .map(
                                  (item) =>
                                    `${item.label} (${item.name}${item.required ? '，必填' : ''}${item.secret ? '，秘密' : ''})`,
                                )
                                .join('；') || '无',
                          },
                          {
                            key: 'software',
                            label: '外部软件',
                            span: 2,
                            children:
                              version.external_software
                                .map((item) => `${item.display_name}：${item.instructions}`)
                                .join('；') || '无',
                          },
                        ]}
                      />
                      <Space wrap>
                        {canEditPackage && version.status === 'draft' && (
                          <Button
                            type="primary"
                            disabled={adminStore.busy}
                            onClick={() => void changeVersionStatus(version, 'published')}
                          >
                            发布为正式版
                          </Button>
                        )}
                        {canEditPackage && version.status === 'published' && (
                          <Button
                            danger
                            disabled={adminStore.busy}
                            onClick={() => void changeVersionStatus(version, 'yanked')}
                          >
                            撤回该版本
                          </Button>
                        )}
                        {canEditPackage && version.status === 'yanked' && (
                          <Button
                            disabled={adminStore.busy}
                            onClick={() => void changeVersionStatus(version, 'published')}
                          >
                            恢复发布
                          </Button>
                        )}
                        <Button
                          disabled={Boolean(downloadState) || (!canEditPackage && version.status === 'draft')}
                          onClick={() => void download(version)}
                        >
                          下载完整包
                        </Button>
                        {canEditPackage && version.status !== 'published' && (
                          <Button danger disabled={adminStore.busy} onClick={() => removeVersion(version)}>
                            删除版本
                          </Button>
                        )}
                      </Space>
                    </Space>
                  ),
                }))}
              />
            )}
          </Card>
        </>
      )}

      <Modal
        open={editOpen}
        title="轻运营元数据覆写（留空即跟随源码）"
        width={560}
        onCancel={closeEdit}
        footer={null}
        maskClosable={false}
      >
        <Form
          form={form}
          layout="vertical"
          disabled={adminStore.busy}
          onValuesChange={() => setDescriptionDirty(true)}
          onFinish={(values) => void saveOverrides(values)}
        >
          <Form.Item name="display_name" label={`显示名称覆写（源码：${detail?.source_metadata.display_name ?? '—'}）`}>
            <Input allowClear placeholder="留空表示自动跟随最新正式版源码" />
          </Form.Item>
          <Form.Item name="description" label="说明覆写（留空跟随源码）">
            <Input.TextArea rows={4} placeholder={detail?.source_metadata.description || '留空跟随源码说明'} />
          </Form.Item>
          <Form.Item name="category" label={`分类覆写（源码：${categoryLabel(detail?.source_metadata.category)}）`}>
            <Select allowClear placeholder="留空跟随源码分类" options={[...PLUGIN_CATEGORY_OPTIONS]} />
          </Form.Item>
          <Form.Item
            name="tags_text"
            label={`标签覆写（逗号分隔，最多 6 个；源码：${detail?.source_metadata.tags.join(', ') || '无'}）`}
          >
            <Input allowClear placeholder="留空跟随源码标签" />
          </Form.Item>
          <div className={styles.inlineRow}>
            <Form.Item name="featured" label="精选推荐" valuePropName="checked">
              <Switch checkedChildren="精选" unCheckedChildren="普通" />
            </Form.Item>
            <Form.Item name="sort_order" label="排序权重（越大越靠前）">
              <InputNumber min={-10000} max={10000} />
            </Form.Item>
          </div>
          <Space>
            <Button type="primary" htmlType="submit" loading={adminStore.busy} disabled={conflict}>
              保存修改
            </Button>
            <Button onClick={closeEdit}>取消</Button>
          </Space>
        </Form>
      </Modal>

      <PluginUploadDialog
        open={uploadOpen}
        scope={scope}
        onClose={() => setUploadOpen(false)}
        previousShaFor={(uploadedName, version) =>
          uploadedName === name ? detail?.versions.find((item) => item.version === version)?.sha256 : undefined
        }
        onUploaded={() => query.reload()}
        onInspect={() => query.reload()}
      />
    </section>
  );
});
