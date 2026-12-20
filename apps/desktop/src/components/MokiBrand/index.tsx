import { useId, useMemo } from "react";
import wordmarkEmptyRaw from "../../assets/moki/Moki-wordmark-empty-slot.svg?raw";
import wordmarkStandingRaw from "../../assets/moki/Moki-wordmark.svg?raw";
import wordmarkWaveRaw from "../../assets/moki/Moki-wordmark-wave.svg?raw";
import poseIdleUrl from "../../assets/moki/Moki-01-idle.svg";
import poseWaveUrl from "../../assets/moki/Moki-02-hello-wave.svg";
import poseListenUrl from "../../assets/moki/Moki-03-listen-tilt.svg";
import poseThinkingUrl from "../../assets/moki/Moki-04-thinking-cup.svg";
import posePresentUrl from "../../assets/moki/Moki-05-present-card.svg";
import poseCelebrateUrl from "../../assets/moki/Moki-06-celebrate-jump.svg";
import poseQuestionUrl from "../../assets/moki/Moki-07-question-shrug.svg";
import poseSleepUrl from "../../assets/moki/Moki-08-sleep-rest.svg";
import type { MokiCharacterVariant } from "./greetings";
import styles from "./index.module.scss";

export {
  MOKI_GREETING_POSES,
  MOKI_GREETING_SLOGANS,
  pickNextMokiGreeting,
  resetMokiGreetingDeck,
  type MokiCharacterVariant,
  type MokiGreeting,
} from "./greetings";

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
    .replace(/id="wordmark-letters"/g, `id="${scope}-letters"`)
    .replace(/id="moki-slot-resting-pad"/g, `id="${scope}-slot-pad"`);
}

export function MokiWordmark({
  variant = "wave",
  empty = false,
  height = 26,
  className,
}: Readonly<{
  variant?: "standing" | "wave";
  empty?: boolean;
  height?: number;
  className?: string;
}>) {
  const rawId = useId();
  const mode = empty ? "empty" : variant;
  const scope = `mw_${rawId.replace(/[^a-zA-Z0-9_-]/g, "")}_${mode}`;
  const html = useMemo(() => {
    const source = empty
      ? wordmarkEmptyRaw
      : variant === "standing"
        ? wordmarkStandingRaw
        : wordmarkWaveRaw;
    return adaptWordmarkSvg(source, scope);
  }, [empty, variant, scope]);
  return (
    <span
      className={className ? `${styles.wordmark} ${className}` : styles.wordmark}
      data-moki-wordmark={variant}
      data-moki-wordmark-empty={empty ? "true" : undefined}
      style={{ height: `${height}px` }}
      dangerouslySetInnerHTML={{ __html: html }}
    />
  );
}

const CHARACTER_SRCS: Readonly<Record<MokiCharacterVariant, string>> = {
  idle: poseIdleUrl,
  wave: poseWaveUrl,
  listen: poseListenUrl,
  thinking: poseThinkingUrl,
  present: posePresentUrl,
  celebrate: poseCelebrateUrl,
  question: poseQuestionUrl,
  sleep: poseSleepUrl,
};

export function MokiCharacter({
  variant = "idle",
  size = 64,
  alt = "Moki",
  className,
}: Readonly<{
  variant?: MokiCharacterVariant;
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
