import { useId, useMemo } from "react";
import wordmarkStandingRaw from "../../assets/moki/Moki-wordmark.svg?raw";
import wordmarkWaveRaw from "../../assets/moki/Moki-wordmark-wave.svg?raw";
import symbolIdleUrl from "../../assets/moki/Moki-symbol-IP.svg";
import characterWaveUrl from "../../assets/moki/Moki-02-hello-wave.svg";
import characterThinkingUrl from "../../assets/moki/Moki-04-thinking-cup.svg";
import styles from "./index.module.scss";

function adaptWordmarkSvg(raw: string, scope: string): string {
  // Preserve original Moki SVG paths & animations; adapt only the wordmark letter stroke/dot
  // to currentColor so Moki remains crisp across both light and dark themes, and scope internal
  // SVG IDs so multiple instances never clash.
  return raw
    .replaceAll("#303331", "currentColor")
    .replace(/id="(m0[12]-[^"]+)"/g, `id="${scope}-$1"`)
    .replace(/id="(moki-0[12]-[^"]+)"/g, `id="${scope}-$1"`)
    .replace(/url\(#(m0[12]-[^)]+)\)/g, `url(#${scope}-$1)`)
    .replace(/href="#(m0[12]-[^"]+)"/g, `href="#${scope}-$1"`)
    .replace(/id="wordmark-letters"/g, `id="${scope}-letters"`);
}

export function MokiWordmark({
  variant = "wave",
  height = 26,
  className,
}: Readonly<{
  variant?: "standing" | "wave";
  height?: number;
  className?: string;
}>) {
  const rawId = useId();
  const scope = `mw_${rawId.replace(/[^a-zA-Z0-9_-]/g, "")}_${variant}`;
  const html = useMemo(
    () => adaptWordmarkSvg(variant === "standing" ? wordmarkStandingRaw : wordmarkWaveRaw, scope),
    [variant, scope],
  );
  return (
    <span
      className={className ? `${styles.wordmark} ${className}` : styles.wordmark}
      data-moki-wordmark={variant}
      style={{ height: `${height}px` }}
      dangerouslySetInnerHTML={{ __html: html }}
    />
  );
}

const CHARACTER_SRCS = {
  idle: symbolIdleUrl,
  wave: characterWaveUrl,
  thinking: characterThinkingUrl,
} as const;

export function MokiCharacter({
  variant = "idle",
  size = 64,
  alt = "Moki",
  className,
}: Readonly<{
  variant?: keyof typeof CHARACTER_SRCS;
  size?: number;
  alt?: string;
  className?: string;
}>) {
  return (
    <img
      alt={alt}
      aria-hidden={alt === "" ? "true" : undefined}
      className={className ? `${styles.character} ${className}` : styles.character}
      data-moki-character={variant}
      draggable={false}
      height={size}
      src={CHARACTER_SRCS[variant]}
      width={size}
    />
  );
}
