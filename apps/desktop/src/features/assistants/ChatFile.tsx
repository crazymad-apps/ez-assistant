import { useCallback, useEffect, useState, type ReactNode } from 'react';
import { observer } from 'mobx-react-lite';
import type { AssistantChatFile } from '@ez-assistant/protocol';
import { Button } from '../../components/Button';
import { ComposerAttachmentDetail, formatBytes } from '../../components/ComposerAttachmentDetail';
import { Icon } from '../../components/Icon';
import { InlineIconButton } from '../../components/InlineIconButton';
import { PresenceBoundary } from '../../components/Presence';
import { previewBlob } from '../../runtime-client/ClientResources';
import type { AttachmentPreview } from '../../native-bridge/nativeResource';
import { useRootStore } from '../../stores/RootStoreContext';
import styles from './assistant.module.scss';

export function isChatImage(file: AssistantChatFile) {
  return ['image/png', 'image/jpeg', 'image/webp', 'image/gif'].includes(file.media_type ?? '')
    || /\.(png|jpe?g|webp|gif)$/i.test(file.original_name);
}

/**
 * 读取聊天文件的预览图；返回对象 URL，卸载或换文件时释放。`files_path` 是文件所属聊天的
 * 资源前缀（私聊为 `chatFilesPath`，内置群为 `groupFilesPath`）。
 */
export function useChatThumbnail(files_path: string, file: AssistantChatFile, enabled: boolean, onFailed?: (cause: unknown) => void) {
  const client = useRootStore().assistants.client;
  const path = files_path + '/' + encodeURIComponent(file.file_id);
  const [thumbnail, setThumbnail] = useState('');
  useEffect(() => {
    setThumbnail('');
    if (!client || !enabled) return;
    const controller = new AbortController();
    let url: string | undefined;
    void client.resource(path + '/preview', { signal: controller.signal }, async (response) => {
      const blob = await response.blob();
      if (controller.signal.aborted) return;
      if (!blob.type.startsWith('image/')) throw new Error('invalid image preview');
      url = URL.createObjectURL(blob);
      setThumbnail(url);
    }).catch(cause => { if (!controller.signal.aborted) onFailed?.(cause); });
    return () => {
      controller.abort();
      if (url) URL.revokeObjectURL(url);
    };
  }, [client, path, enabled, onFailed]);
  return [thumbnail, setThumbnail] as const;
}

export const ChatFile = observer(function ChatFile({ files_path, file, pending, inline }: {
  files_path: string; file: AssistantChatFile; pending?: boolean; inline?: boolean;
}) {
  const root = useRootStore();
  const client = pending ? null : root.assistants.client;
  const path = files_path + '/' + encodeURIComponent(file.file_id);
  const image = isChatImage(file);
  const [open, setOpen] = useState(false);
  const [preview_failed, setPreviewFailed] = useState(false);
  const [error, setError] = useState('');
  const previewFailed = useCallback((cause: unknown) => {
    setPreviewFailed(true);
    if (inline) console.warn('assistant_chat_image_preview_failed', { files_path, file_id: file.file_id, cause });
  }, [files_path, file.file_id, inline]);
  useEffect(() => setPreviewFailed(false), [path]);
  const [thumbnail, setThumbnail] = useChatThumbnail(files_path, file, !pending && (inline || image), previewFailed);
  const loadPreview = useCallback(async (signal: AbortSignal): Promise<AttachmentPreview> => {
    if (!client) throw new Error('Runtime 尚未连接。');
    if (thumbnail) return { kind: 'image', data_url: thumbnail, media_type: file.media_type || 'image/*',
      size_bytes: file.size_bytes, data_base64: null, text: null };
    return client.resource(path + '/preview', { signal }, async (response) => previewBlob(await response.blob()));
  }, [client, path, thumbnail, file.media_type, file.size_bytes]);
  function download() {
    setError('');
    void root.local_files.download(path + '/download', file.original_name)
      .catch(() => setError('下载失败，请重试。'));
  }
  return (
    <div className={inline ? styles.inline_image : styles.file} role="group"
      aria-label={(inline ? '图片 ' : '附件 ') + file.original_name}>
      {inline && !preview_failed ? (
        <button type="button" className={styles.image_open} disabled={!client}
          aria-label={'查看大图 ' + file.original_name} onClick={() => setOpen(true)}>
          {thumbnail
            ? <img alt={file.original_name} src={thumbnail} onError={() => previewFailed('图片解码失败')} />
            : <span>{file.original_name}</span>}
        </button>
      ) : (
        <>
          {inline && <small role="status">图片预览失败</small>}
          <button type="button" className={styles.file_open} title={file.original_name}
            aria-label={'预览 ' + file.original_name} disabled={!client} onClick={() => setOpen(true)}>
            <span className={styles.file_icon}>
              {thumbnail ? <img alt="" src={thumbnail} onError={() => setThumbnail('')} />
                : <Icon name={image ? 'image' : 'file'} size={20} />}
            </span>
            <span className={styles.file_name}>{file.original_name}</span>
            <small>{formatBytes(file.size_bytes)}</small>
          </button>
          <Button size="small" variant="text" disabled={!client} onClick={download}>下载</Button>
        </>
      )}
      {error && <small role="status" className={styles.file_error}>{error}</small>}
      <PresenceBoundary present={open}>
        {open && <ComposerAttachmentDetail name={file.original_name} size_bytes={file.size_bytes} media_type={file.media_type}
          load_preview={loadPreview} on_close={() => setOpen(false)} on_download={download} />}
      </PresenceBoundary>
    </div>
  );
});

