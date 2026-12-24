import { useCallback, useState } from 'react';
import { Alert, App, Button, Checkbox, Form, Input, InputNumber, Modal, Space, Table, Tag, Typography } from 'antd';
import type { PluginPublishTokenCreated, PluginPublishTokenRecord } from '../../../request/openapi';
import { pluginApi } from '../../../request/plugins';
import type { PluginAdminScope } from '../../../request/plugins';
import { useResourceQuery } from '../../../request/useResourceQuery';
import adminStore from '../../../stores/AdminStore';
import styles from './index.module.scss';

type Props = Readonly<{
  open: boolean;
  scope: PluginAdminScope;
  onClose: () => void;
}>;

type CreateForm = {
  name: string;
  allowed_plugins_text?: string;
  allow_publish?: boolean;
  expires_in_days?: number;
};

/** 系统与组织共用的受限插件发布凭据弹窗；明文 Token 仅创建时展示一次。 */
export function PublishTokensDrawer(props: Props) {
  const { open, scope, onClose } = props;
  const { message, modal } = App.useApp();
  const [form] = Form.useForm<CreateForm>();
  const [created, setCreated] = useState<PluginPublishTokenCreated>();
  const [error, setError] = useState('');

  const read = useCallback(
    (token: string, signal: AbortSignal) =>
      open ? pluginApi.listPublishTokens(token, signal, scope) : Promise.resolve([]),
    [open, scope],
  );
  const query = useResourceQuery(read);

  async function handleCreate(values: CreateForm) {
    setError('');
    const allowed_plugins = (values.allowed_plugins_text ?? '')
      .split(/[\s,，]+/)
      .map((item) => item.trim())
      .filter(Boolean);
    const problem = await adminStore.manage(
      (token) =>
        pluginApi.createPublishToken(
          token,
          {
            name: values.name.trim(),
            allowed_plugins,
            allow_publish: Boolean(values.allow_publish),
            ...(values.expires_in_days ? { expires_in_days: values.expires_in_days } : {}),
          },
          scope,
        ),
      (result) => {
        setCreated(result);
        form.resetFields();
        query.reload();
        void message.success('发布凭据已创建');
      },
    );
    if (problem) setError(problem);
  }

  function handleRevoke(row: PluginPublishTokenRecord) {
    modal.confirm({
      title: `吊销发布凭据「${row.name}」？`,
      content: '吊销后使用该凭据的 CI/CLI 脚本将立即失效，不可恢复。',
      okText: '吊销',
      okButtonProps: { danger: true },
      onOk: async () => {
        const problem = await adminStore.manage(
          (token) => pluginApi.revokePublishToken(token, row.id, scope),
          () => {
            query.reload();
            void message.success('凭据已吊销');
          },
        );
        if (problem) {
          setError(problem);
          throw new Error(problem);
        }
      },
    });
  }

  function handleClose() {
    setCreated(undefined);
    setError('');
    onClose();
  }

  return (
    <Modal
      open={open}
      title={scope === 'system' ? '系统共享插件库 · 发布凭据' : '本组织私有插件 · 发布凭据'}
      width={780}
      onCancel={handleClose}
      footer={<Button onClick={handleClose}>关闭</Button>}
    >
      <Space orientation="vertical" className={styles.full} size="middle">
        <Typography.Text type="secondary">
          发布凭据仅允许上传插件包、查询版本与（可选）发布草稿，无法访问用户、模型或审计数据，所有调用均记入管理审计。
        </Typography.Text>
        {(query.error || error) && <Alert type="error" title={query.error || error} />}
        {created && (
          <Alert
            type="success"
            title="请立即保存新生成的发布凭据（关闭后不再显示明文）"
            description={
              <Space orientation="vertical" size={4}>
                <Typography.Text copyable code>
                  {created.token}
                </Typography.Text>
                <Typography.Text type="secondary" code>
                  {`MOKI_PLUGIN_TOKEN=${created.token} node scripts/moki-plugin.mjs publish ./plugin.zip --center <中心地址> --scope ${scope}`}
                </Typography.Text>
              </Space>
            }
          />
        )}
        <Form form={form} layout="vertical" disabled={adminStore.busy} onFinish={(values) => void handleCreate(values)}>
          <div className={styles.formRow}>
            <Form.Item
              name="name"
              label="凭据名称"
              rules={[{ required: true, whitespace: true }]}
              className={styles.grow}
            >
              <Input placeholder="例如：github-actions-release" />
            </Form.Item>
            <Form.Item name="expires_in_days" label="有效期（天，留空不过期）">
              <InputNumber min={1} max={365} placeholder="90" />
            </Form.Item>
          </div>
          <Form.Item name="allowed_plugins_text" label="允许发布的插件白名单（逗号分隔，支持 brand-* 前缀，留空不限）">
            <Input placeholder="留空表示当前作用域全部插件，或填 brand-insights, voc-*" />
          </Form.Item>
          <Space align="center" wrap>
            <Form.Item name="allow_publish" valuePropName="checked" noStyle>
              <Checkbox>允许直接发布草稿（否则仅允许上传为草稿）</Checkbox>
            </Form.Item>
            <Button type="primary" htmlType="submit" loading={adminStore.busy}>
              生成新凭据
            </Button>
          </Space>
        </Form>
        <Table<PluginPublishTokenRecord>
          rowKey="id"
          size="small"
          loading={query.loading}
          dataSource={query.value ?? []}
          pagination={false}
          columns={[
            { title: '名称', dataIndex: 'name', width: 150 },
            {
              title: '前缀',
              dataIndex: 'token_prefix',
              width: 120,
              render: (value: string) => <Typography.Text code>{value}…</Typography.Text>,
            },
            {
              title: '权限',
              width: 140,
              render: (_, row) => (
                <Space size={4} wrap>
                  <Tag>{row.allow_publish ? '上传+发布' : '仅草稿'}</Tag>
                  {row.allowed_plugins.length > 0 && <Tag color="blue">{row.allowed_plugins.length} 项白名单</Tag>}
                </Space>
              ),
            },
            {
              title: '状态',
              width: 90,
              render: (_, row) => {
                if (row.revoked_at) return <Tag color="default">已吊销</Tag>;
                if (row.expires_at && new Date(row.expires_at).getTime() <= Date.now())
                  return <Tag color="warning">已过期</Tag>;
                return <Tag color="success">有效</Tag>;
              },
            },
            {
              title: '最近使用',
              width: 150,
              render: (_, row) => (row.last_used_at ? new Date(row.last_used_at).toLocaleString() : '未使用'),
            },
            {
              title: '操作',
              width: 80,
              fixed: 'right',
              align: 'center',
              render: (_, row) => (
                <Button
                  type="link"
                  size="small"
                  danger
                  disabled={Boolean(row.revoked_at) || adminStore.busy}
                  onClick={() => handleRevoke(row)}
                >
                  吊销
                </Button>
              ),
            },
          ]}
        />
      </Space>
    </Modal>
  );
}
