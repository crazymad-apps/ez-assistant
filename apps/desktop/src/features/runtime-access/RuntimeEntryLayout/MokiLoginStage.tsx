import gsap from "gsap";
import { useCallback, useEffect, useRef, useState } from "react";
import { Icon, type IconName } from "../../../components/Icon";
import type { MokiCharacterVariant } from "../../../components/MokiBrand";
import {
  MOKI_IDLE_INITIAL_DELAY_MS,
  MOKI_IDLE_RANDOM_DELAY_MS,
  pickNextMokiDaydream,
  pickNextMokiPokeReaction,
  randomIdleDelayMs,
  type MokiDaydreamEntry,
} from "../../../components/MokiBrand/thoughts";
import { GsapSkeletalMokiDriver } from "../../../components/MokiWander/GsapSkeletalMokiDriver";
import { MokiSkeletalRig } from "../../../components/MokiWander/MokiSkeletalRig";
import type { MokiActorDriver, MokiRigRefs } from "../../../components/MokiWander/types";
import styles from "./index.module.scss";

export type LoginFormMood =
  | "idle"
  | "typing"
  | "password-hidden"
  | "password-peek"
  | "submit-hover";

interface CapabilityPillar {
  readonly id: "local" | "sync" | "plugins";
  readonly icon: IconName;
  readonly title: string;
  readonly summary: string;
  readonly whisper: string;
  readonly reaction: "wave" | "peek" | "excited";
}

const CAPABILITY_PILLARS: readonly CapabilityPillar[] = [
  {
    id: "local",
    icon: "shield",
    title: "本地隐私执行",
    summary: "数据与沙箱留在手边",
    whisper: "你的小秘密和文件都锁在本地，我嘴超严的！",
    reaction: "wave",
  },
  {
    id: "sync",
    icon: "globe",
    title: "跨端默契协同",
    summary: "桌面与 Web 无缝接力",
    whisper: "换台设备我也会瞬移跟上，不用重新交代～",
    reaction: "peek",
  },
  {
    id: "plugins",
    icon: "plugin",
    title: "插件能力生态",
    summary: "随手挂载工具与技能",
    whisper: "工具箱我都擦亮排好了，随时听你点将！",
    reaction: "excited",
  },
] as const;

function prefersReducedMotion(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );
}

export interface MokiLoginStageProps {
  readonly pose: MokiCharacterVariant;
  readonly isSystemPose?: boolean;
  readonly formMood: LoginFormMood;
  readonly typingProgress: number;
  readonly heroTitle: string;
  readonly heroSubtitle: string;
  readonly bounceSeed: number;
  readonly onCycleMascot: () => void;
}

/**
 * 登录页左侧 55% 活体品牌交互舞台：
 * - 零水印 GSAP 骨骼 Moki（不规律随机时间自主切换动作与内心独白、偶尔自发翻跟头/歪头/发呆/小憩）
 * - 全场眼神追光标 + 密码捂眼/偷看 + 悬停按钮雀跃 + 点击 360° 翻滚 + 3 张可点击能力卡片
 */
