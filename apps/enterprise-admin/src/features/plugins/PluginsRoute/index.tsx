import { useCallback, useMemo, useState } from 'react';
import { useNavigate } from 'react-router';
import {
  Alert,
  App,
  Button,
  Card,
  Input,
  Result,
  Segmented,
  Select,
  Space,
  Switch,
  Table,
  Tag,
  Tooltip,
  Typography,
} from 'antd';
import { observer } from 'mobx-react-lite';
import type { PluginRecord, PluginSubscriptionInput } from '../../../request/openapi';
import { pluginApi } from '../../../request/plugins';
import type { PluginAdminScope } from '../../../request/plugins';
import { useResourceQuery } from '../../../request/useResourceQuery';
import adminStore from '../../../stores/AdminStore';
import { PluginIcon } from '../PluginIcon';
import { PluginUploadDialog } from '../PluginUploadDialog';
import { PublishTokensDrawer } from '../PublishTokensDrawer';
import {
  categoryLabel,
  distributionLabel,
  formatBytes,
  latestVersion,
  platformLabel,
  PLUGIN_CATEGORY_OPTIONS,
  pluginDetailPath,
  publicationLabel,
  versionStatusLabel,
} from '../model';
import styles from './index.module.scss';

type Props = Readonly<{ scope?: PluginAdminScope }>;

