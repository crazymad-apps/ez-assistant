import { useCallback, useState } from 'react';
import { ComposerAttachmentDetail } from '../../components/ComposerAttachmentDetail';
import { ComposerAttachmentCard } from '../../components/MessageComposer';
import { PresenceBoundary } from '../../components/Presence';
import { previewBlob } from '../../runtime-client/ClientResources';
import type { DraftFile } from './AssistantStore';

export function AssistantDraftAttachment({ draft, online, on_retry, on_remove }: Readonly<{
  draft: DraftFile;
  online: boolean;
  on_retry: () => void;
  on_remove: () => void;
}>) {
  const [open, setOpen] = useState(false);
  const { file, result, error, progress } = draft;
  const loadPreview = useCallback(() => previewBlob(file), [file]);
  const state = result ? 'uploaded' : error ? 'failed' : 'uploading';
  const status = result ? '已上传' : error ? '上传失败' : progress == null ? '上传中' : `上传中 ${progress}%`;
  return (
    <>
      <ComposerAttachmentCard name={file.name} state={state} status={draft.kind === 'image' ? '图片 · ' + status : status} error={error}
        on_open={() => setOpen(true)} on_remove={on_remove}
        on_retry={error ? on_retry : undefined} retry_disabled={!online} />
      <PresenceBoundary present={open}>
        {open && <ComposerAttachmentDetail name={file.name} size_bytes={file.size}
          media_type={result?.media_type || file.type || null} status={error || status}
          load_preview={loadPreview} on_close={() => setOpen(false)} />}
      </PresenceBoundary>
    </>
  );
}
