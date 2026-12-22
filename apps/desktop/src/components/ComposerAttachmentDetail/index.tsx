import { useEffect, useState } from "react";
import { observer } from "mobx-react-lite";
import { MarkdownContent } from "../MarkdownContent";
import { useAppearance } from "../../stores/AppearanceContext";
import { RuntimeClientError } from "../../runtime-client/RuntimeClient";
import { Dialog } from "../Dialog";
import { ImageViewer } from "../ImageViewer";
import { Icon } from "../Icon";
import { Model3DViewer } from "../Model3DViewer";
import { PdfViewer } from "../PdfViewer";
import {
  NativeResourceFailure,
  type AttachmentPreview,
} from "../../native-bridge/nativeResource";
import styles from "./index.module.scss";

export function ComposerAttachmentDetail(props: Readonly<{
  name: string;
  size_bytes: number;
  media_type?: string | null;
  source?: string;
  status?: string;
  on_download?: () => void;
  load_preview: (signal: AbortSignal) => Promise<AttachmentPreview>;
  on_close: () => void;
}>) {

  const [preview, setPreview] = useState<AttachmentPreview | null>(null);
  const [preview_error, setPreviewError] = useState<string | null>(null);
  const [preview_fallback, setPreviewFallback] = useState<"unsupported" | "too_large" | null>(null);

  useEffect(() => {
    const controller = new AbortController();
    setPreview(null);
    setPreviewError(null);
    setPreviewFallback(null);
    void props.load_preview(controller.signal).then((value) => !controller.signal.aborted && setPreview(value)).catch((reason: unknown) => {
      if (controller.signal.aborted) return;
      const code = reason instanceof NativeResourceFailure || reason instanceof RuntimeClientError ? reason.code : null;
      if (code === "resource_not_previewable") {
        setPreviewFallback("unsupported");
      } else if (code === "resource_too_large") {
        setPreviewFallback("too_large");
      } else {
        setPreviewError(reason instanceof Error ? reason.message : "无法预览附件。");
      }
    });
    return () => controller.abort();
  }, [props.load_preview]);

  const media_type = preview?.media_type || props.media_type || "检测中";
  const word = /\.docx$/i.test(props.name) || media_type === "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
  const markdown = /\.(md|markdown)$/i.test(props.name) || media_type.startsWith("text/markdown");
  return (
    <Dialog
      aria_labelledby="composer-attachment-detail-title"
      backdrop_class_name={styles.backdrop}
      dialog_class_name={[
        styles.dialog,
        preview?.kind === "image" ? styles.image_dialog : props.on_download && styles.delivered_dialog,
      ].filter(Boolean).join(" ")}
      on_close={props.on_close}
    >
      <header>
        <div>
          <span><Icon name="paperclip" size={17} /></span>
          <section>
            <h2 id="composer-attachment-detail-title">{props.name}</h2>
            <small>{formatBytes(props.size_bytes)}</small>
          </section>
        </div>
        <button aria-label="关闭附件详情" onClick={props.on_close} type="button"><Icon name="x" size={18} /></button>
      </header>
      <main>
        {(props.source || props.status) && <dl>
          <div><dt>媒体类型</dt><dd>{media_type}</dd></div>
          {props.source && <div><dt>来源</dt><dd>{props.source}</dd></div>}
          {props.status && <div><dt>状态</dt><dd>{props.status}</dd></div>}
        </dl>}
        <section className={styles.preview}>
          {!preview && !preview_error && !preview_fallback && <p className={styles.state}>正在读取附件预览…</p>}
          {preview_error && <p className={styles.error}>{preview_error}</p>}
          {preview_fallback && <p className={styles.state}>{preview_fallback === "too_large" ? "文件较大，无法在应用内预览。" : "此文件暂不支持应用内预览。"}</p>}
          {preview?.kind === "text" && (markdown
            ? <MarkdownAttachment text={preview.text ?? ""} />
            : <pre className={word ? styles.word_text : undefined}>{preview.text}</pre>)}
          {preview?.kind === "image" && (
            <ImageViewer active alt={props.name} media_type={preview.media_type}
              data_url={preview.data_url} base64={preview.data_base64} />
          )}
          {preview?.kind === "pdf" && preview.data_base64 && (
            <PdfViewer base64={preview.data_base64} title={`${props.name} PDF 预览`} />
          )}
          {preview?.kind === "model3d" && preview.data_base64 && (
            <Model3DViewer base64={preview.data_base64} filename={props.name} media_type={preview.media_type} />
          )}
        </section>
      </main>
      <footer>{props.on_download && <button onClick={props.on_download} type="button">下载</button>}<button onClick={props.on_close} type="button">关闭</button></footer>
    </Dialog>
  );
}

const MarkdownAttachment = observer(function MarkdownAttachment({ text }: { text: string }) {
  return <div className={styles.document}><MarkdownContent theme={useAppearance().preset} text={text} /></div>;
});

export function formatBytes(value: number): string {
  if (value >= 1024 * 1024) return `${(value / (1024 * 1024)).toFixed(1)} MB`;
  if (value >= 1024) return `${(value / 1024).toFixed(1)} KB`;
  return `${value} B`;
}