export const PluginsRoute = observer(function PluginsRoute(props: Props) {
  const scope: PluginAdminScope = props.scope ?? 'organization';
  const isSystem = scope === 'system';
  const navigate = useNavigate();
  const { modal, message } = App.useApp();

  const [search, setSearch] = useState('');
  const [sourceFilter, setSourceFilter] = useState<'all' | 'shared' | 'organization'>('all');
  const [categoryFilter, setCategoryFilter] = useState<string>('all');
  const [stateFilter, setStateFilter] = useState<string>('all');
  const [uploadOpen, setUploadOpen] = useState(false);
  const [tokensOpen, setTokensOpen] = useState(false);
  const [actionError, setActionError] = useState('');

  const read = useCallback((token: string, signal: AbortSignal) => pluginApi.list(token, signal, scope), [scope]);
  const query = useResourceQuery(read);

  const rows = useMemo(() => {
    const keyword = search.trim().toLowerCase();
    return (query.value ?? []).filter((item) => {
      if (!isSystem && sourceFilter !== 'all' && item.source !== sourceFilter) return false;
      if (categoryFilter !== 'all' && (item.category ?? 'uncategorized') !== categoryFilter) return false;
      if (stateFilter === 'has_draft' && !item.versions.some((v) => v.status === 'draft')) return false;
      if (stateFilter === 'featured' && !item.featured) return false;
      if (['unpublished', 'listed', 'deprecated'].includes(stateFilter) && item.publication !== stateFilter)
        return false;
      if (!keyword) return true;
      const haystack = `${item.name} ${item.display_name} ${item.description} ${item.tags.join(' ')}`.toLowerCase();
      return haystack.includes(keyword);
    });
  }, [query.value, isSystem, sourceFilter, categoryFilter, stateFilter, search]);

  async function togglePublication(row: PluginRecord) {
    setActionError('');
    try {
      const current = await pluginApi.get(adminStore.token, row.name, undefined, scope, row.source);
      if (!current.etag) {
        setActionError('条件写标识缺失，请重新读取。');
        return;
      }
      const listed = current.detail.publication !== 'listed';
      const publishedVersions = current.detail.versions.filter((v) => v.status === 'published');
      modal.confirm({
        title: `${listed ? '上架' : '下架'}插件「${row.display_name}」？`,
        content: listed ? (
          publishedVersions.length > 0 ? (
            `上架后，成员可发现并下载已发布版本：${publishedVersions.map((v) => `${v.version}（${platformLabel(v)}）`).join('；')}`
          ) : (
            '该插件尚无已发布（published）版本，请先进入详情页发布草稿版本。'
          )
        ) : (
          <Space orientation="vertical">
            <span>下架后停止发现、下载和更新；已安装客户端仍可继续使用或卸载。</span>
            <span>
              受影响智能体：
              {current.detail.dependent_agents.length
                ? current.detail.dependent_agents.join('、')
                : '未发现中心智能体引用'}
            </span>
          </Space>
        ),
        okText: listed ? '上架' : '下架插件',
        okButtonProps: { danger: !listed, disabled: listed && publishedVersions.length === 0 },
        onOk: async () => {
          const problem = await adminStore.manage(
            (token) => pluginApi.publication(token, row.name, listed, current.etag!, scope),
            () => {
              void message.success(listed ? '插件已上架' : '插件已下架');
              query.reload();
            },
          );
          if (problem) {
            setActionError(problem);
            throw new Error(problem);
          }
        },
      });
    } catch {
      setActionError('插件详情与依赖读取失败，不能根据旧列表执行上下架。');
    }
  }

  async function toggleOrgSharedEnabled(row: PluginRecord, nextEnabled: boolean) {
    setActionError('');
    try {
      const current = await pluginApi.get(adminStore.token, row.name, undefined, 'organization', 'shared');
      if (!current.etag) {
        setActionError('条件写标识缺失，请重新读取。');
        return;
      }
      const sub = current.detail.subscription;
      const problem = await adminStore.manage(
        (token) =>
          pluginApi.updateSubscription(
            token,
            row.name,
            {
              enabled: nextEnabled,
              pinned_version: sub?.pinned_version ?? null,
              featured: sub?.featured ?? null,
              sort_order: sub?.sort_order ?? null,
              override_display_name: sub?.override_display_name ?? null,
              override_description: sub?.override_description ?? null,
              override_category: (sub?.override_category ?? null) as PluginSubscriptionInput['override_category'],
              override_tags: sub?.override_tags ?? null,
            },
            current.etag!,
          ),
        () => {
          void message.success(
            nextEnabled ? `已在本组织启用「${row.display_name}」` : `已在本组织停用「${row.display_name}」`,
          );
          query.reload();
        },
      );
      if (problem) setActionError(problem);
    } catch {
      setActionError('读取共享插件配置失败，请刷新后重试。');
    }
  }

  function triggerGc() {
    modal.confirm({
      title: '清理未引用的孤儿插件包与图标？',
      content: '仅清理数据库中已无任何插件引用、且超过 24 小时安全宽限期的物理文件，不影响在线与草稿版本。',
      okText: '执行清理',
      onOk: async () => {
        const problem = await adminStore.manage(
          (token) => pluginApi.gc(token),
          (res) => {
            void message.success(
              `清理完成：移除 ${res.removed_packages} 个孤儿包、${res.removed_icons} 个孤儿图标，释放 ${formatBytes(res.freed_bytes)}`,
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

  if (query.error && !query.value)
    return <Result status="error" title={query.error} extra={<Button onClick={query.reload}>重新读取</Button>} />;

  return (
    <section className={styles.page}>
      <Card
        title={isSystem ? '平台共享插件库' : '组织插件管理'}
        className={styles.card}
        extra={
          <Space>
            {isSystem && (
              <Button disabled={adminStore.busy} onClick={triggerGc}>
                存储清理
              </Button>
            )}
            <Button disabled={adminStore.busy} onClick={() => setTokensOpen(true)}>
              发布凭据
            </Button>
            <Button type="primary" disabled={adminStore.busy} onClick={() => setUploadOpen(true)}>
              {isSystem ? '上传共享插件包' : '上传私有插件包'}
            </Button>
          </Space>
        }
      >
        {(query.error || actionError) && (
          <Alert
            type="error"
            title={query.error || actionError}
            action={<Button onClick={query.reload}>重新读取</Button>}
          />
        )}
        <Space wrap className={styles.filters}>
          {!isSystem && (
            <Segmented
              value={sourceFilter}
              onChange={(value) => setSourceFilter(value as 'all' | 'shared' | 'organization')}
              options={[
                { label: '全部插件', value: 'all' },
                { label: '平台共享', value: 'shared' },
                { label: '本组织私有', value: 'organization' },
              ]}
            />
          )}
          <Input
            allowClear
            aria-label="搜索插件"
            placeholder="搜索名称、编码、标签或说明"
            value={search}
            onChange={(event) => setSearch(event.target.value)}
            className={styles.search}
          />
          <Select
            aria-label="分类筛选"
            value={categoryFilter}
            onChange={setCategoryFilter}
            className={styles.select}
            options={[
              { value: 'all', label: '全部分类' },
              ...PLUGIN_CATEGORY_OPTIONS,
              { value: 'uncategorized', label: '未分类' },
            ]}
          />
          <Select
            aria-label="状态筛选"
            value={stateFilter}
            onChange={setStateFilter}
            className={styles.select}
            options={[
              { value: 'all', label: '全部状态' },
              { value: 'listed', label: '在架' },
              { value: 'unpublished', label: '未上架' },
              { value: 'deprecated', label: '已下架' },
              { value: 'has_draft', label: '含待发布草稿' },
              { value: 'featured', label: '精选推荐' },
            ]}
          />
          {(search || categoryFilter !== 'all' || stateFilter !== 'all' || sourceFilter !== 'all') && (
            <Button
              onClick={() => {
                setSearch('');
                setCategoryFilter('all');
                setStateFilter('all');
                setSourceFilter('all');
              }}
            >
              重置
            </Button>
          )}
        </Space>
        <Table<PluginRecord>
          rowKey={(row) => `${row.source}:${row.name}`}
          loading={query.loading}
          dataSource={rows}
          pagination={false}
          locale={{ emptyText: query.value?.length ? '没有符合条件的插件' : '暂无插件' }}
          scroll={{ x: 1220 }}
          columns={[
            {
              title: '插件',
              width: 280,
              render: (_, row) => (
                <div className={styles.pluginCell}>
                  <PluginIcon
                    name={row.name}
                    displayName={row.display_name}
                    scope={scope}
                    source={row.source}
                    iconSha={row.icon_sha256}
                    size="md"
                  />
                  <div className={styles.pluginMeta}>
                    <Space size={4} wrap>
                      <Button
                        type="link"
                        size="small"
                        className={styles.nameLink}
                        onClick={() => navigate(pluginDetailPath(row.name, scope, row.source))}
                      >
                        {row.display_name}
                      </Button>
                      {row.featured && <Tag color="gold">精选</Tag>}
                      {!isSystem && (
                        <Tag color={row.source === 'shared' ? 'blue' : 'default'}>
                          {row.source === 'shared' ? '平台共享' : '本组织私有'}
                        </Tag>
                      )}
                      {row.conflict_with_shared && (
                        <Tooltip title="本组织存在同名私有插件；删除私有副本后即可自动跟随平台共享版本">
                          <Tag color="warning">同名冲突</Tag>
                        </Tooltip>
                      )}
                    </Space>
                    <Typography.Text type="secondary" className={styles.codeLine}>
                      {row.name}
                    </Typography.Text>
                  </div>
                </div>
              ),
            },
            {
              title: '分类与能力',
              width: 220,
              render: (_, row) => {
                const latest = latestVersion(row.versions);
                return (
                  <Space size={4} wrap>
                    <Tag>{categoryLabel(row.category)}</Tag>
                    {latest?.ui_summary && latest.ui_summary.app_count > 0 && <Tag color="purple">工作台</Tag>}
                    {latest?.ui_summary && latest.ui_summary.card_count > 0 && <Tag color="cyan">卡片</Tag>}
                    {latest && latest.mcp.length > 0 && <Tag color="geekblue">MCP×{latest.mcp.length}</Tag>}
                    {latest && latest.skills.length > 0 && <Tag>Skill×{latest.skills.length}</Tag>}
                  </Space>
                );
              },
            },
            {
              title: '说明',
              dataIndex: 'description',
              ellipsis: { showTitle: true },
              render: (value: string) => value || '—',
            },
            {
              title: '版本与平台',
              width: 220,
              render: (_, row) => {
                const latest = latestVersion(row.versions);
                const draftCount = row.versions.filter((v) => v.status === 'draft').length;
                if (!latest) return <Typography.Text type="secondary">暂无完整包</Typography.Text>;
                const platforms = latest.platforms.map(
                  (p) => `${p.os === 'macos' ? 'macOS' : p.os === 'windows' ? 'Win' : 'Linux'}/${p.arch}`,
                );
                return (
                  <Space orientation="vertical" size={2}>
                    <Space size={4}>
                      <Typography.Text strong>{latest.version}</Typography.Text>
                      <Tag>{versionStatusLabel(latest.status)}</Tag>
                      {draftCount > 0 && latest.status !== 'draft' && <Tag color="processing">草稿×{draftCount}</Tag>}
                    </Space>
                    <Typography.Text type="secondary" className={styles.smallText}>
                      {platforms.join(' · ')}
                    </Typography.Text>
                  </Space>
                );
              },
            },
            ...(isSystem
              ? [
                  {
                    title: '分发策略',
                    width: 170,
                    render: (_: unknown, row: PluginRecord) => {
                      const hasPublished = row.versions.some((v) => v.status === 'published');
                      return (
                        <Space orientation="vertical" size={2}>
                          <Tag
                            color={
                              row.distribution_mode === 'all'
                                ? 'success'
                                : row.distribution_mode === 'selected'
                                  ? 'blue'
                                  : 'default'
                            }
                          >
                            {distributionLabel(row.distribution_mode, row.authorized_organization_count)}
                          </Tag>
                          {row.publication === 'listed' && !hasPublished && <Tag color="warning">无可用正式版</Tag>}
                        </Space>
                      );
                    },
                  },
                ]
              : [
                  {
                    title: '组织状态',
                    width: 160,
                    render: (_: unknown, row: PluginRecord) =>
                      row.source === 'shared' ? (
                        <Space orientation="vertical" size={2}>
                          <Switch
                            size="small"
                            checked={row.org_enabled !== false}
                            disabled={adminStore.busy || Boolean(row.conflict_with_shared)}
                            onChange={(checked) => void toggleOrgSharedEnabled(row, checked)}
                            checkedChildren="已启用"
                            unCheckedChildren="已停用"
                          />
                          {row.pinned_version && (
                            <Tag color={row.pinned_version_unavailable ? 'error' : 'blue'}>
                              锁版 {row.pinned_version}
                              {row.pinned_version_unavailable ? '（不可用）' : ''}
                            </Tag>
                          )}
                        </Space>
                      ) : (
                        <Space orientation="vertical" size={2}>
                          <Tag
                            color={
                              row.publication === 'listed'
                                ? row.versions.some((v) => v.status === 'published')
                                  ? 'success'
                                  : 'warning'
                                : row.publication === 'deprecated'
                                  ? 'warning'
                                  : 'default'
                            }
                          >
                            {row.publication === 'listed' && !row.versions.some((v) => v.status === 'published')
                              ? '在架（无正式版）'
                              : publicationLabel(row.publication)}
                          </Tag>
                        </Space>
                      ),
                  },
                ]),
            {
              title: '操作',
              width: 150,
              fixed: 'right',
              align: 'center',
              render: (_, row) => (
                <Space size={0}>
                  <Button
                    type="link"
                    size="small"
                    onClick={() => navigate(pluginDetailPath(row.name, scope, row.source))}
                  >
                    详情
                  </Button>
                  {(isSystem || row.source === 'organization') && (
                    <Button
                      type="link"
                      size="small"
                      danger={row.publication === 'listed'}
                      disabled={adminStore.busy}
                      onClick={() => void togglePublication(row)}
                    >
                      {row.publication === 'listed' ? '下架' : '上架'}
                    </Button>
                  )}
                </Space>
              ),
            },
          ]}
        />
      </Card>
      <PluginUploadDialog
        open={uploadOpen}
        scope={scope}
        onClose={() => setUploadOpen(false)}
        previousShaFor={(name, version) =>
          query.value
            ?.find((item) => item.name === name && (isSystem || item.source === 'organization'))
            ?.versions.find((item) => item.version === version)?.sha256
        }
        onUploaded={() => query.reload()}
        onInspect={(name) => {
          if (name) navigate(pluginDetailPath(name, scope, isSystem ? 'shared' : 'organization'));
          else query.reload();
        }}
      />
      <PublishTokensDrawer open={tokensOpen} scope={scope} onClose={() => setTokensOpen(false)} />
    </section>
  );
});