export function MokiLoginStage({
  pose,
  isSystemPose = false,
  formMood,
  typingProgress,
  heroTitle,
  heroSubtitle,
  bounceSeed,
  onCycleMascot,
}: MokiLoginStageProps) {
  const stageRef = useRef<HTMLElement>(null);
  const mascotSlotRef = useRef<HTMLButtonElement>(null);
  const shadowRef = useRef<HTMLDivElement>(null);
  const orbPrimaryRef = useRef<HTMLDivElement>(null);
  const orbSecondaryRef = useRef<HTMLDivElement>(null);
  const rigRefs = useRef<MokiRigRefs | null>(null);
  const driverRef = useRef<MokiActorDriver | null>(null);
  const prevBounceSeedRef = useRef(bounceSeed);
  const celebrationTimerRef = useRef<number | null>(null);
  const lastPointerMoveRef = useRef(0);

  const [celebrating, setCelebrating] = useState(false);
  const [activePillarId, setActivePillarId] = useState<CapabilityPillar["id"] | null>(null);
  const [hoveredPillarIndex, setHoveredPillarIndex] = useState<number | null>(null);
  const [daydream, setDaydream] = useState<MokiDaydreamEntry>(() => {
    // 初始落在温和有亲和力的非空翻状态，避免首屏刚打开就突然起飞
    const first = pickNextMokiDaydream();
    return first.mood === "flip" ? { text: first.text, mood: "wave" } : first;
  });
  const daydreamRef = useRef<MokiDaydreamEntry>(daydream);
  daydreamRef.current = daydream;
  const [pokeReaction, setPokeReaction] = useState<string | null>(null);

  const runCelebrateFlip = useCallback(() => {
    if (prefersReducedMotion()) return;
    const driver = driverRef.current;
    if (!driver) return;

    setCelebrating(true);
    driver.celebrateJump();

    const shadow = shadowRef.current;
    if (shadow) {
      gsap
        .timeline()
        .to(shadow, { scaleX: 1.15, opacity: 0.9, duration: 0.12, ease: "power2.out" })
        .to(shadow, { scaleX: 0.56, opacity: 0.32, duration: 0.24, ease: "power2.out" })
        .to(shadow, { scaleX: 1.18, opacity: 0.92, duration: 0.24, ease: "power2.in" })
        .to(shadow, { scaleX: 1, opacity: 0.72, duration: 0.22, ease: "power2.out" });
    }

    if (celebrationTimerRef.current !== null) {
      window.clearTimeout(celebrationTimerRef.current);
    }
    celebrationTimerRef.current = window.setTimeout(() => {
      celebrationTimerRef.current = null;
      setCelebrating(false);
    }, 920);
  }, []);

  // 初始化 GSAP 骨骼驱动器
  useEffect(() => {
    const refs = rigRefs.current;
    if (!refs) return undefined;
    const driver = new GsapSkeletalMokiDriver(refs);
    driverRef.current = driver;
    return () => {
      if (celebrationTimerRef.current !== null) {
        window.clearTimeout(celebrationTimerRef.current);
        celebrationTimerRef.current = null;
      }
      driver.dispose();
      driverRef.current = null;
    };
  }, []);

  // 活泼型「完全随机区间」自主生命节律：每次切换后在 3.0s ~ 7.5s 间随机安排下一次动作 + 独白变化
  const isAutonomousIdle =
    formMood === "idle" &&
    activePillarId === null &&
    hoveredPillarIndex === null &&
    !celebrating &&
    !isSystemPose;

  useEffect(() => {
    if (!isAutonomousIdle || prefersReducedMotion()) return undefined;
    let cancelled = false;
    let timerId: number | null = null;
    let isFirstBeat = true;

    const scheduleNext = () => {
      if (cancelled) return;
      const delay = isFirstBeat
        ? randomIdleDelayMs(MOKI_IDLE_INITIAL_DELAY_MS.min, MOKI_IDLE_INITIAL_DELAY_MS.max)
        : randomIdleDelayMs(MOKI_IDLE_RANDOM_DELAY_MS.min, MOKI_IDLE_RANDOM_DELAY_MS.max);
      isFirstBeat = false;

      timerId = window.setTimeout(() => {
        if (cancelled) return;
        if (document.visibilityState === "hidden") {
          scheduleNext();
          return;
        }
        const next = pickNextMokiDaydream(daydreamRef.current);
        daydreamRef.current = next;
        setPokeReaction(null);
        setDaydream(next);
        if (next.mood === "flip") {
          // 自发来个开心 360° 空中翻滚彩蛋！
          runCelebrateFlip();
          return;
        }
        if (Date.now() - lastPointerMoveRef.current > 2200) {
          // 鼠标最近没动时，Moki 自己俏皮地四处张望一下
          const glanceX = (Math.random() - 0.35) * 1.1;
          const glanceY = (Math.random() - 0.5) * 0.7;
          driverRef.current?.setLook(glanceX, glanceY);
          driverRef.current?.setFacing(glanceX * 0.35);
        }
        scheduleNext();
      }, delay);
    };

    scheduleNext();
    return () => {
      cancelled = true;
      if (timerId !== null) window.clearTimeout(timerId);
    };
  }, [bounceSeed, isAutonomousIdle, runCelebrateFlip]);

  // 全局光标追视 + 舞台光晕 & 轻视差（仅走 GSAP / CSS 变量，零 React 重渲染）
  useEffect(() => {
    if (prefersReducedMotion()) return undefined;
    const stageEl = stageRef.current;
    const orb1 = orbPrimaryRef.current;
    const orb2 = orbSecondaryRef.current;
    const qOrb1X = orb1 ? gsap.quickTo(orb1, "x", { duration: 0.65, ease: "power2.out" }) : null;
    const qOrb1Y = orb1 ? gsap.quickTo(orb1, "y", { duration: 0.65, ease: "power2.out" }) : null;
    const qOrb2X = orb2 ? gsap.quickTo(orb2, "x", { duration: 0.8, ease: "power2.out" }) : null;
    const qOrb2Y = orb2 ? gsap.quickTo(orb2, "y", { duration: 0.8, ease: "power2.out" }) : null;

    const onPointerMove = (event: PointerEvent) => {
      lastPointerMoveRef.current = Date.now();
      const stageRect = stageEl?.getBoundingClientRect();
      if (stageEl && stageRect && stageRect.width > 0 && stageRect.height > 0) {
        const rx = ((event.clientX - stageRect.left) / stageRect.width) * 100;
        const ry = ((event.clientY - stageRect.top) / stageRect.height) * 100;
        stageEl.style.setProperty("--spot-x", `${Math.max(-10, Math.min(115, rx)).toFixed(1)}%`);
        stageEl.style.setProperty("--spot-y", `${Math.max(-10, Math.min(115, ry)).toFixed(1)}%`);

        const nx = Math.max(-1, Math.min(1, (event.clientX - stageRect.left) / stageRect.width - 0.5) * 2);
        const ny = Math.max(-1, Math.min(1, (event.clientY - stageRect.top) / stageRect.height - 0.5) * 2);
        qOrb1X?.(nx * 14);
        qOrb1Y?.(ny * 10);
        qOrb2X?.(-nx * 18);
        qOrb2Y?.(-ny * 12);
      }

      if (formMood !== "idle" || hoveredPillarIndex !== null) return;
      const driver = driverRef.current;
      const slot = mascotSlotRef.current;
      if (!driver || !slot) return;
      const rect = slot.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return;
      const cx = rect.left + rect.width * 0.5;
      const cy = rect.top + rect.height * 0.48;
      const lookX = Math.max(-1, Math.min(1, (event.clientX - cx) / 360));
      const lookY = Math.max(-1, Math.min(1, (event.clientY - cy) / 260));
      driver.setLook(lookX, lookY);
      driver.setFacing(lookX * 0.45);
    };

    const onPointerLeave = () => {
      if (formMood === "idle" && hoveredPillarIndex === null) {
        driverRef.current?.setLook(0, 0);
        driverRef.current?.setFacing(0);
      }
      qOrb1X?.(0);
      qOrb1Y?.(0);
      qOrb2X?.(0);
      qOrb2Y?.(0);
    };

    window.addEventListener("pointermove", onPointerMove, { passive: true });
    document.documentElement.addEventListener("mouseleave", onPointerLeave);
    return () => {
      window.removeEventListener("pointermove", onPointerMove);
      document.documentElement.removeEventListener("mouseleave", onPointerLeave);
    };
  }, [formMood, hoveredPillarIndex]);

  // 根据表单交互状态 / 悬停能力卡 / 业务连接状态 / 自主情绪状态同步驱动骨骼姿势
  useEffect(() => {
    const driver = driverRef.current;
    if (!driver || celebrating) return;

    if (formMood === "password-hidden") {
      driver.setLook(0, 0);
      driver.setFacing(-0.22);
      driver.coverEyes();
      return;
    }

    if (formMood === "password-peek") {
      driver.setLook(0.9, 0.14);
      driver.setFacing(0.35);
      driver.peekPassword();
      return;
    }

    if (formMood === "submit-hover") {
      driver.setLook(0.85, 0.28);
      driver.setFacing(0.6);
      driver.excitedBounce();
      return;
    }

    if (formMood === "typing") {
      driver.resetIdle();
      driver.setLook(0.45 + typingProgress * 0.48, 0.12);
      driver.setFacing(0.5);
      return;
    }

    if (hoveredPillarIndex !== null) {
      const lookX = hoveredPillarIndex === 0 ? -0.45 : hoveredPillarIndex === 1 ? 0.08 : 0.6;
      driver.setLook(lookX, 0.85);
      driver.setFacing(lookX * 0.35);
    }

    if (isSystemPose) {
      if (pose === "question") {
        driver.peek();
        return;
      }
      if (pose === "thinking") {
        driver.thinkSway();
        return;
      }
      if (pose === "present" || pose === "celebrate") {
        driver.wave();
        return;
      }
      if (pose === "listen") {
        driver.peek();
        return;
      }
      if (pose === "sleep") {
        driver.sleepySway();
        return;
      }
    }

    const activePillar = CAPABILITY_PILLARS.find((item) => item.id === activePillarId);
    if (activePillar) {
      if (activePillar.reaction === "peek") {
        driver.peek();
        return;
      }
      if (activePillar.reaction === "excited") {
        driver.excitedBounce();
        return;
      }
      driver.wave();
      return;
    }

    // 常态下跟随自主随机生命情绪变化姿势（即使用户刚点过 Moki，也会继续鲜活变化）
    switch (daydream.mood) {
      case "peek":
        driver.peek();
        break;
      case "think":
        driver.thinkSway();
        break;
      case "excited":
        driver.excitedBounce();
        break;
      case "sleepy":
        driver.sleepySway();
        break;
      case "idle":
        driver.resetIdle();
        break;
      case "flip":
      case "wave":
      default:
        driver.wave();
        break;
    }
  }, [activePillarId, celebrating, daydream.mood, formMood, hoveredPillarIndex, isSystemPose, pose, typingProgress]);

  // 点击 Moki 触发原地 360° 弹跳翻滚 + 活泼反应台词
  useEffect(() => {
    if (bounceSeed === prevBounceSeedRef.current) return;
    prevBounceSeedRef.current = bounceSeed;
    if (bounceSeed % 2 === 1) {
      setPokeReaction((prev) => pickNextMokiPokeReaction(prev ?? undefined));
    } else {
      setPokeReaction(null);
      setDaydream((prev) => pickNextMokiDaydream(prev));
    }
    runCelebrateFlip();
  }, [bounceSeed, runCelebrateFlip]);

  const activePillar = CAPABILITY_PILLARS.find((item) => item.id === activePillarId) ?? null;

  let whisperText = pokeReaction ?? daydream.text;
  let whisperEmphasis = Boolean(pokeReaction);
  if (formMood === "password-hidden") {
    whisperText = "捂住眼睛啦，绝对不偷看！";
    whisperEmphasis = true;
  } else if (formMood === "password-peek") {
    whisperText = "咦，自己打开的哦？那我只瞄半眼～";
    whisperEmphasis = true;
  } else if (formMood === "submit-hover") {
    whisperText = "要出发了吗？我已经热完身啦！";
    whisperEmphasis = true;
  } else if (formMood === "typing") {
    whisperText = typingProgress > 0.35 ? "我记住啦，继续继续～" : "认真听着呢，慢慢输不急～";
    whisperEmphasis = true;
  } else if (isSystemPose && pose === "question") {
    whisperText = "咦，好像卡了颗小石子，我们一起瞅瞅？";
    whisperEmphasis = true;
  } else if (isSystemPose && pose === "thinking") {
    whisperText = "正在把桌子和资料理顺，马上就好…";
    whisperEmphasis = true;
  } else if (isSystemPose && pose === "present") {
    whisperText = "挑一个今天要去的基地吧！";
    whisperEmphasis = true;
  } else if (activePillar) {
    whisperText = activePillar.whisper;
    whisperEmphasis = true;
  }

  function handleSelectPillar(pillar: CapabilityPillar, targetEl: HTMLButtonElement) {
    setActivePillarId((current) => (current === pillar.id ? null : pillar.id));
    if (!prefersReducedMotion()) {
      targetEl.classList.remove("moki-card-land-bump");
      void targetEl.offsetWidth;
      targetEl.classList.add("moki-card-land-bump");
      window.setTimeout(() => targetEl.classList.remove("moki-card-land-bump"), 380);
    }
  }

  return (
    <aside
      aria-label="Moki 品牌介绍"
      className={styles.brand_stage}
      data-moki-idle-mood={daydream.mood}
      data-moki-mood={formMood}
      ref={stageRef}
    >
      <div aria-hidden="true" className={styles.stage_spotlight} />
      <div aria-hidden="true" className={styles.orb_primary} ref={orbPrimaryRef} />
      <div aria-hidden="true" className={styles.orb_secondary} ref={orbSecondaryRef} />

      <div className={styles.brand_hero} data-entry-hero>
        <div className={styles.mascot_showcase}>
          <button
            aria-label="切换 Moki 展示动作与标语"
            className={styles.mascot_stage}
            onClick={() => {
              setActivePillarId(null);
              onCycleMascot();
            }}
            ref={mascotSlotRef}
            title="点点 Moki 翻跟头换表情"
            type="button"
          >
            <span
              className={styles.mascot_actor_box}
              data-moki-character={pose}
            >
              <MokiSkeletalRig className={styles.mascot_rig} ref={rigRefs} />
            </span>
            <div aria-hidden="true" className={styles.mascot_shadow} ref={shadowRef} />
          </button>

          <div
            aria-live="polite"
            className={styles.whisper_pill}
            data-emphasis={whisperEmphasis ? "true" : undefined}
            role="status"
          >
            <span aria-hidden="true" className={styles.whisper_dot} />
            <span className={styles.whisper_text} key={whisperText}>
              {whisperText}
            </span>
          </div>
        </div>

        <div className={styles.hero_copy}>
          <h1 className={styles.hero_title} key={heroTitle}>
            {heroTitle}
          </h1>
          <p className={styles.hero_subtitle}>{heroSubtitle}</p>
        </div>

        <div aria-label="核心特性" className={styles.pillar_grid} role="group">
          {CAPABILITY_PILLARS.map((pillar, index) => {
            const selected = activePillarId === pillar.id;
            return (
              <button
                aria-pressed={selected}
                className={styles.pillar_card}
                data-selected={selected ? "true" : undefined}
                key={pillar.id}
                onClick={(event) => handleSelectPillar(pillar, event.currentTarget)}
                onMouseEnter={() => setHoveredPillarIndex(index)}
                onMouseLeave={() => setHoveredPillarIndex((prev) => (prev === index ? null : prev))}
                type="button"
              >
                <span aria-hidden="true" className={styles.pillar_icon}>
                  <Icon name={pillar.icon} size={15} />
                </span>
                <span className={styles.pillar_text}>
                  <strong>{pillar.title}</strong>
                  <small>{pillar.summary}</small>
                </span>
              </button>
            );
          })}
        </div>
      </div>
    </aside>
  );
}