type FileTone = 'doc' | 'sheet' | 'pdf' | 'slide' | 'archive' | 'plain';

function fileTone(extension: string): FileTone {
  if (/^(docx?|rtf|pages)$/.test(extension)) return 'doc';
  if (/^(xlsx?|csv|tsv|numbers)$/.test(extension)) return 'sheet';
  if (extension === 'pdf') return 'pdf';
  if (/^(pptx?|key)$/.test(extension)) return 'slide';
  if (/^(zip|rar|7z|tar|gz|tgz)$/.test(extension)) return 'archive';
  return 'plain';
}

/** 拆出扩展名，长文件名只截断主体部分，保留扩展名可见。 */
function splitName(name: string) {
  const dot = name.lastIndexOf('.');
  if (dot <= 0 || name.length - dot > 8) return { base: name, extension: '' };
  return { base: name.slice(0, dot), extension: name.slice(dot + 1) };
}

/**
 * 文件列表中的一行：类型色块、文件名（截断时保留扩展名）、大小与附加说明；
 * 整行打开预览，下载及调用方提供的操作在悬停或聚焦时出现。
 */
export const ChatFileRow = observer(function ChatFileRow({ files_path, file, meta, actions }: {
  files_path: string; file: AssistantChatFile; meta?: string; actions?: ReactNode;
}) {
  const root = useRootStore();
  const client = root.assistants.client;
  const path = files_path + '/' + encodeURIComponent(file.file_id);
  const [open, setOpen] = useState(false);
  const [error, setError] = useState('');
  const { base, extension } = splitName(file.original_name);
  const loadPreview = useCallback(async (signal: AbortSignal): Promise<AttachmentPreview> => {
    if (!client) throw new Error('Runtime 尚未连接。');
    return client.resource(path + '/preview', { signal }, async (response) => previewBlob(await response.blob()));
  }, [client, path]);
  function download() {
    setError('');
    void root.local_files.download(path + '/download', file.original_name)
      .catch(() => setError('下载失败，请重试。'));
  }
  return (
    <div className={styles.file_row} role="group" aria-label={'附件 ' + file.original_name}>
      <button type="button" className={styles.file_row_open} title={file.original_name}
        aria-label={'预览 ' + file.original_name} disabled={!client} onClick={() => setOpen(true)}>
        <span className={styles.file_badge} data-tone={fileTone(extension.toLowerCase())} aria-hidden="true">
          {extension ? extension.slice(0, 4).toUpperCase() : <Icon name="file" size={16} />}
        </span>
        <span className={styles.file_row_name}>
          <span>{base}</span>
          {extension && <span>.{extension}</span>}
        </span>
        <small>{[formatBytes(file.size_bytes), meta].filter(Boolean).join(' · ')}</small>
      </button>
      <span className={styles.file_row_actions}>
        <InlineIconButton icon="download" size={15} label={'下载 ' + file.original_name}
          disabled={!client} onClick={download} />
        {actions}
      </span>
      {error && <small role="status" className={styles.file_error}>{error}</small>}
      <PresenceBoundary present={open}>
        {open && <ComposerAttachmentDetail name={file.original_name} size_bytes={file.size_bytes} media_type={file.media_type}
          load_preview={loadPreview} on_close={() => setOpen(false)} on_download={download} />}
      </PresenceBoundary>
    </div>
  );
});
