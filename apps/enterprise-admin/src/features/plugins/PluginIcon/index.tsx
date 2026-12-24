import { useEffect, useState } from 'react';
import { observer } from 'mobx-react-lite';
import { pluginApi } from '../../../request/plugins';
import type { PluginAdminScope } from '../../../request/plugins';
import adminStore from '../../../stores/AdminStore';
import styles from './index.module.scss';

type Props = Readonly<{
  name: string;
  displayName: string;
  scope: PluginAdminScope;
  source?: 'shared' | 'organization';
  iconSha?: string;
  size?: 'sm' | 'md' | 'lg';
}>;

const TONES = ['#2563eb', '#0d9488', '#7c3aed', '#d97706', '#db2777', '#059669', '#4f46e5', '#0284c7'];
const MAX_CACHE = 128;
let cachedSessionToken = '';
const iconUrlCache = new Map<string, string>();
const iconInflight = new Map<string, Promise<string | undefined>>();

function syncSessionCache(token: string) {
  if (token === cachedSessionToken) return;
  for (const url of iconUrlCache.values()) URL.revokeObjectURL(url);
  iconUrlCache.clear();
  iconInflight.clear();
  cachedSessionToken = token;
}

function toneFor(name: string): string {
  const hash = Array.from(name).reduce((sum, ch) => sum + (ch.codePointAt(0) ?? 0), 0);
  return TONES[hash % TONES.length]!;
}

function loadCachedIcon(
  token: string,
  name: string,
  scope: PluginAdminScope,
  iconSha: string,
  source?: 'shared' | 'organization',
): Promise<string | undefined> {
  syncSessionCache(token);
  const key = `${scope}:${source ?? ''}:${name}:${iconSha}`;
  const cached = iconUrlCache.get(key);
  if (cached) return Promise.resolve(cached);
  const existing = iconInflight.get(key);
  if (existing) return existing;
  const pending = pluginApi
    .fetchIconBlob(token, name, scope, iconSha, source)
    .then((blob) => {
      if (!blob || blob.size === 0 || cachedSessionToken !== token) return undefined;
      const objectUrl = URL.createObjectURL(blob);
      if (iconUrlCache.size >= MAX_CACHE) {
        const oldestKey = iconUrlCache.keys().next().value;
        if (oldestKey) {
          const oldestUrl = iconUrlCache.get(oldestKey);
          if (oldestUrl) URL.revokeObjectURL(oldestUrl);
          iconUrlCache.delete(oldestKey);
        }
      }
      iconUrlCache.set(key, objectUrl);
      return objectUrl;
    })
    .catch(() => undefined)
    .finally(() => {
      iconInflight.delete(key);
    });
  iconInflight.set(key, pending);
  return pending;
}

/** 仅使用认证 Blob URL 渲染 <img>，绝不内联插入 SVG DOM；按当前登录会话与 SHA 隔离缓存避免闪烁与跨账号串用。 */
export const PluginIcon = observer(function PluginIcon(props: Props) {
  const { name, displayName, scope, source, iconSha, size = 'md' } = props;
  const token = adminStore.token;
  syncSessionCache(token);
  const cacheKey = token && iconSha ? `${scope}:${source ?? ''}:${name}:${iconSha}` : undefined;
  const [url, setUrl] = useState<string | undefined>(() => (cacheKey ? iconUrlCache.get(cacheKey) : undefined));

  useEffect(() => {
    if (!iconSha || !token) {
      setUrl(undefined);
      return;
    }
    const cached = cacheKey ? iconUrlCache.get(cacheKey) : undefined;
    if (cached) {
      setUrl(cached);
      return;
    }
    let active = true;
    void loadCachedIcon(token, name, scope, iconSha, source).then((loaded) => {
      if (active) setUrl(loaded);
    });
    return () => {
      active = false;
    };
  }, [token, cacheKey, name, scope, source, iconSha]);

  const initial = Array.from(displayName.trim() || name)[0]?.toUpperCase() ?? 'P';

  if (url) {
    return (
      <span className={styles.frame} data-size={size}>
        <img className={styles.image} src={url} alt={displayName} />
      </span>
    );
  }

  return (
    <span className={styles.fallback} data-size={size} style={{ backgroundColor: toneFor(name) }} aria-hidden="true">
      {initial}
    </span>
  );
});
