import { useEffect, useState } from "react";
import { Button } from "../Button";
import styles from "./index.module.scss";

export function HtmlPreview(props: Readonly<{
  html: string;
  title: string;
  compact?: boolean;
  show_toolbar?: boolean;
  default_mode?: "preview" | "source";
}>) {
  const [mode, setMode] = useState<"preview" | "source">(props.default_mode ?? "preview");
  const [fullscreen, setFullscreen] = useState(false);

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

  const root_class = [
    styles.root,
    props.compact ? styles.compact : "",
    fullscreen ? styles.fullscreen : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={root_class} data-fullscreen={fullscreen ? "true" : "false"}>
      {(props.show_toolbar || fullscreen) && (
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
          <iframe
            className={styles.frame}
            referrerPolicy="no-referrer"
            sandbox="allow-scripts"
            srcDoc={props.html}
            title={props.title}
          />
        ) : (
          <pre className={styles.source}>{props.html}</pre>
        )}
      </div>
    </div>
  );
}
