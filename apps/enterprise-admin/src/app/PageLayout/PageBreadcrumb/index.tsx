import { Breadcrumb } from 'antd';
import { Link, useMatches, useParams } from 'react-router';
import type { RouteHeading } from '../../routes';
import styles from './index.module.scss';

export function PageBreadcrumb() {
  const heading = useMatches().at(-1)?.handle as RouteHeading | undefined;
  const { id } = useParams();
  const items = [{ title: <>企业中心</> }];
  if (heading?.menu === '/models' && heading.title !== '模型管理') {
    items.push({ title: <Link to="/models">模型管理</Link> });
    if (id && heading.title !== '服务商详情')
      items.push({ title: <Link to={`/models/providers/${id}`}>服务商详情</Link> });
  }
  if (heading?.menu === '/agents' && heading.title !== '智能体管理')
    items.push({ title: <Link to="/agents">智能体管理</Link> });
  if (heading?.menu === '/plugins' && heading.title !== '插件管理')
    items.push({ title: <Link to="/plugins">插件管理</Link> });
  if (heading?.menu === '/system-plugins' && heading.title !== '共享插件库')
    items.push({ title: <Link to="/system-plugins">共享插件库</Link> });
  if (heading?.menu === '/desktop-releases' && heading.title !== '安装包')
    items.push({ title: <Link to="/desktop-releases">安装包</Link> });
  items.push({ title: <>{heading?.title}</> });
  return <Breadcrumb className={styles.breadcrumb} items={items} />;
}
