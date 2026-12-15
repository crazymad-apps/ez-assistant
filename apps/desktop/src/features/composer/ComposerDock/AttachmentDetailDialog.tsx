import { useCallback } from "react";
import type { SessionId } from "@ez-assistant/protocol";
import { ComposerAttachmentDetail } from "../../../components/ComposerAttachmentDetail";
import { useRootStore } from "../../../stores/RootStoreContext";
import type { ComposerAttachment } from "./useComposerAttachments";

export function AttachmentDetailDialog({ attachment, session_id, on_close }: Readonly<{
  attachment: ComposerAttachment;
  on_close: () => void;
  session_id: SessionId | null;
}>) {
  const { files } = useRootStore();
  const { attachment_id, selection_id } = attachment;
  const loadPreview = useCallback(() => attachment_id && session_id
    ? files.previewAttachment(session_id, attachment_id)
    : files.previewAttachmentSelection(selection_id), [files, session_id, attachment_id, selection_id]);

  return <ComposerAttachmentDetail
    name={attachment.original_name}
    size_bytes={attachment.size_bytes}
    media_type={attachment.media_type}
    source={attachment.origin === "clipboard" ? "剪贴板" : "文件选择器"}
    status={attachmentStatus(attachment)}
    load_preview={loadPreview}
    on_close={on_close}
  />;
}

function attachmentStatus(attachment: ComposerAttachment): string {
  if (attachment.state === "selected") return attachment.origin === "clipboard" ? "将随消息发送" : "待发送";
  if (attachment.state === "uploading") return "上传中";
  if (attachment.state === "uploaded") return "已上传";
  return attachment.error ?? "上传失败，可重试";
}
