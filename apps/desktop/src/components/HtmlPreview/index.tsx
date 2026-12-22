import { useEffect, useRef, useState } from "react";
import { observer } from "mobx-react-lite";
import { extractHtmlPreviewTitle } from "../../native-bridge/resourceObjectUrl";
import { useOptionalRootStore } from "../../stores/RootStoreContext";
import { Button } from "../Button";
import styles from "./index.module.scss";

export { extractHtmlPreviewTitle };

export function buildHtmlPreviewProxyUrl(address: string | null | undefined): string | null {
  if (!address) return null;
  try {
    const parsed = new URL(address);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
    return `${parsed.origin}/ui/html-preview-proxy`;
  } catch {
    return null;
  }
}

export const HtmlPreview = observer(function HtmlPreview(props: Readonly<{
  html: string;
  title: string;
  compact?: boolean;
  show_toolbar?: boolean;
  default_mode?: "preview" | "source";
  proxy_url?: string | null;
  on_open_in_sidebar?: () => void;
  on_escape?: () => void;
}>) {
  const root = useOptionalRootStore();
  const [mode, setMode] = useState<"preview" | "source">(props.default_mode ?? "preview");
  const [fullscreen, setFullscreen] = useState(false);
  const frame_ref = useRef<HTMLIFrameElement>(null);
  const proxy_ready_ref = useRef(false);
  const latest_html_ref = useRef(props.html);
  latest_html_ref.current = props.html;
  const on_escape_ref = useRef(props.on_escape);
  on_escape_ref.current = props.on_escape;

  const runtime_address =
    root?.local_runtime_client?.address
    ?? root?.runtime_client?.address
    ?? root?.reading_resources.client?.address
    ?? null;
  const effective_proxy_url = props.proxy_url !== undefined
    ? props.proxy_url
    : buildHtmlPreviewProxyUrl(runtime_address);

  useEffect(() => {
    if (!fullscreen) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        setFullscreen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [fullscreen]);

  useEffect(() => {
    proxy_ready_ref.current = false;
    if (mode !== "preview" || !effective_proxy_url) return;
    const onMessage = (event: MessageEvent) => {
      const frame_window = frame_ref.current?.contentWindow;
      if (!frame_window || event.source !== frame_window) return;
      const data = event.data as { type?: unknown } | null;
      if (!data || typeof data !== "object") return;
      if (data.type === "moki/html-preview-ready") {
        proxy_ready_ref.current = true;
        frame_window.postMessage(
          { type: "moki/html-preview-render", html: latest_html_ref.current },
          "*",
        );
      } else if (data.type === "moki/html-preview-escape") {
        setFullscreen(false);
        on_escape_ref.current?.();
      }
    };
    window.addEventListener("message", onMessage);
    return () => {
      window.removeEventListener("message", onMessage);
      proxy_ready_ref.current = false;
    };
  }, [mode, effective_proxy_url]);

  useEffect(() => {
    if (mode !== "preview" || !effective_proxy_url || !proxy_ready_ref.current) return;
    frame_ref.current?.contentWindow?.postMessage(
      { type: "moki/html-preview-render", html: props.html },
      "*",
    );
  }, [props.html, mode, effective_proxy_url]);

  const root_class = [
    styles.root,
    props.compact ? styles.compact : "",
    fullscreen ? styles.fullscreen : "",
  ]
    .filter(Boolean)
    .join(" ");

  const has_toolbar = Boolean(props.show_toolbar || props.on_open_in_sidebar || fullscreen);

  return (
    <div className={root_class} data-fullscreen={fullscreen ? "true" : "false"}>
      {has_toolbar && (
        <div className={styles.toolbar}>
          <span className={styles.title} title={props.title}>
            {props.title}
          </span>
          <div className={styles.actions}>
            {props.show_toolbar && (
              <>
                <Button
                  aria-pressed={mode === "preview"}
                  onClick={() => setMode("preview")}
                  size="small"
                  variant={mode === "preview" ? "outlined" : "text"}
                >
                  HTML 渲染
                </Button>
                <Button
                  aria-pressed={mode === "source"}
                  onClick={() => setMode("source")}
                  size="small"
                  variant={mode === "source" ? "outlined" : "text"}
                >
                  查看源码
                </Button>
              </>
            )}
            {props.on_open_in_sidebar && (
              <Button
                aria-label="在侧边栏打开"
                onClick={props.on_open_in_sidebar}
                size="small"
                variant="text"
              >
                在侧边栏打开
              </Button>
            )}
            <Button
              aria-label={fullscreen ? "退出全屏" : "全屏预览"}
              onClick={() => setFullscreen((value) => !value)}
              size="small"
              variant="text"
            >
              {fullscreen ? "退出全屏" : "全屏"}
            </Button>
          </div>
        </div>
      )}
      <div className={styles.stage}>
        {mode === "preview" ? (
          effective_proxy_url ? (
            <iframe
              allow="camera 'none'; microphone 'none'; geolocation 'none'; clipboard-write 'none'; payment 'none'; usb 'none'"
              className={styles.frame}
              data-sandbox-mode="proxy"
              key={effective_proxy_url}
              ref={frame_ref}
              referrerPolicy="no-referrer"
              sandbox="allow-scripts allow-same-origin"
              src={effective_proxy_url}
              title={props.title}
            />
          ) : (
            <iframe
              className={styles.frame}
              data-sandbox-mode="srcdoc"
              referrerPolicy="no-referrer"
              sandbox="allow-scripts"
              srcDoc={props.html}
              title={props.title}
            />
          )
        ) : (
          <pre className={styles.source}>{props.html}</pre>
        )}
      </div>
    </div>
  );
});
